//! The `bembel` binary: `server`, `migrate`, the CLI of the contract and
//! the helpers. See `design/index#components` and `design/contract#cli`.

use std::process::ExitCode;

mod cli;
mod cmd;
#[cfg(test)]
mod docs;
mod ui;

fn main() -> ExitCode {
    let registry = bembel_contract::Registry::standard();
    let matches = cli::command(&registry).get_matches();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("bembel: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(cli::run(&registry, &matches)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("bembel: {}", failure.message);
            ExitCode::from(failure.code)
        }
    }
}
