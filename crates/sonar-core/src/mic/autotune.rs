use std::{
    fs,
    io::{self, Read},
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::paths;

use super::{
    Effects,
    effects::{MicConfig, update_effects},
    input, service,
};

const SAMPLE_RATE: usize = 48_000;
const WINDOW_SAMPLES: usize = SAMPLE_RATE / 10;
const WINDOW_BYTES: usize = WINDOW_SAMPLES * 2;
const MIN_CAPTURE_BYTES: usize = SAMPLE_RATE / 2;
const VOICE_SPREAD_DB: f64 = 10.0;
const STOP_POLL: Duration = Duration::from_millis(50);

/// Measurement targets and timing (backend spec §6).
pub const TARGET_NOISE_DB: f64 = -55.0;
pub const TARGET_VOICE_DB: f64 = -16.0;
pub const TARGET_PEAK_DB: f64 = -6.0;
pub const GATE_HEADROOM_DB: f64 = 6.0;
pub const SAMPLE: Duration = Duration::from_secs(2);
pub const INTERVAL: Duration = Duration::from_secs(4);
pub const HISTORY_LEN: usize = 5;
pub const WARMUP_SAMPLES: usize = 3;
pub const COOLDOWN: Duration = Duration::from_secs(60);
pub const ACTION_TOAST: Duration = Duration::from_secs(4);
pub const SILENCE_SAMPLE: Duration = Duration::from_millis(500);
pub const STEP_CAPS: [(&str, f64); 4] = [
    ("gate.threshold_db", 2.0),
    ("rnnoise.threshold", 3.0),
    ("compressor.threshold_db", 2.0),
    ("compressor.makeup_db", 1.5),
];

/// A raw or averaged measurement (backend spec §6).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measurement {
    pub noise_db: f64,
    pub voice_db: f64,
    pub peak_db: f64,
    pub has_voice: bool,
}

/// One effect-field change and its short status reason (backend spec §6).
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub key: &'static str,
    pub value: Value,
    pub reason: &'static str,
}

/// Live-status cache schema. Optional fields are absent when they do not apply (backend spec §6).
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveStatus {
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warming_up: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warmup_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warmup_total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub noise_db: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_db: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peak_db: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_voice: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cooldown_remain: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_action: Option<String>,
}

/// Capture 48 kHz mono s16le on the active input with a hard timeout. Compute
/// noise/voice/peak from 100 ms RMS windows; return `None` without enough usable audio
/// (backend spec §§6, 11).
pub fn sample(duration: Duration) -> Result<Option<Measurement>> {
    capture(input::active_target()?, duration, None)
}

fn capture(target: &str, duration: Duration, stop: Option<&AtomicBool>) -> Result<Option<Measurement>> {
    let limit = usize::try_from(duration.as_nanos() * (SAMPLE_RATE * 2) as u128 / 1_000_000_000)
        .context("mic sample duration too long")?;
    if limit < MIN_CAPTURE_BYTES || stop.is_some_and(stopped) {
        return Ok(None);
    }
    let deadline = Instant::now()
        .checked_add(duration.saturating_add(Duration::from_secs(1)))
        .context("mic sample duration too long")?;
    // A Unix socket gives the parent's reads a timeout without a blocked reader thread.
    let (mut reader, writer) = UnixStream::pair()?;
    let mut child = Command::new("parec")
        .args(["--device", target, "--format=s16le", "--rate=48000", "--channels=1", "--raw"])
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(writer))
        .stderr(Stdio::null())
        .spawn()
        .context("start parec")?;

    let rms = read_rms(&mut reader, limit, deadline, stop);
    // Reap even if the stream is unavailable, times out, or the daemon is stopping.
    let _ = child.kill();
    child.wait().context("reap parec")?;
    Ok(rms?.map(measure_rms))
}

fn read_rms(
    reader: &mut UnixStream,
    limit: usize,
    deadline: Instant,
    stop: Option<&AtomicBool>,
) -> Result<Option<Vec<f64>>> {
    let mut buf = [0; WINDOW_BYTES];
    let mut filled = 0;
    let mut total = 0;
    let mut rms = Vec::with_capacity((limit / WINDOW_BYTES).min(SAMPLE.as_millis() as usize / 100));
    while total < limit {
        if stop.is_some_and(stopped) {
            return Ok(None);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        reader.set_read_timeout(Some(if stop.is_some() { remaining.min(STOP_POLL) } else { remaining }))?;
        let wanted = (limit - total).min(WINDOW_BYTES - filled).min(4096);
        let count = match reader.read(&mut buf[filled..filled + wanted]) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if matches!(
                error.kind(),
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) => continue,
            Err(error) => return Err(error).context("read parec audio"),
        };
        total += count;
        filled += count;
        if filled == WINDOW_BYTES {
            let squares: u64 = buf.chunks_exact(2).map(|word| {
                let sample = i32::from(i16::from_le_bytes([word[0], word[1]]));
                (sample * sample) as u64
            }).sum();
            rms.push((squares as f64 / WINDOW_SAMPLES as f64).sqrt());
            filled = 0;
        }
    }
    Ok((total >= MIN_CAPTURE_BYTES).then_some(rms))
}

fn measure_rms(mut windows: Vec<f64>) -> Measurement {
    // read_rms requires 250 ms, so this always has at least two complete windows.
    let count = windows.len();
    windows.sort_unstable_by(f64::total_cmp);
    let low = (count / 4).max(1);
    let high = (count / 3).max(1);
    let noise_db = rms_db(windows[..low].iter().sum::<f64>() / low as f64);
    let voice_db = rms_db(windows[count - high..].iter().sum::<f64>() / high as f64);
    let peak_db = rms_db(windows[count - 1]);
    Measurement { noise_db, voice_db, peak_db, has_voice: voice_db - noise_db > VOICE_SPREAD_DB }
}

fn rms_db(rms: f64) -> f64 {
    if rms < 1.0 { -100.0 } else { 20.0 * (rms / 32768.0).log10() }
}

/// Average measurements and take a strict majority for voice activity; `None` for
/// an empty history (backend spec §6).
pub fn average_samples(history: &[Measurement]) -> Option<Measurement> {
    if history.is_empty() {
        return None;
    }
    let (mut noise, mut voice, mut peak, mut voiced) = (0.0, 0.0, 0.0, 0);
    for measurement in history {
        noise += measurement.noise_db;
        voice += measurement.voice_db;
        peak += measurement.peak_db;
        voiced += measurement.has_voice as usize;
    }
    let count = history.len() as f64;
    Some(Measurement {
        noise_db: noise / count,
        voice_db: voice / count,
        peak_db: peak / count,
        has_voice: voiced > history.len() / 2,
    })
}

/// Compute ordered, capped changes from the current effects and a measurement
/// (backend spec §6).
pub fn plan_changes(current: &Effects, measurement: &Measurement) -> Vec<Change> {
    let [(gate_key, gate_cap), (rnnoise_key, rnnoise_cap), (peak_key, peak_cap), (makeup_key, makeup_cap)] = STEP_CAPS;
    let mut changes = Vec::new();
    let mut push = |key, value, reason| changes.push(Change { key, value, reason });
    for (enabled, key, reason) in [
        (current.rnnoise.enabled, "rnnoise.enabled", "enable rnnoise"),
        (current.gate.enabled, "gate.enabled", "enable gate"),
        (current.compressor.enabled, "compressor.enabled", "enable comp"),
    ] {
        if !enabled {
            push(key, Value::Bool(true), reason);
        }
    }

    let gate_target = (measurement.noise_db + GATE_HEADROOM_DB).clamp(-80.0, -10.0);
    let gate_current = current.gate.threshold_db;
    let gate_delta = gate_target - gate_current;
    if gate_delta.abs() > 4.0 {
        let gate_next = gate_current + (gate_delta * 0.3).clamp(-gate_cap, gate_cap);
        if (gate_next - gate_current).abs() >= 0.5 {
            push(gate_key, rounded_db(gate_next).into(), "gate");
        }
    }

    let rnnoise = current.rnnoise.threshold;
    if measurement.noise_db > TARGET_NOISE_DB + 8.0 && rnnoise < 80.0 {
        push(rnnoise_key, (rnnoise + rnnoise_cap).min(85.0).round_ties_even().into(), "noisy");
    } else if measurement.noise_db < TARGET_NOISE_DB - 8.0 && rnnoise > 35.0 {
        push(rnnoise_key, (rnnoise - rnnoise_cap).max(30.0).round_ties_even().into(), "clean");
    }

    if measurement.has_voice {
        let voice_delta = TARGET_VOICE_DB - measurement.voice_db;
        if voice_delta.abs() > 3.0 {
            let current = current.compressor.makeup_db;
            let next = (current + (voice_delta * 0.3).clamp(-makeup_cap, makeup_cap)).clamp(0.0, 24.0);
            if (next - current).abs() >= 0.5 {
                push(makeup_key, rounded_db(next).into(), "level");
            }
        }
        if measurement.peak_db > TARGET_PEAK_DB + 4.0 {
            let current = current.compressor.threshold_db;
            let next = (current - peak_cap).max(-60.0);
            if (next - current).abs() >= 0.5 {
                push(peak_key, rounded_db(next).into(), "peaky");
            }
        }
    }
    changes
}

fn rounded_db(value: f64) -> f64 {
    let scaled = value * 10.0;
    // Multiplication can produce an artificial tie; check its error before rounding.
    let rounded = if scaled.fract().abs() == 0.5 {
        let error = value.mul_add(10.0, -scaled);
        if error < 0.0 { scaled.floor() }
        else if error > 0.0 { scaled.ceil() }
        else { scaled.round_ties_even() }
    } else {
        scaled.round_ties_even()
    };
    rounded / 10.0
}

/// Persist changes without dropping other settings and reload the filter chain
/// silently (backend spec §§5–6, 11).
pub fn apply_changes(changes: &[Change]) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    update_effects(|effects| apply_effect_changes(effects, changes))?;
    service::silent_restart()
}

fn apply_effect_changes(effects: &mut Effects, changes: &[Change]) -> Result<()> {
    for change in changes {
        let boolean = || change.value.as_bool().with_context(|| format!("{} requires a boolean", change.key));
        let number = || change.value.as_f64().with_context(|| format!("{} requires a number", change.key));
        match change.key {
            "rnnoise.enabled" => effects.rnnoise.enabled = boolean()?,
            "gate.enabled" => effects.gate.enabled = boolean()?,
            "compressor.enabled" => effects.compressor.enabled = boolean()?,
            "gate.threshold_db" => effects.gate.threshold_db = number()?,
            "rnnoise.threshold" => effects.rnnoise.threshold = number()?,
            "compressor.threshold_db" => effects.compressor.threshold_db = number()?,
            "compressor.makeup_db" => effects.compressor.makeup_db = number()?,
            _ => bail!("unknown auto-tune field: {}", change.key),
        }
    }
    Ok(())
}

/// Read the daemon's status; a missing file means no published status (backend spec §5).
pub fn read_status() -> Result<Option<LiveStatus>> {
    let path = paths::live_status()?;
    let data = match fs::read(&path) {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
    };
    serde_json::from_slice(&data).with_context(|| format!("parse {}", path.display())).map(Some)
}

/// Atomically publish live auto-tune status for the UI (backend spec §5).
pub fn write_status(status: &LiveStatus) -> Result<()> {
    let path = paths::live_status()?;
    paths::atomic_write(&path, &serde_json::to_vec(status)?)
        .with_context(|| format!("write {}", path.display()))
}

/// While enabled, measure after warm-up, replace any pending plan, require a fresh
/// silent sample before applying, and observe cooldown and shutdown (backend spec §§6, 11).
pub fn run_loop(stop: Arc<AtomicBool>) {
    let mut history = Vec::with_capacity(HISTORY_LEN);
    let mut active_key = None;
    let mut cooldown_until = None;

    while !stopped(&stop) {
        let config = match MicConfig::load() {
            Ok(config) => config,
            Err(error) => {
                eprintln!("[sonar-daemon] live auto-tune settings: {error:#}");
                wait(&stop, Duration::from_secs(2));
                continue;
            }
        };
        if !config.state.live_enabled {
            if active_key.take().is_some() {
                publish(&LiveStatus::default());
            }
            wait(&stop, Duration::from_secs(2));
            continue;
        }
        let key = input::configured_key(&config);
        if active_key != Some(key) {
            if active_key.is_none() {
                println!("[sonar-daemon] live auto-tune: enabled");
            }
            active_key = Some(key);
            history.clear();
            cooldown_until = None;
        }

        let captured = input::resolve_target(key).and_then(|target| {
            capture(target, SAMPLE, Some(&stop)).map(|sample| sample.map(|sample| (target, sample)))
        });
        if stopped(&stop) {
            break;
        }
        let Some((target, measurement)) = report_capture(captured) else {
            publish(&LiveStatus { running: true, error: Some("mic unavailable".into()), ..LiveStatus::default() });
            wait(&stop, Duration::from_secs(3));
            continue;
        };
        if history.len() == HISTORY_LEN {
            history.remove(0);
        }
        history.push(measurement);
        if history.len() < WARMUP_SAMPLES {
            publish(&LiveStatus {
                running: true,
                warming_up: Some(true),
                warmup_count: Some(history.len()),
                warmup_total: Some(WARMUP_SAMPLES),
                ..LiveStatus::default()
            });
            wait(&stop, INTERVAL);
            continue;
        }

        let avg = average_samples(&history).expect("warmed up history is nonempty");
        let now = Instant::now();
        let mut status = LiveStatus {
            running: true,
            warming_up: Some(false),
            noise_db: Some(rounded_db(avg.noise_db)),
            voice_db: Some(rounded_db(avg.voice_db)),
            peak_db: Some(rounded_db(avg.peak_db)),
            has_voice: Some(avg.has_voice),
            cooldown_remain: Some(cooldown_seconds(cooldown_until)),
            ..LiveStatus::default()
        };
        publish(&status);

        // Replace the plan every time; do not reuse an old plan after a missed silence window.
        if cooldown_until.is_none_or(|until| now >= until)
            && !plan_changes(&config.effects, &avg).is_empty()
        {
            let silence = report_capture(capture(target, SILENCE_SAMPLE, Some(&stop)));
            // Sustained voice can have little spread in half a second. Also compare the
            // short sample's loudest window against the longer-term room floor.
            if silence.is_some_and(|m| !m.has_voice && m.peak_db <= avg.noise_db + VOICE_SPREAD_DB)
                && !stopped(&stop)
            {
                match apply_measurement(key, &avg) {
                    Ok(Some(reason)) => {
                        cooldown_until = Some(Instant::now() + COOLDOWN);
                        status.cooldown_remain = Some(COOLDOWN.as_secs());
                        status.last_action = Some(reason.into());
                        publish(&status);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        eprintln!("[sonar-daemon] auto apply error: {error:#}");
                        cooldown_until = Some(Instant::now() + COOLDOWN);
                    }
                }
            }
        }

        if status.last_action.is_some() {
            wait(&stop, ACTION_TOAST);
            if stopped(&stop) {
                break;
            }
            status.last_action = None;
            status.cooldown_remain = Some(cooldown_seconds(cooldown_until));
            publish(&status);
            wait(&stop, INTERVAL.saturating_sub(ACTION_TOAST));
        } else {
            wait(&stop, INTERVAL);
        }
    }
    if active_key.is_some() {
        publish(&LiveStatus::default());
    }
}

fn apply_measurement(key: &str, avg: &Measurement) -> Result<Option<&'static str>> {
    // Use any effect edits made during the silence probe, and don't apply a
    // measurement from a previous input.
    let reason = MicConfig::update(|config| {
        if !config.state.live_enabled || input::configured_key(config) != key {
            return Ok(None);
        }
        let changes = plan_changes(&config.effects, avg);
        apply_effect_changes(&mut config.effects, &changes)?;
        Ok(changes.first().map(|change| change.reason))
    })?;
    if reason.is_some() {
        service::silent_restart()?;
    }
    Ok(reason)
}

fn report_capture<T>(result: Result<Option<T>>) -> Option<T> {
    result.unwrap_or_else(|error| {
        eprintln!("[sonar-daemon] live auto-tune capture: {error:#}");
        None
    })
}

fn cooldown_seconds(until: Option<Instant>) -> u64 {
    until.map_or(0, |until| until.saturating_duration_since(Instant::now()).as_secs())
}

fn publish(status: &LiveStatus) {
    if let Err(error) = write_status(status) {
        eprintln!("[sonar-daemon] live auto-tune status: {error:#}");
    }
}

fn stopped(stop: &AtomicBool) -> bool {
    stop.load(Ordering::Relaxed)
}

fn wait(stop: &AtomicBool, duration: Duration) {
    let end = Instant::now() + duration;
    while !stopped(stop) {
        let remaining = end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        thread::sleep(remaining.min(STOP_POLL));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_complete_window_can_contain_the_only_voice() {
        let (mut reader, mut writer) = UnixStream::pair().unwrap();
        let mut audio = [0; WINDOW_BYTES * 5];
        for sample in audio[WINDOW_BYTES * 4..].chunks_exact_mut(2) {
            sample.copy_from_slice(&i16::MIN.to_le_bytes());
        }
        let rms = thread::scope(|scope| {
            let write = scope.spawn(move || std::io::Write::write_all(&mut writer, &audio));
            let rms = read_rms(
                &mut reader,
                WINDOW_BYTES * 5,
                Instant::now() + Duration::from_secs(1),
                None,
            );
            drop(reader);
            write.join().unwrap().unwrap();
            rms.unwrap().unwrap()
        });
        let measured = measure_rms(rms);
        assert!(measured.has_voice);
        assert_eq!(measured.noise_db, -100.0);
        assert_eq!(measured.peak_db, 0.0);
    }

    #[test]
    fn quiet_sample_does_not_change_compressor_level_or_threshold() {
        let m = Measurement { noise_db: -70.0, voice_db: -35.0, peak_db: -1.0, has_voice: false };
        let changes: Vec<_> = plan_changes(&Effects::default(), &m)
            .into_iter().map(|change| (change.key, change.value)).collect();
        assert_eq!(changes, [
            ("gate.enabled", Value::Bool(true)),
            ("compressor.enabled", Value::Bool(true)),
            ("gate.threshold_db", Value::from(-42.0)),
            ("rnnoise.threshold", Value::from(47.0)),
        ]);
    }
}
