use std::{
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::Duration,
};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::{Channel, pw::NodeIds};

/// Arctis Nova 7 interface and report constants (backend spec §3).
pub const VENDOR_ID: u16 = 0x1038;
pub const PRODUCT_ID: u16 = 0x22a1;
pub const TARGET_INTERFACE: i32 = 5;
pub const REPORT_ID: u8 = 0x45;
pub const REPORT_LEN: usize = 64;
pub const CENTER: (u8, u8) = (100, 100);
pub const NO_DEVICE_RETRY: Duration = Duration::from_secs(5);
pub const HID_ERROR_RETRY: Duration = Duration::from_secs(3);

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
    /// Read the persisted base, defaulting missing levels to unity (backend spec §3).
    pub fn load() -> Result<Self> {
        todo!()
    }

    /// Write the unattenuated levels atomically (backend spec §§3, 11).
    pub fn save(&self) -> Result<()> {
        todo!()
    }
}

/// Update a single persisted Game or Chat base, leaving other channels alone (backend spec §3).
pub fn update_base(_channel: Channel, _value: f32) -> Result<()> {
    todo!()
}

/// Apply base × dial / 100 to the available Game and Chat sinks, preserving exact
/// base values at center, and leaving mute unchanged (backend spec §3).
pub fn apply(_ids: &NodeIds, _dial: (u8, u8), _base: &Base) -> Result<()> {
    todo!()
}

/// The independently opened headset ChatMix interface (backend spec §3).
pub struct HidChatMix {
    device: hidapi::HidDevice,
}

impl HidChatMix {
    /// Open the first matching Arctis interface, returning `None` when absent (backend spec §3).
    pub fn open(_api: &hidapi::HidApi) -> Result<Option<Self>> {
        todo!()
    }

    /// Read the current dial from feature report `0x45` (backend spec §3).
    pub fn initial_dial(&self) -> Result<Option<(u8, u8)>> {
        todo!()
    }

    /// Read a dial report with a bounded wait rather than an idle busy loop (backend spec §11).
    pub fn read_dial(&self, _timeout: Duration) -> Result<Option<(u8, u8)>> {
        todo!()
    }
}

/// Reconnect to the headset until stopped; reset transition tracking on reconnect, snapshot
/// live base levels on leaving center, reload base on dial changes, and report dial movement
/// to the caller (backend spec §§3, 11; UI spec §5).
pub fn run_hid_loop(
    _ids: Arc<Mutex<NodeIds>>,
    _stop: Arc<AtomicBool>,
    _on_dial: impl Fn(u8, u8),
) {
    todo!()
}
