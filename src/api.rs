//! HTTP/JSON API handlers.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::{Config, EnvExport};
use crate::jobs::{JobCounts, ScanJob, Trigger};
use crate::state::AppState;

/// Minimal error type that maps to a JSON body + HTTP status.
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn internal(e: impl std::fmt::Display) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: e.to_string(),
        }
    }
    fn not_found(msg: &str) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: msg.to_string(),
        }
    }
    fn bad_request(msg: &str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: msg.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

pub async fn health(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "status": "ok", "mock": state.scanner.is_mock() }))
}

pub async fn status(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let cfg = state.config.read().await;
    let runtime = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
    let counts: JobCounts = state.store.counts();
    let device_busy = state.device_busy.load(Ordering::SeqCst);

    Ok(Json(json!({
        "mock": state.scanner.is_mock(),
        "device": runtime.device,
        "device_busy": device_busy,
        "scanner_online": runtime.device.is_some(),
        "poll_errors": runtime.poll_errors,
        "button": {
            "enabled": cfg.button.enabled,
            "option": cfg.button.option,
            "watcher_active": runtime.watcher_active,
            "last_pressed": runtime.button_pressed,
            "last_press_at": runtime.last_press_at,
            "poll_interval_ms": cfg.button.poll_interval_ms,
            "press_delay_ms": cfg.button.press_delay_ms,
        },
        "sensors": runtime.sensors,
        "sensors_updated_at": runtime.sensors_updated_at,
        "jobs": counts,
        "output_dir": cfg.output.dir.to_string_lossy(),
        "scan": {
            "resolution": cfg.scan.resolution,
            "mode": cfg.scan.mode,
            "source": cfg.scan.source,
            "format": cfg.scan.format,
            "page_width_mm": cfg.scan.page_width_mm,
            "page_height_mm": cfg.scan.page_height_mm,
        },
    })))
}

pub async fn list_scanners(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let devices = state
        .scanner
        .list_devices()
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(json!({ "devices": devices })))
}

#[derive(Deserialize)]
pub struct OptionsQuery {
    pub device: Option<String>,
}

pub async fn scanner_options(
    State(state): State<Arc<AppState>>,
    Query(query): Query<OptionsQuery>,
) -> Result<Json<Value>, ApiError> {
    let device = match query.device.clone() {
        Some(d) if !d.is_empty() => d,
        _ => state.resolve_device().await.map_err(ApiError::internal)?,
    };
    let options = state
        .scanner
        .read_options(&device)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(json!({
        "device": device,
        "options": options.values,
        "constraints": options.constraints,
        "read_only": options.read_only,
    })))
}

pub async fn scan_now(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let job_id = state.enqueue(Trigger::Manual);
    Ok(Json(json!({ "job_id": job_id, "status": "queued" })))
}

#[derive(Deserialize)]
pub struct ListJobsQuery {
    pub limit: Option<usize>,
}

pub async fn list_jobs(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListJobsQuery>,
) -> Result<Json<Value>, ApiError> {
    let jobs: Vec<ScanJob> = state.store.list(query.limit);
    let counts: JobCounts = state.store.counts();
    Ok(Json(json!({ "jobs": jobs, "counts": counts })))
}

pub async fn get_job(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> Result<Json<ScanJob>, ApiError> {
    state
        .store
        .get(id)
        .map(Json)
        .ok_or_else(|| ApiError::not_found("job not found"))
}

pub async fn delete_job(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> Result<Json<Value>, ApiError> {
    match state.store.delete(id) {
        Some(job) => {
            if let Some(path) = job.pdf_path {
                let _ = tokio::fs::remove_file(path).await;
            }
            Ok(Json(json!({ "deleted": id })))
        }
        None => Err(ApiError::not_found("job not found")),
    }
}

pub async fn get_job_pdf(
    State(state): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> Result<Response, ApiError> {
    let job = state
        .store
        .get(id)
        .ok_or_else(|| ApiError::not_found("job not found"))?;
    let path = job
        .pdf_path
        .ok_or_else(|| ApiError::not_found("this job has no PDF"))?;
    // Async read: a scanned PDF can be tens of MB, and blocking the executor
    // here would stall every other request (and the watcher's polls).
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("PDF file is no longer on disk"))?;

    let filename = job
        .pdf_filename
        .unwrap_or_else(|| format!("scan-{}.pdf", id));
    let mut headers = header::HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/pdf"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        header::HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
            .map_err(|_| ApiError::internal("invalid filename"))?,
    );
    Ok((headers, bytes).into_response())
}

pub async fn get_config(State(state): State<Arc<AppState>>) -> Result<Json<Config>, ApiError> {
    Ok(Json(state.config.read().await.clone()))
}

pub async fn update_config(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Result<Json<Config>, ApiError> {
    let mut cfg = state.config.write().await;
    let mut current = serde_json::to_value(&*cfg).map_err(ApiError::internal)?;
    deep_merge(&mut current, body);
    // A patch that doesn't deserialize is a client error (wrong types,
    // unknown shapes), not a server fault.
    let updated: Config = serde_json::from_value(current)
        .map_err(|e| ApiError::bad_request(&format!("invalid configuration update: {e}")))?;
    tracing::info!("configuration updated via API");
    *cfg = updated.clone();
    Ok(Json(updated))
}

/// The startup baseline behind the UI's "reset to defaults": built-in
/// defaults plus the operator's `--set` / `WEBSCAN_DEFAULTS` overrides and
/// the `WEBSCAN_*` environment overrides.
pub async fn get_config_defaults(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    let defaults = &state.defaults;
    Ok(Json(json!({
        "config": defaults.config,
        "overridden": defaults.overridden,
    })))
}

/// The current settings as a copyable list of `WEBSCAN_*` environment
/// variables — only the ones that differ from the built-in defaults.
pub async fn get_config_env(
    State(state): State<Arc<AppState>>,
) -> Result<Json<EnvExport>, ApiError> {
    let cfg = state.config.read().await;
    let export = crate::config::export_env(&cfg).map_err(ApiError::internal)?;
    Ok(Json(export))
}

pub async fn simulate_button(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    match &state.mock_state {
        Some(mock) => {
            mock.press_button();
            Ok(Json(json!({ "simulated": true })))
        }
        None => Err(ApiError::bad_request(
            "simulate-button is only available when mock mode is enabled",
        )),
    }
}

/// Recursively merge `overlay` into `base` (objects merge key-wise; other values
/// replace). Used to apply partial config updates.
fn deep_merge(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Object(b), Value::Object(o)) => {
            for (key, value) in o {
                let entry = b.entry(key).or_insert(Value::Null);
                deep_merge(entry, value);
            }
        }
        (base, overlay) => *base = overlay,
    }
}
