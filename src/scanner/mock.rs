//! A virtual scanner used when `mock.enabled` is true.
//!
//! It generates synthetic page images and exposes a virtual button, so the
//! entire button → scan → PDF → download pipeline (and the UI) can be exercised
//! without any hardware. This is also what the Docker image runs in CI/smoke
//! tests.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;

use crate::config::ScanConfig;
use crate::scanner::{DeviceOptions, OptionConstraint, Scanner, ScannerDevice, ScannedPages};

/// State shared between the mock scanner and the mock button source.
#[derive(Debug, Default)]
pub struct MockState {
    /// Set by the "simulate button press" endpoint; consumed by the button source.
    pub button_pressed: AtomicBool,
    /// Whether the virtual feeder has paper.
    pub paper_loaded: AtomicBool,
    /// Total pages generated across all scans (for diagnostics).
    pub pages_generated: AtomicUsize,
}

impl MockState {
    pub fn new() -> Arc<Self> {
        let state = Arc::new(Self {
            button_pressed: AtomicBool::new(false),
            paper_loaded: AtomicBool::new(true),
            pages_generated: AtomicUsize::new(0),
        });
        state
    }

    /// Trigger a virtual button press (a one-shot pulse).
    pub fn press_button(&self) {
        self.button_pressed.store(true, Ordering::SeqCst);
    }
}

pub struct MockScanner {
    state: Arc<MockState>,
    pages_per_scan: usize,
}

impl MockScanner {
    pub fn new(state: Arc<MockState>, pages_per_scan: usize) -> Self {
        Self {
            state,
            pages_per_scan: pages_per_scan.max(1),
        }
    }
}

#[async_trait]
impl Scanner for MockScanner {
    async fn list_devices(&self) -> Result<Vec<ScannerDevice>> {
        Ok(vec![ScannerDevice {
            id: "mock:Virtual ScanSnap:0".into(),
            description: "Mock virtual scanner (no hardware)".into(),
        }])
    }

    async fn read_options(&self, _device: &str) -> Result<DeviceOptions> {
        let mut values = HashMap::new();
        values.insert(
            "scan".into(),
            if self.state.button_pressed.load(Ordering::SeqCst) {
                "yes"
            } else {
                "no"
            }
            .into(),
        );
        values.insert(
            "page-loaded".into(),
            if self.state.paper_loaded.load(Ordering::SeqCst) {
                "yes"
            } else {
                "no"
            }
            .into(),
        );
        values.insert("source".into(), "ADF Duplex".into());
        values.insert("mode".into(), "Color".into());
        values.insert("resolution".into(), "300".into());
        // Mirror the ScanSnap iX500's real reported limits so mock mode
        // exercises the same UI path as hardware.
        let mut constraints = HashMap::new();
        constraints.insert(
            "resolution".into(),
            OptionConstraint {
                min: Some(50.0),
                max: Some(600.0),
                step: Some(1.0),
                unit: Some("dpi".into()),
            },
        );
        Ok(DeviceOptions {
            values,
            constraints,
            read_only: vec![
                "cover-open".into(),
                "page-loaded".into(),
                "power-save".into(),
                "scan".into(),
            ],
        })
    }

    async fn scan_batch(
        &self,
        _device: &str,
        scan: &ScanConfig,
        out_dir: &Path,
        _timeout_secs: u64,
    ) -> Result<ScannedPages> {
        let mut pages = Vec::with_capacity(self.pages_per_scan);
        // A4-ish aspect ratio at a modest size so generation stays fast.
        let (w, h) = (840u32, 1180u32);
        for i in 0..self.pages_per_scan {
            // Simulate a little scan time so the UI shows a "scanning" state.
            tokio::time::sleep(Duration::from_millis(250)).await;
            let path = out_dir.join(format!("page{:03}.png", i + 1));
            write_mock_page(&path, i, w, h)?;
            self.state.pages_generated.fetch_add(1, Ordering::SeqCst);
            pages.push(path);
            let _ = scan; // resolution affects the real scanner, not the mock image
        }
        Ok(pages)
    }

    fn is_mock(&self) -> bool {
        true
    }
}

/// Write a small synthetic "document" PNG: a soft gradient with a per-page hue
/// shift and a darker band, so consecutive pages are visually distinguishable.
fn write_mock_page(path: &Path, index: usize, w: u32, h: u32) -> Result<()> {
    let hue = (index * 47) % 256;
    let img = ::image::RgbImage::from_fn(w, h, |x, y| {
        let r = ((x * 200 / w) as u8).saturating_add(20);
        let g = ((y * 200 / h) as u8).saturating_add(20);
        let b = (hue as u8).saturating_add(40);
        // A horizontal "text line" band near the top to look document-ish.
        let in_band = (y > h / 8) && (y < h / 8 + h / 40) && (x > w / 10) && (x < w - w / 10);
        if in_band {
            ::image::Rgb([30, 30, 30])
        } else {
            ::image::Rgb([r, g, b])
        }
    });

    let file = std::fs::File::create(path)?;
    let mut writer = std::io::BufWriter::new(file);
    img.write_to(&mut writer, ::image::ImageFormat::Png)?;
    writer.flush()?;
    Ok(())
}