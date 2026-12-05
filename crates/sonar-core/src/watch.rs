use std::{
    ffi::{c_int, c_ulong},
    io::{BufRead, BufReader},
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

/// An invalidation of the cached audio graph (backend spec §11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphEvent {
    Changed,
}

const DEBOUNCE: Duration = Duration::from_millis(150);
const RETRY: Duration = Duration::from_millis(250);
const LEASE: Duration = Duration::from_secs(30);

unsafe extern "C" {
    fn getppid() -> c_int;
    fn kill(pid: c_int, sig: c_int) -> c_int;
    fn prctl(option: c_int, ...) -> c_int;
}

/// Owns the watcher and stops it, including its child process, on drop.
pub struct Subscription {
    pub events: Receiver<GraphEvent>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

/// Start `pactl subscribe` and coalesce event bursts into graph invalidations.
pub fn subscribe() -> Result<Subscription> {
    let (send, events) = mpsc::sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker = thread::Builder::new().name("sonar-graph-watch".into())
        .spawn(move || watch(send, &worker_stop)).context("starting graph watcher")?;
    Ok(Subscription { events, stop, worker: Some(worker) })
}

fn watch(send: SyncSender<GraphEvent>, stop: &AtomicBool) {
    let mut reconnect = false;
    while !stop.load(Ordering::Relaxed) {
        let mut command = Command::new("stdbuf");
        command
            .args(["-oL", "pactl", "subscribe"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        // Arm parent-death SIGKILL before exec, then abort if we were already reparented.
        let parent = std::process::id() as c_int;
        unsafe {
            command.pre_exec(move || {
                if prctl(1, 9 as c_ulong, 0 as c_ulong, 0 as c_ulong, 0 as c_ulong) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if getppid() != parent {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                Ok(())
            });
        }
        let child = command.spawn();
        let connected = match child {
            Ok(child) => watch_child(child, &send, reconnect, stop),
            Err(error) => {
                if !reconnect {
                    eprintln!("[sonar-mixer] starting pactl subscribe: {error}");
                }
                invalidate(&send)
            }
        };
        if !connected {
            return;
        }
        reconnect = true;
        let retry_at = Instant::now() + RETRY;
        while !stop.load(Ordering::Relaxed) {
            let delay = retry_at.saturating_duration_since(Instant::now());
            if delay.is_zero() {
                break;
            }
            thread::park_timeout(delay);
        }
    }
}

fn watch_child(mut child: Child, send: &SyncSender<GraphEvent>, reconnect: bool, stop: &AtomicBool) -> bool {
    let stdout = child.stdout.take().expect("pactl stdout is piped");
    thread::scope(|scope| {
        let (event, events) = mpsc::sync_channel(1);
        let watcher = thread::current();
        scope.spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(std::io::Result::ok) {
                if is_graph_event(&line) {
                    match event.try_send(()) {
                        Ok(()) => watcher.unpark(),
                        Err(TrySendError::Full(_)) => {}
                        Err(TrySendError::Disconnected(_)) => break,
                    }
                }
            }
            drop(event);
            watcher.unpark();
        });

        // Invalidate on reconnect to cover changes missed while disconnected.
        let deadline = Instant::now() + LEASE;
        let mut pending = reconnect.then(|| Instant::now() + DEBOUNCE);
        let connected = loop {
            if stop.load(Ordering::Relaxed) {
                break false;
            }
            let now = Instant::now();
            if pending.is_some_and(|time| time <= now) {
                if !invalidate(send) {
                    break false;
                }
                pending = None;
            }
            if now >= deadline {
                break true;
            }
            let wake_at = pending.unwrap_or(deadline).min(deadline);
            match events.try_recv() {
                Ok(()) => {
                    pending.get_or_insert_with(|| Instant::now() + DEBOUNCE);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    // Both the reader and Subscription::drop wake this thread.
                    thread::park_timeout(wake_at.saturating_duration_since(now));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    if pending.is_some() {
                        break invalidate(send);
                    }
                    break true;
                }
            }
        };
        drop(events);
        // Reap the child after killing its group so no writer keeps the pipe open.
        unsafe { kill(-(child.id() as c_int), 9) }; // Linux SIGKILL
        let _ = child.wait();
        connected
    })
}

fn invalidate(send: &SyncSender<GraphEvent>) -> bool {
    !matches!(send.try_send(GraphEvent::Changed), Err(TrySendError::Disconnected(_)))
}

fn is_graph_event(line: &str) -> bool {
    let Some((_, facility)) = line.strip_prefix("Event '").and_then(|s| s.split_once("' on ")) else {
        return false;
    };
    matches!(facility.split_whitespace().next(), Some("sink" | "source" | "sink-input" | "server"))
}
