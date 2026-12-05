use std::{
    ffi::c_int,
    io::{BufRead, BufReader},
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TrySendError},
    thread,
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
    fn kill(pid: c_int, sig: c_int) -> c_int;
}

/// Start `pactl subscribe` and coalesce event bursts into graph invalidations.
/// The subscriber owns its lifetime and cleans up the child when it detects receiver drop
/// (bounded by a subscription lease and reconnect even when the graph is idle).
pub fn subscribe() -> Result<Receiver<GraphEvent>> {
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new().name("sonar-graph-watch".into())
        .spawn(move || watch(send)).context("starting graph watcher")?;
    Ok(receive)
}

fn watch(send: SyncSender<GraphEvent>) {
    let mut reconnect = false;
    loop {
        let child = Command::new("stdbuf")
            .args(["-oL", "pactl", "subscribe"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
        let connected = match child {
            Ok(child) => watch_child(child, &send, reconnect),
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
        thread::sleep(RETRY);
    }
}

fn watch_child(mut child: Child, send: &SyncSender<GraphEvent>, reconnect: bool) -> bool {
    let stdout = child.stdout.take().expect("pactl stdout is piped");
    thread::scope(|scope| {
        let (event, events) = mpsc::sync_channel(1);
        scope.spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(std::io::Result::ok) {
                if is_graph_event(&line) && event.send(()).is_err() {
                    break;
                }
            }
        });

        // Receiver has no disconnect query, so periodically renew the subscription
        // and invalidate the graph to cover events missed during the reconnect.
        let deadline = Instant::now() + LEASE;
        let mut pending = reconnect.then(|| Instant::now() + DEBOUNCE);
        let connected = loop {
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
            match events.recv_timeout(wake_at.saturating_duration_since(now)) {
                Ok(()) => {
                    pending.get_or_insert_with(|| Instant::now() + DEBOUNCE);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if let Some(deliver_at) = pending {
                        thread::sleep(deliver_at.saturating_duration_since(Instant::now()));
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
