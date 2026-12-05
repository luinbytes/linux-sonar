use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

/// A playback strip, in mixer order (UI spec §1); the microphone is not routable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Channel {
    Game,
    Chat,
    Media,
    #[serde(rename = "AUX")]
    Aux,
    VoiceChat,
}

/// Accent for the separate mic strip (UI spec §1).
pub const MIC_COLOR: &str = "#ec4899";

impl Channel {
    pub const ALL: [Self; 5] = [Self::Game, Self::Chat, Self::Media, Self::Aux, Self::VoiceChat];

    /// Index in [`Self::ALL`] and in the PipeWire playback ID array.
    pub const fn index(self) -> usize {
        match self {
            Self::Game => 0,
            Self::Chat => 1,
            Self::Media => 2,
            Self::Aux => 3,
            Self::VoiceChat => 4,
        }
    }

    /// Exact legacy routing JSON/CLI name (backend spec §§2, 8).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Game => "Game",
            Self::Chat => "Chat",
            Self::Media => "Media",
            Self::Aux => "AUX",
            Self::VoiceChat => "VoiceChat",
        }
    }

    /// Human-readable strip name (UI spec §4); casing for styling belongs to the view.
    pub const fn label(self) -> &'static str {
        match self {
            Self::VoiceChat => "Voice Chat",
            _ => self.name(),
        }
    }

    /// PipeWire/Pulse sink name (backend spec §1).
    pub const fn sink_name(self) -> &'static str {
        match self {
            Self::Game => "Sonar_Game",
            Self::Chat => "Sonar_Chat",
            Self::Media => "Sonar_Media",
            Self::Aux => "Sonar_AUX",
            Self::VoiceChat => "Sonar_VoiceChat",
        }
    }

    /// Hex accent color (UI spec §1).
    pub const fn color(self) -> &'static str {
        match self {
            Self::Game => "#4a9eff",
            Self::Chat => "#a855f7",
            Self::Media => "#22c55e",
            Self::Aux => "#f59e0b",
            Self::VoiceChat => "#ef4444",
        }
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Channel {
    type Err = &'static str;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::ALL.into_iter().find(|ch| ch.name() == name).ok_or("unknown Sonar channel")
    }
}
