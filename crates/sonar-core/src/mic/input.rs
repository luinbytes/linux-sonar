use anyhow::Result;

/// Legacy selector keys and source names (backend spec §4).
pub const HYPERX_TARGET: &str = "alsa_input.usb-Kingston_HyperX_Quadcast_4110-00.analog-stereo";
pub const HYPERX_MONO_TARGET: &str = "sonar_hyperx_mono";
pub const ARCTIS_TARGET: &str = "alsa_input.usb-SteelSeries_Arctis_Nova_7-00.mono-fallback";
pub const DEFAULT_INPUT_KEY: &str = "hyperx_mono";
pub const INPUT_TARGETS: [(&str, &str); 3] = [
    ("hyperx", HYPERX_TARGET),
    (DEFAULT_INPUT_KEY, HYPERX_MONO_TARGET),
    ("arctis", ARCTIS_TARGET),
];

/// Resolve one of the three exact selector keys without touching the graph (backend spec §4).
pub fn target_for_key(key: &str) -> Option<&'static str> {
    INPUT_TARGETS.iter().find_map(|&(name, target)| (name == key).then_some(target))
}

/// Read the saved key and fall back to `hyperx_mono` if unset or unknown (backend spec §4).
pub fn active_key() -> Result<&'static str> {
    todo!()
}

/// Resolve the saved key and ensure the remap source exists if required (backend spec §4).
pub fn active_target() -> Result<&'static str> {
    todo!()
}

/// Make the left channel of the stereo QuadCast available as a mono Pulse source.
/// Verify the module load rather than swallowing failure (backend spec §§4, 11).
pub fn ensure_hyperx_mono_source() -> Result<()> {
    todo!()
}

/// Validate and persist the input key, regenerate the graph, then restart the mic service.
/// Do not live-relink: a mono/stereo change can crash the instantiated stereo RNNoise
/// plugin (backend spec §§8, 11). A restart error is reported as `failed to restart service: …`.
pub fn set_mic_input(_key: &str) -> Result<()> {
    todo!()
}
