use std::process::ExitCode;

mod cli;
#[cfg(feature = "gui")]
mod ui;

fn main() -> ExitCode {
    let args = match cli::Cli::from_args() {
        Ok(args) => args,
        Err(code) => return code,
    };
    if let Some(code) = args.run() {
        return code;
    }

    #[cfg(feature = "gui")]
    {
        cli::result_code(ui::run())
    }
    #[cfg(not(feature = "gui"))]
    {
        eprintln!("sonar-mixer was built without GUI support; specify a headless flag");
        ExitCode::FAILURE
    }
}
