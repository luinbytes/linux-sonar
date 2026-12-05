//! Mic settings and PipeWire filter-chain lifecycle (backend spec §§4–6).

pub mod autotune;
pub mod effects;
pub mod filter_chain;
pub mod input;
pub mod presets;
pub mod service;

pub use effects::{Effects, MicConfig, MicState};

/// Name of the processed Pulse source shared by the filter chain and mixer.
pub const SONAR_MIC: &str = "Sonar_Mic";
