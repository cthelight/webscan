//! Configuration loading and environment overrides.
//!
//! Configuration is read from a TOML file (optional) and then overridden by
//! `WEBSCAN_*` environment variables, which is what makes the container easy to
//! drive from `docker run -e ...` / docker-compose.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub server: ServerConfig,
    pub scanner: ScannerConfig,
    pub scan: ScanConfig,
    pub output: OutputConfig,
    pub button: ButtonConfig,
    pub mock: MockConfig,
    pub logging: LoggingConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            scanner: ScannerConfig::default(),
            scan: ScanConfig::default(),
            output: OutputConfig::default(),
            button: ButtonConfig::default(),
            mock: MockConfig::default(),
            logging: LoggingConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Address the HTTP server binds to, e.g. `0.0.0.0:8080`.
    pub bind: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:8080".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScannerConfig {
    /// Explicit SANE device name, e.g. `fujitsu:ScanSnap iX500:1234`.
    /// Leave empty to auto-detect the first device reported by `scanimage -L`.
    pub device: String,
    /// How long a single batched scan may run before it is killed, in seconds.
    pub scan_timeout_secs: u64,
    /// Timeout for quick `scanimage -L` / `-A` probes (device listing and
    /// sensor polling). Keeps a wedged USB stack from stalling the watcher.
    pub probe_timeout_secs: u64,
}

impl Default for ScannerConfig {
    fn default() -> Self {
        Self {
            device: String::new(),
            scan_timeout_secs: 600,
            probe_timeout_secs: 10,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanConfig {
    /// Scan resolution in DPI.
    pub resolution: u32,
    /// Color mode: `Color`, `Gray`, `Lineart`, `Halftone` (backend dependent).
    pub mode: String,
    /// Scan source. For the Fujitsu iX500 use `ADF Duplex` to scan both sides.
    pub source: String,
    /// Intermediate page image format written by `scanimage`: `png`, `jpeg`, `tiff`.
    pub format: String,
    /// Optional fixed page width in millimetres.
    pub page_width_mm: Option<f64>,
    /// Optional fixed page height in millimetres.
    pub page_height_mm: Option<f64>,
    /// Optional cap on the number of pages (`scanimage --batch-count`).
    pub max_pages: Option<u32>,
    /// Raw extra arguments appended to the `scanimage` invocation.
    pub extra_args: Vec<String>,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            resolution: 300,
            mode: "Color".into(),
            source: "ADF Duplex".into(),
            format: "png".into(),
            page_width_mm: None,
            page_height_mm: None,
            max_pages: None,
            extra_args: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputConfig {
    /// Directory where finished PDFs are written.
    pub dir: PathBuf,
    /// PDF filename template. Placeholders: `{timestamp}` `{date}` `{time}` `{id}`.
    pub filename_template: String,
    /// Keep the intermediate per-page images after the PDF is built.
    pub keep_pages: bool,
    /// Image compression inside the PDF: `auto`, `jpeg`, `flate`, `none`.
    pub pdf_compression: String,
}

impl Default for OutputConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("/scans"),
            filename_template: "scan-{timestamp}.pdf".into(),
            keep_pages: false,
            pdf_compression: "auto".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ButtonConfig {
    /// Enable the physical-button watcher.
    pub enabled: bool,
    /// Name of the SANE hardware sensor option that reports the button.
    /// The Fujitsu backend exposes this as `scan`.
    pub option: String,
    /// How often the button sensor is polled, in milliseconds.
    pub poll_interval_ms: u64,
    /// Wait this long after a press before actually scanning (ms). The Fujitsu
    /// scanner needs a moment to settle; scanning immediately causes I/O errors.
    pub press_delay_ms: u64,
    /// Ignore further presses for this long after one was accepted (ms).
    pub debounce_ms: u64,
    /// Only start a button scan when a sheet is detected in the feeder
    /// (uses the `page-loaded` sensor when the backend exposes it).
    pub require_paper: bool,
}

impl Default for ButtonConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            option: "scan".into(),
            poll_interval_ms: 400,
            press_delay_ms: 2000,
            debounce_ms: 1000,
            require_paper: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MockConfig {
    /// Run without hardware: a virtual scanner + virtual button.
    pub enabled: bool,
    /// How many fake pages a mock scan produces.
    pub pages_per_scan: usize,
}

impl Default for MockConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            pages_per_scan: 3,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    /// `error`, `warn`, `info`, `debug` or `trace`.
    pub level: String,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".into(),
        }
    }
}

/// Candidate config-file locations probed when no explicit path is given.
const DEFAULT_CONFIG_PATHS: &[&str] = &["/etc/webscan/config.toml", "./webscan.toml", "webscan.toml"];

/// Load configuration from an explicit path, the `WEBSCAN_CONFIG` env var, a
/// default location, or built-in defaults — then apply `WEBSCAN_*` overrides.
pub fn load(explicit: Option<&Path>) -> Result<Config> {
    let mut config = load_file(explicit)?;
    apply_env_overrides(&mut config);
    Ok(config)
}

fn load_file(explicit: Option<&Path>) -> Result<Config> {
    if let Some(path) = explicit {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config file {}", path.display()))?;
        let config: Config =
            toml::from_str(&text).with_context(|| format!("parsing config file {}", path.display()))?;
        return Ok(config);
    }

    if let Ok(from_env) = std::env::var("WEBSCAN_CONFIG") {
        let path = PathBuf::from(&from_env);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading config file {}", path.display()))?;
        let config: Config = toml::from_str(&text)
            .with_context(|| format!("parsing config file {}", path.display()))?;
        return Ok(config);
    }

    for candidate in DEFAULT_CONFIG_PATHS {
        let path = Path::new(candidate);
        if path.is_file() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading config file {}", path.display()))?;
            let config: Config = toml::from_str(&text)
                .with_context(|| format!("parsing config file {}", path.display()))?;
            tracing::info!("loaded config from {}", path.display());
            return Ok(config);
        }
    }

    tracing::info!("no config file found; using defaults + environment");
    Ok(Config::default())
}

fn apply_env_overrides(config: &mut Config) {
    macro_rules! env_str {
        ($key:literal, $slot:expr) => {
            if let Ok(v) = std::env::var($key) {
                if !v.is_empty() {
                    *$slot = v;
                }
            }
        };
    }
    macro_rules! env_path {
        ($key:literal, $slot:expr) => {
            if let Ok(v) = std::env::var($key) {
                if !v.is_empty() {
                    *$slot = PathBuf::from(v);
                }
            }
        };
    }
    env_str!("WEBSCAN_SERVER_BIND", &mut config.server.bind);
    env_str!("WEBSCAN_SCANNER_DEVICE", &mut config.scanner.device);
    env_str!("WEBSCAN_SCAN_MODE", &mut config.scan.mode);
    env_str!("WEBSCAN_SCAN_SOURCE", &mut config.scan.source);
    env_str!("WEBSCAN_SCAN_FORMAT", &mut config.scan.format);
    env_str!("WEBSCAN_OUTPUT_TEMPLATE", &mut config.output.filename_template);
    env_str!("WEBSCAN_BUTTON_OPTION", &mut config.button.option);
    env_str!("WEBSCAN_LOG_LEVEL", &mut config.logging.level);

    env_path!("WEBSCAN_OUTPUT_DIR", &mut config.output.dir);

    if let Ok(v) = std::env::var("WEBSCAN_SCAN_RESOLUTION") {
        if let Ok(n) = v.trim().parse::<u32>() {
            config.scan.resolution = n;
        }
    }
    if let Ok(v) = std::env::var("WEBSCAN_SCAN_TIMEOUT_SECS") {
        if let Ok(n) = v.trim().parse::<u64>() {
            config.scanner.scan_timeout_secs = n;
        }
    }
    if let Ok(v) = std::env::var("WEBSCAN_PROBE_TIMEOUT_SECS") {
        if let Ok(n) = v.trim().parse::<u64>() {
            config.scanner.probe_timeout_secs = n;
        }
    }
    if let Ok(v) = std::env::var("WEBSCAN_SCAN_MAX_PAGES") {
        if let Ok(n) = v.trim().parse::<u32>() {
            config.scan.max_pages = Some(n);
        }
    }
    if let Ok(v) = std::env::var("WEBSCAN_BUTTON_POLL_MS") {
        if let Ok(n) = v.trim().parse::<u64>() {
            config.button.poll_interval_ms = n;
        }
    }
    if let Ok(v) = std::env::var("WEBSCAN_BUTTON_PRESS_DELAY_MS") {
        if let Ok(n) = v.trim().parse::<u64>() {
            config.button.press_delay_ms = n;
        }
    }
    if let Ok(v) = std::env::var("WEBSCAN_BUTTON_DEBOUNCE_MS") {
        if let Ok(n) = v.trim().parse::<u64>() {
            config.button.debounce_ms = n;
        }
    }
    if let Ok(v) = std::env::var("WEBSCAN_MOCK_PAGES") {
        if let Ok(n) = v.trim().parse::<usize>() {
            config.mock.pages_per_scan = n;
        }
    }

    if let Some(b) = parse_bool(std::env::var("WEBSCAN_BUTTON_ENABLED").ok().as_deref()) {
        config.button.enabled = b;
    }
    if let Some(b) = parse_bool(std::env::var("WEBSCAN_BUTTON_REQUIRE_PAPER").ok().as_deref()) {
        config.button.require_paper = b;
    }
    if let Some(b) = parse_bool(std::env::var("WEBSCAN_OUTPUT_KEEP_PAGES").ok().as_deref()) {
        config.output.keep_pages = b;
    }
    if let Some(b) = parse_bool(std::env::var("WEBSCAN_MOCK").ok().as_deref()) {
        config.mock.enabled = b;
    }
}

fn parse_bool(raw: Option<&str>) -> Option<bool> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("1") | Some("true") | Some("yes") | Some("on") => Some(true),
        Some("0") | Some("false") | Some("no") | Some("off") => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_serializable() {
        let config = Config::default();
        let text = toml::to_string(&config).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.scan.resolution, config.scan.resolution);
        assert_eq!(back.button.option, config.button.option);
    }

    #[test]
    fn parse_bool_variants() {
        assert_eq!(parse_bool(Some("true")), Some(true));
        assert_eq!(parse_bool(Some("0")), Some(false));
        assert_eq!(parse_bool(Some("maybe")), None);
    }
}