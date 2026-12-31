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

/// Constraints a device reports for one of its numeric options, parsed from
/// the `scanimage -A` spec — e.g. `50..600dpi (in steps of 1)`.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct OptionConstraint {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub unit: Option<String>,
}

/// Everything `scanimage -A` tells us about a device: the current value of
/// every option, the numeric range/step constraints where reported, and the
/// options the backend marks as read-only hardware state.
#[derive(Debug, Clone, Default)]
pub struct DeviceOptions {
    pub values: HashMap<String, String>,
    pub constraints: HashMap<String, OptionConstraint>,
    /// Options tagged `[hardware]` in the `-A` output — sensors and state
    /// the backend does not accept writes for.
    pub read_only: Vec<String>,
}

#[async_trait]
pub trait Scanner: Send + Sync {
    /// List available devices.
    async fn list_devices(&self) -> Result<Vec<ScannerDevice>>;

    /// Read a device's options (parsed from `scanimage -A`): the current
    /// value of every option, plus numeric range/step constraints where the
    /// backend reports them.
    ///
    /// This is used both for hardware sensors (the `scan` button, `page-loaded`,
    /// ...) and for exposing a device's capabilities to the UI.
    async fn read_options(&self, device: &str) -> Result<DeviceOptions>;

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
        if let Some(next) = rest.chars().next()
            && (next.is_ascii_alphanumeric() || next == '-' || next == '_')
        {
            continue;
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
                {
                    let close = rest[i..].find(']')?;
                    i += close + 1;
                    continue;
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

/// Parse the allowed-range specs of all options from `scanimage -A` output.
///
/// Only numeric ranges are recognised (`50..600dpi (in steps of 1)`);
/// booleans, enums and free-text options yield no entry. The spec is the
/// text between the option name and the bracketed current value.
pub fn parse_all_constraints(options_output: &str) -> HashMap<String, OptionConstraint> {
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
        if let Some(spec) = spec_before_value(rest)
            && let Some(constraint) = parse_range_spec(spec)
        {
            map.insert(name, constraint);
        }
    }
    map
}

/// The text before the bracketed current value, skipping `[=(...)]` allowed-
/// values groups (mirrors [`first_current_value`]). `None` when the line has
/// no current-value bracket — without one we will not guess a range.
fn spec_before_value(rest: &str) -> Option<&str> {
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                // Skip the `[=(...)]` allowed-values spec.
                {
                    let close = rest[i..].find(']')?;
                    i += close + 1;
                    continue;
                }
            }
            return Some(&rest[..i]);
        }
        i += 1;
    }
    None
}

/// Parse a range spec like `50..600dpi (in steps of 1)` or `-100..100
/// (in steps of 0.5)`. Returns `None` for anything that is not a plain
/// numeric range — enums (`A|B|C`), booleans, free text.
fn parse_range_spec(spec: &str) -> Option<OptionConstraint> {
    let spec = spec.trim();

    // Peel off an optional "(in steps of N)" suffix.
    let mut step = None;
    let mut range_part = spec;
    if let Some(idx) = spec.find("(in steps of") {
        let after = &spec[idx + "(in steps of".len()..];
        let digits: String = after
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
            .collect();
        step = digits.parse::<f64>().ok();
        range_part = spec[..idx].trim();
    }

    // "min..max[unit]"
    let dots = range_part.find("..")?;
    let (min, _) = leading_number(range_part[..dots].trim())?;
    let (max, unit) = leading_number(range_part[dots + 2..].trim())?;

    // Whatever trails the maximum must be a unit (letters/%), not junk.
    let unit = if unit.is_empty() {
        None
    } else if unit.chars().all(|c| c.is_ascii_alphabetic() || c == '%') {
        Some(unit.to_string())
    } else {
        return None;
    };

    Some(OptionConstraint {
        min: Some(min),
        max: Some(max),
        step,
        unit,
    })
}

/// Split a leading number off a string, returning its value and the trimmed
/// remainder. `None` when the string does not start with a number.
fn leading_number(s: &str) -> Option<(f64, &str)> {
    let t = s.trim_start();
    let end = t
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '.' || *c == '-'))
        .map(|(i, _)| i)
        .unwrap_or(t.len());
    if end == 0 {
        return None;
    }
    let (num, rest) = t.split_at(end);
    Some((num.parse().ok()?, rest.trim()))
}

/// Names of the options the backend tags `[hardware]` in its `-A` output —
/// read-only sensors and state (the `scan` button, `page-loaded`, paper-size
/// detectors, …). These are not settable via `scanimage`.
pub fn parse_read_only(options_output: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in options_output.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("--") || !trimmed.contains("[hardware]") {
            continue;
        }
        let after_dashes = &trimmed[2..];
        let name: String = after_dashes
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if !name.is_empty() {
            out.push(name);
        }
    }
    out.sort();
    out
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
        assert_eq!(
            extract_option_value(out, "source").as_deref(),
            Some("ADF Front")
        );
        assert_eq!(
            extract_option_value(out, "resolution").as_deref(),
            Some("600")
        );
        assert_eq!(
            extract_option_value(out, "page-loaded").as_deref(),
            Some("yes")
        );
        assert_eq!(extract_option_value(out, "missing"), None);
    }

    #[test]
    fn parses_all_options() {
        let out = "    --mode Lineart|Gray|Color [Color]\n    --scan[=(yes|no)] [no] [hardware]\n";
        let map = parse_all_options(out);
        assert_eq!(map.get("mode").map(|s| s.as_str()), Some("Color"));
        assert_eq!(map.get("scan").map(|s| s.as_str()), Some("no"));
    }

    #[test]
    fn parses_numeric_range_constraints() {
        // Real `scanimage -A` line from a Fujitsu ScanSnap iX500.
        let map = parse_all_constraints("    --resolution 50..600dpi (in steps of 1) [600]\n");
        let c = map.get("resolution").expect("resolution constraint");
        assert_eq!(c.min, Some(50.0));
        assert_eq!(c.max, Some(600.0));
        assert_eq!(c.step, Some(1.0));
        assert_eq!(c.unit.as_deref(), Some("dpi"));
    }

    #[test]
    fn constraints_ignore_booleans_enums_and_text() {
        let out = "    --scan[=(yes|no)] [no] [hardware]\n\
                   --page-loaded[=(yes|no)] [yes] [hardware]\n\
                   --source Flatbed|ADF Front|ADF Back|ADF Duplex [ADF Front]\n\
                   --mode Lineart|Gray|Color [Lineart]\n\
                   --bgcolor[=(Default|White|Black)] [Default]\n";
        assert!(parse_all_constraints(out).is_empty());
    }

    #[test]
    fn constraints_handle_edge_forms() {
        // No unit, no step.
        let map = parse_all_constraints("    --threshold 0..100 [50]\n");
        let c = map.get("threshold").unwrap();
        assert_eq!(
            (c.min, c.max, c.step, c.unit.as_deref()),
            (Some(0.0), Some(100.0), None, None)
        );
        // Negative minimum, fractional step.
        let map = parse_all_constraints("    --brightness -100..100 (in steps of 0.5) [0]\n");
        let c = map.get("brightness").unwrap();
        assert_eq!(
            (c.min, c.max, c.step),
            (Some(-100.0), Some(100.0), Some(0.5))
        );
        // No current-value bracket: do not guess.
        assert!(parse_all_constraints("    --resolution 50..600dpi\n").is_empty());
        // Junk after the maximum is not a unit.
        assert!(parse_all_constraints("    --foo 1..2abc def [x]\n").is_empty());
    }

    #[test]
    fn realistic_output_yields_only_numeric_ranges() {
        let out = "    --mode Lineart|Gray|Color [Lineart]\n\
                   --source ADF Front|ADF Back|ADF Duplex [ADF Front]\n\
                   --resolution 50..600dpi (in steps of 1) [600]\n\
                   --scan[=(yes|no)] [no] [hardware]\n\
                   --page-loaded[=(yes|no)] [yes] [hardware]\n";
        let map = parse_all_constraints(out);
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("resolution"));
    }

    #[test]
    fn parses_read_only_hardware_options() {
        // Real `[hardware]` tags from a Fujitsu ScanSnap iX500.
        let out = "    --scan[=(yes|no)] [no] [hardware]\n\
                   --page-loaded[=(yes|no)] [yes] [hardware]\n\
                   --cover-open[=(yes|no)] [no] [hardware]\n\
                   --resolution 50..600dpi (in steps of 1) [600]\n\
                   --brightness -127..127 [0]\n";
        assert_eq!(
            parse_read_only(out),
            vec![
                "cover-open".to_string(),
                "page-loaded".to_string(),
                "scan".to_string()
            ]
        );
    }

    #[test]
    fn read_only_ignores_options_without_the_tag() {
        let out = "    --resolution 50..600dpi [600]\n    --bgcolor[=(Default|White)] [Default]\n";
        assert!(parse_read_only(out).is_empty());
    }
}
