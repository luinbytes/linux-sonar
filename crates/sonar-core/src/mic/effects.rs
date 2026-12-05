use std::collections::BTreeMap;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::input::DEFAULT_INPUT_KEY;

/// Complete `mic-effects.json`. Effect keys live at the top level, not inside an
/// `effects` field. Unknown top-level keys are retained in `effects.extra` (backend spec §§4, 11).
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MicConfig {
    #[serde(rename = "_state")]
    pub state: MicState,
    #[serde(rename = "_custom_presets")]
    pub custom_presets: BTreeMap<String, Effects>,
    #[serde(flatten)]
    pub effects: Effects,
}

/// UI and daemon metadata stored under `_state` (backend spec §4; UI spec §2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MicState {
    pub active_preset: String,
    pub live_enabled: bool,
    pub mic_input: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for MicState {
    fn default() -> Self {
        Self {
            active_preset: "Default".into(),
            live_enabled: false,
            mic_input: DEFAULT_INPUT_KEY.into(),
            extra: BTreeMap::new(),
        }
    }
}

/// Effect values shared by the top level and by each custom preset (backend spec §4).
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    pub rnnoise: Rnnoise,
    pub gate: Gate,
    pub eq: Eq,
    pub compressor: Compressor,
    pub limiter: Limiter,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// RNNoise stereo denoising and VAD threshold in percent (backend spec §4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rnnoise {
    pub enabled: bool,
    pub threshold: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for Rnnoise {
    fn default() -> Self {
        Self { enabled: true, threshold: 50.0, extra: BTreeMap::new() }
    }
}

/// Gate with threshold in dB, attack/release in milliseconds (backend spec §4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gate {
    pub enabled: bool,
    pub threshold_db: f64,
    pub attack: f64,
    pub release: f64,
    pub ratio: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -40.0,
            attack: 20.0,
            release: 250.0,
            ratio: 2.0,
            extra: BTreeMap::new(),
        }
    }
}

/// Six-band equalizer with persisted types, frequencies (Hz), and gains (dB) (backend spec §§4, 11).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Eq {
    pub enabled: bool,
    pub bands: [EqBand; 6],
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One EQ band (`type`, `freq`, `gain_db` in JSON; backend spec §4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    #[serde(rename = "type")]
    pub kind: EqBandKind,
    pub freq: f64,
    pub gain_db: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// The supported Calf EQ band identifiers (backend spec §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EqBandKind {
    Ls,
    P1,
    P2,
    P3,
    P4,
    Hs,
}

impl EqBandKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ls => "ls",
            Self::P1 => "p1",
            Self::P2 => "p2",
            Self::P3 => "p3",
            Self::P4 => "p4",
            Self::Hs => "hs",
        }
    }
}

impl Default for Eq {
    fn default() -> Self {
        use EqBandKind::*;
        let bands = [(Ls, 100.0), (P1, 250.0), (P2, 1000.0), (P3, 3000.0), (P4, 8000.0), (Hs, 12000.0)]
            .map(|(kind, freq)| EqBand { kind, freq, gain_db: 0.0, extra: BTreeMap::new() });
        Self { enabled: false, bands, extra: BTreeMap::new() }
    }
}

/// Compressor with threshold/makeup in dB and attack/release in milliseconds (backend spec §4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Compressor {
    pub enabled: bool,
    pub threshold_db: f64,
    pub ratio: f64,
    pub attack: f64,
    pub release: f64,
    pub makeup_db: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for Compressor {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -18.0,
            ratio: 3.0,
            attack: 20.0,
            release: 250.0,
            makeup_db: 9.0,
            extra: BTreeMap::new(),
        }
    }
}

/// Limiter with ceiling in dB (backend spec §4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limiter {
    pub enabled: bool,
    pub ceiling_db: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { enabled: true, ceiling_db: -1.0, extra: BTreeMap::new() }
    }
}

impl MicConfig {
    /// Read validated settings, using defaults for a missing file or omitted fields.
    /// Reject corrupt data instead of silently replacing it (backend spec §§4, 11).
    pub fn load() -> Result<Self> {
        todo!()
    }

    /// Atomically publish the complete document (backend spec §§4, 11).
    pub fn save(&self) -> Result<()> {
        todo!()
    }

    /// Hold the cross-process lock across load, edit, validation, and atomic write.
    /// Use this for effect, EQ-band, and state edits (backend spec §§4, 11; UI spec §2).
    pub fn update<T>(_edit: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        todo!()
    }
}

/// Load only the effective settings, including defaulted fields (backend spec §4).
pub fn load_effects() -> Result<Effects> {
    todo!()
}

/// Replace effect values while retaining metadata and unknown fields (backend spec §§4, 11).
pub fn save_effects(_effects: &Effects) -> Result<()> {
    todo!()
}

/// Edit typed effect fields in one locked transaction (backend spec §§4, 11; UI spec §2).
pub fn update_effects(_edit: impl FnOnce(&mut Effects) -> Result<()>) -> Result<()> {
    todo!()
}

/// Read the exact stored document without materializing default values (backend spec §4; UI spec §2).
pub fn read_json() -> Result<BTreeMap<String, Value>> {
    todo!()
}

/// Validate and atomically replace the whole document; prefer `MicConfig::update` for
/// read-modify-write (backend spec §§4, 11; UI spec §2).
pub fn write_json(_json: &BTreeMap<String, Value>) -> Result<()> {
    todo!()
}
