//! Shared application state passed to the HTTP handlers and background tasks.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use anyhow::{Result, anyhow};
use tokio::sync::{RwLock, mpsc};

use crate::button::ButtonSource;
use crate::config::{Config, Defaults};
use crate::jobs::{JobId, JobRequest, JobStatus, JobStore, Trigger};
use crate::scanner::Scanner;
use crate::scanner::mock::MockState;

/// Everything the server and its background tasks share.
pub struct AppState {
    /// Live configuration (editable at runtime via the API; in memory only —
    /// a restart returns to the environment baseline).
    pub config: RwLock<Config>,
    /// The immutable startup baseline (built-in defaults plus the operator's
    /// `--set` / `WEBSCAN_DEFAULTS` and `WEBSCAN_*` overrides) that the UI's
    /// "reset to defaults" restores.
    pub defaults: Defaults,
    /// The scanner backend (SANE or mock).
    pub scanner: Arc<dyn Scanner>,
    /// The button source (SANE sensor polling or mock).
    pub button_source: Arc<dyn ButtonSource>,
    /// Job history / queue.
    pub store: Arc<JobStore>,
    /// Set while a scan is in flight so the button watcher does not contend
    /// for the device.
    pub device_busy: Arc<AtomicBool>,
    /// Channel used to hand jobs to the worker task.
    pub job_tx: mpsc::UnboundedSender<JobRequest>,
    /// Present only in mock mode; used by the "simulate button" endpoint.
    pub mock_state: Option<Arc<MockState>>,
    /// Live status snapshot maintained by the button watcher for the UI.
    pub runtime: Mutex<RuntimeStatus>,
}

/// Mutable status the watcher keeps up to date for the dashboard.
#[derive(Debug, Default, Clone)]
pub struct RuntimeStatus {
    pub device: Option<String>,
    pub button_pressed: Option<bool>,
    pub last_press_at: Option<String>,
    pub sensors: HashMap<String, String>,
    pub sensors_updated_at: Option<String>,
    pub poll_errors: u32,
    pub watcher_active: bool,
}

impl AppState {
    /// Build the state and return it together with the receiver the worker task
    /// should consume.
    pub fn new(
        defaults: Defaults,
        scanner: Arc<dyn Scanner>,
        button_source: Arc<dyn ButtonSource>,
        mock_state: Option<Arc<MockState>>,
        job_cap: usize,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<JobRequest>) {
        let (job_tx, job_rx) = mpsc::unbounded_channel();
        let state = Arc::new(Self {
            config: RwLock::new(defaults.config.clone()),
            defaults,
            scanner,
            button_source,
            store: JobStore::new(job_cap),
            device_busy: Arc::new(AtomicBool::new(false)),
            job_tx,
            mock_state,
            runtime: Mutex::new(RuntimeStatus::default()),
        });
        (state, job_rx)
    }

    /// Create a queued job and hand it to the worker. Returns the new job id.
    pub fn enqueue(&self, trigger: Trigger) -> JobId {
        let job = self.store.create(trigger);
        if self.job_tx.send(JobRequest { job_id: job.id }).is_err() {
            tracing::error!("worker channel closed; job {} was not queued", job.id);
            // Don't leave the job stuck as "queued" forever — the UI would
            // show it as pending although nothing will ever process it.
            self.store.update(job.id, |j| {
                j.status = JobStatus::Failed;
                j.note = Some("scan worker is not running".into());
                j.finished_at = Some(chrono::Local::now());
            });
        }
        job.id
    }

    /// Resolve which device to use: the configured one, or the first detected.
    pub async fn resolve_device(&self) -> Result<String> {
        let configured = { self.config.read().await.scanner.device.clone() };
        if !configured.is_empty() {
            return Ok(configured);
        }
        let devices = self.scanner.list_devices().await?;
        devices
            .into_iter()
            .next()
            .map(|d| d.id)
            .ok_or_else(|| anyhow!("no scanner device detected"))
    }
}
