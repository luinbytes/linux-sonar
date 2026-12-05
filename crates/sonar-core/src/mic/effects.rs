use std::{collections::BTreeMap, fs, io, path::Path};

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::SerializeMap};
use serde_json::{Map, Number, Value};

use crate::paths;

use super::input::DEFAULT_INPUT_KEY;

/// Complete `mic-effects.json`. Effect keys live at the top level, not inside an
/// `effects` field. Unknown top-level keys are retained in `effects.extra` (backend spec §§4, 11).
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MicConfig {
    #[serde(rename = "_state")]
    pub state: MicState,
    #[serde(rename = "_custom_presets")]
    pub custom_presets: BTreeMap<String, Value>,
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
        Self::from_document(&Document::load()?)
    }

    /// Atomically publish the complete document (backend spec §§4, 11).
    pub fn save(&self) -> Result<()> {
        self.effects.check_finite()?;
        let path = paths::mic_effects()?;
        let _lock = lock(&path)?;
        publish(&path, self)
    }

    /// Hold the cross-process lock across load, edit, validation, and atomic write.
    /// Use this for effect, EQ-band, and state edits (backend spec §§4, 11; UI spec §2).
    pub fn update<T>(edit: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        transact(|doc| {
            let before = Self::from_document(doc)?;
            let mut after = before.clone();
            let result = edit(&mut after)?;
            let mut changed = false;
            if before.effects != after.effects {
                doc.store_effects(&after.effects)?;
                changed = true;
            }
            if before.state != after.state {
                let before = serde_json::to_value(before.state)?;
                let after = serde_json::to_value(after.state)?;
                let state = doc.state_mut();
                for (key, value) in after.as_object().unwrap() {
                    if before.get(key) != Some(value) {
                        state.insert(key.clone(), value.clone());
                    }
                }
                for key in before.as_object().unwrap().keys() {
                    if after.get(key).is_none() {
                        state.remove(key);
                    }
                }
                changed = true;
            }
            if before.custom_presets != after.custom_presets {
                let presets = doc.presets.get_or_insert();
                presets.retain(|(name, _)| !before.custom_presets.contains_key(name)
                    || after.custom_presets.contains_key(name));
                for (name, value) in after.custom_presets {
                    if before.custom_presets.get(&name) != Some(&value) {
                        set_entry(presets, name, value);
                    }
                }
                changed = true;
            }
            Ok((result, changed))
        })
    }

    /// Parse a custom preset only when requested, without modifying the saved document.
    pub fn custom_preset(&self, name: &str) -> Result<Option<Effects>> {
        self.custom_presets.get(name).map(|value| {
            let parse = || {
                let fields = value.as_object().context("expected an effects object")?;
                Effects::from_fields(fields, true)
            };
            parse().with_context(|| format!("invalid custom microphone preset {name:?}"))
        }).transpose()
    }

    fn from_document(doc: &Document) -> Result<Self> {
        let state = doc.fields.get("_state").and_then(Value::as_object)
            .map(|state| {
                let mut state = state.clone();
                if state.get("active_preset").is_some_and(|value| !truthy(value)) {
                    state.insert("active_preset".into(), Value::String(String::new()));
                }
                serde_json::from_value(Value::Object(state)).context("invalid microphone state")
            })
            .transpose()?
            .unwrap_or_default();
        let custom_presets = doc.presets.entries().iter().cloned().collect();
        Ok(Self { state, custom_presets, effects: doc.effective(true)? })
    }
}

/// Load only the effective settings, including defaulted fields (backend spec §4).
pub fn load_effects() -> Result<Effects> {
    Document::load()?.effective(true)
}

/// Replace effect values while retaining metadata and unknown fields (backend spec §§4, 11).
pub fn save_effects(effects: &Effects) -> Result<()> {
    transact(|doc| {
        doc.store_effects(effects)?;
        Ok(((), true))
    })
}

/// Edit typed effect fields in one locked transaction (backend spec §§4, 11; UI spec §2).
pub fn update_effects(edit: impl FnOnce(&mut Effects) -> Result<()>) -> Result<()> {
    transact(|doc| {
        let mut effects = doc.effective(true)?;
        edit(&mut effects)?;
        doc.store_effects(&effects)?;
        Ok(((), true))
    })
}

/// Read the exact stored document without materializing default values (backend spec §4; UI spec §2).
pub fn read_json() -> Result<BTreeMap<String, Value>> {
    let path = paths::mic_effects()?;
    read(&path)?.map(|bytes| decode(&path, &bytes)).transpose().map(Option::unwrap_or_default)
}

/// Validate and atomically replace the whole document; prefer `MicConfig::update` for
/// read-modify-write (backend spec §§4, 11; UI spec §2).
pub fn write_json(json: &BTreeMap<String, Value>) -> Result<()> {
    let path = paths::mic_effects()?;
    let _lock = lock(&path)?;
    let bytes = serde_json::to_vec_pretty(json)?;
    let doc = decode(&path, &bytes)?;
    MicConfig::from_document(&doc)?;
    paths::atomic_write(&path, &bytes).with_context(|| format!("writing {}", path.display()))
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

fn decode<T: de::DeserializeOwned>(path: &Path, bytes: &[u8]) -> Result<T> {
    ensure!(bytes.iter().copied().find(|byte| !byte.is_ascii_whitespace()) == Some(b'{'),
        "{}: expected a JSON object", path.display());
    serde_json::from_slice(bytes).with_context(|| format!("parsing {}", path.display()))
}

fn lock(path: &Path) -> Result<fs::File> {
    let lock_path = path.with_extension("json.lock");
    let acquire = || -> io::Result<fs::File> {
        fs::create_dir_all(lock_path.parent().unwrap())?;
        let file = fs::OpenOptions::new().read(true).write(true).create(true)
            .truncate(false).open(&lock_path)?;
        file.lock()?;
        Ok(file)
    };
    acquire().with_context(|| format!("locking {}", lock_path.display()))
}

fn publish(path: &Path, doc: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(doc)?;
    paths::atomic_write(path, &bytes).with_context(|| format!("writing {}", path.display()))
}

/// A separate lock file remains stable when the settings file is atomically replaced.
pub(super) fn transact<T>(edit: impl FnOnce(&mut Document) -> Result<(T, bool)>) -> Result<T> {
    let path = paths::mic_effects()?;
    let _lock = lock(&path)?;
    let mut doc = Document::read(&path)?;
    let (result, changed) = edit(&mut doc)?;
    if changed {
        publish(&path, &doc)?;
    }
    Ok(result)
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Document {
    #[serde(default, rename = "_custom_presets", skip_serializing_if = "PresetMap::is_missing")]
    presets: PresetMap,
    #[serde(flatten)]
    fields: Map<String, Value>,
}

impl Document {
    pub(super) fn load() -> Result<Self> {
        Self::read(&paths::mic_effects()?)
    }

    fn read(path: &Path) -> Result<Self> {
        read(path)?.map(|bytes| decode(path, &bytes)).transpose().map(Option::unwrap_or_default)
    }

    pub(super) fn effective(&self, keep_extras: bool) -> Result<Effects> {
        Effects::from_fields(&self.fields, keep_extras)
    }

    pub(super) fn store_effects(&mut self, effects: &Effects) -> Result<()> {
        effects.check_finite()?;
        let Value::Object(mut fields) = serde_json::to_value(effects)? else { unreachable!() };
        fields.remove("_state");
        fields.remove("_custom_presets");
        self.replace_effect_sections(&mut fields);
        self.fields.extend(fields);
        Ok(())
    }

    pub(super) fn replace_effect_sections(&mut self, fields: &mut Map<String, Value>) {
        for (section, known) in SECTIONS {
            let Some(mut next) = fields.remove(section) else { continue };
            if let (Some(old), Some(new)) = (
                self.fields.get(section).and_then(Value::as_object),
                next.as_object_mut(),
            ) {
                keep_unknown(old, new, known);
                if section == "eq"
                    && let Some(old) = old.get("bands").and_then(Value::as_array)
                    && old.len() == 6
                    && let Some(new) = new.get_mut("bands").and_then(Value::as_array_mut)
                    && new.len() == 6
                {
                    for (old, new) in old.iter().zip(new) {
                        if let (Some(old), Some(new)) = (old.as_object(), new.as_object_mut()) {
                            keep_unknown(old, new, BAND_KEYS);
                        }
                    }
                }
            }
            self.fields.insert(section.into(), next);
        }
    }

    pub(super) fn state_value(&self, key: &str) -> Option<&Value> {
        self.fields.get("_state")?.as_object()?.get(key)
    }

    pub(super) fn state_mut(&mut self) -> &mut Map<String, Value> {
        let state = self.fields.entry("_state").or_insert_with(|| Value::Object(Map::new()));
        if !state.is_object() {
            *state = Value::Object(Map::new());
        }
        state.as_object_mut().unwrap()
    }

    pub(super) fn preset_entries(&self) -> &[(String, Value)] {
        self.presets.entries()
    }

    pub(super) fn set_preset(&mut self, name: String, value: Value) {
        set_entry(self.presets.get_or_insert(), name, value);
    }

    pub(super) fn delete_preset(&mut self, name: &str) -> bool {
        let PresetMap::Ordered(entries) = &mut self.presets else { return false };
        let Some(index) = entries.0.iter().position(|(key, _)| key == name) else {
            return false;
        };
        entries.0.remove(index);
        true
    }
}

const SECTIONS: [(&str, &[&str]); 5] = [
    ("rnnoise", &["enabled", "threshold"]),
    ("gate", &["enabled", "threshold_db", "attack", "release", "ratio"]),
    ("eq", &["enabled", "bands"]),
    ("compressor", &["enabled", "threshold_db", "ratio", "attack", "release", "makeup_db"]),
    ("limiter", &["enabled", "ceiling_db"]),
];
const BAND_KEYS: &[&str] = &["type", "freq", "gain_db"];

fn keep_unknown(old: &Map<String, Value>, new: &mut Map<String, Value>, known: &[&str]) {
    for (key, value) in old {
        if !known.contains(&key.as_str()) && !new.contains_key(key) {
            new.insert(key.clone(), value.clone());
        }
    }
}

impl Effects {
    fn from_fields(fields: &Map<String, Value>, keep_extras: bool) -> Result<Self> {
        let mut effects = Self::default();
        for (section, known) in SECTIONS {
            let Some(saved) = fields.get(section).and_then(Value::as_object) else { continue };
            let mut data = Map::new();
            for (key, value) in saved {
                let value = match (section, key.as_str()) {
                    ("eq", "bands") => continue,
                    (_, "enabled") => Value::Bool(truthy(value)),
                    _ if known.contains(&key.as_str()) => {
                        let number = finite_number(value)
                            .ok_or_else(|| anyhow!("{section}.{key} must be a finite number"))?;
                        Value::Number(number)
                    }
                    _ if keep_extras => value.clone(),
                    _ => continue,
                };
                data.insert(key.clone(), value);
            }
            let data = Value::Object(data);
            match section {
                "rnnoise" => effects.rnnoise = serde_json::from_value(data)?,
                "gate" => effects.gate = serde_json::from_value(data)?,
                "compressor" => effects.compressor = serde_json::from_value(data)?,
                "limiter" => effects.limiter = serde_json::from_value(data)?,
                "eq" => {
                    effects.eq = serde_json::from_value(data)?;
                    if let Some(bands) = saved.get("bands").and_then(Value::as_array) {
                        for (band, saved) in effects.eq.bands.iter_mut().zip(bands) {
                            let Some(saved) = saved.as_object() else { continue };
                            if let Some(gain) = saved.get("gain_db").and_then(finite_number) {
                                band.gain_db = gain.as_f64().unwrap();
                            }
                            if let Some(kind) = saved.get("type").and_then(Value::as_str)
                                && let Some(kind) = [EqBandKind::Ls, EqBandKind::P1, EqBandKind::P2,
                                    EqBandKind::P3, EqBandKind::P4, EqBandKind::Hs]
                                    .into_iter().find(|candidate| candidate.name() == kind)
                            {
                                band.kind = kind;
                            }
                            if let Some(freq) = saved.get("freq").filter(|value| !value.is_boolean())
                                .and_then(finite_number).and_then(|number| number.as_f64())
                                .filter(|freq| *freq > 0.0)
                            {
                                band.freq = freq;
                            }
                            if keep_extras {
                                band.extra.extend(saved.iter()
                                    .filter(|(key, _)| !BAND_KEYS.contains(&key.as_str()))
                                    .map(|(key, value)| (key.clone(), value.clone())));
                            }
                        }
                    }
                }
                _ => unreachable!(),
            }
        }
        if keep_extras {
            effects.extra.extend(fields.iter()
                .filter(|(key, _)| key.as_str() != "_state" && key.as_str() != "_custom_presets"
                    && !SECTIONS.iter().any(|(section, _)| key.as_str() == *section))
                .map(|(key, value)| (key.clone(), value.clone())));
        }
        Ok(effects)
    }

    fn check_finite(&self) -> Result<()> {
        let (rn, gate, eq, comp, limit) =
            (&self.rnnoise, &self.gate, &self.eq, &self.compressor, &self.limiter);
        ensure!([
            rn.threshold, gate.threshold_db, gate.attack, gate.release, gate.ratio,
            comp.threshold_db, comp.ratio, comp.attack, comp.release, comp.makeup_db,
            limit.ceiling_db,
        ].into_iter().all(f64::is_finite)
            && eq.bands.iter().all(|band| band.freq.is_finite() && band.gain_db.is_finite()),
            "microphone effects must be finite");
        Ok(())
    }
}

pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn finite_number(value: &Value) -> Option<Number> {
    let value = match value {
        Value::Number(value) => return Some(value.clone()),
        Value::Bool(value) => u8::from(*value).into(),
        Value::String(value) => {
            let value = value.trim();
            if value.contains('_') {
                let bytes = value.as_bytes();
                for (index, _) in value.match_indices('_') {
                    if !index.checked_sub(1).and_then(|i| bytes.get(i)).is_some_and(u8::is_ascii_digit)
                        || !bytes.get(index + 1).is_some_and(u8::is_ascii_digit)
                    {
                        return None;
                    }
                }
                value.replace('_', "").parse().ok()?
            } else {
                value.parse().ok()?
            }
        }
        _ => return None,
    };
    Number::from_f64(value)
}

// serde_json's Value sorts object keys; Python's preset picker uses insertion order.
#[derive(Default, Deserialize, Serialize)]
#[serde(untagged)]
enum PresetMap {
    #[default]
    #[serde(skip)]
    Missing,
    Ordered(OrderedEntries),
    Other(Value),
}

impl PresetMap {
    fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }

    fn entries(&self) -> &[(String, Value)] {
        match self {
            Self::Ordered(entries) => &entries.0,
            _ => &[],
        }
    }

    fn get_or_insert(&mut self) -> &mut Vec<(String, Value)> {
        if !matches!(self, Self::Ordered(_)) {
            *self = Self::Ordered(OrderedEntries(Vec::new()));
        }
        let Self::Ordered(entries) = self else { unreachable!() };
        &mut entries.0
    }
}

struct OrderedEntries(Vec<(String, Value)>);

impl Serialize for OrderedEntries {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for OrderedEntries {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> de::Visitor<'de> for Visitor {
            type Value = OrderedEntries;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a custom preset object")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<OrderedEntries, A::Error> {
                let mut entries = Vec::new();
                while let Some((name, value)) = map.next_entry()? {
                    set_entry(&mut entries, name, value);
                }
                Ok(OrderedEntries(entries))
            }
        }

        deserializer.deserialize_map(Visitor)
    }
}

fn set_entry(entries: &mut Vec<(String, Value)>, name: String, value: Value) {
    if let Some((_, old)) = entries.iter_mut().find(|(key, _)| key == &name) {
        *old = value;
    } else {
        entries.push((name, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_valid_eq_fields_and_defaults_invalid_or_missing_ones() {
        let doc: Document = serde_json::from_str(r#"{
            "rnnoise": 0,
            "eq": {"enabled": "false", "bands": [
                {"freq": 900, "type": "hs", "gain_db": " 2.5 "},
                {"freq": -5, "type": "unknown", "gain_db": false},
                null, {"gain_db": []}, {}, {"gain_db": -3}
            ]}
        }"#).unwrap();
        let effects = doc.effective(false).unwrap();
        assert!(effects.rnnoise.enabled);
        assert!(effects.eq.enabled);
        assert_eq!(effects.eq.bands[0].kind, EqBandKind::Hs);
        assert_eq!(effects.eq.bands[0].freq, 900.0);
        assert_eq!(effects.eq.bands[1].kind, EqBandKind::P1);
        assert_eq!(effects.eq.bands[1].freq, 250.0);
        assert_eq!(effects.eq.bands.map(|band| band.gain_db), [2.5, 0.0, 0.0, 0.0, 0.0, -3.0]);
    }

    #[test]
    fn preserves_invalid_unused_custom_presets_and_rejects_them_on_selection() {
        let presets = serde_json::json!({
            "Broken": {"gate": {"threshold_db": "invalid"}, "extension": [1, null]},
            "Not an object": null,
            "Valid": {"gate": {"threshold_db": "-32"}}
        });
        let doc: Document = serde_json::from_value(serde_json::json!({
            "_custom_presets": presets,
            "gate": {"threshold_db": -45}
        })).unwrap();
        let config = MicConfig::from_document(&doc).unwrap();
        assert_eq!(config.effects.gate.threshold_db, -45.0);
        assert_eq!(serde_json::to_value(&config).unwrap()["_custom_presets"], presets);
        assert!(config.custom_preset("Broken").is_err());
        assert!(config.custom_preset("Not an object").is_err());
        assert_eq!(config.custom_preset("Valid").unwrap().unwrap().gate.threshold_db, -32.0);
    }

    #[test]
    fn warmth_round_trips_authored_eq_frequencies() {
        let mut doc = Document::default();
        let warmth = super::super::presets::builtin("Warmth").unwrap();
        doc.store_effects(&warmth).unwrap();
        let bytes = serde_json::to_vec(&doc).unwrap();
        let loaded = MicConfig::from_document(&serde_json::from_slice(&bytes).unwrap()).unwrap();
        assert_eq!(loaded.effects.eq.bands.map(|band| band.freq),
            [120.0, 250.0, 800.0, 3000.0, 6000.0, 12000.0]);
    }

    #[test]
    fn replacing_effects_retains_unknown_keys_and_preset_order() {
        let mut doc: Document = serde_json::from_str(r#"{
            "_state": {"extension": 42}, "_custom_presets": {"Z": {}, "A": {}},
            "extension": {"anything": null}, "gate": {"future": true}
        }"#).unwrap();
        let mut effects = Effects::default();
        effects.gate.enabled = true;
        doc.store_effects(&effects).unwrap();
        let doc: Document = serde_json::from_str(&serde_json::to_string(&doc).unwrap()).unwrap();
        assert_eq!(doc.state_value("extension"), Some(&Value::from(42)));
        assert_eq!(doc.fields["extension"], serde_json::json!({"anything": null}));
        assert_eq!(doc.fields["gate"]["future"], Value::Bool(true));
        assert!(doc.effective(false).unwrap().gate.enabled);
        assert_eq!(doc.preset_entries().iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["Z", "A"]);
    }
}
