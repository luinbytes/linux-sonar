use std::{
    collections::{BTreeMap, VecDeque}, fs,
    io::Read,
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::PathBuf, process::{Command, Stdio},
    sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{self, Sender, TryRecvError}},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, bail};
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use sonar_core::{Channel, chatmix::{self, Base}, mic::{self, Effects, MicConfig, autotune::{self, LiveStatus}, filter_chain, input, presets, service},
    paths, pw::{self, NodeIds, Stream}, routing::{self, RoutingPrefs}, watch};

use super::{components::toast::{Toast, ToastKind, ToastStack}, theme::{self, Tokens}};

const FALLBACK: Duration = Duration::from_secs(2);
const WRITE: Duration = Duration::from_millis(30);
const EFFECT_SAVE: Duration = Duration::from_millis(300);
const APPLY: Duration = Duration::from_millis(600);
const SILENCE: Duration = Duration::from_millis(1500);
const ACTIVITY_WINDOW: Duration = Duration::from_millis(400);
const ACTIVITY_HOLD: Duration = Duration::from_millis(400);
const ACTIVITY_DBFS: f64 = -35.;
const SPEECH_TIMEOUT: Duration = Duration::from_secs(12);
const REFRESH_DEBOUNCE: Duration = Duration::from_millis(150);
const DAEMON: &str = "sonar-daemon.service";

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub enum Page { #[default] Mixer, Mic }

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default)]
pub struct WindowState {
    pub page: Page,
    pub routing: bool,
    pub width: f32,
    pub height: f32,
    pub chatmix_position: Option<f32>,
    pub restore_on_start: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self { page: Page::Mixer, routing: true, width: 960., height: 700., chatmix_position: None,
            restore_on_start: true }
    }
}

impl WindowState {
    fn path() -> Result<PathBuf> { Ok(paths::live_status()?.with_file_name("ui-state.json")) }

    pub fn load() -> Result<Self> {
        let bytes = match fs::read(Self::path()?) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error.into()),
        };
        let state = serde_json::from_slice::<Self>(&bytes).context("Invalid window settings")?;
        Ok(Self { width: state.width.max(720.), height: state.height.max(480.), ..state })
    }

    fn save(self) -> Result<()> {
        Ok(paths::atomic_write(&Self::path()?, &serde_json::to_vec(&self)?)?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelState {
    pub volume: f32,
    pub muted: bool,
    pub write_failed: bool,
}

impl Default for ChannelState {
    fn default() -> Self { Self { volume: 1., muted: false, write_failed: false } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState { Loading, Ready, Failed(String) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyState {
    Applied(Option<Instant>),
    Pending { changes: usize },
    SpeechDetected,
    Applying(Instant),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteState { Moving(Instant), Failed(String) }

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key { Volume(usize), Mute(usize), ChatMix, Route(String), Mic, MicInput, Preset, Default, Live, Daemon, Filter }

type MicEdit = Box<dyn Fn(&mut MicConfig) + Send>;
type Work = Box<dyn FnOnce() -> Result<()> + Send>;

enum Request {
    Refresh,
    Theme,
    Status,
    Volume { index: usize, ids: NodeIds, value: f32, base: Option<(Channel, f32)>, rev: u64 },
    Mix { ids: NodeIds, base: Base, position: f32, rev: u64, restore: bool },
    Work { notice: WorkNotice, work: Work },
    Effect { edit: MicEdit, rev: u64, label: &'static str, success: Option<String> },
    Apply { force: bool },
    ServiceStatus { daemon: Option<bool>, filter: Option<bool> },
    RefreshServices,
    Window(WindowState),
    ConfigFolder,
    Stop,
}

enum Update {
    Snapshot(Box<Snapshot>), Theme(Tokens),
    Volume { index: usize, value: Option<f32>, rev: u64, result: Result<()> },
    Done { key: Key, rev: u64, label: &'static str, success: Option<String>, mic_edit: bool, result: Result<()> },
    Apply(ApplyState), RecoveredMic, Error(&'static str, String),
}

struct Snapshot {
    graph: Result<(NodeIds, Vec<Stream>)>,
    volumes: [Option<(f32, bool)>; 6],
    prefs: Result<RoutingPrefs>,
    base: Result<Base>,
    dial: Result<Option<chatmix::DialStatus>>,
    mic: Result<MicConfig>,
    live: Result<Option<LiveStatus>>,
    daemon: Option<bool>,
    filter: bool,
    default_source: Result<String>,
}

impl Snapshot {
    fn read(daemon: Option<bool>, filter: bool) -> Self {
        let graph = pw::node_ids().and_then(|ids| Ok((ids, pw::active_streams(&ids)?)));
        let volumes = std::array::from_fn(|i| graph.as_ref().ok()
            .and_then(|(ids, _)| node_at(ids, i)).and_then(|id| pw::volume(id).ok()));
        let base = match &graph {
            Ok((ids, _)) if ids.get(Channel::Game).is_some() || ids.get(Channel::Chat).is_some() =>
                Base::load_or_bootstrap(ids),
            _ => Base::load(),
        };
        Self { graph, volumes, prefs: RoutingPrefs::load(), base,
            dial: chatmix::read_dial_status(), mic: MicConfig::load(), live: autotune::read_status(),
            daemon, filter, default_source: pw::default_source() }
    }
}

fn systemctl_output(action: &str, unit: &str) -> Result<std::process::Output> {
    Command::new("timeout").args(["--kill-after=1s", "3s", "systemctl", "--user", action, unit])
        .output().context("run systemctl")
}

fn systemctl(action: &str, unit: &str) -> Result<()> {
    let output = systemctl_output(action, unit)?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        if !message.trim().is_empty() { bail!("{}", message.trim()); }
        bail!("systemctl {action} {unit} exited with {}", output.status);
    }
    Ok(())
}

fn service_active(unit: &str) -> Option<bool> {
    let output = systemctl_output("is-active", unit).ok()?;
    match output.status.code()? {
        0 => Some(true),
        3 | 4 if output.stderr.is_empty() => Some(false),
        _ => None,
    }
}

fn dial_is_connected(dial: Option<&chatmix::DialStatus>, daemon: Option<bool>) -> bool {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    daemon != Some(false) && dial.is_some_and(|dial| dial.connected && now.saturating_sub(dial.updated_at) <= 10)
}

fn desired_fingerprint(mic: &MicConfig) -> String {
    let target = input::target_for_key(&mic.state.mic_input).unwrap_or(input::HYPERX_MONO_TARGET);
    service::fingerprint(&filter_chain::build_conf(&mic.effects, target))
}

fn index(channel: Option<Channel>) -> usize { channel.map_or(5, Channel::index) }
fn node_at(ids: &NodeIds, index: usize) -> Option<u32> {
    if index == 5 { ids.mic } else { ids.channels[index] }
}
fn dial_position(game: u8, chat: u8) -> f32 {
    if game < 100 { f32::from(game) / 100. - 1. } else { 1. - f32::from(chat) / 100. }
}
fn dial_pair(position: f32) -> (u8, u8) {
    ((100. * (1. + position.min(0.))).round() as u8, (100. * (1. - position.max(0.))).round() as u8)
}

pub struct AppState {
    pub ids: NodeIds,
    pub channels: [ChannelState; 6],
    pub streams: Vec<Stream>,
    pub routing_prefs: RoutingPrefs,
    pub route_states: BTreeMap<String, RouteState>,
    pub chatmix_base: Base,
    pub chatmix_position: f32,
    pub dial_position: Option<f32>,
    pub dial_connected: bool,
    pub dial_error: Option<String>,
    pub dial_moved: Option<Instant>,
    pub mic: MicConfig,
    pub preset_names: Vec<String>,
    pub active_preset: String,
    pub preset_modified: bool,
    pub live_status: Option<LiveStatus>,
    pub daemon_running: bool,
    pub filter_running: bool,
    pub default_source: Option<String>,
    pub load: LoadState,
    pub apply: ApplyState,
    pub toasts: ToastStack,
    pub window: WindowState,
    sender: Sender<Request>,
    worker: Option<JoinHandle<()>>,
    _bridge: Task<()>,
    pending: BTreeMap<Key, u64>,
    confirmed: [ChannelState; 6],
    revision: u64,
    last_mix: f32,
    mix_initialized: bool,
    dial_report: Option<(u8, u8)>,
    errors: BTreeMap<&'static str, String>,
    previous_preset: Option<(String, Effects)>,
}

impl Drop for AppState {
    fn drop(&mut self) {
        let _ = self.sender.send(Request::Stop);
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

impl AppState {
    pub fn new(window: WindowState, cx: &mut Context<Self>) -> Self {
        let (sender, requests) = mpsc::channel();
        let (updates, receiver) = mpsc::channel();
        let executor = cx.background_executor().clone();
        let reduced = Tokens::get(cx).reduced_motion;
        let worker = thread::spawn({
            let sender = sender.clone();
            move || Worker::run(sender, requests, updates, reduced, window)
        });
        let bridge = cx.spawn(async move |this, cx| {
            loop {
                executor.timer(Duration::from_millis(16)).await;
                loop {
                    match receiver.try_recv() {
                        Ok(update) => {
                            if this.update(cx, |this, cx| this.receive(update, cx)).is_err() { return; }
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return,
                    }
                }
            }
        });
        Self { ids: NodeIds::default(), channels: [ChannelState::default(); 6], streams: Vec::new(),
            routing_prefs: RoutingPrefs::default(), route_states: BTreeMap::new(), chatmix_base: Base::default(),
            chatmix_position: 0., dial_position: None, dial_connected: false, dial_error: None, dial_moved: None,
            mic: MicConfig::default(), preset_names: presets::BUILTIN_NAMES.map(str::to_owned).into(),
            active_preset: "Default".into(), preset_modified: false, live_status: None, daemon_running: false,
            filter_running: false, default_source: None, load: LoadState::Loading,
            apply: ApplyState::Applied(None), toasts: ToastStack::default(), window, sender,
            worker: Some(worker), _bridge: bridge, pending: BTreeMap::new(), confirmed: [ChannelState::default(); 6],
            revision: 0, last_mix: 0., mix_initialized: false, dial_report: None,
            errors: BTreeMap::new(), previous_preset: None }
    }

    pub fn channel(&self, channel: Option<Channel>) -> ChannelState { self.channels[index(channel)] }
    pub fn node(&self, channel: Option<Channel>) -> Option<u32> { node_at(&self.ids, index(channel)) }
    pub fn mic_is_default(&self) -> bool { self.default_source.as_deref() == Some(mic::SONAR_MIC) }
    pub fn live_enabled(&self) -> bool { self.mic.state.live_enabled }
    pub fn live_running(&self) -> bool {
        self.live_enabled() && self.daemon_running && self.live_status.as_ref().is_some_and(|status| status.running)
    }
    pub fn mic_applying(&self) -> bool { matches!(self.apply, ApplyState::Applying(_)) }
    pub fn refresh(&self) { let _ = self.sender.send(Request::Refresh); }
    pub fn open_config_folder(&self) { let _ = self.sender.send(Request::ConfigFolder); }
    pub fn save_window(&mut self, state: WindowState, cx: &mut Context<Self>) {
        self.window = state;
        let _ = self.sender.send(Request::Window(state));
        cx.notify();
    }

    pub fn mix_multiplier(&self, channel: Channel) -> f32 {
        match channel {
            Channel::Game => 1. + self.chatmix_position.min(0.),
            Channel::Chat => 1. - self.chatmix_position.max(0.),
            _ => 1.,
        }
    }

    pub fn set_volume(&mut self, channel: Option<Channel>, value: f32, cx: &mut Context<Self>) {
        if self.node(channel).is_none() { return; }
        if !value.is_finite() || channel.is_none() && self.mic_applying() { return; }
        let value = value.clamp(0., 1.5);
        if let Some(channel @ (Channel::Game | Channel::Chat)) = channel {
            let factor = self.mix_multiplier(channel);
            if factor > 0. { self.set_chatmix_base(channel, value / factor, cx); }
        } else {
            self.queue_volume(index(channel), value, None, cx);
        }
    }

    fn queue_volume(&mut self, index: usize, value: f32,
        base: Option<(Channel, f32)>, cx: &mut Context<Self>) {
        self.channels[index].volume = value;
        self.channels[index].write_failed = false;
        let rev = self.begin(Key::Volume(index));
        let _ = self.sender.send(Request::Volume { index, ids: self.ids, value, base, rev });
        cx.notify();
    }

    pub fn set_mute(&mut self, channel: Option<Channel>, muted: bool, cx: &mut Context<Self>) {
        let index = index(channel);
        let Some(id) = node_at(&self.ids, index) else { return };
        if channel.is_none() && self.mic_applying() { return; }
        self.channels[index].muted = muted;
        self.work(Key::Mute(index), "Couldn't change mute", None, move || pw::set_mute(id, muted), cx);
    }

    pub fn route_app(&mut self, app: &str, channel: Channel, cx: &mut Context<Self>) {
        let ids = self.streams.iter().filter(|stream| stream.app_name == app)
            .map(|stream| stream.node_id).collect::<Vec<_>>();
        if ids.is_empty() { return; }
        let app = app.to_owned();
        self.route_states.insert(app.clone(), RouteState::Moving(Instant::now()));
        self.routing_prefs.0.insert(app.clone(), channel);
        self.work(Key::Route(app.clone()), "Couldn't route app", None, move || {
            let mut moved = false;
            let mut failures = Vec::new();
            for id in ids {
                match pw::move_stream(id, channel) {
                    Ok(()) => moved = true,
                    Err(error) => failures.push((id, error)),
                }
            }
            if moved { routing::save_pref(&app, channel)?; }
            if !failures.is_empty() {
                if let Ok(streams) = pw::active_streams(&NodeIds::default()) {
                    failures.retain(|(id, _)| streams.iter().any(|stream| stream.node_id == *id && stream.app_name == app));
                }
                if let Some((id, error)) = failures.into_iter().next() {
                    return Err(error).with_context(|| format!("Couldn't move {app} stream {id}"));
                }
            }
            if !moved { bail!("All {app} streams disappeared before they could be moved"); }
            Ok(())
        }, cx);
    }

    pub fn set_chatmix_base(&mut self, channel: Channel, value: f32, cx: &mut Context<Self>) {
        if !value.is_finite() { return; }
        let base = value.clamp(0., 1.5);
        match channel {
            Channel::Game => self.chatmix_base.game = base,
            Channel::Chat => self.chatmix_base.chat = base,
            _ => return,
        }
        let effective = base * self.mix_multiplier(channel);
        self.queue_volume(channel.index(), effective, Some((channel, base)), cx);
    }

    pub fn set_chatmix(&mut self, position: f32, cx: &mut Context<Self>) {
        self.set_balance(position, false, cx);
    }

    fn set_balance(&mut self, position: f32, restore: bool, cx: &mut Context<Self>) {
        if !position.is_finite() { return; }
        let position = if position.abs() <= 0.03 { 0. } else { position.clamp(-1., 1.) };
        if position == self.chatmix_position && position != 0. { return; }
        self.chatmix_position = position;
        self.mix_initialized = true;
        self.channels[0].volume = self.chatmix_base.game * self.mix_multiplier(Channel::Game);
        self.channels[1].volume = self.chatmix_base.chat * self.mix_multiplier(Channel::Chat);
        let rev = self.begin(Key::ChatMix);
        let _ = self.sender.send(Request::Mix { ids: self.ids, base: self.chatmix_base, position, rev, restore });
        cx.notify();
    }

    pub fn update_effects(&mut self, edit: impl Fn(&mut Effects) + Send + Sync + 'static, cx: &mut Context<Self>) {
        let before = self.mic.effects.clone();
        edit(&mut self.mic.effects);
        if before == self.mic.effects { return; }
        self.queue_mic_edit("Couldn't save mic settings", None, move |mic| edit(&mut mic.effects), cx);
    }

    fn queue_mic_edit(&mut self, label: &'static str, success: Option<String>,
        edit: impl Fn(&mut MicConfig) + Send + 'static, cx: &mut Context<Self>) {
        self.sync_presets();
        let changes = match self.apply { ApplyState::Pending { changes } => changes + 1, _ => 1 };
        self.apply = ApplyState::Pending { changes };
        let rev = self.begin(Key::Mic);
        let _ = self.sender.send(Request::Effect { edit: Box::new(edit), rev, label, success });
        cx.notify();
    }

    pub fn apply_preset(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(effects) = self.load_preset(name, cx) else { return };
        let name = name.to_owned();
        self.previous_preset = Some((self.active_preset.clone(), self.mic.effects.clone()));
        self.replace_effects(name, effects, None, cx);
    }

    pub fn revert_preset(&mut self, cx: &mut Context<Self>) {
        let name = self.active_preset.clone();
        let Some(effects) = self.load_preset(&name, cx) else { return };
        self.previous_preset = Some((name.clone(), self.mic.effects.clone()));
        self.replace_effects(name.clone(), effects, Some(format!("Reverted to {}", preset_label(&name))), cx);
    }

    fn load_preset(&mut self, name: &str, cx: &mut Context<Self>) -> Option<Effects> {
        match preset_effects(&self.mic, name) {
            Ok(effects) => effects,
            Err(error) => {
                self.toast(Toast::error(format!("Couldn't load preset: {error:#}")), cx);
                None
            }
        }
    }

    pub fn undo_preset(&mut self, cx: &mut Context<Self>) {
        if let Some((name, effects)) = self.previous_preset.take() { self.replace_effects(name, effects, None, cx); }
    }

    pub fn reset_effects(&mut self, cx: &mut Context<Self>) {
        self.replace_effects("Default".into(), Effects::default(), None, cx);
    }

    fn replace_effects(&mut self, name: String, effects: Effects, success: Option<String>, cx: &mut Context<Self>) {
        self.mic.effects = effects.clone();
        self.mic.state.active_preset = name.clone();
        self.queue_mic_edit("Couldn't apply preset", success, move |mic| {
            mic.effects = effects.clone();
            mic.state.active_preset.clone_from(&name);
        }, cx);
    }

    pub fn save_preset(&mut self, name: &str, replace: bool, cx: &mut Context<Self>) -> Result<()> {
        let name = name.trim();
        if name.is_empty() { bail!("Enter a name"); }
        if name.chars().count() > 24 { bail!("Use 24 characters or fewer"); }
        if presets::BUILTIN_NAMES.iter().any(|builtin| builtin.eq_ignore_ascii_case(name)) { bail!("Built-in names are reserved"); }
        if !replace && self.mic.custom_presets.contains_key(name) { bail!("“{name}” exists. Replace it?"); }
        let name = name.to_owned();
        let active = format!("{}{name}", presets::CUSTOM_PREFIX);
        self.mic.custom_presets.insert(name.clone(), serde_json::to_value(&self.mic.effects)?);
        self.mic.state.active_preset = active.clone();
        self.sync_presets();
        self.work(Key::Preset, "Couldn't save preset", Some(format!("Saved “{name}”")), move || MicConfig::update(|mic| {
            if !replace && mic.custom_presets.contains_key(&name) { bail!("That name is already in use"); }
            mic.custom_presets.insert(name, serde_json::to_value(&mic.effects)?);
            mic.state.active_preset = active;
            Ok(())
        }), cx);
        Ok(())
    }

    pub fn delete_preset(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = preset_label(name).to_owned();
        if self.mic.custom_presets.remove(&name).is_none() { return; }
        let active = format!("{}{name}", presets::CUSTOM_PREFIX);
        if self.mic.state.active_preset == active { self.mic.state.active_preset = "Default".into(); }
        self.sync_presets();
        self.work(Key::Preset, "Couldn't delete preset", Some(format!("Deleted “{name}”")), move || MicConfig::update(|mic| {
            mic.custom_presets.remove(&name);
            if mic.state.active_preset == active { mic.state.active_preset = "Default".into(); }
            Ok(())
        }), cx);
    }

    pub fn set_mic_input(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.mic_applying() || self.mic.state.mic_input == key || input::target_for_key(key).is_none() { return; }
        self.apply = ApplyState::Applying(Instant::now());
        self.toast(Toast::info("Switching input. Mic is back in about 1 s."), cx);
        let key = key.to_owned();
        self.work(Key::MicInput, "Couldn't switch mic input", None, move || {
            input::set_mic_input(&key)?;
            input::play_switch_cue(&key);
            Ok(())
        }, cx);
    }

    pub fn set_default_mic(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.pending.contains_key(&Key::Default) { return; }
        self.work(Key::Default, "Couldn't change system input", None, move || {
            let source = if enabled { mic::SONAR_MIC } else { input::active_target()? };
            pw::set_default_source(source)
        }, cx);
    }

    pub fn set_live(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.pending.contains_key(&Key::Live) { return; }
        self.work(Key::Live, "Couldn't change live auto-tune", None, move || MicConfig::update(|mic| {
            mic.state.live_enabled = enabled;
            Ok(())
        }), cx);
    }

    pub fn apply_now(&mut self, cx: &mut Context<Self>) { self.request_apply(true, cx); }
    pub fn keep_waiting(&mut self, cx: &mut Context<Self>) { self.request_apply(false, cx); }
    pub fn start_daemon(&mut self, cx: &mut Context<Self>) {
        if self.pending.contains_key(&Key::Daemon) { return; }
        self.work(Key::Daemon, "Couldn't start daemon", None, || systemctl("start", DAEMON), cx);
    }
    pub fn start_filter(&mut self, cx: &mut Context<Self>) {
        if self.pending.contains_key(&Key::Filter) { return; }
        self.work(Key::Filter, "Couldn't start filter chain", None, || systemctl("start", service::SERVICE_NAME), cx);
    }

    fn request_apply(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.mic_applying() { return; }
        self.apply = if force { ApplyState::Applying(Instant::now()) } else { ApplyState::Pending { changes: 1 } };
        let _ = self.sender.send(Request::Apply { force });
        cx.notify();
    }

    pub fn toast(&mut self, toast: Toast, cx: &mut Context<Self>) {
        let fade = Tokens::get(cx).motion.toast_fade;
        self.toasts.push(toast, fade);
        self.expire_toast(cx);
    }

    pub fn dismiss_toast(&mut self, cx: &mut Context<Self>) {
        let fade = Tokens::get(cx).motion.toast_fade;
        self.toasts.dismiss(fade);
        self.expire_toast(cx);
    }

    fn expire_toast(&mut self, cx: &mut Context<Self>) {
        if let Some(deadline) = self.toasts.deadline(&Tokens::get(cx).motion) {
            let timer = cx.background_executor().timer(deadline.saturating_duration_since(Instant::now()));
            cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |this, cx| {
                    let motion = Tokens::get(cx).motion;
                    if this.toasts.tick(&motion) { this.expire_toast(cx); }
                });
            }).detach();
        }
        cx.notify();
    }

    fn begin(&mut self, kind: Key) -> u64 {
        self.revision += 1;
        self.pending.insert(kind, self.revision);
        self.revision
    }

    fn done(&mut self, kind: &Key, revision: u64) -> bool {
        if self.pending.get(kind) != Some(&revision) { return false; }
        self.pending.remove(kind);
        true
    }

    fn work(&mut self, key: Key, label: &'static str, success: Option<String>,
        work: impl FnOnce() -> Result<()> + Send + 'static, cx: &mut Context<Self>) {
        let rev = self.begin(key.clone());
        let notice = WorkNotice { key, rev, label, success };
        let _ = self.sender.send(Request::Work { notice, work: Box::new(work) });
        cx.notify();
    }

    fn sync_presets(&mut self) {
        self.preset_names = presets::BUILTIN_NAMES.into_iter().map(str::to_owned)
            .chain(self.mic.custom_presets.keys().map(|name| format!("{}{name}", presets::CUSTOM_PREFIX))).collect();
        self.active_preset = if self.preset_names.contains(&self.mic.state.active_preset) {
            self.mic.state.active_preset.clone()
        } else { "Default".into() };
        self.preset_modified = preset_effects(&self.mic, &self.active_preset).ok().flatten()
            .is_some_and(|effects| effects != self.mic.effects);
    }

    fn error(&mut self, area: &'static str, error: Option<String>, cx: &mut Context<Self>) {
        if let Some(error) = error {
            if self.errors.get(area) != Some(&error) {
                self.toast(Toast::error(format!("{area}: {error}")), cx);
                self.errors.insert(area, error);
            }
        } else { self.errors.remove(area); }
    }

    fn receive(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::Theme(tokens) => tokens.install(cx),
            Update::Error(area, error) => self.error(area, Some(error), cx),
            Update::RecoveredMic => {
                if self.apply == ApplyState::Applied(None) {
                    self.apply = ApplyState::Pending { changes: 1 };
                }
            }
            Update::Apply(state) => {
                if let ApplyState::Failed(error) = &state { self.toast(Toast::error(format!("Couldn't apply mic changes: {error}")), cx); }
                self.apply = state;
            }
            Update::Volume { index, value, rev, result } => {
                if result.is_ok() && let Some(value) = value { self.confirmed[index].volume = value; }
                if self.done(&Key::Volume(index), rev) {
                    if let Err(error) = result {
                        self.channels[index].volume = self.confirmed[index].volume;
                        self.channels[index].write_failed = true;
                        self.toast(Toast::error(format!("Couldn't set volume: {error}")), cx);
                    }
                }
            }
            Update::Done { key, rev, label, success, mic_edit, result } => {
                if self.done(&key, rev) {
                    let error = result.err().map(|error| format!("{error:#}"));
                    if let Key::Route(app) = &key {
                        if let Some(error) = &error { self.route_states.insert(app.clone(), RouteState::Failed(error.clone())); }
                        else { self.route_states.remove(app); }
                    }
                    if let Key::Mute(index) = key && error.is_some() { self.channels[index].muted = self.confirmed[index].muted; }
                    if key == Key::ChatMix {
                        if error.is_none() {
                            self.last_mix = self.chatmix_position;
                            self.window.chatmix_position = Some(self.chatmix_position);
                            for i in 0..2 {
                                if !self.pending.contains_key(&Key::Volume(i)) {
                                    self.confirmed[i].volume = self.channels[i].volume;
                                }
                            }
                        } else {
                            self.chatmix_position = self.last_mix;
                            self.refresh();
                        }
                    }
                    if mic_edit && let Some(error) = &error {
                        // Keep snapshots from replacing the draft until Retry persists it.
                        self.pending.insert(Key::Mic, rev);
                        self.apply = ApplyState::Failed(error.clone());
                    }
                    if key == Key::MicInput && let Some(error) = &error {
                        self.apply = ApplyState::Failed(error.clone());
                    }
                    if let Some(error) = error {
                        self.toast(Toast::error(format!("{label}: {error}")), cx);
                    } else if success.as_deref() == Some("Mix restored") {
                        let state = cx.weak_entity();
                        self.toast(Toast::info("Mix restored").action("Reset to base", move |_, cx| {
                            let _ = state.update(cx, |this, cx| this.set_chatmix(0., cx));
                        }), cx);
                    } else if let Some(success) = success {
                        let undo = success.starts_with("Reverted");
                        let mut toast = Toast::new(if undo { ToastKind::Info } else { ToastKind::Success }, success);
                        if undo {
                            let state = cx.weak_entity();
                            toast = toast.action("Undo", move |_, cx| { let _ = state.update(cx, |this, cx| this.undo_preset(cx)); });
                        }
                        self.toast(toast, cx);
                    }
                }
            }
            Update::Snapshot(snapshot) => self.merge(*snapshot, cx),
        }
        cx.notify();
    }

    fn merge(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        match snapshot.graph {
            Ok((ids, streams)) => {
                self.ids = ids;
                self.streams = streams;
                self.load = LoadState::Ready;
                for (i, volume) in snapshot.volumes.into_iter().enumerate() {
                    let Some((value, muted)) = volume else { continue };
                    if !self.pending.contains_key(&Key::Volume(i)) && (i > 1 || !self.pending.contains_key(&Key::ChatMix)) {
                        self.channels[i].volume = value;
                        self.confirmed[i].volume = value;
                    }
                    if !self.pending.contains_key(&Key::Mute(i)) {
                        self.channels[i].muted = muted;
                        self.confirmed[i].muted = muted;
                    }
                }
            }
            Err(error) => self.load = LoadState::Failed(format!("{error:#}")),
        }
        match snapshot.prefs {
            Ok(mut prefs) => {
                for (key, _) in &self.pending {
                    if let Key::Route(app) = key && let Some(&channel) = self.routing_prefs.0.get(app) { prefs.0.insert(app.clone(), channel); }
                }
                self.routing_prefs = prefs;
                self.error("Couldn't read routing preferences", None, cx);
            }
            Err(error) => self.error("Couldn't read routing preferences", Some(format!("{error:#}")), cx),
        }
        let base_ready = snapshot.base.is_ok();
        match snapshot.base {
            Ok(base) => {
                if !self.pending.contains_key(&Key::Volume(0)) { self.chatmix_base.game = base.game; }
                if !self.pending.contains_key(&Key::Volume(1)) { self.chatmix_base.chat = base.chat; }
                self.error("Couldn't read ChatMix", None, cx);
            }
            Err(error) => self.error("Couldn't read ChatMix", Some(format!("{error:#}")), cx),
        }
        let dial_state_known = snapshot.dial.is_ok();
        self.dial_connected = snapshot.dial.as_ref().is_ok_and(|dial| dial_is_connected(dial.as_ref(), snapshot.daemon));
        if let Ok(dial) = snapshot.dial {
            self.dial_error = dial.as_ref().and_then(|dial| dial.error.clone());
            let report = dial.as_ref().filter(|_| self.dial_connected)
                .and_then(|dial| Some((dial.game?, dial.chat?)));
            self.dial_position = report.map(|(game, chat)| dial_position(game, chat));
            if report != self.dial_report && let Some(position) = self.dial_position {
                if self.dial_report.is_some() { self.dial_moved = Some(Instant::now()); }
                if !self.pending.contains_key(&Key::ChatMix) {
                    self.chatmix_position = position;
                    self.last_mix = position;
                }
            }
            self.dial_report = report;
        }
        if !self.mix_initialized && snapshot.daemon.is_some() && (dial_state_known || snapshot.daemon == Some(false))
            && !self.pending.contains_key(&Key::Daemon)
            && base_ready && matches!(self.load, LoadState::Ready) && self.ids.channels[..2].iter().all(Option::is_some) {
            self.mix_initialized = true;
            if !self.dial_connected && self.window.restore_on_start
                && let Some(position) = self.window.chatmix_position.filter(|position| position.abs() > 0.03) {
                self.set_balance(position, true, cx);
            }
        }
        match snapshot.mic {
            Ok(mic) if !self.pending.contains_key(&Key::Mic) && !self.pending.contains_key(&Key::MicInput)
                && !self.pending.contains_key(&Key::Preset) && !self.pending.contains_key(&Key::Live) => {
                if self.mic != mic { self.mic = mic; self.sync_presets(); }
                self.error("Couldn't read mic settings", None, cx);
            }
            Err(error) => self.error("Couldn't read mic settings", Some(format!("{error:#}")), cx),
            _ => {}
        }
        self.daemon_running = snapshot.daemon.unwrap_or(false);
        self.filter_running = snapshot.filter;
        if let Ok(source) = snapshot.default_source && !self.pending.contains_key(&Key::Default) { self.default_source = Some(source); }
        match snapshot.live {
            Ok(live) => { self.live_status = live; self.error("Couldn't read live status", None, cx); }
            Err(error) => self.error("Couldn't read live status", Some(format!("{error:#}")), cx),
        }
    }
}

pub fn preset_label(name: &str) -> &str { name.strip_prefix(presets::CUSTOM_PREFIX).unwrap_or(name) }
fn preset_effects(mic: &MicConfig, name: &str) -> Result<Option<Effects>> {
    match name.strip_prefix(presets::CUSTOM_PREFIX) {
        Some(name) => mic.custom_preset(name),
        None => Ok(presets::builtin(name)),
    }
}

struct Vad {
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<QuietOutcome>>>,
}

impl Drop for Vad {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum QuietOutcome { Quiet, TimedOut }

struct QuietGate {
    threshold: f64,
    quiet: Duration,
    required: Duration,
}

impl QuietGate {
    fn new() -> Self {
        Self { threshold: (32768. * 10_f64.powf(ACTIVITY_DBFS / 20.)).powi(2),
            quiet: Duration::ZERO, required: SILENCE }
    }

    fn observe(&mut self, mean_square: f64) {
        if mean_square >= self.threshold {
            self.quiet = Duration::ZERO;
            self.required = SILENCE + ACTIVITY_HOLD;
        } else {
            self.quiet += ACTIVITY_WINDOW;
        }
    }

    fn outcome(&self, remaining: Duration) -> Option<QuietOutcome> {
        if remaining.is_zero() { Some(QuietOutcome::TimedOut) }
        else if self.quiet >= self.required { Some(QuietOutcome::Quiet) }
        else { None }
    }
}

fn wait_for_quiet(target: &str, deadline: Instant, cancel: &AtomicBool) -> Result<QuietOutcome> {
    const RATE: usize = 24_000;
    const SAMPLES: usize = RATE * ACTIVITY_WINDOW.as_millis() as usize / 1000;
    let mut gate = QuietGate::new();
    let (mut reader, writer) = UnixStream::pair()?;
    let mut child = Command::new("parec")
        .args(["--device", target, "--format=s16le", "--rate=24000", "--channels=1", "--raw"])
        .stdin(Stdio::null()).stdout(OwnedFd::from(writer)).stderr(Stdio::null())
        .spawn().context("start mic activity capture")?;
    let result = (|| {
        let mut buf = [0; SAMPLES * 2];
        let mut filled = 0;
        while !cancel.load(Ordering::Relaxed) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if let Some(outcome) = gate.outcome(remaining) { return Ok(outcome); }
            reader.set_read_timeout(Some(remaining.min(WRITE)))?;
            match reader.read(&mut buf[filled..]) {
                Ok(0) => bail!("Mic activity capture ended"),
                Ok(n) => filled += n,
                Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => continue,
                Err(error) => return Err(error).context("read mic activity"),
            }
            if filled != buf.len() { continue; }
            filled = 0;
            let sum: u64 = buf.chunks_exact(2).map(|word| {
                let sample = i32::from(i16::from_le_bytes([word[0], word[1]]));
                (sample * sample) as u64
            }).sum();
            gate.observe(sum as f64 / SAMPLES as f64);
        }
        bail!("Mic activity capture cancelled")
    })();
    let _ = child.kill();
    child.wait().context("reap mic activity capture")?;
    result
}

struct ApplyJob { due: Instant, force: bool, vad: Option<Vad> }

#[derive(Clone)]
struct WorkNotice { key: Key, rev: u64, label: &'static str, success: Option<String> }

impl WorkNotice {
    fn done(self, result: Result<()>, mic_edit: bool) -> Update {
        let Self { key, rev, label, success } = self;
        Update::Done { key, rev, label, success, mic_edit, result }
    }
}

struct MicService {
    operation: JoinHandle<Result<()>>,
    notice: Option<WorkNotice>,
}

struct Worker {
    update: Sender<Update>,
    volume: [Option<Request>; 6],
    mix: Option<Request>,
    audio_due: Option<Instant>,
    effects: VecDeque<MicEdit>,
    save_effects: Option<(Option<Instant>, WorkNotice)>,
    apply: Option<ApplyJob>,
    mic_service: Option<MicService>,
    palette: Option<Instant>,
    window: WindowState,
    save_window: Option<Instant>,
    refresh: Instant,
    reduced: bool,
    check_services: Instant,
    checking_services: bool,
    daemon: Option<bool>,
    filter: Option<bool>,
    recover_mic: bool,
    sender: Sender<Request>,
}

impl Worker {
    fn run(sender: Sender<Request>, requests: mpsc::Receiver<Request>, update: Sender<Update>, reduced: bool,
        window: WindowState) {
        let theme_path = theme::theme_path().ok();
        let _theme_watch = theme_path.as_ref().and_then(|path| {
            let sender = sender.clone();
            theme::watch(path, move || { let _ = sender.send(Request::Theme); }).ok()
        });
        let status_paths = [paths::live_status().ok().map(|_| chatmix::dial_status_path()), paths::live_status().ok(), paths::mic_effects().ok()];
        let _status_watches = status_paths.into_iter().flatten().filter_map(|path| {
            let sender = sender.clone();
            use notify::{RecursiveMode, Watcher};
            let dir = path.parent()?.to_owned();
            let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event && (event.kind.is_create() || event.kind.is_modify() || event.kind.is_remove())
                    && event.paths.contains(&path) { let _ = sender.send(Request::Status); }
            }).ok()?;
            watcher.watch(&dir, RecursiveMode::NonRecursive).ok()?;
            Some(watcher)
        }).collect::<Vec<_>>();
        let mut graph = watch::subscribe().ok();
        let mut reconnect = Instant::now() + FALLBACK;
        let now = Instant::now();
        let mut this = Self { update, volume: std::array::from_fn(|_| None), mix: None, audio_due: None,
            effects: VecDeque::new(), save_effects: None, apply: None, mic_service: None,
            palette: Some(now), save_window: None, window, refresh: now, reduced, check_services: now,
            checking_services: false, daemon: None, filter: None, recover_mic: true, sender };
        loop {
            let now = Instant::now();
            if let Some(subscription) = &graph {
                let events = &subscription.events;
                match events.try_recv() {
                    Ok(_) => {
                        while events.try_recv().is_ok() {}
                        this.refresh = this.refresh.min(now + REFRESH_DEBOUNCE);
                    }
                    Err(TryRecvError::Disconnected) => graph = None,
                    Err(TryRecvError::Empty) => {}
                }
            } else if now >= reconnect {
                graph = watch::subscribe().ok();
                reconnect = now + FALLBACK;
            }
            // Consume all queued UI edits before a debounce flush, especially on close.
            let first = match requests.recv_timeout(WRITE) {
                Ok(request) => Some(request),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => Some(Request::Stop),
            };
            for request in first.into_iter().chain(requests.try_iter()) {
                if matches!(request, Request::Stop) {
                    drop(graph);
                    this.flush_audio();
                    this.apply = None;
                    this.finish_mic_service();
                    this.flush_effects();
                    if this.save_window.is_some() { this.persist_window(); }
                    return;
                }
                this.request(request);
            }
            this.tick(Instant::now(), theme_path.as_deref());
        }
    }

    fn send(&self, update: Update) { let _ = self.update.send(update); }

    fn tick(&mut self, now: Instant, theme_path: Option<&std::path::Path>) {
        if self.palette.is_some_and(|due| due <= now) {
            self.palette = None;
            if let Some(path) = theme_path && let Ok(mut tokens) = Tokens::read(path, self.reduced) {
                tokens.read_fonts();
                self.send(Update::Theme(tokens));
            }
        }
        if self.save_window.is_some_and(|due| due <= now) { self.persist_window(); }
        if self.audio_due.is_some_and(|due| due <= now) { self.flush_audio(); }
        // The service pre-start reads mic-effects.json again. Don't let newer
        // edits leak into a restart that was already approved by the quiet gate.
        if self.mic_service.as_ref().is_some_and(|service| service.operation.is_finished()) {
            self.finish_mic_service();
        }
        if self.mic_service.is_none() {
            let save_due = self.save_effects.as_ref().and_then(|(due, _)| *due);
            if save_due.is_some_and(|due| due <= now) { self.flush_effects(); }
            if self.apply.as_ref().is_some_and(|job| job.due <= now) && self.flush_effects() {
                self.apply_mic();
            }
        }
        if !self.checking_services && self.check_services <= now {
            self.checking_services = true;
            let sender = self.sender.clone();
            drop(thread::spawn(move || {
                let daemon = service_active(DAEMON);
                let filter = service_active(service::SERVICE_NAME);
                let _ = sender.send(Request::ServiceStatus { daemon, filter });
            }));
        }
        if self.refresh <= now {
            let snapshot = Snapshot::read(self.daemon, self.filter.unwrap_or(false));
            if self.recover_mic && self.mic_service.is_none() && let Ok(mic) = &snapshot.mic {
                if self.apply.is_some() || self.save_effects.is_some() {
                    self.recover_mic = false;
                } else {
                    match service::applied_or_seed() {
                        Ok(applied) => {
                            self.recover_mic = false;
                            if applied != desired_fingerprint(mic) {
                                self.schedule_apply(Instant::now() + APPLY, false);
                                self.send(Update::RecoveredMic);
                            }
                        }
                        Err(error) => self.send(Update::Error("Couldn't read applied mic settings", format!("{error:#}"))),
                    }
                }
            }
            self.send(Update::Snapshot(Box::new(snapshot)));
            self.refresh = Instant::now() + FALLBACK;
        }
    }

    fn request(&mut self, request: Request) {
        let now = Instant::now();
        match request {
            Request::Refresh => self.refresh = now,
            Request::Theme => self.palette = Some(now + REFRESH_DEBOUNCE),
            Request::Status => self.refresh = self.refresh.min(now + REFRESH_DEBOUNCE),
            request @ Request::Volume { index, .. } => {
                self.audio_due.get_or_insert(now + WRITE);
                self.volume[index] = Some(request);
            }
            request @ Request::Mix { .. } => {
                self.audio_due.get_or_insert(now + WRITE);
                self.mix = Some(request);
            }
            Request::Window(state) => {
                self.window = WindowState { chatmix_position: self.window.chatmix_position, ..state };
                self.save_window = Some(now + EFFECT_SAVE);
            }
            Request::Effect { edit, rev, label, success } => {
                self.effects.push_back(edit);
                let success = success.or_else(|| self.save_effects.as_mut().and_then(|(_, notice)| notice.success.take()));
                self.save_effects = Some((Some(now + EFFECT_SAVE), WorkNotice { key: Key::Mic, rev, label, success }));
                self.schedule_apply(now + APPLY, false);
            }
            Request::Work { notice, work } => {
                if notice.key == Key::Daemon {
                    let sender = self.sender.clone();
                    let update = self.update.clone();
                    drop(thread::spawn(move || {
                        let _ = update.send(notice.done(work(), false));
                        let _ = sender.send(Request::RefreshServices);
                    }));
                } else if matches!(notice.key, Key::MicInput | Key::Filter) {
                    if self.mic_service.is_some() {
                        self.send(notice.done(Err(anyhow::anyhow!("A mic service change is already running")), false));
                    } else if !self.flush_effects() {
                        self.send(notice.done(Err(anyhow::anyhow!("Save mic settings before changing the service")), false));
                    } else {
                        self.apply = None;
                        self.start_mic_service(work, Some(notice));
                    }
                } else {
                    let result = if notice.key == Key::Preset && !self.effects.is_empty()
                        && (self.mic_service.is_some() || !self.flush_effects()) {
                        Err(anyhow::anyhow!("Save pending mic changes first"))
                    } else { work() };
                    self.send(notice.done(result, false));
                    self.refresh = now;
                }
            }
            Request::Apply { force } => {
                self.schedule_apply(now, force);
            }
            Request::RefreshServices => self.check_services = now,
            Request::ServiceStatus { daemon, filter } => {
                self.checking_services = false;
                self.check_services = now + FALLBACK;
                self.daemon = daemon;
                self.filter = filter;
                self.refresh = now;
            }
            Request::ConfigFolder => {
                let update = self.update.clone();
                thread::spawn(move || {
                    let result = (|| -> Result<()> {
                        if !Command::new("xdg-open").arg(paths::config_dir()?).status()?.success() {
                            bail!("The file manager couldn't open the folder");
                        }
                        Ok(())
                    })();
                    if let Err(error) = result {
                        let _ = update.send(Update::Error("Couldn't open config folder", format!("{error:#}")));
                    }
                });
            }
            Request::Stop => unreachable!(),
        }
    }

    fn persist_window(&mut self) {
        self.save_window = None;
        if let Err(error) = self.window.save() {
            self.send(Update::Error("Couldn't save window settings", error.to_string()));
        }
    }

    fn flush_audio(&mut self) {
        self.audio_due = None;
        let mix = match self.mix.take() {
            Some(Request::Mix { ids, base, position, rev, restore }) => {
                let notice = WorkNotice { key: Key::ChatMix, rev, label: "Couldn't set balance",
                    success: restore.then(|| "Mix restored".into()) };
                let allowed = (|| -> Result<()> {
                    if restore && self.daemon != Some(false)
                        && (self.daemon.is_none() || dial_is_connected(chatmix::read_dial_status()?.as_ref(), self.daemon)) {
                        bail!("Hardware dial owns the balance");
                    }
                    Ok(())
                })();
                match allowed {
                    Ok(()) => Some((ids, base, position, notice)),
                    Err(error) => {
                        self.send(notice.done(Err(error), false));
                        None
                    }
                }
            }
            _ => None,
        };
        let pending_mix_rev = mix.as_ref().map(|(_, _, _, notice)| notice.rev);
        let mut later_faders = [false; 2];
        for i in 0..self.volume.len() {
            let Some(Request::Volume { ids, value, base, rev, .. }) = self.volume[i].take() else { continue };
            let write_level = i >= 2 || pending_mix_rev.is_none_or(|mix_rev| rev > mix_rev);
            if i < 2 { later_faders[i] = write_level; }
            let result = (|| {
                if let Some((channel, base)) = base {
                    Base::load_or_bootstrap(&ids)?;
                    chatmix::update_base(channel, base)?;
                }
                if write_level && let Some(id) = node_at(&ids, i) { pw::set_volume(id, value)?; }
                Ok(())
            })();
            self.send(Update::Volume { index: i, value: write_level.then_some(value), rev, result });
        }
        if let Some((mut ids, base, position, notice)) = mix {
            // Newer faders own their sinks, even if a fader write failed.
            for (i, later) in later_faders.into_iter().enumerate() {
                if later { ids.channels[i] = None; }
            }
            let result = chatmix::apply(&ids, dial_pair(position), &base);
            if result.is_ok() {
                self.window.chatmix_position = Some(position);
                self.save_window = Some(Instant::now() + EFFECT_SAVE);
            }
            self.send(notice.done(result, false));
            self.refresh = Instant::now();
        }
    }

    fn flush_effects(&mut self) -> bool {
        let Some((_, notice)) = self.save_effects.take() else { return true };
        match MicConfig::update(|mic| {
            for edit in &self.effects { edit(mic); }
            Ok(())
        }) {
            Ok(()) => {
                self.effects.clear();
                self.send(notice.done(Ok(()), true));
                self.refresh = Instant::now();
                true
            }
            Err(error) => {
                self.apply = None;
                self.send(notice.clone().done(Err(error), true));
                // No automatic retries after failure; retain the edits for Retry or close.
                self.save_effects = Some((None, notice));
                false
            }
        }
    }

    fn schedule_apply(&mut self, due: Instant, force: bool) {
        self.apply = Some(ApplyJob { due, force, vad: None });
    }

    fn apply_mic(&mut self) {
        let Some(job) = self.apply.as_mut() else { return };
        if !job.force {
            if let Some(vad) = &mut job.vad {
                let Some(thread) = &vad.thread else { return };
                if !thread.is_finished() { return; }
                let result = vad.thread.take().unwrap().join().unwrap_or_else(|_| Err(anyhow::anyhow!("Mic activity capture stopped")));
                let state = match result {
                    Ok(QuietOutcome::Quiet) => None,
                    Ok(QuietOutcome::TimedOut) => Some(ApplyState::SpeechDetected),
                    Err(error) => Some(ApplyState::Failed(format!("{error:#}"))),
                };
                if let Some(state) = state {
                    self.apply = None;
                    self.send(Update::Apply(state));
                    return;
                }
            } else {
                let target = match input::active_key() {
                    Ok(key) => input::target_for_key(key).unwrap_or(input::HYPERX_MONO_TARGET),
                    Err(error) => {
                        self.apply = None;
                        self.send(Update::Apply(ApplyState::Failed(format!("{error:#}"))));
                        return;
                    }
                };
                let cancel = Arc::new(AtomicBool::new(false));
                let stop = cancel.clone();
                let deadline = Instant::now() + SPEECH_TIMEOUT;
                job.vad = Some(Vad { cancel, thread: Some(thread::spawn(move || wait_for_quiet(target, deadline, &stop))) });
                return;
            }
        }
        self.apply = None;
        self.send(Update::Apply(ApplyState::Applying(Instant::now())));
        self.start_mic_service(|| service::write_conf().and_then(|()| service::silent_restart()), None);
    }

    fn start_mic_service(&mut self, work: impl FnOnce() -> Result<()> + Send + 'static, notice: Option<WorkNotice>) {
        let operation = thread::spawn(work);
        self.mic_service = Some(MicService { operation, notice });
    }

    fn finish_mic_service(&mut self) {
        let Some(MicService { operation, notice }) = self.mic_service.take() else { return };
        let result = operation.join().unwrap_or_else(|_| Err(anyhow::anyhow!("Mic service worker stopped")));
        if result.is_ok() { self.recover_mic = false; }
        if self.apply.is_none() && self.effects.is_empty() {
            self.send(Update::Apply(match &result {
                Ok(_) => ApplyState::Applied(Some(Instant::now())),
                Err(error) => ApplyState::Failed(format!("{error:#}")),
            }));
        }
        if let Some(notice) = notice { self.send(notice.done(result, false)); }
        self.refresh = Instant::now();
        self.check_services = self.refresh;
    }
}

#[cfg(test)]
mod tests {
    use super::{ACTIVITY_WINDOW, QuietGate, QuietOutcome, SPEECH_TIMEOUT};

    #[test]
    fn steady_loud_audio_and_short_gaps_never_open_the_quiet_gate() {
        let mut gate = QuietGate::new();
        let mut remaining = SPEECH_TIMEOUT;
        while remaining >= ACTIVITY_WINDOW {
            gate.observe(600_f64.powi(2)); // About -34.7 dBFS.
            remaining -= ACTIVITY_WINDOW;
            if !remaining.is_zero() { assert_eq!(gate.outcome(remaining), None); }
        }
        assert_eq!(gate.outcome(remaining), Some(QuietOutcome::TimedOut));

        for _ in 0..4 {
            gate.observe(0.);
            assert_eq!(gate.outcome(ACTIVITY_WINDOW), None);
        }
        gate.observe(600_f64.powi(2));
        for _ in 0..4 {
            gate.observe(570_f64.powi(2)); // About -35.2 dBFS.
            assert_eq!(gate.outcome(ACTIVITY_WINDOW), None);
        }
        gate.observe(570_f64.powi(2));
        assert_eq!(gate.outcome(ACTIVITY_WINDOW), Some(QuietOutcome::Quiet));
    }
}
