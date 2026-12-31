//! SANE-backed scanner: drives the `scanimage` command line tool.
//!
//! This is what makes WebScan generic — anything with a SANE backend works,
//! including the Fujitsu `fujitsu` backend used by the ScanSnap iX500.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use async_trait::async_trait;
use tokio::process::Command;

use crate::config::ScanConfig;
use crate::scanner::{
    DeviceOptions, ScannedPages, Scanner, ScannerDevice, parse_all_constraints, parse_all_options,
    parse_device_list, parse_read_only,
};

pub struct SaneScanner {
    /// Path to the `scanimage` binary (overridable for testing).
    binary: String,
    /// Upper bound for quick `-L` / `-A` probes, so a wedged USB stack can
    /// never stall the button watcher or a status request indefinitely.
    probe_timeout: Duration,
}

impl SaneScanner {
    pub fn new(probe_timeout_secs: u64) -> Self {
        let binary = std::env::var("WEBSCAN_SCANIMAGE").unwrap_or_else(|_| "scanimage".to_string());
        Self {
            binary,
            probe_timeout: Duration::from_secs(probe_timeout_secs.max(1)),
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.binary);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    }
}

#[async_trait]
impl Scanner for SaneScanner {
    async fn list_devices(&self) -> Result<Vec<ScannerDevice>> {
        let output = tokio::time::timeout(self.probe_timeout, self.command().arg("-L").output())
            .await
            .map_err(|_| {
                anyhow!(
                    "`scanimage -L` timed out after {}s",
                    self.probe_timeout.as_secs()
                )
            })?
            .context("failed to spawn `scanimage -L`; is sane-utils installed?")?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        Ok(parse_device_list(&stdout))
    }

    async fn read_options(&self, device: &str) -> Result<DeviceOptions> {
        let output = tokio::time::timeout(
            self.probe_timeout,
            self.command().args(["-d", device, "-A"]).output(),
        )
        .await
        .map_err(|_| {
            anyhow!(
                "`scanimage -d {} -A` timed out after {}s",
                device,
                self.probe_timeout.as_secs()
            )
        })?
        .with_context(|| format!("failed to spawn `scanimage -d {} -A`", device))?;

        // Any non-zero exit means the device could not be queried reliably
        // (e.g. it was unplugged), even if something made it to stdout.
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let detail = if stderr.is_empty() {
                format!("exit code {:?}", output.status.code())
            } else {
                stderr
            };
            return Err(anyhow!("reading options for {} failed: {}", device, detail));
        }
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        Ok(DeviceOptions {
            values: parse_all_options(&stdout),
            constraints: parse_all_constraints(&stdout),
            read_only: parse_read_only(&stdout),
        })
    }

    async fn scan_batch(
        &self,
        device: &str,
        scan: &ScanConfig,
        out_dir: &Path,
        timeout_secs: u64,
    ) -> Result<ScannedPages> {
        let args = build_scan_args(device, scan, out_dir);
        tracing::debug!(?args, "running scanimage");

        let mut cmd = self.command();
        cmd.args(&args);

        let timeout = Duration::from_secs(timeout_secs.max(1));
        let output = tokio::time::timeout(timeout, cmd.output())
            .await
            .map_err(|_| anyhow!("scan timed out after {}s", timeout_secs))?
            .with_context(|| format!("failed to spawn `scanimage` for {}", device))?;

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !stderr.is_empty() {
            tracing::debug!(stderr, "scanimage stderr");
        }

        let pages = collect_pages(out_dir)?;
        let ok = output.status.success();
        let lower = stderr.to_ascii_lowercase();

        // Indicators that the device itself failed (unplugged mid-scan,
        // transfer error, ...). These take precedence over the end-of-feed
        // keywords below, so "feeder error: USB disconnect" is not mistaken
        // for "the ADF simply ran out".
        let hard_failure = [
            "input/output",
            "i/o error",
            "usb",
            "disconnect",
            "resource",
            "cannot open",
            "can't open",
            "timed out",
            "jam",
        ]
        .iter()
        .any(|k| lower.contains(k));
        // Backend messages that mean "the feeder is done" rather than a real
        // failure — the ADF emptied or no document was detected. Pages
        // written before that point are the complete result.
        let end_of_feed = !hard_failure
            && ["empty", "no document", "out of paper", "feeder", "no paper"]
                .iter()
                .any(|k| lower.contains(k));

        if ok || end_of_feed {
            return Ok(pages);
        }

        // A genuine failure. Never hand back a partial document silently —
        // the job fails and the worker cleans up the intermediate pages.
        Err(anyhow!(
            "scanimage failed (exit {:?}) after producing {} page(s): {}",
            output.status.code(),
            pages.len(),
            stderr
        ))
    }
}

/// Build the `scanimage` argument vector for a batched ADF scan.
fn build_scan_args(device: &str, scan: &ScanConfig, out_dir: &Path) -> Vec<String> {
    let ext = format_ext(&scan.format);
    let batch = out_dir.join(format!("page%03d.{}", ext));

    let mut args = vec![
        "-d".to_string(),
        device.to_string(),
        format!("--batch={}", batch.to_string_lossy()),
        format!("--format={}", scan.format),
        format!("--resolution={}", scan.resolution),
        format!("--mode={}", scan.mode),
        format!("--source={}", scan.source),
    ];

    if let Some(w) = scan.page_width_mm {
        args.push(format!("--page-width={}", w));
    }
    if let Some(h) = scan.page_height_mm {
        args.push(format!("--page-height={}", h));
    }
    if let Some(count) = scan.max_pages {
        args.push(format!("--batch-count={}", count));
    }
    for extra in &scan.extra_args {
        args.push(extra.clone());
    }
    args
}

fn format_ext(format: &str) -> &'static str {
    match format.to_ascii_lowercase().as_str() {
        "jpeg" | "jpg" => "jpg",
        "tiff" | "tif" => "tif",
        _ => "png",
    }
}

/// List the page files produced in `out_dir`, sorted by name (which encodes the
/// page number thanks to the `%03d` batch pattern).
fn collect_pages(out_dir: &Path) -> Result<ScannedPages> {
    let mut pages: Vec<PathBuf> = std::fs::read_dir(out_dir)
        .with_context(|| format!("reading scan output dir {}", out_dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("page") && has_page_ext(n))
                .unwrap_or(false)
        })
        .collect();
    pages.sort();
    Ok(pages)
}

fn has_page_ext(name: &str) -> bool {
    name.rsplit('.')
        .next()
        .map(|ext| matches!(ext, "png" | "jpg" | "jpeg" | "tif" | "tiff"))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_scan_args() {
        let scan = ScanConfig {
            resolution: 300,
            mode: "Color".into(),
            source: "ADF Duplex".into(),
            format: "png".into(),
            page_width_mm: Some(215.9),
            page_height_mm: None,
            max_pages: Some(50),
            extra_args: vec!["--brightness=5".into()],
        };
        let args = build_scan_args("fujitsu:ScanSnap iX500:1", &scan, Path::new("/tmp/x"));
        assert!(args.contains(&"-d".to_string()));
        assert!(args.iter().any(|a| a == "fujitsu:ScanSnap iX500:1"));
        assert!(
            args.iter()
                .any(|a| a.starts_with("--batch=") && a.contains("page%03d.png"))
        );
        assert!(args.iter().any(|a| a == "--format=png"));
        assert!(args.iter().any(|a| a == "--resolution=300"));
        assert!(args.iter().any(|a| a == "--source=ADF Duplex"));
        assert!(args.iter().any(|a| a == "--page-width=215.9"));
        assert!(args.iter().any(|a| a == "--batch-count=50"));
        assert!(args.iter().any(|a| a == "--brightness=5"));
    }

    #[test]
    fn format_extension_mapping() {
        assert_eq!(format_ext("png"), "png");
        assert_eq!(format_ext("jpeg"), "jpg");
        assert_eq!(format_ext("tiff"), "tif");
        assert_eq!(format_ext("PNG"), "png");
    }
}
