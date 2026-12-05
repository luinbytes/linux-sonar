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
        Ok(Self::load_from(&paths::chatmix_base()?)?.unwrap_or_default())
    }

    /// Read the stored base, or capture and persist both live sink levels if the file is missing.
    pub fn load_or_bootstrap(ids: &NodeIds) -> Result<Self> {
        let path = paths::chatmix_base()?;
        if let Some(base) = Self::load_from(&path)? {
            return Ok(base);
        }
        let _lock = lock_config(&path)?;
        if let Some(base) = Self::load_from(&path)? {
            return Ok(base);
        }
        let base = Self::from_live(ids)?;
        base.save_to(&path)?;
        Ok(base)
    }

    /// Write the unattenuated levels atomically (backend spec §§3, 11).
    pub fn save(&self) -> Result<()> {
        let path = paths::chatmix_base()?;
        let _lock = lock_config(&path)?;
        self.save_to(&path)
    }

    fn load_from(path: &Path) -> Result<Option<Self>> {
        match fs::read(path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).unwrap_or_default())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn from_live(ids: &NodeIds) -> Result<Self> {
        let volume = |channel| {
            let id = ids.get(channel).with_context(|| format!("missing ChatMix sink: {channel:?}"))?;
            pw::volume(id).map(|(volume, _)| volume)
        };
        Ok(Self { game: volume(Channel::Game)?, chat: volume(Channel::Chat)? })
    }

    fn save_to(&self, path: &Path) -> Result<()> {
        ensure!(self.game.is_finite() && self.chat.is_finite(), "ChatMix levels must be finite");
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
    let mut base = Base::load_from(&path)?.unwrap_or_default();
    match channel {
        Channel::Game => base.game = value,
        Channel::Chat => base.chat = value,
        _ => unreachable!(),
    }
    base.save_to(&path)
}

/// Apply base × dial / 100 to the available Game and Chat sinks, preserving exact
/// base values at center, and leaving mute unchanged (backend spec §3).
pub fn apply(ids: &NodeIds, dial: (u8, u8), base: &Base) -> Result<()> {
    let level = |base, raw| if dial == CENTER { base } else { base * f32::from(raw) / 100.0 };
    let game = ids.get(Channel::Game)
        .map_or(Ok(()), |id| pw::set_volume(id, level(base.game, dial.0)));
    let chat = ids.get(Channel::Chat)
        .map_or(Ok(()), |id| pw::set_volume(id, level(base.chat, dial.1)));
    game.and(chat)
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

fn apply_report(ids: &NodeIds, last: Option<(u8, u8)>, dial: (u8, u8)) -> Result<()> {
    let base = if last == Some(CENTER) && dial != CENTER {
        // Only a known center-to-off-center transition makes live levels authoritative.
        let path = paths::chatmix_base()?;
        let _lock = lock_config(&path)?;
        let base = Base::from_live(ids)?;
        base.save_to(&path)?;
        base
    } else {
        Base::load_or_bootstrap(ids)?
    };
    apply(ids, dial, &base)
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
            let mut last = None;
            let mut published = Instant::now();
            let mut changed = false;
            publish_dial(true, dial, error.clone());
            println!("[sonar-daemon] ChatMix HID connected");
            while !stop.load(Ordering::Relaxed) {
                if let Some(position) = dial.filter(|position| Some(*position) != last) {
                    let ids = *ids.lock().unwrap_or_else(|poison| poison.into_inner());
                    if ids.get(Channel::Game).is_some() && ids.get(Channel::Chat).is_some() {
                        error = apply_report(&ids, last, position).err().map(|error| {
                            eprintln!("[sonar-daemon] ChatMix levels: {error:#}");
                            format!("{error:#}")
                        });
                        last = Some(position);
                        changed = true;
                        on_dial(position.0, position.1);
                    }
                }
                if changed || published.elapsed() >= STATUS_INTERVAL {
                    publish_dial(true, dial, error.clone());
                    published = Instant::now();
                    changed = false;
                }
                if let Some(position) = device.read_dial(Duration::from_millis(100))? {
                    if dial != Some(position) {
                        dial = Some(position);
                        error = None;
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
