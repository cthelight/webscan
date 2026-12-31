//! Physical-button support — the headline feature.
//!
//! The Fujitsu `fujitsu` SANE backend (like many document-scanner backends)
//! exposes the scanner's hardware sensors as options: `scan` (the button),
//! `page-loaded`, `cover-open`, and so on. There is no interrupt/event API, so
//! the only way to observe the button is to **poll** it.
//!
//! The watcher polls the configured sensor option (default `scan`) a few times a
//! second. The option reads `yes` for roughly a second after a press, so we use
//! edge + debounce logic to turn each physical press into exactly one scan job.
//! While a scan is in flight the watcher pauses so it never contends for the
//! USB device.
//!
//! The [`ButtonSource`] trait keeps the mechanism pluggable: a SANE-sensor
//! implementation for real hardware and a mock implementation for testing.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use chrono::Local;

use crate::jobs::Trigger;
use crate::scanner::Scanner;
use crate::scanner::mock::MockState;
use crate::state::{AppState, RuntimeStatus};

/// The observed state of the scan button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonState {
    Pressed,
    Released,
    /// The sensor option is not exposed by this scanner.
    Unknown,
}

/// A button poll result: the button state plus the device's full sensor snapshot.
pub struct ButtonReading {
    pub state: ButtonState,
    pub options: HashMap<String, String>,
}

#[async_trait]
pub trait ButtonSource: Send + Sync {
    /// Read the button state and the device's current options.
    async fn read(&self, device: &str, option: &str) -> Result<ButtonReading>;
}

/// Reads the button from a SANE hardware sensor option (e.g. `scan`).
pub struct SaneButtonSource {
    scanner: Arc<dyn Scanner>,
}

impl SaneButtonSource {
    pub fn new(scanner: Arc<dyn Scanner>) -> Self {
        Self { scanner }
    }
}

#[async_trait]
impl ButtonSource for SaneButtonSource {
    async fn read(&self, device: &str, option: &str) -> Result<ButtonReading> {
        let options = self.scanner.read_options(device).await?;
        let state = match options.values.get(option).map(|s| s.trim()) {
            Some("yes") | Some("true") | Some("1") => ButtonState::Pressed,
            Some("no") | Some("false") | Some("0") => ButtonState::Released,
            _ => ButtonState::Unknown,
        };
        Ok(ButtonReading {
            state,
            options: options.values,
        })
    }
}

/// Virtual button for mock mode: a one-shot pulse set by the simulate endpoint.
pub struct MockButtonSource {
    state: Arc<MockState>,
}

impl MockButtonSource {
    pub fn new(state: Arc<MockState>) -> Self {
        Self { state }
    }
}

#[async_trait]
impl ButtonSource for MockButtonSource {
    async fn read(&self, _device: &str, _option: &str) -> Result<ButtonReading> {
        // Consume the pulse so each simulated press fires exactly once.
        let pressed = self.state.button_pressed.swap(false, Ordering::SeqCst);
        let mut options = HashMap::new();
        options.insert(
            "scan".into(),
            if pressed { "yes" } else { "no" }.into(),
        );
        options.insert(
            "page-loaded".into(),
            if self.state.paper_loaded.load(Ordering::SeqCst) {
                "yes"
            } else {
                "no"
            }
            .into(),
        );
        let state = if pressed {
            ButtonState::Pressed
        } else {
            ButtonState::Released
        };
        Ok(ButtonReading { state, options })
    }
}

/// Run the button watcher loop until the process exits.
pub async fn run_button_watcher(state: Arc<AppState>) {
    let mut armed = true;
    let mut consecutive_errors = 0u32;
    let mut current_device: Option<String> = None;
    // `None` = re-detect immediately on the first iteration. (Using an
    // `Instant` here with a subtracted offset would panic on hosts whose
    // monotonic clock is younger than the offset.)
    let mut last_recheck: Option<Instant> = None;
    let mut last_trigger: Option<Instant> = None;
    let mut warned_unknown = false;
    let mut warned_missing_device = false;

    tracing::info!("button watcher started");
    loop {
        let (enabled, poll_interval_ms, option, debounce_ms, require_paper) = {
            let c = state.config.read().await;
            (
                c.button.enabled,
                c.button.poll_interval_ms,
                c.button.option.clone(),
                c.button.debounce_ms,
                c.button.require_paper,
            )
        };

        if !enabled {
            update_runtime(&state, |rt| rt.watcher_active = false);
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        }
        update_runtime(&state, |rt| rt.watcher_active = true);

        // (Re-)detect the device when we don't have one.
        if current_device.is_none()
            && last_recheck
                .map(|t| t.elapsed() >= Duration::from_secs(2))
                .unwrap_or(true)
        {
            last_recheck = Some(Instant::now());
            let configured = state.config.read().await.scanner.device.clone();
            if let Ok(device) = state.resolve_device().await {
                if !configured.is_empty() {
                    // Explicitly configured device: verify it still exists.
                    // Some backends change device IDs across replugs; warn
                    // (once) instead of silently polling a dead name forever.
                    if let Ok(devs) = state.scanner.list_devices().await {
                        let present = devs.iter().any(|d| d.id == device);
                        if !present && !warned_missing_device {
                            let available: Vec<&str> =
                                devs.iter().map(|d| d.id.as_str()).collect();
                            tracing::warn!(
                                configured = %device,
                                available = ?available,
                                "configured scanner.device was not detected; update the \
                                 config or clear it to auto-detect the first device"
                            );
                            warned_missing_device = true;
                        } else if present {
                            warned_missing_device = false;
                        }
                    }
                }
                tracing::info!(%device, "button watcher: scanner detected");
                update_runtime(&state, |rt| rt.device = Some(device.clone()));
                current_device = Some(device);
                consecutive_errors = 0;
            }
        }

        let Some(device) = current_device.clone() else {
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        };

        // Never poll while a scan owns the device.
        if state.device_busy.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        }

        match state.button_source.read(&device, &option).await {
            Ok(reading) => {
                consecutive_errors = 0;
                let pressed = reading.state == ButtonState::Pressed;
                update_runtime(&state, |rt| {
                    rt.button_pressed = Some(pressed);
                    rt.sensors = reading.options.clone();
                    rt.sensors_updated_at = Some(now_iso());
                    rt.poll_errors = 0;
                });

                match reading.state {
                    ButtonState::Pressed => {
                        let debounce_ok = last_trigger
                            .map(|t| t.elapsed() >= Duration::from_millis(debounce_ms))
                            .unwrap_or(true);
                        if armed && debounce_ok {
                            let paper_ok = if require_paper {
                                reading
                                    .options
                                    .get("page-loaded")
                                    .map(|v| v == "yes")
                                    .unwrap_or(true)
                            } else {
                                true
                            };
                            if paper_ok {
                                let job_id = state.enqueue(Trigger::Button);
                                tracing::info!(job_id, "button pressed -> queued scan job");
                                update_runtime(&state, |rt| rt.last_press_at = Some(now_iso()));
                                last_trigger = Some(Instant::now());
                                armed = false;
                            }
                        }
                    }
                    ButtonState::Released => {
                        armed = true;
                    }
                    ButtonState::Unknown => {
                        if !warned_unknown {
                            tracing::warn!(
                                option,
                                "button sensor option not reported by this scanner; \
                                 physical button triggers are unavailable (set button.option \
                                 to a sensor your backend exposes, or disable button.enabled)"
                            );
                            warned_unknown = true;
                        }
                    }
                }
            }
            Err(e) => {
                consecutive_errors += 1;
                tracing::debug!(error = %e, consecutive_errors, "button poll failed");
                if consecutive_errors >= 5 {
                    tracing::warn!("button watcher: scanner unreachable; will re-detect");
                    let errors_seen = consecutive_errors;
                    current_device = None;
                    last_recheck = Some(Instant::now());
                    consecutive_errors = 0;
                    warned_unknown = false;
                    update_runtime(&state, |rt| {
                        rt.device = None;
                        rt.poll_errors = errors_seen;
                    });
                }
            }
        }

        tokio::time::sleep(Duration::from_millis(poll_interval_ms.max(50))).await;
    }
}

fn update_runtime(state: &AppState, f: impl FnOnce(&mut RuntimeStatus)) {
    let mut rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut rt);
}

fn now_iso() -> String {
    Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}