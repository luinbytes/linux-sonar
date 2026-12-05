use std::collections::BTreeMap;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::{Channel, pw::NodeIds};

/// Flat routing JSON, indexed by case-sensitive app display name (backend spec §2).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RoutingPrefs(pub BTreeMap<String, Channel>);

impl RoutingPrefs {
    /// Load the preferences; a missing file is empty, invalid data is an error
    /// (backend spec §§2, 11).
    pub fn load() -> Result<Self> {
        todo!()
    }

    /// Persist the complete map atomically (backend spec §§2, 11).
    pub fn save(&self) -> Result<()> {
        todo!()
    }
}

/// Display fallback for an unrouted stream; not a daemon policy (backend spec §2).
pub fn default_channel(role: Option<&str>) -> Channel {
    match role {
        Some("Music" | "music") => Channel::Aux,
        Some("Communication" | "communication") => Channel::Chat,
        Some("Movie" | "Video") => Channel::Media,
        _ => Channel::Game,
    }
}

/// Change one app preference under a lock (backend spec §§2, 11).
/// Use `pactl move-sink-input` to route; WirePlumber remembers that choice on reconnect.
/// A `target.object` rule can instead inhibit WirePlumber's target restoration.
pub fn save_pref(_app_name: &str, _channel: Channel) -> Result<()> {
    todo!()
}

/// Find the playback stream, save its app preference first, then move it (backend spec §8).
/// For a missing playback stream, report `no playback stream with node id {node_id}`.
pub fn route(_node_id: u32, _channel: Channel) -> Result<()> {
    todo!()
}

/// Move streams with a saved preference that differs from their actual channel.
/// Return the number of successful moves (backend spec §7).
pub fn enforce_once(_ids: &NodeIds, _prefs: &RoutingPrefs) -> Result<usize> {
    todo!()
}
