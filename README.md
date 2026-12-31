# WebScan

Turn a document scanner into a network service.

Load paper into the feeder, press the **physical button on the scanner**, and
WebScan scans every sheet currently in the ADF into **one PDF** — downloadable
from a small web UI or via its HTTP API. No desktop software, no vendor
daemons: just a tiny Docker container driving [SANE](http://sane-project.org).

Currently targeted at the **Fujitsu ScanSnap iX500** (USB `04c5:132b`,
`sane-backends` `fujitsu` driver), but because it goes through SANE it works
with **any SANE-supported scanner** — ScanSnap iX100/iX400/iX500/fc600… ,
Ricoh fi-series, and hundreds more.

```
┌────────────┐   USB    ┌──────────────────────────────────────────┐
│  scanner   │◄────────►│ Docker container                         │
│ (button +  │  poll    │  button watcher ─► job queue ─► worker   │
│  ADF)      │  sensor  │                        │                 │
└────────────┘          │              scanimage ─► page images    │
                        │                        │                 │
                        │              printpdf  ─► one PDF/batch  │
                        │                        │                 │
   browser ◄────────────│  axum web UI + REST API (port 8080)      │
                        └──────────────────────────────────────────┘
```

## How the button works

The Fujitsu SANE backend exposes the scanner's hardware sensors as options —
`scan` (the button), `page-loaded`, `cover-open`, `power-save`. There is no
event/interrupt API, so WebScan **polls** the `scan` sensor a few times a
second (`scanimage -A`). The sensor reads `yes` for roughly a second after a
press, which is longer than the 400 ms poll interval, so every press is
captured exactly once:

* edge-triggered + debounced — one press = one job = one PDF;
* the watcher pauses while a scan is running (a scanner is a single device);
* after a press WebScan waits ~2 s before scanning, because Fujitsu units
  throw I/O errors if polled/scanned immediately after a button press;
* optionally (`button.require_paper = true`) presses are ignored when the
  feeder reports empty.

**Unplug/replug is fully supported.** Every probe is a fresh `scanimage`
process, so there are no stale USB handles to clean up. When the scanner
disappears, five failed polls (~2 s) mark it offline and the watcher retries
detection every 2 s; plug it back in and it is picked up automatically —
button presses work again with no restart. Quick probes (`-L`/`-A`) have
their own timeout (`scanner.probe_timeout_secs`, default 10 s), so even a
wedged USB stack can't stall the watcher or the web UI. A scan interrupted by
an unplug fails the job cleanly — a partial PDF is never saved as if it were
complete — while an ADF that simply runs dry mid-batch keeps the pages that
were already scanned. If you pinned `scanner.device` and your backend changes
its device ID across replugs, WebScan logs a warning naming the devices it
*can* see; clearing the setting restores auto-detect.

## Quick start (Docker)

```bash
docker compose up -d --build
# open http://localhost:8080
```

…or with plain Docker, including USB passthrough:

```bash
docker build -t webscan .
docker run -d --name webscan \
  -p 8080:8080 \
  -v ./scans:/scans \
  -v /dev/bus/usb:/dev/bus/usb \
  --device-cgroup-rule='c 189:* rmw' \
  webscan
```

Then: load the ADF, press the scanner button, and watch the job appear in the
UI. The PDFs land in `./scans` on the host.

### Why `-v /dev/bus/usb` + `--device-cgroup-rule` (and not `--device`)

It looks equivalent, but it isn't — and the difference matters exactly for
unplug/replug. Measured on Docker 29 / cgroup v2:

* `--device /dev/bus/usb:/dev/bus/usb` makes Docker **snapshot** the device
  nodes that exist at container start (the container gets its own copies, not
  a live mount) and the device cgroup allows **only those exact minors**. A
  scanner replugged onto a new bus/device number is then invisible — opening
  its node fails with `EPERM` *even as root*.
* `-v /dev/bus/usb:/dev/bus/usb` bind-mounts the host directory **live** —
  new nodes created by the host's udev appear immediately — and
  `--device-cgroup-rule='c 189:* rmw'` allows the whole USB major (189), so
  devices that show up later are permitted too.

Verified: with the `-v` recipe, a synthetic node with a not-yet-existing USB
minor passes the cgroup check (fails only with `ENODEV`, i.e. "no such
device", instead of `EPERM`), and real nodes open fine under SELinux
enforcing. The cgroup rule is scoped to the USB major only.

### USB permissions & running as non-root

By default the container runs as **root**, and with the `/dev/bus/usb`
passthrough above that is all you need: root inside the container (via
Docker's `DAC_OVERRIDE` capability) can open the scanner's device node
regardless of its host-side mode bits — no udev rules required on the host.

The image also ships an unprivileged `webscan` user (uid/gid 1000) and owns
`/scans`, so the container can just as well run with `--user`:

```bash
docker run -d --user "$(id -u):$(id -g)" \
  -p 8080:8080 -v ./scans:/scans \
  -v /dev/bus/usb:/dev/bus/usb --device-cgroup-rule='c 189:* rmw' \
  webscan
```

The webscan process itself needs nothing privileged (port 8080 is
unprivileged, SANE is a userspace library, intermediate pages go to `/tmp`).
The one host-side requirement: USB device nodes are typically
`root:root 0664` — *read-only* for everyone else — and SANE needs **write**
access to the device for its control transfers. So for non-root runs, grant
access once with a udev rule, `/etc/udev/rules.d/99-scansnap.rules`:

```
SUBSYSTEM=="usb", ATTRS{idVendor}=="04c5", ATTRS{idProduct}=="132b", MODE="0666"
```

```bash
sudo udevadm control --reload && sudo udevadm trigger
```

Notes:

* The UID/GID passed to `--user` must be able to write the host directory
  behind `/scans` (a `./scans` created by your user just works). The image
  owns `/scans` as uid 1000, so `--user 1000:1000` also works with anonymous
  volumes.
* Prefer tighter permissions? Use `GROUP="<gid>"` + `MODE="0660"` in the rule
  and add `--group-add <gid>` (numeric GID; it need not exist in the image).
* Whole-bus passthrough is deliberate: single device nodes
  (`/dev/bus/usb/001/002`) change their bus numbers when the scanner is
  replugged.

## Mock mode (no hardware)

The whole pipeline — button → scan → PDF → download → UI — can be exercised
without a scanner:

```bash
docker run -d -p 8080:8080 -e WEBSCAN_MOCK=1 webscan
```

The UI grows a **MOCK MODE** badge and a **Simulate button press** button.
Locally: `WEBSCAN_MOCK=1 cargo run`.

## Configuration

There is **no configuration file** — the only files WebScan writes are the
scanned PDFs. Every setting comes from, in increasing order of precedence:

1. **Built-in defaults** (the values in the table below).
2. **Default overrides** — repeatable `--set key=value` CLI args and/or the
   `WEBSCAN_DEFAULTS` env var. These shift the *baseline*; the dedicated
   `WEBSCAN_*` variables (layer 3) still win over them:

   ```bash
   docker run ... webscan --set scan.resolution=600 --set "scan.extra_args=[--brightness=5]"
   docker run ... -e WEBSCAN_DEFAULTS="scan.resolution=600;logging.level=debug" webscan
   ```

   `key` is a dotted config path (`scan.resolution`, `server.bind`, … — the
   full list in `webscan --help`). Unknown keys and malformed values fail at
   startup instead of being silently ignored. This is also the only way to
   set the keys that have no dedicated env var: `scan.page_width_mm`,
   `scan.page_height_mm`, `scan.extra_args`, `output.pdf_compression`.
3. **`WEBSCAN_*` environment variables** — win over everything:

| Env var | Config key | Default | Meaning |
| --- | --- | --- | --- |
| `WEBSCAN_SERVER_BIND` | `server.bind` | `0.0.0.0:8080` | Listen address |
| `WEBSCAN_SCANNER_DEVICE` | `scanner.device` | *(auto)* | SANE device id |
| `WEBSCAN_SCAN_TIMEOUT_SECS` | `scanner.scan_timeout_secs` | `600` | Kill a batch scan after this long |
| `WEBSCAN_PROBE_TIMEOUT_SECS` | `scanner.probe_timeout_secs` | `10` | Timeout for `scanimage -L`/`-A` probes |
| `WEBSCAN_SCAN_RESOLUTION` | `scan.resolution` | `300` | DPI |
| `WEBSCAN_SCAN_MODE` | `scan.mode` | `Color` | `Color`/`Gray`/`Halftone`/`Lineart` |
| `WEBSCAN_SCAN_SOURCE` | `scan.source` | `ADF Duplex` | e.g. `Flatbed`, `ADF Front` |
| `WEBSCAN_SCAN_FORMAT` | `scan.format` | `png` | Page image format |
| `WEBSCAN_SCAN_MAX_PAGES` | `scan.max_pages` | — | Cap pages per batch |
| `WEBSCAN_OUTPUT_DIR` | `output.dir` | `/scans` | PDF destination |
| `WEBSCAN_OUTPUT_TEMPLATE` | `output.filename_template` | `scan-{timestamp}.pdf` | `{timestamp}` `{date}` `{time}` `{id}` |
| `WEBSCAN_OUTPUT_KEEP_PAGES` | `output.keep_pages` | `false` | Keep page images |
| `WEBSCAN_BUTTON_ENABLED` | `button.enabled` | `true` | Watch the button |
| `WEBSCAN_BUTTON_OPTION` | `button.option` | `scan` | Sensor option name |
| `WEBSCAN_BUTTON_POLL_MS` | `button.poll_interval_ms` | `400` | Poll interval |
| `WEBSCAN_BUTTON_PRESS_DELAY_MS` | `button.press_delay_ms` | `2000` | Settle delay after press |
| `WEBSCAN_BUTTON_DEBOUNCE_MS` | `button.debounce_ms` | `1000` | Debounce window |
| `WEBSCAN_BUTTON_REQUIRE_PAPER` | `button.require_paper` | `false` | Ignore presses on empty feeder |
| `WEBSCAN_MOCK` | `mock.enabled` | `false` | Virtual scanner + button |
| `WEBSCAN_MOCK_PAGES` | `mock.pages_per_scan` | `3` | Fake pages per mock scan |
| `WEBSCAN_LOG_LEVEL` | `logging.level` | `info` | Or use `RUST_LOG` |

Most settings are also editable live in the UI (**⚙ Settings**, saved via
`PUT /api/config`) and take effect on the next scan — but **in memory only**:
a restart returns to whatever the CLI args and environment specify. The
**Reset to defaults** button in the settings modal refills the form with the
startup baseline (built-in defaults plus any `--set` / `WEBSCAN_DEFAULTS` /
`WEBSCAN_*` overrides) for review before you save.

To make UI tweaks stick across restarts, the settings modal also **exports
your current settings as `WEBSCAN_*` lines** (**Export as environment
variables**, same endpoint as `GET /api/config/env`): only the values that
differ from the built-in defaults are listed, and keys without a dedicated
variable are collected into a single `WEBSCAN_DEFAULTS` line. Paste them into
a compose `environment:` block or an `--env-file`.

## Using a different scanner

1. Make sure its SANE backend is in the container. The image ships the
   Fujitsu backend; for others add the matching `sane-backend-*` Alpine
   package in the `Dockerfile` (e.g. `sane-backend-pixma`, `sane-backend-rcs`, …)
   or build your own layer on top.
2. Check what it exposes: `docker exec -it webscan scanimage -L` and
   `docker exec -it webscan scanimage -d <device> -A`.
3. Adjust `scan.source` / `scan.mode` and, if the button sensor has another
   name, `button.option` (look for a `[hardware]` boolean option in `-A`
   output). If the backend exposes no button sensor, set
   `WEBSCAN_BUTTON_ENABLED=false` (or `--set button.enabled=false`) and use
   **Scan now** / `POST /api/scan`.

## API

| Method & path | Purpose |
| --- | --- |
| `GET /api/health` | Liveness + mock flag |
| `GET /api/status` | Device, sensors, button state, job counts, settings snapshot |
| `GET /api/scanners` | Detected devices |
| `GET /api/scanners/options?device=` | Device options, numeric constraints (e.g. the resolution range) and the read-only sensor list |
| `POST /api/scan` | Queue a manual scan |
| `GET /api/jobs` / `GET /api/jobs/{id}` | Job history / one job |
| `GET /api/jobs/{id}/pdf` | Download the PDF |
| `DELETE /api/jobs/{id}` | Delete job + PDF |
| `GET` / `PUT /api/config` | Read / partial-update config (in memory; restart returns to the CLI/env baseline) |
| `GET /api/config/defaults` | The startup baseline behind **Reset to defaults** |
| `GET /api/config/env` | Current settings as copyable `WEBSCAN_*` lines (non-defaults only) |
| `POST /api/simulate-button` | Mock mode only: fire the virtual button |

## Security

The web UI and API have **no authentication**. Anyone who can reach the port
can trigger scans, download every PDF, and change the configuration. This is
by design for a trusted home/office LAN — but it means you should **not**
expose the port to the internet. If you need remote access, put WebScan
behind an authenticating reverse proxy, a VPN, or an SSH/tailnet tunnel.

Config changes made through the API are runtime-only (they reset on restart);
`scanner.probe_timeout_secs`, `mock.enabled`, and `server.bind` are read once
at startup and require a container restart to take effect.

## Development

```bash
cargo build          # debug build
cargo test           # unit tests (parsers, job store, PDF, config)
cargo run            # run against real hardware (needs scanimage)
WEBSCAN_MOCK=1 cargo run   # run without hardware
```

Layout:

```
src/
  main.rs        wiring, router, graceful shutdown
  config.rs      TOML + env config
  state.rs       shared AppState
  button.rs      ButtonSource trait, SANE sensor watcher, mock button
  jobs.rs        job store + serialised scan worker
  scanner/       Scanner trait, SANE (scanimage) + mock implementations
  pdf.rs         page images -> multi-page PDF (printpdf)
  api.rs         REST handlers
  web.rs         embedded static UI (rust-embed)
  static/        index.html, app.js, style.css
```

Design notes:

* **One PDF per press** — pages are scanned as individual images
  (`scanimage --batch=page%03d.png`) and assembled with `printpdf`, because
  `scanimage --format=pdf` silently drops all but the first page on several
  backends. Page size = image pixels ÷ scan DPI, so scans are never rescaled.
* **Single worker** — scans are serialised through one task; the UI shows
  queue/progress states.
* **Generic** — everything hardware-facing sits behind the `Scanner` and
  `ButtonSource` traits.
