use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{Channel, paths, pw::{self, NodeIds}, routing::lock_config};

/// Arctis Nova 7 interface and report constants (backend spec §3).
pub const VENDOR_ID: u16 = 0x1038;
pub const PRODUCT_ID: u16 = 0x22a1;
pub const TARGET_INTERFACE: i32 = 5;
pub const REPORT_ID: u8 = 0x45;
pub const REPORT_LEN: usize = 64;
pub const CENTER: (u8, u8) = (100, 100);
pub const NO_DEVICE_RETRY: Duration = Duration::from_secs(5);
pub const HID_ERROR_RETRY: Duration = Duration::from_secs(3);
const STATUS_INTERVAL: Duration = Duration::from_secs(2);
const SINK_RETRY_SECS: [u64; 3] = [1, 2, 5];
const MIX_CHANNELS: [Channel; 2] = [Channel::Game, Channel::Chat];

/// Last headset dial report published by the daemon for the mixer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialStatus {
    pub connected: bool,
    pub game: Option<u8>,
    pub chat: Option<u8>,
    pub error: Option<String>,
    pub updated_at: u64,
}

fn resolve_status_path() -> std::io::Result<PathBuf> {
    Ok(paths::live_status()?.with_file_name("dial-status.json"))
}

pub fn dial_status_path() -> PathBuf {
    resolve_status_path().expect("could not resolve ChatMix status path")
}

pub fn write_dial_status(status: &DialStatus) -> Result<()> {
    let path = resolve_status_path()?;
    paths::atomic_write(&path, &serde_json::to_vec(status)?)
        .with_context(|| format!("writing {}", path.display()))
}

pub fn read_dial_status() -> Result<Option<DialStatus>> {
    let path = resolve_status_path()?;
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some)
            .with_context(|| format!("parsing {}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

fn publish_dial(connected: bool, dial: Option<(u8, u8)>, error: Option<String>) -> bool {
    let status = DialStatus {
        connected,
        game: dial.map(|(game, _)| game),
        chat: dial.map(|(_, chat)| chat),
        error,
        updated_at: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
    };
    if let Err(error) = write_dial_status(&status) {
        eprintln!("[sonar-daemon] ChatMix status: {error:#}");
        return false;
    }
    true
}

/// Unattenuated levels; `game` and `chat` are the exact file keys (backend spec §3).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Base {
    pub game: f32,
    pub chat: f32,
}

impl Default for Base {
    fn default() -> Self {
        Self { game: 1.0, chat: 1.0 }
    }
}

impl Base {
    /// Read the stored base or return unity without inspecting or changing the live sinks.
    pub fn load() -> Result<Self> {
        Ok(SavedBase::load(&paths::chatmix_base()?)?.levels())
    }

    /// Capture missing bases from the available sinks without persisting a guess for an absent one.
    pub fn load_or_bootstrap(ids: &NodeIds) -> Result<Self> {
        let path = paths::chatmix_base()?;
        let mut base = SavedBase::load(&path)?;
        for channel in MIX_CHANNELS {
            let slot = base.slot(channel);
            if slot.is_none() && let Some(id) = ids.get(channel) {
                *slot = Some(SavedBase::capture(&path, channel, id, false)?);
            }
        }
        Ok(base.levels())
    }

    /// Write the unattenuated levels atomically (backend spec §§3, 11).
    pub fn save(&self) -> Result<()> {
        let path = paths::chatmix_base()?;
        let _lock = lock_config(&path)?;
        SavedBase { game: Some(self.game), chat: Some(self.chat) }.save(&path)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct SavedBase {
    #[serde(skip_serializing_if = "Option::is_none")]
    game: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat: Option<f32>,
}

impl SavedBase {
    fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn levels(self) -> Base {
        Base { game: self.game.unwrap_or(1.0), chat: self.chat.unwrap_or(1.0) }
    }

    fn slot(&mut self, channel: Channel) -> &mut Option<f32> {
        match channel {
            Channel::Game => &mut self.game,
            Channel::Chat => &mut self.chat,
            _ => unreachable!(),
        }
    }

    fn capture(path: &Path, channel: Channel, id: u32, refresh: bool) -> Result<f32> {
        let _lock = lock_config(path)?;
        let mut base = Self::load(path)?;
        let slot = base.slot(channel);
        if !refresh && let Some(volume) = *slot {
            return Ok(volume);
        }
        let (volume, _) = pw::volume(id)?;
        *slot = Some(volume);
        base.save(path)?;
        Ok(volume)
    }

    fn save(&self, path: &Path) -> Result<()> {
        ensure!(self.game.into_iter().chain(self.chat).all(f32::is_finite), "ChatMix levels must be finite");
        paths::atomic_write(path, &serde_json::to_vec(self)?)
            .with_context(|| format!("writing {}", path.display()))
    }
}

/// Update a single persisted Game or Chat base, leaving other channels alone (backend spec §3).
pub fn update_base(channel: Channel, value: f32) -> Result<()> {
    if !matches!(channel, Channel::Game | Channel::Chat) {
        return Ok(());
    }
    let path = paths::chatmix_base()?;
    let _lock = lock_config(&path)?;
    let mut base = SavedBase::load(&path)?;
    *base.slot(channel) = Some(value);
    base.save(&path)
}

/// Apply base × dial / 100 to the available Game and Chat sinks, preserving exact
/// base values at center, and leaving mute unchanged (backend spec §3).
pub fn apply(ids: &NodeIds, dial: (u8, u8), base: &Base) -> Result<()> {
    let game = ids.get(Channel::Game)
        .map_or(Ok(()), |id| pw::set_volume(id, level(base.game, dial.0)));
    let chat = ids.get(Channel::Chat)
        .map_or(Ok(()), |id| pw::set_volume(id, level(base.chat, dial.1)));
    game.and(chat)
}

fn level(base: f32, raw: u8) -> f32 {
    if raw == 100 { base } else { base * f32::from(raw) / 100.0 }
}

/// The independently opened headset ChatMix interface (backend spec §3).
pub struct HidChatMix {
    device: hidapi::HidDevice,
}

impl HidChatMix {
    /// Open the first matching Arctis interface, returning `None` when absent (backend spec §3).
    pub fn open(api: &hidapi::HidApi) -> Result<Option<Self>> {
        let Some(info) = api.device_list().find(|device| {
            device.vendor_id() == VENDOR_ID
                && device.product_id() == PRODUCT_ID
                && device.interface_number() == TARGET_INTERFACE
        }) else {
            return Ok(None);
        };
        Ok(Some(Self { device: info.open_device(api)? }))
    }

    /// Read the current dial from feature report `0x45` (backend spec §3).
    pub fn initial_dial(&self) -> Result<Option<(u8, u8)>> {
        let mut report = [0; REPORT_LEN];
        report[0] = REPORT_ID;
        let len = self.device.get_feature_report(&mut report)?;
        Ok(decode_dial(&report[..len]))
    }

    /// Read a dial report with a bounded wait rather than an idle busy loop (backend spec §11).
    pub fn read_dial(&self, timeout: Duration) -> Result<Option<(u8, u8)>> {
        let mut report = [0; REPORT_LEN];
        let len = self.device.read_timeout(&mut report, timeout.as_millis().min(i32::MAX as u128) as i32)?;
        Ok(decode_dial(&report[..len]))
    }
}

fn decode_dial(report: &[u8]) -> Option<(u8, u8)> {
    match report {
        [REPORT_ID, game, chat, ..] => Some((*game, *chat)),
        _ => None,
    }
}

#[derive(Default)]
struct Sink {
    id: Option<u32>,
    last: Option<(u8, u8)>,
    failures: usize,
    retry_at: Option<Instant>,
    error: Option<String>,
}

impl Sink {
    fn reset_retry(&mut self) {
        self.failures = 0;
        self.retry_at = None;
        self.error = None;
    }

    fn reconcile(&mut self, channel: Channel, id: Option<u32>, position: (u8, u8), raw: u8) -> bool {
        let replaced = id != self.id;
        if replaced {
            *self = Self { id, ..Self::default() };
        }
        let Some(id) = id else { return replaced };
        if self.last == Some(position) || self.retry_at.is_some_and(|at| Instant::now() < at) {
            return false;
        }

        let result = (|| {
            let path = paths::chatmix_base()?;
            let base = if self.last == Some(CENTER) && position != CENTER {
                // Only a known center-to-off-center transition makes live levels authoritative.
                SavedBase::capture(&path, channel, id, true)?
            } else if let Some(base) = *SavedBase::load(&path)?.slot(channel) {
                base
            } else {
                SavedBase::capture(&path, channel, id, false)?
            };
            // A failed write can have reached the sink. Retry from the persisted base,
            // never from its potentially attenuated live level.
            self.last = None;
            pw::set_volume(id, level(base, raw))
        })();
        match result {
            Ok(()) => {
                self.last = Some(position);
                self.reset_retry();
            }
            Err(error) => {
                eprintln!("[sonar-daemon] ChatMix {channel:?} level: {error:#}");
                self.error = Some(format!("{error:#}"));
                self.retry_at = Some(Instant::now() + Duration::from_secs(SINK_RETRY_SECS[self.failures]));
                self.failures = (self.failures + 1).min(SINK_RETRY_SECS.len() - 1);
            }
        }
        true
    }
}

/// Reconnect to the headset until stopped; reset transition tracking on reconnect, snapshot
/// live base levels on leaving center, reload base on dial changes, and report dial movement
/// to the caller (backend spec §§3, 11; UI spec §5).
pub fn run_hid_loop(
    ids: Arc<Mutex<NodeIds>>,
    stop: Arc<AtomicBool>,
    on_dial: impl Fn(u8, u8),
) {
    let mut absent = false;
    while !stop.load(Ordering::Relaxed) {
        let result = (|| -> Result<()> {
            let api = hidapi::HidApi::new()?;
            let Some(device) = HidChatMix::open(&api)? else {
                if !absent {
                    absent = publish_dial(false, None, None);
                }
                thread::park_timeout(NO_DEVICE_RETRY);
                return Ok(());
            };
            absent = false;
            let (mut dial, mut error) = match device.initial_dial() {
                Ok(dial) => (dial, None),
                Err(error) => (None, Some(format!("{error:#}"))),
            };
            let mut sinks = [Sink::default(), Sink::default()];
            let mut reported = None;
            let mut published = Instant::now();
            let mut changed = false;
            publish_dial(true, dial, error.clone());
            println!("[sonar-daemon] ChatMix HID connected");
            while !stop.load(Ordering::Relaxed) {
                if let Some(position) = dial {
                    let ids = *ids.lock().unwrap_or_else(|poison| poison.into_inner());
                    for ((sink, channel), raw) in
                        sinks.iter_mut().zip(MIX_CHANNELS).zip([position.0, position.1])
                    {
                        changed |= sink.reconcile(channel, ids.get(channel), position, raw);
                    }
                    let available = sinks.iter().filter(|sink| sink.id.is_some());
                    if reported != Some(position)
                        && available.clone().next().is_some()
                        && available.into_iter().all(|sink| sink.last == Some(position))
                    {
                        reported = Some(position);
                        on_dial(position.0, position.1);
                    }
                }
                if changed || published.elapsed() >= STATUS_INTERVAL {
                    let sink_error = sinks.iter().find_map(|sink| sink.error.as_ref());
                    publish_dial(true, dial, sink_error.or(error.as_ref()).cloned());
                    published = Instant::now();
                    changed = false;
                }
                if let Some(position) = device.read_dial(Duration::from_millis(100))? {
                    if dial != Some(position) {
                        dial = Some(position);
                        reported = None;
                        error = None;
                        for sink in &mut sinks {
                            sink.reset_retry();
                        }
                        changed = true;
                    }
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            absent = false;
            publish_dial(false, None, Some(format!("{error:#}")));
            eprintln!("[sonar-daemon] ChatMix error: {error:#}, retrying…");
            if !stop.load(Ordering::Relaxed) {
                thread::park_timeout(HID_ERROR_RETRY);
            }
        }
    }
    publish_dial(false, None, None);
}
