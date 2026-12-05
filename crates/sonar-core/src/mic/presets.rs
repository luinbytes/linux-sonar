use anyhow::{Context, Result, ensure};
use serde_json::Value;

use super::{Effects, effects::{Document, save_effects, transact, truthy}};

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
    let doc = Document::load()?;
    Ok(BUILTIN_NAMES.into_iter().map(str::to_owned)
        .chain(doc.preset_entries().iter().map(|(name, _)| format!("{CUSTOM_PREFIX}{name}")))
        .collect())
}

/// Save a snapshot of the effective sound settings under a trimmed custom name.
/// Blank names and built-in collisions are errors (backend spec §4; UI spec §6.5).
pub fn save_custom(name: &str) -> Result<()> {
    // Python's str.strip also recognizes the ASCII information separators.
    let name = name.trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '\u{1c}'..='\u{1f}'));
    ensure!(!name.is_empty(), "custom microphone preset name must not be empty");
    ensure!(!BUILTIN_NAMES.contains(&name), "cannot replace built-in microphone preset {name:?}");
    transact(|doc| {
        let effects = doc.effective(false)?;
        doc.set_preset(name.into(), serde_json::to_value(effects)?);
        Ok(((), true))
    })
}

/// Delete by bare custom name, without changing current effect values (backend spec §4).
pub fn delete_custom(name: &str) -> Result<()> {
    transact(|doc| Ok(((), doc.delete_preset(name))))
}

/// Apply by display name (bare built-in or `✦ `-prefixed custom). Return false for
/// unknown names; the caller owns active-preset selection (backend spec §4).
pub fn apply(display_name: &str) -> Result<bool> {
    if let Some(effects) = builtin(display_name) {
        save_effects(&effects)?;
        return Ok(true);
    }
    let Some(name) = display_name.strip_prefix(CUSTOM_PREFIX) else { return Ok(false) };
    transact(|doc| {
        let Some((_, preset)) = doc.preset_entries().iter().find(|(key, _)| key == name) else {
            return Ok((false, false));
        };
        let mut fields = preset.as_object().with_context(|| format!("invalid custom microphone preset {name:?}"))?
            .clone();
        doc.replace_effect_sections(&mut fields);
        doc.effective(false)?;
        Ok((true, true))
    })
}

/// Restore factory effects without erasing custom presets or unrelated state (backend spec §4).
pub fn reset() -> Result<()> {
    save_effects(&Effects::default())
}

/// Read the stored display name, using Default if unset or empty (backend spec §4).
pub fn active_preset() -> Result<String> {
    let doc = Document::load()?;
    match doc.state_value("active_preset").filter(|value| truthy(value)) {
        None => Ok(BUILTIN_NAMES[0].into()),
        Some(value) => Ok(value.as_str().context("active microphone preset must be a string")?.into()),
    }
}

/// Persist the selected display name without reapplying its values (backend spec §4).
pub fn set_active_preset(name: &str) -> Result<()> {
    transact(|doc| {
        doc.state_mut().insert("active_preset".into(), Value::String(name.into()));
        Ok(((), true))
    })
}
