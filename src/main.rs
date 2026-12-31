//! WebScan — turn a document scanner (e.g. Fujitsu ScanSnap iX500) into a
//! network service: load paper, press the physical button, get one PDF per
//! batch, downloadable from a small web UI.

mod api;
mod button;
mod config;
mod jobs;
mod pdf;
mod scanner;
mod state;
mod web;

use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use axum::routing::{get, post};
use clap::Parser;
use tracing_subscriber::EnvFilter;

use crate::button::{MockButtonSource, SaneButtonSource};
use crate::scanner::mock::{MockScanner, MockState};
use crate::scanner::sane::SaneScanner;

const CONFIG_HELP: &str = "\
There is no config file — the only files WebScan writes are the scanned PDFs.
Values resolve in this order (each layer overrides the one before):

  1. built-in defaults
  2. --set KEY=VALUE (repeatable) and WEBSCAN_DEFAULTS=\"k=v;k=v\"
  3. WEBSCAN_* environment variables (full list in the README)
  4. live edits in the web UI — in memory only; a restart returns to 1–3

KEY is a dotted config path, e.g. scan.resolution, scan.mode, scan.source,
scan.format, scan.max_pages, scan.extra_args, scan.page_width_mm,
scan.page_height_mm, server.bind, scanner.device, scanner.scan_timeout_secs,
scanner.probe_timeout_secs, output.dir, output.filename_template,
output.keep_pages, output.pdf_compression, button.enabled, button.option,
button.poll_interval_ms, button.press_delay_ms, button.debounce_ms,
button.require_paper, mock.enabled, mock.pages_per_scan, logging.level.

VALUES: numbers, true/false, null, [a, b] arrays or bare strings.";

#[derive(Parser, Debug)]
#[command(
    name = "webscan",
    version,
    about = "Turn a document scanner (e.g. Fujitsu ScanSnap iX500) into a network service",
    after_help = CONFIG_HELP
)]
struct Cli {
    /// Override a built-in default, e.g. --set scan.resolution=600
    #[arg(long, value_name = "KEY=VALUE")]
    set: Vec<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    // Resolve configuration first so the log level can come from the environment.
    let defaults = config::load(&cli.set)?;
    let cfg = defaults.config.clone();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new(&cfg.logging.level)),
        )
        .with_target(false)
        .init();

    // Mock mode: WEBSCAN_MOCK=1 or --set mock.enabled=true.
    let mock = cfg.mock.enabled;
    let (scanner, button_source, mock_state) = if mock {
        tracing::info!("running in MOCK mode (no hardware required)");
        let ms = MockState::new();
        let scanner = Arc::new(MockScanner::new(ms.clone(), cfg.mock.pages_per_scan));
        let button = Arc::new(MockButtonSource::new(ms.clone()));
        (
            scanner as Arc<dyn scanner::Scanner>,
            button as Arc<dyn button::ButtonSource>,
            Some(ms),
        )
    } else {
        let scanner: Arc<dyn scanner::Scanner> =
            Arc::new(SaneScanner::new(cfg.scanner.probe_timeout_secs));
        let button: Arc<dyn button::ButtonSource> =
            Arc::new(SaneButtonSource::new(scanner.clone()));
        (scanner, button, None)
    };

    let (state, job_rx) = state::AppState::new(defaults, scanner, button_source, mock_state, 200);

    // Ensure the output directory exists (unless mock, where /tmp is used).
    if !mock {
        let dir = &cfg.output.dir;
        if let Err(e) = tokio::fs::create_dir_all(dir).await {
            tracing::error!(error = %e, dir = %dir.display(), "could not create output dir");
        }
    }

    // Spawn the serialised scan worker and the button watcher.
    let worker_state = state.clone();
    tokio::spawn(async move { jobs::run_worker(worker_state, job_rx).await });

    let watcher_state = state.clone();
    tokio::spawn(async move { button::run_button_watcher(watcher_state).await });

    // Build the router.
    let app = Router::new()
        .route("/api/health", get(api::health))
        .route("/api/status", get(api::status))
        .route("/api/scanners", get(api::list_scanners))
        .route("/api/scanners/options", get(api::scanner_options))
        .route("/api/scan", post(api::scan_now))
        .route("/api/jobs", get(api::list_jobs))
        .route("/api/jobs/{id}", get(api::get_job).delete(api::delete_job))
        .route("/api/jobs/{id}/pdf", get(api::get_job_pdf))
        .route("/api/config", get(api::get_config).put(api::update_config))
        .route("/api/config/defaults", get(api::get_config_defaults))
        .route("/api/config/env", get(api::get_config_env))
        .route("/api/simulate-button", post(api::simulate_button))
        .fallback(web::static_handler)
        .with_state(Arc::clone(&state));

    let bind = cfg.server.bind.clone();
    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .map_err(|e| anyhow::anyhow!("failed to bind {bind}: {e}"))?;
    tracing::info!(%bind, mock, "WebScan listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.ok();
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        signal(SignalKind::terminate())
            .expect("install SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => tracing::info!("received SIGINT, shutting down"),
        _ = terminate => tracing::info!("received SIGTERM, shutting down"),
    }
}
