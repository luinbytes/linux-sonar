use std::{
    collections::{BTreeMap, VecDeque}, fs,
    path::PathBuf, process::Command,
    sync::{Arc, mpsc::{self, Sender, TryRecvError}},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, bail};
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use sonar_core::{Channel, chatmix::{self, Base}, mic::{self, Effects, MicConfig, autotune::{self, LiveStatus}, input, presets, service},
    paths, pw::{self, NodeIds, Stream}, routing::{self, RoutingPrefs}, watch};

use super::{components::toast::{Toast, ToastKind, ToastStack}, theme::{self, Tokens}};

const FALLBACK: Duration = Duration::from_secs(2);
const WRITE: Duration = Duration::from_millis(30);
const EFFECT_SAVE: Duration = Duration::from_millis(300);
const APPLY: Duration = Duration::from_millis(600);
const SILENCE: Duration = Duration::from_millis(1500);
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
        Self { page: Page::Mixer, routing: true, width: 960., height: 700., chatmix_position: None, restore_on_start: true }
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
enum Key { Volume(usize), Mute(usize), ChatMix, Route(String), Mic, Default, Live, Daemon, Filter }

type EffectEdit = Arc<dyn Fn(&mut Effects) + Send + Sync>;
type Work = Box<dyn FnOnce() -> Result<()> + Send>;

enum Request {
    Refresh,
    Theme,
    Status,
    Volume { index: usize, id: Option<u32>, value: f32, base: Option<(Channel, f32)>, rev: u64 },
    Mix { ids: NodeIds, base: Base, position: f32, rev: u64 },
    Work { key: Key, rev: u64, label: &'static str, success: Option<String>, work: Work, apply: bool },
    Effect { edit: EffectEdit, rev: u64 },
    Apply { force: bool },
    SilenceSample { generation: u64, measured: Result<bool> },
    Window(WindowState),
    ConfigFolder,
    Stop,
}

enum Update {
    Snapshot(Box<Snapshot>), Theme(Tokens),
    Volume { index: usize, value: f32, rev: u64, result: Result<()> },
    Done { key: Key, rev: u64, label: &'static str, success: Option<String>, apply: bool, result: Result<()> },
    Apply(ApplyState), Error(&'static str, String),
}

struct Snapshot {
    graph: Result<(NodeIds, Vec<Stream>)>,
    volumes: [Option<(f32, bool)>; 6],
    prefs: Result<RoutingPrefs>,
    base: Result<Base>,
    dial: Result<Option<chatmix::DialStatus>>,
    mic: Result<MicConfig>,
    live: Result<Option<LiveStatus>>,
    daemon: bool,
    filter: bool,
    default_source: Result<String>,
}

impl Snapshot {
    fn read() -> Self {
        let graph = pw::node_ids().and_then(|ids| Ok((ids, pw::active_streams(&ids)?)));
        let volumes = std::array::from_fn(|i| graph.as_ref().ok()
            .and_then(|(ids, _)| node_at(ids, i)).and_then(|id| pw::volume(id).ok()));
        Self { graph, volumes, prefs: RoutingPrefs::load(), base: Base::load(),
            dial: chatmix::read_dial_status(), mic: MicConfig::load(), live: autotune::read_status(),
            daemon: active(DAEMON), filter: active(service::SERVICE_NAME), default_source: pw::default_source() }
    }
}

fn active(unit: &str) -> bool {
    Command::new("systemctl").args(["--user", "is-active", "--quiet", unit])
        .status().is_ok_and(|status| status.success())
}

fn start(unit: &str) -> Result<()> {
    let output = Command::new("systemctl").args(["--user", "start", unit]).output()?;
    if !output.status.success() { bail!("{}", String::from_utf8_lossy(&output.stderr).trim()); }
    Ok(())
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
    _worker: Task<()>,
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
    fn drop(&mut self) { let _ = self.sender.send(Request::Stop); }
}

impl AppState {
    pub fn new(window: WindowState, cx: &mut Context<Self>) -> Self {
        let (sender, requests) = mpsc::channel();
        let (updates, receiver) = mpsc::channel();
        let executor = cx.background_executor().clone();
        let reduced = Tokens::get(cx).reduced_motion;
        let worker = executor.spawn({
            let sender = sender.clone();
            let executor = executor.clone();
            async move { Worker::run(sender, requests, updates, reduced, executor); }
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
            _worker: worker, _bridge: bridge, pending: BTreeMap::new(), confirmed: [ChannelState::default(); 6],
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
        let Some(id) = self.node(channel) else { return };
        if !value.is_finite() || channel.is_none() && self.mic_applying() { return; }
        let value = value.clamp(0., 1.5);
        if let Some(channel @ (Channel::Game | Channel::Chat)) = channel {
            let factor = self.mix_multiplier(channel);
            if factor > 0. { self.set_chatmix_base(channel, value / factor, cx); }
        } else {
            self.queue_volume(index(channel), Some(id), value, None, cx);
        }
    }

    fn queue_volume(&mut self, index: usize, id: Option<u32>, value: f32,
        base: Option<(Channel, f32)>, cx: &mut Context<Self>) {
        self.channels[index].volume = value;
        self.channels[index].write_failed = false;
        let rev = self.begin(Key::Volume(index));
        let _ = self.sender.send(Request::Volume { index, id, value, base, rev });
        cx.notify();
    }

    pub fn set_mute(&mut self, channel: Option<Channel>, muted: bool, cx: &mut Context<Self>) {
        let index = index(channel);
        let Some(id) = node_at(&self.ids, index) else { return };
        if channel.is_none() && self.mic_applying() { return; }
        self.channels[index].muted = muted;
        self.work(Key::Mute(index), "Couldn't change mute", None, false, move || pw::set_mute(id, muted), cx);
    }

    pub fn route_app(&mut self, app: &str, channel: Channel, cx: &mut Context<Self>) {
        let ids = self.streams.iter().filter(|stream| stream.app_name == app)
            .map(|stream| stream.node_id).collect::<Vec<_>>();
        if ids.is_empty() { return; }
        let app = app.to_owned();
        self.route_states.insert(app.clone(), RouteState::Moving(Instant::now()));
        self.routing_prefs.0.insert(app.clone(), channel);
        self.work(Key::Route(app.clone()), "Couldn't route app", None, false, move || {
            for id in ids { pw::move_stream(id, channel).with_context(|| format!("Couldn't move {app}"))?; }
            routing::save_pref(&app, channel)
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
        self.queue_volume(channel.index(), self.ids.get(channel), effective, Some((channel, base)), cx);
    }

    pub fn set_chatmix(&mut self, position: f32, cx: &mut Context<Self>) {
        if !position.is_finite() { return; }
        let position = if position.abs() <= 0.03 { 0. } else { position.clamp(-1., 1.) };
        if position == self.chatmix_position && position != 0. { return; }
        self.chatmix_position = position;
        self.channels[0].volume = self.chatmix_base.game * self.mix_multiplier(Channel::Game);
        self.channels[1].volume = self.chatmix_base.chat * self.mix_multiplier(Channel::Chat);
        let rev = self.begin(Key::ChatMix);
        let _ = self.sender.send(Request::Mix { ids: self.ids, base: self.chatmix_base, position, rev });
        cx.notify();
    }

    pub fn update_effects(&mut self, edit: impl Fn(&mut Effects) + Send + Sync + 'static, cx: &mut Context<Self>) {
        let before = self.mic.effects.clone();
        edit(&mut self.mic.effects);
        if before == self.mic.effects { return; }
        self.sync_presets();
        let changes = match self.apply { ApplyState::Pending { changes } => changes + 1, _ => 1 };
        self.apply = ApplyState::Pending { changes };
        let rev = self.begin(Key::Mic);
        let _ = self.sender.send(Request::Effect { edit: Arc::new(edit), rev });
        cx.notify();
    }

    pub fn apply_preset(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(effects) = preset_effects(&self.mic, name) else { return };
        let name = name.to_owned();
        self.previous_preset = Some((self.active_preset.clone(), self.mic.effects.clone()));
        self.replace_effects(name, effects, None, cx);
    }

    pub fn revert_preset(&mut self, cx: &mut Context<Self>) {
        let name = self.active_preset.clone();
        let Some(effects) = preset_effects(&self.mic, &name) else { return };
        self.previous_preset = Some((name.clone(), self.mic.effects.clone()));
        self.replace_effects(name.clone(), effects, Some(format!("Reverted to {}", preset_label(&name))), cx);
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
        self.sync_presets();
        self.apply = ApplyState::Pending { changes: 1 };
        self.work(Key::Mic, "Couldn't apply preset", success, true, move || MicConfig::update(|mic| {
            mic.effects = effects;
            mic.state.active_preset = name;
            Ok(())
        }), cx);
    }

    pub fn save_preset(&mut self, name: &str, replace: bool, cx: &mut Context<Self>) -> Result<()> {
        let name = name.trim();
        if name.is_empty() { bail!("Enter a name"); }
        if name.chars().count() > 24 { bail!("Use 24 characters or fewer"); }
        if presets::BUILTIN_NAMES.iter().any(|builtin| builtin.eq_ignore_ascii_case(name)) { bail!("Built-in names are reserved"); }
        if !replace && self.mic.custom_presets.contains_key(name) { bail!("“{name}” exists. Replace it?"); }
        let name = name.to_owned();
        let active = format!("{}{name}", presets::CUSTOM_PREFIX);
        self.mic.custom_presets.insert(name.clone(), self.mic.effects.clone());
        self.mic.state.active_preset = active.clone();
        self.sync_presets();
        self.work(Key::Mic, "Couldn't save preset", Some(format!("Saved “{name}”")), false, move || MicConfig::update(|mic| {
            if !replace && mic.custom_presets.contains_key(&name) { bail!("That name is already in use"); }
            mic.custom_presets.insert(name, mic.effects.clone());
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
        self.work(Key::Mic, "Couldn't delete preset", Some(format!("Deleted “{name}”")), false, move || MicConfig::update(|mic| {
            mic.custom_presets.remove(&name);
            if mic.state.active_preset == active { mic.state.active_preset = "Default".into(); }
            Ok(())
        }), cx);
    }

    pub fn set_mic_input(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.mic.state.mic_input == key || input::target_for_key(key).is_none() { return; }
        self.mic.state.mic_input = key.to_owned();
        self.apply = ApplyState::Applying(Instant::now());
        self.toast(Toast::info("Switching input. Mic is back in about 1 s."), cx);
        let key = key.to_owned();
        self.work(Key::Mic, "Couldn't switch mic input", None, false, move || {
            input::set_mic_input(&key)?;
            input::play_switch_cue(&key);
            Ok(())
        }, cx);
    }

    pub fn set_default_mic(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.pending.contains_key(&Key::Default) { return; }
        self.work(Key::Default, "Couldn't change system input", None, false, move || {
            let source = if enabled { mic::SONAR_MIC } else { input::active_target()? };
            pw::set_default_source(source)
        }, cx);
    }

    pub fn set_live(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.pending.contains_key(&Key::Live) { return; }
        self.work(Key::Live, "Couldn't change live auto-tune", None, false, move || MicConfig::update(|mic| {
            mic.state.live_enabled = enabled;
            Ok(())
        }), cx);
    }

    pub fn apply_now(&mut self, cx: &mut Context<Self>) { self.request_apply(true, cx); }
    pub fn keep_waiting(&mut self, cx: &mut Context<Self>) { self.request_apply(false, cx); }
    pub fn start_daemon(&mut self, cx: &mut Context<Self>) {
        self.work(Key::Daemon, "Couldn't start daemon", None, false, || start(DAEMON), cx);
    }
    pub fn start_filter(&mut self, cx: &mut Context<Self>) {
        self.work(Key::Filter, "Couldn't start filter chain", None, false, || start(service::SERVICE_NAME), cx);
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

    fn work(&mut self, key: Key, label: &'static str, success: Option<String>, apply: bool,
        work: impl FnOnce() -> Result<()> + Send + 'static, cx: &mut Context<Self>) {
        let rev = self.begin(key.clone());
        let _ = self.sender.send(Request::Work { key, rev, label, success, work: Box::new(work), apply });
        cx.notify();
    }

    fn sync_presets(&mut self) {
        self.preset_names = presets::BUILTIN_NAMES.into_iter().map(str::to_owned)
            .chain(self.mic.custom_presets.keys().map(|name| format!("{}{name}", presets::CUSTOM_PREFIX))).collect();
        self.active_preset = if self.preset_names.contains(&self.mic.state.active_preset) {
            self.mic.state.active_preset.clone()
        } else { "Default".into() };
        self.preset_modified = preset_effects(&self.mic, &self.active_preset).is_some_and(|effects| effects != self.mic.effects);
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
            Update::Apply(state) => {
                if let ApplyState::Failed(error) = &state { self.toast(Toast::error(format!("Couldn't apply mic changes: {error}")), cx); }
                self.apply = state;
            }
            Update::Volume { index, value, rev, result } => {
                if result.is_ok() { self.confirmed[index].volume = value; }
                if self.done(&Key::Volume(index), rev) {
                    if let Err(error) = result {
                        self.channels[index].volume = self.confirmed[index].volume;
                        self.channels[index].write_failed = true;
                        self.toast(Toast::error(format!("Couldn't set volume: {error}")), cx);
                    }
                }
            }
            Update::Done { key, rev, label, success, apply, result } => {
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
                            let _ = self.sender.send(Request::Window(self.window));
                        } else {
                            self.chatmix_position = self.last_mix;
                            self.refresh();
                        }
                    }
                    if key == Key::Mic && self.mic_applying() {
                        self.apply = error.as_ref().map_or_else(|| ApplyState::Applied(Some(Instant::now())), |e| ApplyState::Failed(e.clone()));
                    }
                    if apply && let Some(error) = &error { self.apply = ApplyState::Failed(error.clone()); }
                    if let Some(error) = error {
                        self.toast(Toast::error(format!("{label}: {error}")), cx);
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
        match snapshot.base {
            Ok(base) => {
                if !self.pending.contains_key(&Key::Volume(0)) { self.chatmix_base.game = base.game; }
                if !self.pending.contains_key(&Key::Volume(1)) { self.chatmix_base.chat = base.chat; }
                self.error("Couldn't read ChatMix", None, cx);
            }
            Err(error) => self.error("Couldn't read ChatMix", Some(format!("{error:#}")), cx),
        }
        if let Ok(dial) = snapshot.dial {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            self.dial_connected = dial.as_ref().is_some_and(|dial| dial.connected && now.saturating_sub(dial.updated_at) <= 10);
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
        if !self.mix_initialized && matches!(self.load, LoadState::Ready) && self.ids.channels[..2].iter().any(Option::is_some) {
            self.mix_initialized = true;
            if !self.dial_connected && self.window.restore_on_start
                && let Some(position) = self.window.chatmix_position.filter(|position| position.abs() > 0.03) {
                self.set_chatmix(position, cx);
                let state = cx.weak_entity();
                self.toast(Toast::info("Mix restored").action("Reset to base", move |_, cx| {
                    let _ = state.update(cx, |this, cx| this.set_chatmix(0., cx));
                }), cx);
            }
        }
        match snapshot.mic {
            Ok(mic) if !self.pending.contains_key(&Key::Mic) && !self.pending.contains_key(&Key::Live) => {
                if self.mic != mic { self.mic = mic; self.sync_presets(); }
                self.error("Couldn't read mic settings", None, cx);
            }
            Err(error) => self.error("Couldn't read mic settings", Some(format!("{error:#}")), cx),
            _ => {}
        }
        self.daemon_running = snapshot.daemon;
        self.filter_running = snapshot.filter;
        if let Ok(source) = snapshot.default_source && !self.pending.contains_key(&Key::Default) { self.default_source = Some(source); }
        match snapshot.live {
            Ok(live) => { self.live_status = live; self.error("Couldn't read live status", None, cx); }
            Err(error) => self.error("Couldn't read live status", Some(format!("{error:#}")), cx),
        }
    }
}

pub fn preset_label(name: &str) -> &str { name.strip_prefix(presets::CUSTOM_PREFIX).unwrap_or(name) }
fn preset_effects(mic: &MicConfig, name: &str) -> Option<Effects> {
    name.strip_prefix(presets::CUSTOM_PREFIX).and_then(|name| mic.custom_presets.get(name).cloned())
        .or_else(|| presets::builtin(name))
}

struct ApplyJob {
    due: Instant, first: Instant, silent_samples: u8, force: bool, generation: u64, sampling: bool,
}

struct Worker {
    update: Sender<Update>,
    volume: [Option<(Instant, Request)>; 6],
    mix: Option<(Instant, Request)>,
    effects: VecDeque<EffectEdit>,
    save_effects: Option<(Instant, u64)>,
    apply: Option<ApplyJob>,
    palette: Option<Instant>,
    save_window: Option<(Instant, WindowState)>,
    refresh: Instant,
    reduced: bool,
    generation: u64,
    executor: BackgroundExecutor,
    sender: Sender<Request>,
}

impl Worker {
    fn run(sender: Sender<Request>, requests: mpsc::Receiver<Request>, update: Sender<Update>, reduced: bool,
        executor: BackgroundExecutor) {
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
        let mut this = Self { update, volume: std::array::from_fn(|_| None), mix: None, effects: VecDeque::new(),
            save_effects: None, apply: None, palette: Some(now), save_window: None, refresh: now, reduced,
            generation: 0, executor, sender };
        loop {
            let now = Instant::now();
            if let Some(events) = &graph {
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
            this.tick(now, theme_path.as_deref());
            match requests.recv_timeout(WRITE) {
                Ok(Request::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    this.flush_effects();
                    if let Some((_, state)) = this.save_window.take() { let _ = state.save(); }
                    break;
                }
                Ok(request) => this.request(request),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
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
        if self.save_window.is_some_and(|(due, _)| due <= now)
            && let Some((_, window)) = self.save_window.take() && let Err(error) = window.save() {
            self.send(Update::Error("Couldn't save window settings", error.to_string()));
        }
        for i in 0..6 {
            if self.volume[i].as_ref().is_some_and(|(due, _)| *due <= now)
                && let Some((_, Request::Volume { id, value, base, rev, .. })) = self.volume[i].take() {
                let result = (|| {
                    if let Some(id) = id { pw::set_volume(id, value)?; }
                    if let Some((ch, base)) = base { chatmix::update_base(ch, base)?; }
                    Ok(())
                })();
                self.send(Update::Volume { index: i, value, rev, result });
            }
        }
        if self.mix.as_ref().is_some_and(|(due, _)| *due <= now)
            && let Some((_, Request::Mix { ids, base, position, rev })) = self.mix.take() {
            let result = chatmix::apply(&ids, dial_pair(position), &base);
            self.send(Update::Done { key: Key::ChatMix, rev, label: "Couldn't set balance", success: None, apply: false, result });
        }
        if self.save_effects.is_some_and(|(due, _)| due <= now) { self.flush_effects(); }
        if self.apply.as_ref().is_some_and(|job| !job.sampling && job.due <= now) {
            self.apply_mic();
        }
        if self.refresh <= now {
            self.send(Update::Snapshot(Box::new(Snapshot::read())));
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
                let due = self.volume[index].as_ref().map_or(now + WRITE, |(due, _)| *due);
                self.volume[index] = Some((due, request));
            }
            request @ Request::Mix { .. } => {
                let due = self.mix.as_ref().map_or(now + WRITE, |(due, _)| *due);
                self.mix = Some((due, request));
            }
            Request::Window(state) => self.save_window = Some((now + EFFECT_SAVE, state)),
            Request::Effect { edit, rev } => {
                self.effects.push_back(edit);
                self.save_effects = Some((now + EFFECT_SAVE, rev));
                self.schedule_apply(now + APPLY, false);
            }
            Request::Work { key, rev, label, success, work, apply } => {
                if matches!(key, Key::Mic | Key::Live) { self.flush_effects(); }
                let result = work();
                if result.is_ok() && apply { self.schedule_apply(Instant::now() + APPLY, false); }
                self.send(Update::Done { key, rev, label, success, apply, result });
                self.refresh = Instant::now();
            }
            Request::Apply { force } => {
                if self.flush_effects() { self.schedule_apply(now, force); }
            }
            Request::SilenceSample { generation, measured } => {
                let Some(job) = self.apply.as_mut().filter(|job| job.generation == generation) else { return };
                job.sampling = false;
                match measured {
                    Ok(silent) => {
                        job.silent_samples = if silent { job.silent_samples + 1 } else { 0 };
                        if autotune::SILENCE_SAMPLE * u32::from(job.silent_samples) >= SILENCE {
                            job.force = true;
                        } else if now.saturating_duration_since(job.first) >= SPEECH_TIMEOUT {
                            self.apply = None;
                            self.send(Update::Apply(ApplyState::SpeechDetected));
                        }
                    }
                    Err(error) => {
                        self.apply = None;
                        self.send(Update::Apply(ApplyState::Failed(format!("{error:#}"))));
                    }
                }
            }
            Request::ConfigFolder => {
                let result = paths::config_dir().map_err(Into::into).and_then(|dir| -> Result<()> {
                    if !Command::new("xdg-open").arg(dir).status()?.success() { bail!("The file manager couldn't open the folder"); }
                    Ok(())
                });
                if let Err(error) = result { self.send(Update::Error("Couldn't open config folder", format!("{error:#}"))); }
            }
            Request::Stop => unreachable!(),
        }
    }

    fn flush_effects(&mut self) -> bool {
        if let Some((_, rev)) = self.save_effects.take() {
            let result = mic::effects::update_effects(|effects| {
                for edit in self.effects.drain(..) { edit(effects); }
                Ok(())
            });
            let success = result.is_ok();
            if !success {
                self.apply = None;
                self.effects.clear();
            }
            self.send(Update::Done { key: Key::Mic, rev, label: "Couldn't save mic settings",
                success: None, apply: true, result });
            self.refresh = Instant::now();
            success
        } else { true }
    }

    fn schedule_apply(&mut self, due: Instant, force: bool) {
        self.generation += 1;
        self.apply = Some(ApplyJob { due, first: due, silent_samples: 0, force,
            generation: self.generation, sampling: false });
    }

    fn apply_mic(&mut self) {
        let Some(job) = self.apply.as_mut() else { return };
        if !job.force {
            job.sampling = true;
            let generation = job.generation;
            let sender = self.sender.clone();
            self.executor.spawn(async move {
                let measured = autotune::sample(autotune::SILENCE_SAMPLE)
                    .map(|sample| sample.is_some_and(|sample| !sample.has_voice));
                let _ = sender.send(Request::SilenceSample { generation, measured });
            }).detach();
            return;
        }
        self.apply = None;
        self.send(Update::Apply(ApplyState::Applying(Instant::now())));
        let result = service::write_conf().and_then(|()| service::silent_restart());
        self.send(Update::Apply(result.map_or_else(|error| ApplyState::Failed(format!("{error:#}")),
            |()| ApplyState::Applied(Some(Instant::now())))));
        self.refresh = Instant::now();
    }
}
