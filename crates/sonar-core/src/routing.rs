use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    path::Path,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Channel, paths, pw::{self, NodeIds, Stream}};

/// Flat routing JSON, indexed by case-sensitive app display name (backend spec §2).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RoutingPrefs(pub BTreeMap<String, Channel>);

impl RoutingPrefs {
    /// Load the preferences; a missing file is empty, invalid data is an error
    /// (backend spec §§2, 11).
    pub fn load() -> Result<Self> {
        Self::load_from(&paths::routing_prefs()?)
    }

    /// Persist the complete map atomically (backend spec §§2, 11).
    pub fn save(&self) -> Result<()> {
        let path = paths::routing_prefs()?;
        let _lock = lock_config(&path)?;
        self.save_to(&path)
    }

    fn load_from(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn save_to(&self, path: &Path) -> Result<()> {
        paths::atomic_write(path, &serde_json::to_vec_pretty(self)?)
            .with_context(|| format!("writing {}", path.display()))
    }
}

pub(crate) fn lock_config(path: &Path) -> Result<File> {
    // Lock a separate inode: atomic_write replaces the destination inode.
    let lock_path = path.with_extension("lock");
    fs::create_dir_all(lock_path.parent().context("config directory missing from path")?)?;
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(&lock_path).with_context(|| format!("opening {}", lock_path.display()))?;
    file.lock().with_context(|| format!("locking {}", lock_path.display()))?;
    Ok(file)
}

/// Display fallback for an unrouted stream; not a daemon policy (backend spec §2).
pub fn default_channel(role: Option<&str>) -> Channel {
    match role {
        Some("Music" | "music") => Channel::Aux,
        Some("Communication" | "communication") => Channel::Chat,
        Some("Movie" | "Video") => Channel::Media,
        _ => Channel::Game,
    }
}

/// Change one app preference under a lock (backend spec §§2, 11).
/// Use `pactl move-sink-input` to route; WirePlumber remembers that choice on reconnect.
/// A `target.object` rule can instead inhibit WirePlumber's target restoration.
pub fn save_pref(app_name: &str, channel: Channel) -> Result<()> {
    let path = paths::routing_prefs()?;
    let _lock = lock_config(&path)?;
    let mut prefs = RoutingPrefs::load_from(&path)?;
    prefs.0.insert(app_name.to_owned(), channel);
    prefs.save_to(&path)
}

/// Find the playback stream, save its app preference first, then move it (backend spec §8).
/// For a missing playback stream, report `no playback stream with node id {node_id}`.
pub fn route(node_id: u32, channel: Channel) -> Result<()> {
    let graph = pw::dump()?;
    let stream = pw::streams_from(&graph, &pw::node_ids_from(&graph))
        .into_iter().find(|stream| stream.node_id == node_id)
        .with_context(|| format!("no playback stream with node id {node_id}"))?;
    save_pref(&stream.app_name, channel)?;
    pw::move_stream(node_id, channel)
}

/// Move streams with a saved preference that differs from their actual channel.
/// Return the number of successful moves (backend spec §7).
pub fn enforce_once(ids: &NodeIds, prefs: &RoutingPrefs) -> Result<usize> {
    if prefs.0.is_empty() {
        return Ok(0);
    }
    enforce_streams(pw::active_streams(ids)?, prefs, || false)
}

pub(crate) fn enforce_streams(
    streams: Vec<Stream>,
    prefs: &RoutingPrefs,
    stopped: impl Fn() -> bool,
) -> Result<usize> {
    let mut moves = streams.into_iter().filter_map(|stream| {
        let channel = *prefs.0.get(&stream.app_name)?;
        (stream.channel != Some(channel)).then_some((stream.node_id, channel))
    }).peekable();
    if moves.peek().is_none() || stopped() {
        return Ok(0);
    }
    let indices = pw::sink_input_map()?;
    let mut moved = 0;
    for (node_id, channel) in moves.take_while(|_| !stopped()) {
        match pw::move_with_map(node_id, channel, &indices) {
            Ok(()) => moved += 1,
            Err(error) => eprintln!("{error:#}"),
        }
    }
    Ok(moved)
}

pub(crate) fn resolve_app_name<'a>(get: impl Fn(&str) -> &'a Value) -> String {
    if matches!(pw::text(get("application.process.binary")), Some("electron" | "electron40")) {
        let pid = get("application.process.id");
        if let Some(pid) = pid.as_u64().or_else(|| pid.as_str()?.parse().ok()) {
            if let Some(app) = electron_app_name(pid) {
                return app;
            }
        }
    }
    ["application.name", "node.description", "media.name", "node.name"]
        .into_iter().find_map(|key| pw::text(get(key))).unwrap_or("Unknown").to_owned()
}

fn electron_app_name(pid: u64) -> Option<String> {
    if let Some(dirs) = directories::BaseDirs::new() {
        if let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline")) {
            let data_dir = dirs.home_dir().join(".config/equibop");
            let arg = format!("--user-data-dir={}", data_dir.display());
            if cmdline.split(|&byte| byte == 0).any(|item| item == arg.as_bytes()) {
                return Some("Equibop".to_owned());
            }
        }
    }
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let parent: u64 = status.lines().find_map(|line| line.strip_prefix("PPid:"))?.trim().parse().ok()?;
    let cmdline = fs::read(format!("/proc/{parent}/cmdline")).ok()?;
    let cmdline = String::from_utf8_lossy(&cmdline);
    cmdline.match_indices("/usr/").find_map(|(index, prefix)| {
        let path = &cmdline[index + prefix.len()..];
        let path = path.strip_prefix("lib/").or_else(|| path.strip_prefix("share/"))?;
        let segment = path.split(|c: char| c == '/' || c == '\0' || c.is_whitespace()).next()?;
        (!segment.is_empty() && !segment.to_ascii_lowercase().contains("electron"))
            .then(|| title_app(segment))
    })
}

fn title_app(segment: &str) -> String {
    let mut name = String::with_capacity(segment.len());
    let mut previous_cased = false;
    for c in segment.chars() {
        if c == '-' {
            name.push(' ');
        } else if previous_cased {
            name.extend(c.to_lowercase());
        } else {
            name.extend(c.to_uppercase());
        }
        previous_cased = c.is_lowercase() || c.is_uppercase();
    }
    name
}
