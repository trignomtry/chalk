//! The `chalk-agent` program: see [`chalk_agent::cli`] for the commands.

use chalk_agent::cli::{self, CliEnv, Cmd};
use std::io::Write;
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match cli::parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(e.code as u8);
        }
    };
    // Help and version need nothing from the machine.
    if matches!(cmd, Cmd::Help | Cmd::Version) {
        let mut out = std::io::stdout();
        cli::execute_without_env(&cmd, &mut out);
        let _ = out.flush();
        return ExitCode::SUCCESS;
    }
    let env = match CliEnv::from_process() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(e.code as u8);
        }
    };
    let mut out = std::io::stdout();
    let result = cli::execute(cmd, &env, &mut out).await;
    let _ = out.flush();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(e.code.clamp(1, 255) as u8)
        }
    }
}
