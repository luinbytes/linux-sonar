use std::{
    ffi::c_int,
    io,
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

use crate::{Channel, chatmix, mic::autotune, pw::{self, NodeIds}, routing::{self, RoutingPrefs}};

const TICK: Duration = Duration::from_millis(1500);
const FULL_INTERVAL: Duration = Duration::from_secs(15);
const STARTUP_RETRY: Duration = Duration::from_secs(2);

static SIGNALLED: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn signal(signum: c_int, handler: usize) -> usize;
}

extern "C" fn request_stop(_: c_int) {
    SIGNALLED.store(true, Ordering::Relaxed);
}

struct SignalHandlers([Option<(c_int, usize)>; 2]);

impl SignalHandlers {
    fn install() -> Result<Self> {
        let mut handlers = Self([None; 2]);
        SIGNALLED.store(false, Ordering::Relaxed);
        for (index, signum) in [2, 15].into_iter().enumerate() { // Linux SIGINT, SIGTERM
            // Linux represents signal handlers and SIG_ERR as pointer-sized values.
            let previous = unsafe { signal(signum, request_stop as *const () as usize) };
            if previous == usize::MAX {
                return Err(io::Error::last_os_error()).context("installing daemon signal handler");
            }
            handlers.0[index] = Some((signum, previous));
        }
        Ok(handlers)
    }
}

impl Drop for SignalHandlers {
    fn drop(&mut self) {
        for &(signum, previous) in self.0.iter().flatten() {
            unsafe { signal(signum, previous) };
        }
    }
}

fn stopped() -> bool {
    SIGNALLED.load(Ordering::Relaxed)
}

fn wait(duration: Duration) {
    let deadline = Instant::now() + duration;
    while !stopped() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

struct StopWorkers {
    stop: Arc<AtomicBool>,
    hid: thread::Thread,
}

impl Drop for StopWorkers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.hid.unpark();
    }
}

/// Wait for Sonar sinks, enforce saved routing on change and periodic passes,
/// and stop and join the HID and auto-tune workers on SIGINT/SIGTERM (backend spec §§7, 11).
pub fn run() -> Result<()> {
    let _signals = SignalHandlers::install()?;
    println!("[sonar-daemon] waiting for Sonar sinks…");
    let initial_ids = loop {
        if stopped() {
            return Ok(());
        }
        match pw::node_ids() {
            Ok(ids) if ids.get(Channel::Game).is_some() => break ids,
            Ok(_) => {}
            Err(error) => eprintln!("[sonar-daemon] discovering sinks: {error:#}"),
        }
        wait(STARTUP_RETRY);
    };
    if stopped() {
        return Ok(());
    }
    let ids = Arc::new(Mutex::new(initial_ids));
    let stop = Arc::new(AtomicBool::new(false));
    thread::scope(|scope| {
        let shared_ids = Arc::clone(&ids);
        let hid_stop = Arc::clone(&stop);
        let hid = thread::Builder::new().name("sonar-chatmix".into())
            .spawn_scoped(scope, move || chatmix::run_hid_loop(shared_ids, hid_stop, |_, _| {}))
            .context("starting ChatMix worker")?;
        let _workers = StopWorkers { stop: Arc::clone(&stop), hid: hid.thread().clone() };
        thread::Builder::new().name("sonar-autotune".into())
            .spawn_scoped(scope, move || autotune::run_loop(stop))
            .context("starting mic auto-tune worker")?;
        println!("[sonar-daemon] sinks ready, enforcing routing prefs");
        enforce_loop(&ids);
        Ok(())
    })
}

fn enforce_loop(shared_ids: &Mutex<NodeIds>) {
    let mut last_sig = None;
    let mut settle = 0u8;
    let mut last_full: Option<Instant> = None;
    while !stopped() {
        let tick = (|| -> Result<()> {
            let graph = pw::dump();
            let ids = graph.as_ref().map_or_else(|_| NodeIds::default(), |g| pw::node_ids_from(g));
            *shared_ids.lock().unwrap_or_else(|poison| poison.into_inner()) = ids;
            let graph = graph?;
            if stopped() {
                return Ok(());
            }

            let prefs = RoutingPrefs::load()?;
            let sig = (pw::sink_input_signature()?, prefs, ids);
            if last_sig.as_ref() != Some(&sig) {
                settle = 2;
                last_sig = Some(sig);
            }
            let now = Instant::now();
            if settle == 0 && last_full.is_some_and(|time| now.duration_since(time) < FULL_INTERVAL) {
                return Ok(());
            }
            settle = settle.saturating_sub(1);
            last_full = Some(now);
            let (_, prefs, _) = last_sig.as_ref().expect("routing signature was initialized");
            if !prefs.0.is_empty() && !stopped() {
                routing::enforce_streams(pw::streams_from(&graph, &ids), prefs, stopped)?;
            }
            Ok(())
        })();
        if let Err(error) = tick {
            eprintln!("[sonar-daemon] enforcing routing: {error:#}");
        }
        wait(TICK);
    }
}
