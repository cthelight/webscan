//! Configuration: built-in defaults plus operator overrides.
//!
//! There is no configuration file — the only files WebScan writes are the
//! scanned PDFs. Values resolve in this order, each layer overriding the one
//! before:
//!
//! 1. the built-in defaults in this file;
//! 2. default overrides — the `WEBSCAN_DEFAULTS` env var and/or repeated
//!    `--set key=value` CLI args (the args win over the env var);
//! 3. `WEBSCAN_*` environment variables, which win over everything;
//! 4. live edits from the UI/API — in memory only; a restart returns to
//!    whatever layers 1–3 specify.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct Config {
    pub server: ServerConfig,
    pub scanner: ScannerConfig,
    pub scan: ScanConfig,
    pub output: OutputConfig,
    pub button: ButtonConfig,
    pub mock: MockConfig,
    pub logging: LoggingConfig,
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

/// The startup configuration baseline, plus which defaults were overridden.
/// Immutable after startup: this is what the UI's "reset to defaults" restores.
#[derive(Debug, Clone)]
pub struct Defaults {
    /// The config a fresh start would run with: built-in defaults plus the
    /// `--set` / `WEBSCAN_DEFAULTS` and `WEBSCAN_*` overrides.
    pub config: Config,
    /// Config keys whose *default* was overridden via `--set` /
    /// `WEBSCAN_DEFAULTS`, e.g. `["scan.resolution"]` (sorted).
    pub overridden: Vec<String>,
}

/// Resolve the configuration: built-in defaults → `WEBSCAN_DEFAULTS` →
/// `--set` overrides → `WEBSCAN_*` environment overrides. There is no
/// config-file layer: the environment (plus CLI args) is the only input.
pub fn load(overrides: &[String]) -> Result<Defaults> {
    let mut base =
        serde_json::to_value(Config::default()).context("serializing built-in defaults")?;
    let mut overridden = BTreeSet::new();

    if let Ok(spec) = std::env::var("WEBSCAN_DEFAULTS") {
        for entry in spec.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            apply_override(&mut base, entry, "WEBSCAN_DEFAULTS", &mut overridden)?;
        }
    }
    for entry in overrides {
        apply_override(&mut base, entry, "--set", &mut overridden)?;
    }

    let mut config: Config = serde_json::from_value(base).context(
        "invalid configuration — check the --set / WEBSCAN_DEFAULTS keys and value types",
    )?;
    apply_env_overrides(&mut config)?;
    tracing::info!("configuration resolved from defaults + --set/WEBSCAN_DEFAULTS + WEBSCAN_* env");
    Ok(Defaults {
        config,
        overridden: overridden.into_iter().collect(),
    })
}

/// Apply one `KEY=VALUE` override to the defaults tree. Keys are validated
/// against the schema, so a typo (`scan.resoltuion`) fails loudly at startup
/// instead of being silently ignored the way unknown serde fields would be.
fn apply_override(
    base: &mut Value,
    entry: &str,
    source: &str,
    overridden: &mut BTreeSet<String>,
) -> Result<()> {
    let (key, raw) = entry
        .split_once('=')
        .ok_or_else(|| anyhow!("{source}: expected KEY=VALUE, got {entry:?}"))?;
    let key = key.trim();
    if key.is_empty() {
        bail!("{source}: empty key in {entry:?}");
    }
    set_key(base, key, parse_value(raw))
        .with_context(|| format!("{source}: applying {entry:?}"))?;
    overridden.insert(key.to_string());
    Ok(())
}

/// Parse an override value: `true`/`false`/`null`, integers, floats,
/// `[a, b]` arrays, or a bare string (trimmed).
fn parse_value(raw: &str) -> Value {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("true") {
        return Value::Bool(true);
    }
    if t.eq_ignore_ascii_case("false") {
        return Value::Bool(false);
    }
    if t.eq_ignore_ascii_case("null") {
        return Value::Null;
    }
    if let Ok(n) = t.parse::<i64>() {
        return Value::from(n);
    }
    if let Some(n) = t.parse::<f64>().ok().and_then(serde_json::Number::from_f64) {
        return Value::Number(n);
    }
    if let Some(inner) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let inner = inner.trim();
        let items = if inner.is_empty() {
            Vec::new()
        } else {
            inner.split(',').map(parse_value).collect()
        };
        return Value::Array(items);
    }
    Value::String(t.to_string())
}

/// Set a dotted key (`scan.resolution`, `server.bind`) in the defaults tree,
/// refusing keys that are not part of the schema.
fn set_key(base: &mut Value, key: &str, value: Value) -> Result<()> {
    let parts: Vec<&str> = key.split('.').collect();
    if parts.iter().any(|p| p.is_empty()) {
        bail!("invalid config key {key:?}");
    }
    let root = base
        .as_object_mut()
        .ok_or_else(|| anyhow!("defaults are not a JSON object"))?;
    set_in(root, &parts, key, value)
}

fn set_in(
    obj: &mut serde_json::Map<String, Value>,
    parts: &[&str],
    key: &str,
    value: Value,
) -> Result<()> {
    let (head, rest) = parts.split_first().expect("split of a non-empty slice");
    let child = obj
        .get_mut(*head)
        .ok_or_else(|| anyhow!("unknown config key {key:?}"))?;
    if rest.is_empty() {
        *child = value;
        return Ok(());
    }
    let child_obj = child
        .as_object_mut()
        .ok_or_else(|| anyhow!("config key {key:?}: {head:?} is not a table"))?;
    set_in(child_obj, rest, key, value)
}

/// Apply the `WEBSCAN_*` environment overrides — the strongest layer: these
/// win over everything. Since the environment is the only configuration
/// input, an invalid value is a startup error rather than a silent fallback.
fn apply_env_overrides(config: &mut Config) -> Result<()> {
    macro_rules! env_str {
        ($key:literal, $slot:expr) => {
            if let Ok(v) = std::env::var($key) {
                let v = v.trim();
                if !v.is_empty() {
                    *$slot = v.to_string();
                }
            }
        };
    }
    macro_rules! env_num {
        ($key:literal, $slot:expr) => {
            if let Ok(v) = std::env::var($key) {
                let v = v.trim();
                if !v.is_empty() {
                    *$slot = v
                        .parse()
                        .map_err(|e| anyhow!("{}: invalid value {:?} ({e})", $key, v))?;
                }
            }
        };
    }
    macro_rules! env_opt_num {
        ($key:literal, $slot:expr) => {
            if let Ok(v) = std::env::var($key) {
                let v = v.trim();
                if !v.is_empty() {
                    *$slot = Some(
                        v.parse()
                            .map_err(|e| anyhow!("{}: invalid value {:?} ({e})", $key, v))?,
                    );
                }
            }
        };
    }
    macro_rules! env_bool {
        ($key:literal, $slot:expr) => {
            if let Ok(v) = std::env::var($key) {
                let v = v.trim();
                if !v.is_empty() {
                    *$slot = parse_bool(Some(v)).ok_or_else(|| {
                        anyhow!(
                            "{}: invalid boolean {:?} (use true/false, 1/0, yes/no or on/off)",
                            $key,
                            v
                        )
                    })?;
                }
            }
        };
    }
    env_str!("WEBSCAN_SERVER_BIND", &mut config.server.bind);
    env_str!("WEBSCAN_SCANNER_DEVICE", &mut config.scanner.device);
    env_str!("WEBSCAN_SCAN_MODE", &mut config.scan.mode);
    env_str!("WEBSCAN_SCAN_SOURCE", &mut config.scan.source);
    env_str!("WEBSCAN_SCAN_FORMAT", &mut config.scan.format);
    env_str!(
        "WEBSCAN_OUTPUT_TEMPLATE",
        &mut config.output.filename_template
    );
    env_str!("WEBSCAN_BUTTON_OPTION", &mut config.button.option);
    env_str!("WEBSCAN_LOG_LEVEL", &mut config.logging.level);

    if let Ok(v) = std::env::var("WEBSCAN_OUTPUT_DIR") {
        let v = v.trim();
        if !v.is_empty() {
            config.output.dir = PathBuf::from(v);
        }
    }

    env_num!("WEBSCAN_SCAN_RESOLUTION", &mut config.scan.resolution);
    env_num!(
        "WEBSCAN_SCAN_TIMEOUT_SECS",
        &mut config.scanner.scan_timeout_secs
    );
    env_num!(
        "WEBSCAN_PROBE_TIMEOUT_SECS",
        &mut config.scanner.probe_timeout_secs
    );
    env_opt_num!("WEBSCAN_SCAN_MAX_PAGES", &mut config.scan.max_pages);
    env_num!(
        "WEBSCAN_BUTTON_POLL_MS",
        &mut config.button.poll_interval_ms
    );
    env_num!(
        "WEBSCAN_BUTTON_PRESS_DELAY_MS",
        &mut config.button.press_delay_ms
    );
    env_num!("WEBSCAN_BUTTON_DEBOUNCE_MS", &mut config.button.debounce_ms);
    env_num!("WEBSCAN_MOCK_PAGES", &mut config.mock.pages_per_scan);

    env_bool!("WEBSCAN_BUTTON_ENABLED", &mut config.button.enabled);
    env_bool!(
        "WEBSCAN_BUTTON_REQUIRE_PAPER",
        &mut config.button.require_paper
    );
    env_bool!("WEBSCAN_OUTPUT_KEEP_PAGES", &mut config.output.keep_pages);
    env_bool!("WEBSCAN_MOCK", &mut config.mock.enabled);

    Ok(())
}

fn parse_bool(raw: Option<&str>) -> Option<bool> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("1") | Some("true") | Some("yes") | Some("on") => Some(true),
        Some("0") | Some("false") | Some("no") | Some("off") => Some(false),
        _ => None,
    }
}

// ---------------------------------------------------------------- env export

/// Config keys that have a dedicated `WEBSCAN_*` env var: (dotted key, env
/// name). The table order decides the order of the exported lines. Must stay
/// in sync with [`apply_env_overrides`] — the coverage test fails if a key
/// is ever missing from one side.
const ENV_VARS: &[(&str, &str)] = &[
    ("server.bind", "WEBSCAN_SERVER_BIND"),
    ("scanner.device", "WEBSCAN_SCANNER_DEVICE"),
    ("scanner.scan_timeout_secs", "WEBSCAN_SCAN_TIMEOUT_SECS"),
    ("scanner.probe_timeout_secs", "WEBSCAN_PROBE_TIMEOUT_SECS"),
    ("scan.resolution", "WEBSCAN_SCAN_RESOLUTION"),
    ("scan.mode", "WEBSCAN_SCAN_MODE"),
    ("scan.source", "WEBSCAN_SCAN_SOURCE"),
    ("scan.format", "WEBSCAN_SCAN_FORMAT"),
    ("scan.max_pages", "WEBSCAN_SCAN_MAX_PAGES"),
    ("output.dir", "WEBSCAN_OUTPUT_DIR"),
    ("output.filename_template", "WEBSCAN_OUTPUT_TEMPLATE"),
    ("output.keep_pages", "WEBSCAN_OUTPUT_KEEP_PAGES"),
    ("button.enabled", "WEBSCAN_BUTTON_ENABLED"),
    ("button.option", "WEBSCAN_BUTTON_OPTION"),
    ("button.poll_interval_ms", "WEBSCAN_BUTTON_POLL_MS"),
    ("button.press_delay_ms", "WEBSCAN_BUTTON_PRESS_DELAY_MS"),
    ("button.debounce_ms", "WEBSCAN_BUTTON_DEBOUNCE_MS"),
    ("button.require_paper", "WEBSCAN_BUTTON_REQUIRE_PAPER"),
    ("mock.enabled", "WEBSCAN_MOCK"),
    ("mock.pages_per_scan", "WEBSCAN_MOCK_PAGES"),
    ("logging.level", "WEBSCAN_LOG_LEVEL"),
];

/// Keys without a dedicated env var. When one differs from its default it is
/// exported as a `WEBSCAN_DEFAULTS` pair instead (same syntax as `--set`).
const DEFAULTS_ONLY_KEYS: &[&str] = &[
    "scan.page_width_mm",
    "scan.page_height_mm",
    "scan.extra_args",
    "output.pdf_compression",
];

/// One `KEY=VALUE` line of an env export.
#[derive(Debug, Clone, serde::Serialize)]
pub struct EnvExportEntry {
    pub env: String,
    pub key: String,
    pub value: String,
}

/// A copyable snapshot of the current settings as environment variables.
#[derive(Debug, Clone, serde::Serialize)]
pub struct EnvExport {
    /// Lines for keys that have a dedicated `WEBSCAN_*` variable.
    pub entries: Vec<EnvExportEntry>,
    /// `key=value` pairs for the keys without one, joined into a single
    /// `WEBSCAN_DEFAULTS` variable.
    pub defaults_pairs: Vec<String>,
    /// The ready-to-paste block: one `KEY=value` per line.
    pub script: String,
}

/// Diff `current` against the built-in defaults and render the differences as
/// environment variables. Only non-default values are included, so pasting
/// the result into a compose `environment:` block or `--env-file` reproduces
/// the current settings on the next start.
pub fn export_env(current: &Config) -> Result<EnvExport> {
    let mut live = BTreeMap::new();
    flatten_leaves(&serde_json::to_value(current)?, "", &mut live);
    let mut base = BTreeMap::new();
    flatten_leaves(&serde_json::to_value(Config::default())?, "", &mut base);

    let mut entries = Vec::new();
    for (key, env) in ENV_VARS {
        if let (Some(value), Some(default)) = (live.get(*key), base.get(*key))
            && value != default
        {
            entries.push(EnvExportEntry {
                env: (*env).to_string(),
                key: (*key).to_string(),
                value: to_override_value(value),
            });
        }
    }

    let mut defaults_pairs = Vec::new();
    for key in DEFAULTS_ONLY_KEYS {
        if let (Some(value), Some(default)) = (live.get(*key), base.get(*key))
            && value != default
        {
            defaults_pairs.push(format!("{key}={}", to_override_value(value)));
        }
    }

    let mut lines: Vec<String> = entries
        .iter()
        .map(|e| format!("{}={}", e.env, e.value))
        .collect();
    if !defaults_pairs.is_empty() {
        lines.push(format!("WEBSCAN_DEFAULTS={}", defaults_pairs.join(";")));
    }
    if lines.is_empty() {
        lines.push("# every setting is at its default — nothing to export".into());
    }

    Ok(EnvExport {
        entries,
        defaults_pairs,
        script: lines.join("\n"),
    })
}

/// Flatten a config JSON tree to dotted leaf paths (`scan.resolution` → 300).
/// Arrays count as leaves — the schema has no objects below the top two
/// levels.
fn flatten_leaves(value: &Value, prefix: &str, out: &mut BTreeMap<String, Value>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_leaves(v, &path, out);
            }
        }
        other => {
            out.insert(prefix.to_string(), other.clone());
        }
    }
}

/// Render a JSON value the way `--set`/`WEBSCAN_DEFAULTS` wants it: strings
/// bare, arrays as `[a,b]`, everything else via its JSON form (`true`, `600`,
/// `215.9`). Round-trips through [`parse_value`]. Arrays deliberately have no
/// space after the comma: the export is meant for copy-paste into shell
/// snippets and env files, and a space would break unquoted `$(...)` use.
fn to_override_value(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(to_override_value).collect();
            format!("[{}]", inner.join(","))
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn defaults_value() -> Value {
        serde_json::to_value(Config::default()).unwrap()
    }

    #[test]
    fn default_config_json_roundtrip() {
        let config = Config::default();
        let value = serde_json::to_value(&config).unwrap();
        let back: Config = serde_json::from_value(value).unwrap();
        assert_eq!(back.scan.resolution, config.scan.resolution);
        assert_eq!(back.output.dir, config.output.dir);
        assert_eq!(back.scan.max_pages, None);
        assert!(back.scan.extra_args.is_empty());
    }

    #[test]
    fn parse_value_kinds() {
        assert_eq!(parse_value("600"), json!(600));
        assert_eq!(parse_value("-5"), json!(-5));
        assert_eq!(parse_value(" 215.9 "), json!(215.9));
        assert_eq!(parse_value("true"), json!(true));
        assert_eq!(parse_value(" TRUE "), json!(true));
        assert_eq!(parse_value("false"), json!(false));
        assert_eq!(parse_value("null"), Value::Null);
        assert_eq!(parse_value("  Color  "), json!("Color"));
        assert_eq!(
            parse_value("[--brightness=5, --contrast=2]"),
            json!(["--brightness=5", "--contrast=2"])
        );
        assert_eq!(parse_value("[1, 2]"), json!([1, 2]));
        assert_eq!(parse_value("[]"), json!([]));
        // Not a number, not an array: stays a string.
        assert_eq!(parse_value("ADF Duplex"), json!("ADF Duplex"));
    }

    #[test]
    fn set_key_validates_against_the_schema() {
        let mut v = defaults_value();
        set_key(&mut v, "scan.resolution", json!(450)).unwrap();
        assert_eq!(v["scan"]["resolution"], json!(450));
        set_key(&mut v, "server.bind", json!("127.0.0.1:9090")).unwrap();
        assert_eq!(v["server"]["bind"], json!("127.0.0.1:9090"));

        // Typos and non-keys fail loudly instead of being silently ignored.
        assert!(set_key(&mut v, "scan.resoltuion", json!(1)).is_err());
        assert!(set_key(&mut v, "nope", json!(1)).is_err());
        assert!(set_key(&mut v, "scan..resolution", json!(1)).is_err());
        // Descending through a scalar is an error, not a crash.
        assert!(set_key(&mut v, "server.bind.x", json!(1)).is_err());
    }

    #[test]
    fn apply_override_parses_and_records() {
        let mut v = defaults_value();
        let mut seen = BTreeSet::new();
        apply_override(&mut v, "scan.resolution=600", "--set", &mut seen).unwrap();
        assert_eq!(v["scan"]["resolution"], json!(600));
        assert!(seen.contains("scan.resolution"));

        // Values may contain '=' (extra args) and commas inside arrays.
        apply_override(
            &mut v,
            "scan.extra_args=[--brightness=5,--contrast=2]",
            "--set",
            &mut seen,
        )
        .unwrap();
        assert_eq!(
            v["scan"]["extra_args"],
            json!(["--brightness=5", "--contrast=2"])
        );

        // Malformed entries error with the source named.
        let err = apply_override(&mut v, "scan.resolution", "--set", &mut seen).unwrap_err();
        assert!(err.to_string().contains("--set"), "{err}");
        assert!(apply_override(&mut v, "=600", "--set", &mut seen).is_err());
    }

    #[test]
    fn overrides_beat_builtins_and_bad_types_error() {
        let mut v = defaults_value();
        let mut seen = BTreeSet::new();
        apply_override(&mut v, "scan.resolution=450", "--set", &mut seen).unwrap();
        let cfg: Config = serde_json::from_value(v).unwrap();
        assert_eq!(cfg.scan.resolution, 450);
        assert_eq!(cfg.scan.mode, "Color"); // untouched keys keep built-ins

        // A value of the wrong type for its key is a clear error…
        let mut bad = defaults_value();
        apply_override(&mut bad, "scan.resolution=abc", "--set", &mut seen).unwrap();
        let err = serde_json::from_value::<Config>(bad).unwrap_err();
        assert!(err.to_string().contains("abc"), "{err}");
        // …and an unknown key never reaches deserialization.
        let mut unknown = defaults_value();
        assert!(apply_override(&mut unknown, "scan.nope=1", "--set", &mut seen).is_err());
    }

    #[test]
    fn export_env_of_defaults_is_empty() {
        let export = export_env(&Config::default()).unwrap();
        assert!(export.entries.is_empty());
        assert!(export.defaults_pairs.is_empty());
        assert!(export.script.starts_with('#'), "{}", export.script);
    }

    #[test]
    fn export_env_lists_only_non_defaults() {
        let mut cfg = Config::default();
        cfg.scan.resolution = 600;
        cfg.scan.source = "ADF Front".into();
        cfg.scan.max_pages = Some(10);
        cfg.output.keep_pages = true;
        cfg.scan.extra_args = vec!["--brightness=5".into()];
        cfg.scan.page_width_mm = Some(215.9);
        cfg.output.pdf_compression = "none".into();

        let export = export_env(&cfg).unwrap();
        let envs: Vec<&str> = export.entries.iter().map(|e| e.env.as_str()).collect();
        assert_eq!(
            envs,
            vec![
                "WEBSCAN_SCAN_RESOLUTION",
                "WEBSCAN_SCAN_SOURCE",
                "WEBSCAN_SCAN_MAX_PAGES",
                "WEBSCAN_OUTPUT_KEEP_PAGES",
            ],
            "table order, non-defaults only (mode stays Color → absent)"
        );
        assert_eq!(export.entries[0].value, "600");
        assert_eq!(export.entries[3].value, "true");
        assert_eq!(
            export.defaults_pairs,
            vec![
                "scan.page_width_mm=215.9",
                "scan.extra_args=[--brightness=5]",
                "output.pdf_compression=none",
            ],
            "keys without a dedicated var become WEBSCAN_DEFAULTS pairs, in table order"
        );
        assert!(export.script.contains("WEBSCAN_SCAN_RESOLUTION=600"));
        assert!(export
            .script
            .contains("WEBSCAN_DEFAULTS=scan.page_width_mm=215.9;scan.extra_args=[--brightness=5];output.pdf_compression=none"));
        assert!(
            !export.script.contains("WEBSCAN_SCAN_MODE"),
            "default-valued keys are not exported"
        );
    }

    #[test]
    fn export_values_round_trip_through_parse_value() {
        // Whatever export renders must be accepted back by parse_value.
        for v in [
            json!("ADF Duplex"),
            json!(600),
            json!(true),
            json!(215.9),
            json!(["--brightness=5", "--contrast=2"]),
        ] {
            let rendered = to_override_value(&v);
            assert_eq!(
                parse_value(&rendered),
                v,
                "round trip failed for {rendered:?}"
            );
        }
    }

    #[test]
    fn env_mapping_covers_every_config_key() {
        // Adding a config key without an env mapping (on either side) fails
        // here instead of silently dropping it from the export.
        let mut leaves = BTreeMap::new();
        flatten_leaves(
            &serde_json::to_value(Config::default()).unwrap(),
            "",
            &mut leaves,
        );
        let mapped: BTreeSet<&str> = ENV_VARS
            .iter()
            .map(|(k, _)| *k)
            .chain(DEFAULTS_ONLY_KEYS.iter().copied())
            .collect();
        for key in leaves.keys() {
            assert!(
                mapped.contains(key.as_str()),
                "config key {key:?} has no env mapping"
            );
        }
        for key in &mapped {
            assert!(
                leaves.contains_key(*key),
                "mapped key {key:?} is not a config key"
            );
        }
        assert_eq!(ENV_VARS.len() + DEFAULTS_ONLY_KEYS.len(), leaves.len());
    }

    #[test]
    fn parse_bool_variants() {
        assert_eq!(parse_bool(Some("true")), Some(true));
        assert_eq!(parse_bool(Some("0")), Some(false));
        assert_eq!(parse_bool(Some("maybe")), None);
    }
}
