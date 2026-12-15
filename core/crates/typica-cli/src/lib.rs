pub mod commands;
pub mod config;
pub mod mcp;
pub mod query;

use clap::Parser;

pub use commands::{Cli, run_cli};
pub use config::CliError;

pub fn run_from_env() -> Result<(), CliError> {
    let cli = Cli::parse();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(run_cli(cli))
}
