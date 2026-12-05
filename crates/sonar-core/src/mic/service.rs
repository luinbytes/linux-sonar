use anyhow::Result;

/// The user unit that invokes `sonar-mixer --write-mic-config` before starting PipeWire.
pub const SERVICE_NAME: &str = "sonar-mic-filterchain.service";

/// Resolve the current input, render the graph, and atomically publish the configuration
/// consumed by the service. Return failures instead of hiding them (backend spec §§4, 11).
pub fn write_conf() -> Result<()> {
    todo!()
}

/// Reset the unit's failed state and restart it, checking the systemctl results
/// (backend spec §§5, 8, 11).
pub fn restart_service() -> Result<()> {
    todo!()
}

/// Fade `Sonar_Mic` to zero, restart, mute on node appearance, settle, and fade up.
/// Restore the previous volume even if restart fails or shutdown begins (backend spec §§5, 11).
pub fn silent_restart() -> Result<()> {
    todo!()
}
