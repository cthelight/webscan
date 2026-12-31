//! Scanner abstraction.
//!
//! The [`Scanner`] trait is the seam that keeps WebScan generic: the default
//! implementation drives SANE's `scanimage` (so any SANE-supported scanner —
//! Fujitsu ScanSnap, Ricoh fi-series, and hundreds of others — works), while a
//! mock implementation allows the whole pipeline to be exercised without
//! hardware. New transport mechanisms (e.g. a direct libusb backend) can be
//! added later by implementing this trait.

pub mod mock;
pub mod sane;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use async_trait::async_trait;

use crate::config::ScanConfig;

/// A scanner device as reported by `scanimage -L`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ScannerDevice {
    /// Full SANE device id, e.g. `fujitsu:ScanSnap iX500:1234`.
    pub id: String,
    /// Human readable description, e.g. `FUJITSU ScanSnap iX500 scanner`.
    pub description: String,
}

/// Result of a batched scan: the per-page image files, in page order.
pub type ScannedPages = Vec<PathBuf>;

#[async_trait]
pub trait Scanner: Send + Sync {
    /// List available devices.
    async fn list_devices(&self) -> Result<Vec<ScannerDevice>>;

    /// Read the current value of a device's options (parsed from
    /// `scanimage -A`). Returns a map of option name -> current value.
    ///
    /// This is used both for hardware sensors (the `scan` button, `page-loaded`,
    /// ...) and for exposing a device's capabilities to the UI.
    async fn read_options(&self, device: &str) -> Result<HashMap<String, String>>;

    /// Scan every sheet currently in the feeder into `out_dir`, writing one image
    /// file per page. Returns the page paths in order.
    async fn scan_batch(
        &self,
        device: &str,
        scan: &ScanConfig,
        out_dir: &Path,
        timeout_secs: u64,
    ) -> Result<ScannedPages>;

    /// Whether this is a non-hardware implementation (used to gate the
    /// "simulate button" endpoint and badge the UI).
    fn is_mock(&self) -> bool {
        false
    }
}

/// Parse the output of `scanimage -L` into devices.
///
/// Typical line:
/// `device `fujitsu:ScanSnap iX500:1234' is a FUJITSU ScanSnap iX500 scanner`
pub fn parse_device_list(stdout: &str) -> Vec<ScannerDevice> {
    let mut devices = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with("device") {
            continue;
        }
        // Device id sits between the first backtick (or quote) and the next one.
        let id = extract_quoted(line);
        if let Some(id) = id {
            let description = line
                .split_once(" is a ")
                .map(|(_, rest)| rest.trim().to_string())
                .unwrap_or_default();
            devices.push(ScannerDevice { id, description });
        }
    }
    devices
}

fn extract_quoted(line: &str) -> Option<String> {
    // SANE writes device ids with an opening backtick and a closing apostrophe
    // (e.g. `fujitsu:ScanSnap iX500:1234`), so accept any quote character on
    // either end.
    let starts = line.find(['`', '"', '\''])?;
    let rest = &line[starts + 1..];
    let end = rest.find(['`', '"', '\''])?;
    let value = &rest[..end];
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// Extract the *current value* of an option from `scanimage -A` output.
///
/// Option lines look like:
/// ```text
///     --scan[=(yes|no)] [no] [hardware]
///     --source Flatbed|ADF Front|ADF Back|ADF Duplex [ADF Front]
///     --resolution 50..600dpi (in steps of 1) [600]
/// ```
/// The current value is the first bracketed group that is not the `[=(...)]`
/// allowed-values spec. Returns `None` when the option is absent.
#[allow(dead_code)] // kept as a utility; `parse_all_options` is the primary path
pub fn extract_option_value(options_output: &str, option: &str) -> Option<String> {
    for line in options_output.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("--") {
            continue;
        }
        // Match the option name followed by a non-name character.
        let after_dashes = &trimmed[2..];
        let name_len = after_dashes
            .char_indices()
            .take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .map(|(i, _)| i)
            .last()
            .map(|i| i + 1)
            .unwrap_or(0);
        if &after_dashes[..name_len] != option {
            continue;
        }
        let rest = &after_dashes[name_len..];
        // Ensure the next char is a separator (not part of a longer name).
        if let Some(next) = rest.chars().next() {
            if next.is_ascii_alphanumeric() || next == '-' || next == '_' {
                continue;
            }
        }
        if let Some(value) = first_current_value(rest) {
            return Some(value);
        }
    }
    None
}

fn first_current_value(rest: &str) -> Option<String> {
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            // Skip the `[=(...)]` allowed-values spec.
            if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                // Skip to the matching closing bracket.
                if let Some(close) = rest[i..].find(']') {
                    i += close + 1;
                    continue;
                } else {
                    return None;
                }
            }
            // This bracket group is the current value.
            if let Some(close) = rest[i..].find(']') {
                let value = &rest[i + 1..i + close];
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
            return None;
        }
        i += 1;
    }
    None
}

/// Parse all `--option [value]` pairs from `scanimage -A` output.
pub fn parse_all_options(options_output: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in options_output.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("--") {
            continue;
        }
        let after_dashes = &trimmed[2..];
        let name: String = after_dashes
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if name.is_empty() {
            continue;
        }
        let rest = &after_dashes[name.len()..];
        if let Some(value) = first_current_value(rest) {
            map.insert(name, value);
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_list() {
        let out = "device `fujitsu:ScanSnap iX500:3871' is a FUJITSU ScanSnap iX500 scanner\n";
        let devices = parse_device_list(out);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].id, "fujitsu:ScanSnap iX500:3871");
        assert_eq!(devices[0].description, "FUJITSU ScanSnap iX500 scanner");
    }

    #[test]
    fn extracts_bool_sensor() {
        let out = "  --scan[=(yes|no)] [no] [hardware]\n      Scan button\n";
        assert_eq!(extract_option_value(out, "scan").as_deref(), Some("no"));
    }

    #[test]
    fn extracts_pressed_sensor() {
        let out = "  --scan[=(yes|no)] [yes] [hardware]\n";
        assert_eq!(extract_option_value(out, "scan").as_deref(), Some("yes"));
    }

    #[test]
    fn extracts_range_and_list_options() {
        let out = concat!(
            "    --source Flatbed|ADF Front|ADF Back|ADF Duplex [ADF Front]\n",
            "    --resolution 50..600dpi (in steps of 1) [600]\n",
            "    --page-loaded[=(yes|no)] [yes] [hardware]\n",
        );
        assert_eq!(extract_option_value(out, "source").as_deref(), Some("ADF Front"));
        assert_eq!(extract_option_value(out, "resolution").as_deref(), Some("600"));
        assert_eq!(extract_option_value(out, "page-loaded").as_deref(), Some("yes"));
        assert_eq!(extract_option_value(out, "missing"), None);
    }

    #[test]
    fn parses_all_options() {
        let out = "    --mode Lineart|Gray|Color [Color]\n    --scan[=(yes|no)] [no] [hardware]\n";
        let map = parse_all_options(out);
        assert_eq!(map.get("mode").map(|s| s.as_str()), Some("Color"));
        assert_eq!(map.get("scan").map(|s| s.as_str()), Some("no"));
    }
}