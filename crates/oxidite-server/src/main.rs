use anyhow::Result;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

fn handle_cli_subcommand() -> Result<bool> {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        return Ok(false);
    };
    match cmd.as_str() {
        "token" => {
            if let Ok(explicit) = std::env::var("OXIDITE_TOKEN")
                && !explicit.trim().is_empty()
            {
                println!("{}", explicit.trim());
                return Ok(true);
            }
            let path = oxidite_server::runner::resolved_token_file_path();
            let (tok, created) = oxidite_server::runner::load_or_create_persisted_token(&path)?;
            if created {
                eprintln!("Created new persistent gateway token at {}", path.display());
            }
            println!("{tok}");
            Ok(true)
        }
        "rotate-token" => {
            let path = oxidite_server::runner::resolved_token_file_path();
            let tok = oxidite_server::runner::rotate_persisted_token(&path)?;
            println!("Rotated persistent gateway token at {}:", path.display());
            println!("{tok}");
            println!(
                "Existing paired devices (od1. + Local Vault PIN) remain valid. Restart oxidited for the new master token to take effect."
            );
            Ok(true)
        }
        "-h" | "--help" | "help" => {
            println!("oxidited {}", env!("CARGO_PKG_VERSION"));
            println!();
            println!("Usage:");
            println!("  oxidited                Start the Oxidite session gateway");
            println!("  oxidited token          Print the persistent gateway bootstrap token");
            println!("  oxidited rotate-token   Rotate gateway.token (keeps paired devices valid)");
            Ok(true)
        }
        other => {
            anyhow::bail!("Unknown command '{other}'. Run `oxidited --help` for usage.");
        }
    }
}

fn main() -> Result<()> {
    // Load optional `.env` before spinning up Tokio worker threads (safe single-threaded env mutation).
    oxidite_server::runner::load_dotenv_from_default_locations();

    if handle_cli_subcommand()? {
        return Ok(());
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(run_server())
}

async fn run_server() -> Result<()> {
    let default_log_dir = std::env::var_os("OXIDITE_DATA_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|h| std::path::Path::new(&h).join(".oxidite"))
        })
        .map_or_else(|| std::path::PathBuf::from("logs"), |d| d.join("logs"));
    let log_dir = std::env::var_os("OXIDITE_LOG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or(default_log_dir);
    let _ = std::fs::create_dir_all(&log_dir);
    let (file_layer, _log_guard) = match tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("oxidited.log")
        .build(&log_dir)
    {
        Ok(appender) => {
            let (non_blocking, guard) = tracing_appender::non_blocking(appender);
            let layer = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(non_blocking);
            (Some(layer), Some(guard))
        }
        Err(err) => {
            eprintln!(
                "Warning: file logging disabled for {}: {err}",
                log_dir.display()
            );
            (None, None)
        }
    };

    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(file_layer)
        .init();

    oxidite_server::runner::run_cli_from_env().await
}
