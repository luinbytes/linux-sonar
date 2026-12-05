use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use directories::BaseDirs;

fn home_dir() -> io::Result<PathBuf> {
    BaseDirs::new()
        .map(|dirs| dirs.home_dir().to_owned())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "could not resolve home directory"))
}

/// Legacy per-user configuration directory, independent of XDG overrides (backend spec §4).
pub fn config_dir() -> io::Result<PathBuf> {
    Ok(home_dir()?.join(".config/sonar-mixer"))
}

/// App-name routing preferences (backend spec §2).
pub fn routing_prefs() -> io::Result<PathBuf> {
    Ok(config_dir()?.join("routing.json"))
}

/// Unattenuated Game/Chat volumes (backend spec §3).
pub fn chatmix_base() -> io::Result<PathBuf> {
    Ok(config_dir()?.join("chatmix-base.json"))
}

/// Effects, state, and custom presets (backend spec §4).
pub fn mic_effects() -> io::Result<PathBuf> {
    Ok(config_dir()?.join("mic-effects.json"))
}

/// Generated filter-chain configuration consumed by the mic unit (backend spec §4).
pub fn mic_filter_chain() -> io::Result<PathBuf> {
    Ok(config_dir()?.join("mic-filter-chain.conf"))
}

/// Daemon live auto-tune status (backend spec §§4–6).
pub fn live_status() -> io::Result<PathBuf> {
    Ok(home_dir()?.join(".cache/sonar-mixer/live-status.json"))
}

/// Installed keystroke cues played when the mic input switches (install.sh copies assets/sounds here).
pub fn sounds_dir() -> io::Result<PathBuf> {
    Ok(home_dir()?.join(".local/share/sonar-mixer/sounds"))
}

/// Publish a complete file with a same-directory rename (backend spec §11).
/// Callers doing read-modify-write must separately serialize that transaction.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    loop {
        let suffix = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".sonar-mixer-{}-{suffix}.tmp", std::process::id()));
        // A stale file or concurrent writer must not be opened or removed by this writer.
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let result = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = result.and_then(|()| fs::rename(&temp, path));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        return result;
    }
}
