use std::{path::PathBuf, time::Duration};

use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use majorframe::{agent, config::Config, status};

/// A processor scheduler for the machines of a virtax worker.
#[derive(Parser)]
#[command(version)]
struct Args {
    #[command(subcommand)]
    command: Command,
    /// Where the running agent keeps its status.
    #[arg(long, global = true, default_value = status::PATH)]
    status: PathBuf,
}

#[derive(Subcommand)]
enum Command {
    /// Schedule this host's machines until stopped (as root, with VIRTAX_API and VIRTAX_API_KEY set).
    Run {
        /// The settings, in TOML; without it, every tenant is due the same.
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Look at who has the processors now, and change nothing: with this scheduler or without it (as root, like run).
    Look {
        #[arg(long)]
        config: Option<PathBuf>,
        /// For how many seconds.
        #[arg(long, default_value_t = 2)]
        seconds: u64,
    },
    /// Show who has the processors, once a second, while the scheduler runs.
    Top,
    /// Show it once.
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Args::parse();
    match args.command {
        Command::Run { config } => {
            // SAFETY: a system call that takes and changes nothing.
            ensure!(
                unsafe { libc::geteuid() } == 0,
                "majorframe run must be root: it loads a scheduler into the kernel"
            );
            agent::run(Config::read(config.as_deref())?, &args.status).await
        }
        Command::Look { config, seconds } => {
            let status = agent::look(&Config::read(config.as_deref())?, Duration::from_secs(seconds)).await?;
            print!("{}", status::draw(&status));
            Ok(())
        }
        Command::Top => loop {
            let status = status::read(&args.status)?;
            print!("\x1b[H\x1b[2J{}", status::draw(&status));
            tokio::time::sleep(Duration::from_secs(1)).await;
        },
        Command::Status { json } => {
            let status = status::read(&args.status)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                print!("{}", status::draw(&status));
            }
            Ok(())
        }
    }
}
