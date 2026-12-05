use anyhow::Result;
use serde_json::Value;

use crate::Channel;

/// Current graph IDs for the five playback sinks and the processed mic (backend spec §1).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct NodeIds {
    pub channels: [Option<u32>; 5],
    pub mic: Option<u32>,
}

impl NodeIds {
    pub const fn get(&self, channel: Channel) -> Option<u32> {
        self.channels[channel.index()]
    }
}

/// One playback stream, identified by PipeWire node ID, not Pulse sink-input index (backend spec §2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    pub node_id: u32,
    pub app_name: String,
    pub channel: Option<Channel>,
    pub media_role: Option<String>,
}

/// Query and decode `pw-dump`; do not treat a failed command as an empty graph (backend spec §§1, 11).
pub fn dump() -> Result<Vec<Value>> {
    todo!()
}

/// Discover Sonar sinks and the processed mic, falling back to a physical HyperX source
/// when `Sonar_Mic` is absent (backend spec §§1, 11; UI spec §2).
pub fn node_ids() -> Result<NodeIds> {
    todo!()
}

/// Read `wpctl` volume (0.0–1.5) and mute state (backend spec §1).
pub fn volume(_id: u32) -> Result<(f32, bool)> {
    todo!()
}

/// Set a `wpctl` volume clamped to 0.0–1.5 and formatted to four decimals (backend spec §1).
pub fn set_volume(_id: u32, _value: f32) -> Result<()> {
    todo!()
}

/// Set `wpctl` mute state without adjusting volume (backend spec §1).
pub fn set_mute(_id: u32, _muted: bool) -> Result<()> {
    todo!()
}

/// Resolve app display names and Sonar links for real playback streams, sorted by ID.
/// Excludes Sonar, loopback, and EasyEffects nodes (backend spec §2).
pub fn active_streams(_ids: &NodeIds) -> Result<Vec<Stream>> {
    todo!()
}

/// Translate a PipeWire node ID to a Pulse sink-input index and move it to the named
/// Sonar sink; failures carry the legacy command diagnostic (backend spec §§1, 8).
pub fn move_stream(_node_id: u32, _channel: Channel) -> Result<()> {
    todo!()
}

/// Read the current system default Pulse source name (backend spec §4).
pub fn default_source() -> Result<String> {
    todo!()
}

/// Change the system default Pulse source (backend spec §4).
pub fn set_default_source(_source: &str) -> Result<()> {
    todo!()
}
