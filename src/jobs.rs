//! Scan job model, in-memory store, and the serialised worker that turns a job
//! into a PDF.
//!
//! Only one scan runs at a time (a scanner is a single device), so jobs are
//! processed sequentially by a single worker task. The worker raises the shared
//! `device_busy` flag while scanning so the button watcher pauses polling.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::config::{OutputConfig, ScanConfig, ScannerConfig};
use crate::pdf::assemble_pdf;
use crate::state::AppState;

pub type JobId = u64;

/// What caused a scan to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trigger {
    /// The physical button on the scanner was pressed.
    Button,
    /// Started manually from the UI / API.
    Manual,
    /// Triggered by the mock "simulate button" endpoint.
    Simulated,
}

/// Lifecycle of a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    Queued,
    Scanning,
    Assembling,
    Done,
    /// The scan ran but no pages were produced (e.g. empty feeder).
    Empty,
    Failed,
}

/// A single scan job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanJob {
    pub id: JobId,
    pub trigger: Trigger,
    pub status: JobStatus,
    pub created_at: DateTime<Local>,
    pub started_at: Option<DateTime<Local>>,
    pub finished_at: Option<DateTime<Local>>,
    pub page_count: usize,
    pub pdf_path: Option<PathBuf>,
    pub pdf_filename: Option<String>,
    /// Error message or "no documents" note.
    pub note: Option<String>,
    /// Where the intermediate page images live (only set when kept).
    #[serde(skip)]
    pub pages_dir: Option<PathBuf>,
}

/// Message handed to the worker.
#[derive(Debug, Clone, Copy)]
pub struct JobRequest {
    pub job_id: JobId,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct JobCounts {
    pub queued: usize,
    pub scanning: usize,
    pub done: usize,
    pub empty: usize,
    pub failed: usize,
}

/// Thread-safe, bounded, in-memory job history.
pub struct JobStore {
    inner: Mutex<Vec<ScanJob>>, // newest first
    next_id: AtomicU64,
    cap: usize,
}

impl JobStore {
    pub fn new(cap: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(0),
            cap: cap.max(1),
        })
    }

    pub fn create(&self, trigger: Trigger) -> ScanJob {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let job = ScanJob {
            id,
            trigger,
            status: JobStatus::Queued,
            created_at: Local::now(),
            started_at: None,
            finished_at: None,
            page_count: 0,
            pdf_path: None,
            pdf_filename: None,
            note: None,
            pages_dir: None,
        };
        let mut inner = self.lock();
        inner.insert(0, job.clone());
        if inner.len() > self.cap {
            inner.pop();
        }
        job
    }

    pub fn update(&self, id: JobId, f: impl FnOnce(&mut ScanJob)) {
        let mut inner = self.lock();
        if let Some(job) = inner.iter_mut().find(|j| j.id == id) {
            f(job);
        }
    }

    pub fn get(&self, id: JobId) -> Option<ScanJob> {
        self.lock().iter().find(|j| j.id == id).cloned()
    }

    pub fn list(&self, limit: Option<usize>) -> Vec<ScanJob> {
        let inner = self.lock();
        match limit {
            Some(n) => inner.iter().take(n).cloned().collect(),
            None => inner.clone(),
        }
    }

    pub fn delete(&self, id: JobId) -> Option<ScanJob> {
        let mut inner = self.lock();
        let pos = inner.iter().position(|j| j.id == id)?;
        Some(inner.remove(pos))
    }

    pub fn counts(&self) -> JobCounts {
        let mut c = JobCounts::default();
        for job in self.lock().iter() {
            match job.status {
                JobStatus::Queued => c.queued += 1,
                JobStatus::Scanning | JobStatus::Assembling => c.scanning += 1,
                JobStatus::Done => c.done += 1,
                JobStatus::Empty => c.empty += 1,
                JobStatus::Failed => c.failed += 1,
            }
        }
        c
    }

    fn lock(&self) -> MutexGuard<'_, Vec<ScanJob>> {
        // The lock is only ever held for very short, non-awaiting sections.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Sets `device_busy` on creation and clears it on drop (even on panic/error).
struct BusyGuard {
    flag: Arc<AtomicBool>,
}

impl BusyGuard {
    fn new(flag: Arc<AtomicBool>) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self { flag }
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

/// Consume jobs from `rx` and process them one at a time until the channel closes.
pub async fn run_worker(state: Arc<AppState>, mut rx: mpsc::UnboundedReceiver<JobRequest>) {
    tracing::info!("scan worker started");
    while let Some(req) = rx.recv().await {
        process_job(&state, req.job_id).await;
    }
    tracing::info!("scan worker stopped");
}

async fn process_job(state: &Arc<AppState>, job_id: JobId) {
    let Some(job) = state.store.get(job_id) else {
        tracing::warn!(job_id, "job not found; skipping");
        return;
    };

    let _busy = BusyGuard::new(state.device_busy.clone());
    state.store.update(job_id, |j| {
        j.status = JobStatus::Scanning;
        j.started_at = Some(Local::now());
    });

    let scan_cfg: ScanConfig = state.config.read().await.scan.clone();
    let output_cfg: OutputConfig = state.config.read().await.output.clone();
    let scanner_cfg: ScannerConfig = state.config.read().await.scanner.clone();
    let press_delay_ms = state.config.read().await.button.press_delay_ms;
    let require_paper = state.config.read().await.button.require_paper;

    match run_scan(
        state,
        job_id,
        job.trigger,
        &scan_cfg,
        &output_cfg,
        &scanner_cfg,
        press_delay_ms,
        require_paper,
    )
    .await
    {
        Ok(()) => {}
        Err(e) => {
            tracing::error!(job_id, error = %e, "scan job failed");
            state.store.update(job_id, |j| {
                j.status = JobStatus::Failed;
                j.note = Some(e.to_string());
                j.finished_at = Some(Local::now());
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_scan(
    state: &Arc<AppState>,
    job_id: JobId,
    trigger: Trigger,
    scan_cfg: &ScanConfig,
    output_cfg: &OutputConfig,
    scanner_cfg: &ScannerConfig,
    press_delay_ms: u64,
    require_paper: bool,
) -> Result<()> {
    let device = state.resolve_device().await?;
    tracing::info!(job_id, %device, trigger = ?trigger, "starting scan");

    // Give the scanner a moment to settle after a physical button press; scanning
    // immediately can cause I/O errors on Fujitsu units.
    if trigger == Trigger::Button && press_delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(press_delay_ms)).await;
    }

    // Optionally refuse to scan when the feeder appears empty.
    if require_paper
        && trigger == Trigger::Button
        && let Ok(opts) = state.scanner.read_options(&device).await
        && opts.values.get("page-loaded").map(|v| v == "no") == Some(true)
    {
        state.store.update(job_id, |j| {
            j.status = JobStatus::Empty;
            j.note = Some("no paper detected in feeder".into());
            j.finished_at = Some(Local::now());
        });
        return Ok(());
    }

    // Where the intermediate page images go.
    let pages_dir = if output_cfg.keep_pages {
        output_cfg
            .dir
            .join("pages")
            .join(format!("job-{job_id:04}"))
    } else {
        std::env::temp_dir().join(format!("webscan-job-{job_id}"))
    };
    // Job ids restart from 1 on every process start, so a directory left
    // behind by a previously killed run (same id) may still hold stale page
    // images — `collect_pages` would happily mix them into the new PDF.
    // Always start from a clean directory.
    if pages_dir.exists() {
        let _ = std::fs::remove_dir_all(&pages_dir);
    }
    tokio::fs::create_dir_all(&pages_dir)
        .await
        .with_context(|| format!("creating page directory {}", pages_dir.display()))?;

    let pages = match state
        .scanner
        .scan_batch(&device, scan_cfg, &pages_dir, scanner_cfg.scan_timeout_secs)
        .await
    {
        Ok(p) => p,
        Err(e) => {
            cleanup(&pages_dir, output_cfg.keep_pages);
            return Err(e);
        }
    };

    if pages.is_empty() {
        cleanup(&pages_dir, output_cfg.keep_pages);
        tracing::info!(job_id, "scan produced no pages (empty feeder?)");
        state.store.update(job_id, |j| {
            j.status = JobStatus::Empty;
            j.note = Some("no documents detected".into());
            j.finished_at = Some(Local::now());
        });
        return Ok(());
    }

    state
        .store
        .update(job_id, |j| j.status = JobStatus::Assembling);

    tokio::fs::create_dir_all(&output_cfg.dir)
        .await
        .with_context(|| format!("creating output directory {}", output_cfg.dir.display()))?;
    let filename = unique_filename(
        &output_cfg.dir,
        &generate_filename(&output_cfg.filename_template, job_id),
    );
    let out_path = output_cfg.dir.join(&filename);

    let dpi = scan_cfg.resolution.max(1) as f32;
    let count = match assemble_pdf(&pages, dpi, &out_path, &output_cfg.pdf_compression) {
        Ok(c) => c,
        Err(e) => {
            // Don't leave the intermediate pages behind as garbage when the
            // assembly itself fails (unless the user asked to keep them).
            cleanup(&pages_dir, output_cfg.keep_pages);
            return Err(e.context("PDF assembly failed"));
        }
    };

    state.store.update(job_id, |j| {
        j.status = JobStatus::Done;
        j.page_count = count;
        j.pdf_path = Some(out_path.clone());
        j.pdf_filename = Some(filename.clone());
        j.finished_at = Some(Local::now());
        j.pages_dir = if output_cfg.keep_pages {
            Some(pages_dir.clone())
        } else {
            None
        };
    });
    tracing::info!(job_id, pages = count, filename, "scan complete");

    // If the job was deleted while the scan was running, its store entry is
    // gone (the update above was a no-op); don't leave the freshly written
    // PDF orphaned on disk.
    if state.store.get(job_id).is_none() {
        let _ = std::fs::remove_file(&out_path);
        tracing::info!(job_id, "job was deleted mid-scan; removed orphaned PDF");
    }

    cleanup(&pages_dir, output_cfg.keep_pages);
    Ok(())
}

fn cleanup(pages_dir: &Path, keep: bool) {
    if !keep {
        let _ = std::fs::remove_dir_all(pages_dir);
    }
}

/// Render the configured filename template for a job.
fn generate_filename(template: &str, id: JobId) -> String {
    let now = Local::now();
    let rendered = template
        .replace("{timestamp}", &now.format("%Y%m%d-%H%M%S").to_string())
        .replace("{datetime}", &now.format("%Y%m%d-%H%M%S").to_string())
        .replace("{date}", &now.format("%Y-%m-%d").to_string())
        .replace("{time}", &now.format("%H%M%S").to_string())
        .replace("{id}", &id.to_string());
    sanitize_filename(&rendered)
}

/// Avoid clobbering an existing PDF: the default template has one-second
/// resolution, so two jobs finishing in the same second would otherwise
/// silently overwrite each other's result.
fn unique_filename(dir: &Path, name: &str) -> String {
    if !dir.join(name).exists() {
        return name.to_string();
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("scan");
    let ext = path.extension().and_then(|s| s.to_str());
    for n in 1..=999 {
        let candidate = match ext {
            Some(e) => format!("{stem}-{n}.{e}"),
            None => format!("{stem}-{n}"),
        };
        if !dir.join(&candidate).exists() {
            return candidate;
        }
    }
    // Practically unreachable: fall back to millisecond precision.
    format!(
        "scan-{}-{}.pdf",
        Local::now().format("%Y%m%d-%H%M%S%.3f"),
        std::process::id()
    )
}

/// Strip any path components so a template can never escape the output dir.
fn sanitize_filename(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string());
    let cleaned: String = base
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() {
        "scan.pdf".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_assigns_incrementing_ids_and_caps() {
        let store = JobStore::new(3);
        let a = store.create(Trigger::Manual);
        let b = store.create(Trigger::Button);
        assert_eq!(b.id, a.id + 1);
        for i in 0..5 {
            store.create(Trigger::Manual);
            let _ = i;
        }
        assert_eq!(store.list(None).len(), 3);
    }

    #[test]
    fn store_update_and_counts() {
        let store = JobStore::new(10);
        let j = store.create(Trigger::Manual);
        store.update(j.id, |job| {
            job.status = JobStatus::Done;
            job.page_count = 4;
        });
        let got = store.get(j.id).unwrap();
        assert_eq!(got.status, JobStatus::Done);
        assert_eq!(got.page_count, 4);
        assert_eq!(store.counts().done, 1);
    }

    #[test]
    fn unique_filename_avoids_collisions() {
        let dir = std::env::temp_dir().join(format!("webscan-uniq-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("scan-x.pdf"), b"x").unwrap();
        // Free name is kept as-is; occupied name gets a numeric suffix.
        assert_eq!(unique_filename(&dir, "new.pdf"), "new.pdf");
        assert_eq!(unique_filename(&dir, "scan-x.pdf"), "scan-x-1.pdf");
        std::fs::write(dir.join("scan-x-1.pdf"), b"x").unwrap();
        assert_eq!(unique_filename(&dir, "scan-x.pdf"), "scan-x-2.pdf");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filename_template_and_sanitization() {
        let name = generate_filename("scan-{id}-{date}.pdf", 42);
        assert!(name.starts_with("scan-42-"));
        assert!(name.ends_with(".pdf"));
        assert!(!name.contains('/'));

        let evil = sanitize_filename("../../etc/passwd");
        assert!(!evil.contains('/'));
        assert!(!evil.contains(".."));
    }
}
