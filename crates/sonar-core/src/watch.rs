use std::sync::mpsc::Receiver;

use anyhow::Result;

/// An invalidation of the cached audio graph (backend spec §11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphEvent {
    Changed,
}

/// Start `pactl subscribe` and coalesce event bursts into graph invalidations.
/// The subscriber owns its lifetime; dropping the receiver stops its child process
/// (backend spec §11; UI spec §2).
pub fn subscribe() -> Result<Receiver<GraphEvent>> {
    todo!()
}
