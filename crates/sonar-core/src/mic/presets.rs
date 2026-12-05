use anyhow::Result;

use super::Effects;

/// Built-ins in the order shown by the mixer (backend spec §4).
pub const BUILTIN_NAMES: [&str; 5] = ["Default", "Clarity", "Warmth", "Broadcast", "Off (bypass all)"];
pub const CUSTOM_PREFIX: &str = "✦ ";

/// Factory parameters for a built-in preset (backend spec §4).
pub fn builtin(name: &str) -> Option<Effects> {
    let mut effects = Effects::default();
    let (noise, gate, freq, gain, comp) = match name {
        "Default" => return Some(effects),
        "Clarity" => (
            50.0,
            (-50.0, 5.0, 150.0, 4.0),
            [100.0, 250.0, 1000.0, 3000.0, 8000.0, 12000.0],
            [-4.0, -3.0, 1.0, 3.0, 2.0, 1.0],
            (-20.0, 3.0, 15.0, 200.0, 9.0),
        ),
        "Warmth" => (
            50.0,
            (-55.0, 5.0, 200.0, 3.0),
            [120.0, 250.0, 800.0, 3000.0, 6000.0, 12000.0],
            [3.0, 2.0, 1.0, -1.0, 0.0, -1.0],
            (-18.0, 2.5, 20.0, 250.0, 9.0),
        ),
        "Broadcast" => (
            65.0,
            (-45.0, 2.0, 120.0, 6.0),
            [90.0, 250.0, 1000.0, 3500.0, 8000.0, 12000.0],
            [-6.0, -2.0, 2.0, 4.0, 3.0, 2.0],
            (-24.0, 5.0, 10.0, 150.0, 10.0),
        ),
        "Off (bypass all)" => {
            effects.rnnoise.enabled = false;
            effects.limiter.enabled = false;
            return Some(effects);
        }
        _ => return None,
    };
    effects.rnnoise.threshold = noise;
    effects.gate.enabled = true;
    (effects.gate.threshold_db, effects.gate.attack, effects.gate.release, effects.gate.ratio) = gate;
    effects.eq.enabled = true;
    for (band, (freq, gain_db)) in effects.eq.bands.iter_mut().zip(freq.into_iter().zip(gain)) {
        band.freq = freq;
        band.gain_db = gain_db;
    }
    effects.compressor.enabled = true;
    (effects.compressor.threshold_db, effects.compressor.ratio, effects.compressor.attack,
        effects.compressor.release, effects.compressor.makeup_db) = comp;
    Some(effects)
}

/// Built-ins followed by custom names prefixed with `✦ ` (backend spec §4).
pub fn names() -> Result<Vec<String>> {
    todo!()
}

/// Save a snapshot of the effective sound settings under a trimmed custom name.
/// Blank names and built-in collisions are errors (backend spec §4; UI spec §6.5).
pub fn save_custom(_name: &str) -> Result<()> {
    todo!()
}

/// Delete by bare custom name, without changing current effect values (backend spec §4).
pub fn delete_custom(_name: &str) -> Result<()> {
    todo!()
}

/// Apply by display name (bare built-in or `✦ `-prefixed custom). Return false for
/// unknown names; the caller owns active-preset selection (backend spec §4).
pub fn apply(_display_name: &str) -> Result<bool> {
    todo!()
}

/// Restore factory effects without erasing custom presets or unrelated state (backend spec §4).
pub fn reset() -> Result<()> {
    todo!()
}

/// Read the stored display name, using Default if unset or empty (backend spec §4).
pub fn active_preset() -> Result<String> {
    todo!()
}

/// Persist the selected display name without reapplying its values (backend spec §4).
pub fn set_active_preset(_name: &str) -> Result<()> {
    todo!()
}
