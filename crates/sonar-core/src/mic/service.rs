use std::{
    fs,
    io::ErrorKind,
    path::PathBuf,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{
    paths,
    pw::command,
    watch::{self, Subscription},
};

use super::{SONAR_MIC, effects::MicConfig, filter_chain::build_conf, input};

const PACTL_TIMEOUT: Duration = Duration::from_secs(1);
const FADE_DOWN_STEP: Duration = Duration::from_millis(12);
const FADE_UP_STEP: Duration = Duration::from_millis(10);
const APPEARANCE_TIMEOUT: Duration = Duration::from_millis(20 * 40);
const MUTE_TIMEOUT: Duration = Duration::from_millis(500);

/// The user unit that invokes `sonar-mixer --write-mic-config` before starting PipeWire.
pub const SERVICE_NAME: &str = "sonar-mic-filterchain.service";

#[derive(Serialize, Deserialize)]
struct Applied {
    fingerprint: String,
    applied_at: u64,
}

/// Stable FNV-1a fingerprint of the rendered configuration bytes.
pub fn fingerprint(conf: &str) -> String {
    let hash = conf.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

fn applied_path() -> std::io::Result<PathBuf> {
    Ok(paths::live_status()?.with_file_name("mic-applied.json"))
}

/// Read the last successfully applied configuration, if one has been recorded.
pub fn applied_fingerprint() -> Result<Option<String>> {
    let path = applied_path()?;
    match fs::read(&path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice::<Applied>(&bytes)?.fingerprint)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// The applied fingerprint, seeding the record on first run from the conf the
/// service last started with. A missing record (fresh install, or an upgrade
/// from the Python mixer) must not look like an unapplied edit: that would
/// restart a working mic chain for nothing, possibly mid-call.
pub fn applied_or_seed() -> Result<String> {
    if let Some(applied) = applied_fingerprint()? {
        return Ok(applied);
    }
    record_applied()?;
    applied_fingerprint()?.context("applied mic record missing right after seeding it")
}

fn record_applied() -> Result<()> {
    // ExecStartPre regenerates the file, so use its output rather than re-rendering saved effects.
    let conf = fs::read_to_string(paths::mic_filter_chain()?)?;
    let applied = Applied {
        fingerprint: fingerprint(&conf),
        applied_at: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
    };
    paths::atomic_write(&applied_path()?, &serde_json::to_vec(&applied)?)?;
    Ok(())
}

/// Render from the saved input even when its device is absent. Prepare the remap
/// separately so a missing HyperX never prevents publishing the configuration.
pub fn write_conf() -> Result<()> {
    let config = MicConfig::load()?;
    let target = input::target_for_key(input::configured_key(&config))
        .expect("configured key has a target");
    let conf = build_conf(&config.effects, target);
    let path = paths::mic_filter_chain()?;
    paths::atomic_write(&path, conf.as_bytes())
        .with_context(|| format!("write {}", path.display()))?;
    if target == input::HYPERX_MONO_TARGET
        && let Err(error) = input::ensure_hyperx_mono_source()
    {
        eprintln!("[sonar] preparing HyperX mono source: {error:#}");
    }
    Ok(())
}

/// Reset the unit's failed state and restart it, checking the systemctl results
/// (backend spec §§5, 8, 11).
pub fn restart_service() -> Result<()> {
    let reset = command("systemctl", &["--user", "reset-failed", SERVICE_NAME], Duration::from_secs(2));
    command("systemctl", &["--user", "restart", SERVICE_NAME], Duration::from_secs(3))
        .context("failed to restart service")?;
    if let Err(error) = record_applied() {
        eprintln!("[sonar] recording applied mic configuration: {error:#}");
    }

    // A cleanly stopped unit may have been unloaded before reset-failed ran.
    match reset {
        Ok(_) => Ok(()),
        Err(error) if error.to_string().contains("Unit sonar-mic-filterchain.service not loaded.") => Ok(()),
        Err(error) => Err(error).context("failed to restart service: reset-failed"),
    }
}

/// Fade `Sonar_Mic` to zero, restart, mute on node appearance, settle, and fade up.
/// Restore the previous volume even if restart fails or shutdown begins (backend spec §§5, 11).
pub fn silent_restart() -> Result<()> {
    // Subscribe before the restart so a fast source replacement is not missed.
    let events = watch::subscribe();
    let initial = source_volume().ok();
    let mut original = initial.unwrap_or(100);
    let mut fade = Fade::default();

    let result = (|| {
        if let Some(initial) = initial {
            match fade.ramp((0..5).rev().map(|n| initial * n / 5), initial, FADE_DOWN_STEP) {
                Ok(Some(user_volume)) => {
                    original = user_volume;
                    fade.last_write = None;
                }
                Ok(None) => {}
                Err(error) => eprintln!("[sonar] silent restart fade down: {error:#}"),
            }
        }
        restart_service()?;
        fade.mute_on_appearance(events.as_ref().ok())?;
        thread::sleep(Duration::from_millis(80));
        if fade.ramp((1..=8).map(|n| original * n / 8), 0, FADE_UP_STEP)?.is_some() {
            fade.last_write = None;
        }
        Ok(())
    })();

    // Try restoration even on restart/fade errors; daemon shutdown joins this worker.
    let restored = fade.restore(original);
    match (result, restored) {
        (Err(error), Err(restore)) => Err(error).context(format!("could not restore Sonar_Mic: {restore:#}")),
        (Err(error), _) | (_, Err(error)) => Err(error),
        _ => Ok(()),
    }
}

fn source_volume() -> Result<u32> {
    let output = command("pactl", &["get-source-volume", SONAR_MIC], PACTL_TIMEOUT)?;
    let token = output
        .split_whitespace()
        .find_map(|part| part.strip_suffix('%'))
        .context("missing Sonar_Mic volume percentage")?;
    Ok(token.parse::<u32>().context("invalid Sonar_Mic volume percentage")?.min(200))
}

fn set_source_volume(pct: u32, timeout: Duration) -> Result<()> {
    command("pactl", &["set-source-volume", SONAR_MIC, &format!("{pct}%")], timeout)?;
    Ok(())
}

#[derive(Default)]
struct Fade {
    // A timed-out pactl may have applied the requested volume before it exited.
    last_write: Option<(u32, u32)>,
}

impl Fade {
    fn ramp(&mut self, steps: impl Iterator<Item = u32>, mut expected: u32, delay: Duration) -> Result<Option<u32>> {
        for pct in steps {
            let current = source_volume()?;
            if current != expected {
                return Ok(Some(current));
            }
            let pct = pct.min(100);
            self.last_write = Some((expected, pct));
            set_source_volume(pct, PACTL_TIMEOUT)?;
            self.last_write = Some((pct, pct));
            expected = pct;
            thread::sleep(delay);
        }
        Ok(None)
    }

    fn mute_on_appearance(&mut self, subscription: Option<&Subscription>) -> Result<()> {
        let deadline = Instant::now() + APPEARANCE_TIMEOUT;
        thread::sleep(Duration::from_millis(20));
        // A timed-out mute may have taken effect; retain recovery ownership of 0%.
        self.last_write = Some((self.last_write.map_or(0, |(_, last)| last), 0));
        let mut mute = set_source_volume(0, MUTE_TIMEOUT);
        while mute.is_err() {
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero() || !subscription.is_some_and(|sub| sub.events.recv_timeout(wait).is_ok()) {
                break;
            }
            let timeout = deadline.saturating_duration_since(Instant::now()).min(MUTE_TIMEOUT);
            // The command runner rounds to milliseconds; zero would disable its timeout.
            if timeout < Duration::from_millis(1) {
                break;
            }
            mute = set_source_volume(0, timeout);
        }
        mute.context("could not mute Sonar_Mic after restart")?;
        self.last_write = Some((0, 0));
        Ok(())
    }

    fn restore(&self, pct: u32) -> Result<()> {
        if let Some((before, attempted)) = self.last_write {
            // Do not replace a manual volume change that happened during the fade.
            if let Ok(current) = source_volume() {
                if current == pct || (current != before && current != attempted) {
                    return Ok(());
                }
            }
            set_source_volume(pct, PACTL_TIMEOUT)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::fingerprint;

    #[test]
    fn fingerprint_matches_stable_fnv1a_vectors() {
        assert_eq!(fingerprint(""), "cbf29ce484222325");
        assert_eq!(fingerprint("hello"), "a430d84680aabd0b");
    }
}
