//! The `vied` binary: parses arguments, starts the async runtime, and runs the editor.
//!
//! All logic lives in the library; `vied::app::run` restores the terminal before returning.

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let args = vied::app::Args::parse();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("vied: could not start the async runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(vied::app::run(args)) {
        Ok(code) => code,
        Err(error) => {
            // The terminal has been restored by now, so stderr is safe to write to.
            eprintln!("vied: {error}");
            ExitCode::FAILURE
        }
    }
}
