use anyhow::Result;

/// Wait for Sonar sinks, enforce saved routing on graph changes, run HID and live
/// auto-tune workers, then stop and join them on SIGINT/SIGTERM (backend spec §§7, 11).
pub fn run() -> Result<()> {
    todo!()
}
