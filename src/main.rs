mod config;
mod filter;
mod immich;
mod sync;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use tokio::signal::unix::{SignalKind, signal};
use tracing::{error, info};

use config::Config;
use immich::Immich;

#[derive(Parser)]
#[command(version, about = "Keeps Immich albums in sync with search rules")]
struct Args {
    #[arg(long, env = "CONFIG_FILE", default_value = "/config/albums.toml")]
    config: PathBuf,
    #[arg(long, env = "IMMICH_URL", default_value = "http://immich_server:2283")]
    immich_url: String,
    #[arg(long, env = "IMMICH_API_KEY", hide_env_values = true)]
    api_key: Option<String>,
    #[arg(long, env = "IMMICH_API_KEY_FILE", conflicts_with = "api_key")]
    api_key_file: Option<PathBuf>,
    #[arg(long, env = "HEALTH_FILE", default_value = "/tmp/last-success")]
    health_file: PathBuf,
    /// Run a single sync and exit.
    #[arg(long)]
    once: bool,
    /// Log what would change without touching albums.
    #[arg(long, env = "DRY_RUN")]
    dry_run: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Validate the config file and exit.
    Check,
    /// Print the JSON schema of the config file.
    Schema,
    /// Exit with 0 if the last successful sync is younger than max_age.
    Healthcheck {
        #[arg(long, default_value = "25h", value_parser = humantime::parse_duration)]
        max_age: Duration,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_target(false)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();

    match run(Args::parse()).await {
        Ok(code) => code,
        Err(e) => {
            error!("{e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<ExitCode> {
    match args.command {
        Some(Command::Schema) => {
            let schema = schemars::schema_for!(Config);
            println!("{}", serde_json::to_string_pretty(&schema)?);
            return Ok(ExitCode::SUCCESS);
        }
        Some(Command::Check) => {
            let config = Config::load(&args.config)?;
            info!("{} albums, config OK", config.albums.len());
            return Ok(ExitCode::SUCCESS);
        }
        Some(Command::Healthcheck { max_age }) => {
            return Ok(healthcheck(&args.health_file, max_age));
        }
        None => {}
    }

    let api_key = match (&args.api_key, &args.api_key_file) {
        (Some(k), _) => k.clone(),
        (None, Some(path)) => std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?
            .trim()
            .to_owned(),
        (None, None) => anyhow::bail!("set IMMICH_API_KEY or IMMICH_API_KEY_FILE"),
    };
    let immich = Immich::new(&args.immich_url, &api_key)?;

    let config = Config::load(&args.config)?;
    if args.once {
        let summary = sync::run(&immich, &config, args.dry_run).await?;
        info!(
            ok = summary.albums_ok,
            failed = summary.albums_failed,
            "done"
        );
        return Ok(if summary.albums_failed == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }

    let mut sigterm = signal(SignalKind::terminate())?;
    let shutdown = async move {
        tokio::select! {
            _ = sigterm.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    };
    tokio::pin!(shutdown);

    let interval = config.sync.interval;
    if !config.sync.start_delay.is_zero() {
        info!(
            "waiting {} before the first sync",
            humantime::format_duration(config.sync.start_delay)
        );
        tokio::select! {
            _ = tokio::time::sleep(config.sync.start_delay) => {}
            _ = &mut shutdown => return Ok(ExitCode::SUCCESS),
        }
    }

    let mut config = config;
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = &mut shutdown => {
                info!("shutting down");
                return Ok(ExitCode::SUCCESS);
            }
        }

        match Config::load(&args.config) {
            Ok(c) => config = c,
            Err(e) => error!("{e:#}, keeping the previous config"),
        }

        let result = tokio::select! {
            r = sync::run(&immich, &config, args.dry_run) => r,
            _ = &mut shutdown => {
                info!("shutting down during sync");
                return Ok(ExitCode::SUCCESS);
            }
        };
        match result {
            Ok(s) if s.albums_failed == 0 => {
                info!(ok = s.albums_ok, "sync finished");
                if let Err(e) = std::fs::write(&args.health_file, "") {
                    error!("cannot write {}: {e}", args.health_file.display());
                }
            }
            Ok(s) => error!(
                ok = s.albums_ok,
                failed = s.albums_failed,
                "sync finished with errors"
            ),
            Err(e) => error!("sync failed: {e:#}"),
        }
        info!("next sync in {}", humantime::format_duration(interval));
    }
}

fn healthcheck(path: &PathBuf, max_age: Duration) -> ExitCode {
    let age = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok());
    match age {
        Some(age) if age <= max_age => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
