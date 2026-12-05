use std::{
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, ensure};

use crate::pw::command;

use super::{effects::MicConfig, service};

const PACTL_TIMEOUT: Duration = Duration::from_secs(5);
const REMAP_CACHE_TTL: Duration = Duration::from_secs(10);
static REMAP_LAST_SEEN: Mutex<Option<Instant>> = Mutex::new(None);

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
    Ok(configured_key(&MicConfig::load()?))
}

pub(super) fn configured_key(config: &MicConfig) -> &'static str {
    INPUT_TARGETS
        .iter()
        .find_map(|&(key, _)| (key == config.state.mic_input).then_some(key))
        .unwrap_or(DEFAULT_INPUT_KEY)
}

/// Resolve the saved key and ensure the remap source exists if required (backend spec §4).
pub fn active_target() -> Result<&'static str> {
    resolve_target(active_key()?)
}

pub(super) fn resolve_target(key: &'static str) -> Result<&'static str> {
    let target = target_for_key(key).with_context(|| format!("unknown mic input: {key}"))?;
    if target == HYPERX_MONO_TARGET {
        ensure_hyperx_mono_source()?;
    }
    Ok(target)
}

/// Make the left channel of the stereo QuadCast available as a mono Pulse source.
/// Verify the module load rather than swallowing failure (backend spec §§4, 11).
pub fn ensure_hyperx_mono_source() -> Result<()> {
    ensure_hyperx_mono_source_inner(true)
}

fn ensure_hyperx_mono_source_inner(use_cache: bool) -> Result<()> {
    let mut last_seen = REMAP_LAST_SEEN
        .lock()
        .map_err(|_| anyhow!("HyperX mono source lock poisoned"))?;
    // Expire the cache so unplugging the mic or restarting Pulse cannot stale it indefinitely.
    if use_cache && last_seen.is_some_and(|seen| seen.elapsed() < REMAP_CACHE_TTL) {
        return Ok(());
    }
    let sources = list_sources()?;
    ensure!(has_source(&sources, HYPERX_TARGET), "HyperX microphone source is unavailable");
    if !has_source(&sources, HYPERX_MONO_TARGET) {
        let module_index = command(
            "pactl",
            &[
                "load-module",
                "module-remap-source",
                "master=alsa_input.usb-Kingston_HyperX_Quadcast_4110-00.analog-stereo",
                "source_name=sonar_hyperx_mono",
                "source_properties=device.description=HyperX QuadCast Mono",
                "channels=1",
                "channel_map=mono",
                "master_channel_map=front-left",
                "remix=no",
            ],
            PACTL_TIMEOUT,
        ).context("load HyperX mono remap source")?;
        module_index.trim().parse::<u32>().context("invalid HyperX mono module index")?;
    }
    *last_seen = Some(Instant::now());
    Ok(())
}

fn list_sources() -> Result<String> {
    command("pactl", &["list", "short", "sources"], PACTL_TIMEOUT)
}

fn has_source(sources: &str, target: &str) -> bool {
    sources.lines().any(|line| line.split_whitespace().nth(1) == Some(target))
}

/// Validate and persist the input key, regenerate the graph, then restart the mic service.
/// Do not live-relink: a mono/stereo change can crash the instantiated stereo RNNoise
/// plugin (backend spec §§8, 11). A restart error is reported as `failed to restart service: …`.
pub fn set_mic_input(key: &str) -> Result<()> {
    let target = target_for_key(key)
        .context("usage: sonar-mixer --set-mic-input <hyperx|hyperx_mono|arctis>")?;
    if target == HYPERX_MONO_TARGET {
        ensure_hyperx_mono_source_inner(false)?;
    }
    ensure!(has_source(&list_sources()?, target), "microphone source {target} is unavailable");
    let previous = MicConfig::update(|config| {
        Ok(std::mem::replace(&mut config.state.mic_input, key.to_owned()))
    })?;

    // pactl move-source-output reconfigures the channel count mid-stream and can
    // SEGV in RnNoiseStereo::process(); restart to instantiate the right format.
    // Sonar_Mic lingers in the graph so connected clients can survive the restart.
    apply_or_rollback(apply_input, || {
        MicConfig::update(|config| {
            config.state.mic_input = previous;
            Ok(())
        })?;
        apply_input()
    })
}

fn apply_input() -> Result<()> {
    service::write_conf()?;
    service::restart_service()
}

fn apply_or_rollback(
    apply: impl FnOnce() -> Result<()>,
    rollback: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let result = apply();
    if result.is_err() && let Err(error) = rollback() {
        eprintln!("[sonar] restoring previous microphone input: {error:#}");
    }
    result
}

/// Play the soft keystroke cue for `key` into Sonar_Chat (the headset), so you
/// hear which mic is now live. The headset gets the deeper take. Skipped when
/// Chat is muted or the sound isn't installed; never fails the switch itself.
pub fn play_switch_cue(key: &str) {
    let name = if key == "arctis" { "mic-arctis.wav" } else { "mic-hyperx.wav" };
    let Ok(path) = crate::paths::sounds_dir().map(|dir| dir.join(name)) else { return };
    if !path.exists() { return; }
    let muted = command("pactl", &["get-sink-mute", "Sonar_Chat"], PACTL_TIMEOUT)
        .map(|out| !out.to_lowercase().contains("no"))
        .unwrap_or(true);
    if muted { return; }
    let _ = thread::Builder::new().name("sonar-mic-cue".into()).spawn(move || {
        let Ok(mut child) = Command::new("paplay")
            .arg("--device=Sonar_Chat")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else { return };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    thread::sleep(remaining.min(Duration::from_millis(25)));
                }
                Err(_) => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    });
}

#[cfg(test)]
mod tests {
    use super::{anyhow, apply_or_rollback};

    #[test]
    fn input_failure_attempts_rollback_and_preserves_original_error() {
        let mut restored = false;
        let error = apply_or_rollback(
            || Err(anyhow!("switch failed")),
            || {
                restored = true;
                Err(anyhow!("rollback failed"))
            },
        ).unwrap_err();
        assert!(restored);
        assert_eq!(error.to_string(), "switch failed");
    }
}
