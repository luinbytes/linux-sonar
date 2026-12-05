use std::{ffi::OsString, process::ExitCode};

use clap::Parser;
use sonar_core::{Channel, daemon, mic::{input, service}, routing};

const ROUTE_USAGE: &str = "usage: sonar-mixer --route <node-id> <Game|Chat|Media|AUX|VoiceChat>";
const MIC_INPUT_USAGE: &str = "usage: sonar-mixer --set-mic-input <hyperx|hyperx_mono|arctis>";

#[derive(Parser)]
#[command(name = "sonar-mixer", about = "Sonar audio mixer for PipeWire")]
pub struct Cli {
    /// Run routing, hardware ChatMix, and mic auto-tune without opening a window.
    #[arg(long)]
    daemon: bool,
    /// Save the playback app's preference and move its stream to a Sonar sink.
    #[arg(long, num_args = 2, value_names = ["NODE_ID", "CHANNEL"], allow_hyphen_values = true)]
    route: Option<Vec<String>>,
    /// Change the raw mic input and restart the processed source.
    #[arg(long, value_name = "KEY", allow_hyphen_values = true)]
    set_mic_input: Option<String>,
    /// Regenerate the PipeWire mic filter-chain configuration.
    #[arg(long)]
    write_mic_config: bool,
}

impl Cli {
    /// The legacy dispatcher selects the highest-priority exact flag, wherever it
    /// occurs, and takes only that flag's following operands (backend spec §§0, 8).
    pub fn from_args() -> Result<Self, ExitCode> {
        let args: Vec<OsString> = std::env::args_os().collect();
        for (flag, arity, usage) in [
            ("--write-mic-config", 0, None),
            ("--route", 2, Some(ROUTE_USAGE)),
            ("--set-mic-input", 1, Some(MIC_INPUT_USAGE)),
            ("--daemon", 0, None),
        ] {
            if let Some(index) = args.iter().skip(1).position(|arg| arg == flag).map(|i| i + 1) {
                let end = args.len().min(index + 1 + arity);
                let selected = std::iter::once(&args[0]).chain(&args[index..end]);
                return Self::try_parse_from(selected).map_err(|error| match usage {
                    Some(usage) => usage_error(usage),
                    None => clap_error(error),
                });
            }
        }
        Self::try_parse_from(args).map_err(clap_error)
    }

    /// Execute a headless action, returning `None` for a GUI launch (backend spec §8).
    pub fn run(self) -> Option<ExitCode> {
        Some(if self.write_mic_config {
            if let Err(error) = service::write_conf() {
                println!("[sonar-mixer] failed to write mic filter-chain conf: {error:#}");
            }
            // Preserve the legacy ExecStartPre exit contract, even on write failure.
            ExitCode::SUCCESS
        } else if let Some(route) = self.route {
            let [node_id, channel] = route.as_slice() else {
                return Some(usage_error(ROUTE_USAGE));
            };
            let (Ok(node_id), Ok(channel)) = (node_id.parse::<u32>(), channel.parse::<Channel>()) else {
                return Some(usage_error(ROUTE_USAGE));
            };
            result_code(routing::route(node_id, channel))
        } else if let Some(key) = self.set_mic_input {
            if input::target_for_key(&key).is_none() {
                return Some(usage_error(MIC_INPUT_USAGE));
            }
            let result = input::set_mic_input(&key);
            if result.is_ok() {
                println!("mic input → {key}");
            }
            result_code(result)
        } else if self.daemon {
            result_code(daemon::run())
        } else {
            return None;
        })
    }
}

fn usage_error(usage: &str) -> ExitCode {
    eprintln!("{usage}");
    ExitCode::from(2)
}

fn clap_error(error: clap::Error) -> ExitCode {
    let _ = error.print();
    ExitCode::from(error.exit_code() as u8)
}

pub fn result_code(result: anyhow::Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
