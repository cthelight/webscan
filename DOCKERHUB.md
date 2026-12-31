# webscan

A self-hosted document scanner server in a browser tab. `webscan` turns a
locally-attached USB scanner into a button-press service: load the ADF, press
the scanner's physical **Scan** button, and everything in the feeder becomes
one PDF — assembled only when the batch completes, never half-written — ready
to download from the dependency-free web UI (vanilla HTML/JS, no build step)
or a plain HTTP API. The container runs SANE with the Fujitsu ScanSnap backend
baked in, works generically through `scanimage` for any SANE scanner, and
ships a mock scanner so you can try the whole flow without hardware.

**Platforms:** linux/amd64

## Quick start

Hand the container the host's USB bus as a *live* bind mount (so hot-plug
works — see Highlights) plus a volume for the finished PDFs:

```sh
docker run -d --name webscan \
    -p 8080:8080 \
    -v ./scans:/scans \
    -v /dev/bus/usb:/dev/bus/usb \
    --device-cgroup-rule='c 189:* rmw' \
    cthelight/webscan:latest
```

Then open <http://localhost:8080/>, load the ADF and press the scanner
button — the job appears in the UI and the PDF lands in `./scans` on the
host. No scanner handy? Add `-e WEBSCAN_MOCK=1` for a virtual scanner
(including a virtual button sensor); **Simulate button** in the UI presses
it for you (`make demo` exercises exactly this path).

### docker compose

```yaml
services:
  webscan:
    image: cthelight/webscan:latest
    ports:
      - "8080:8080"
    volumes:
      - ./scans:/scans          # finished PDFs
      # live bind mount, not a device snapshot: hot-plug works
      - /dev/bus/usb:/dev/bus/usb
    device_cgroup_rules:
      - 'c 189:* rmw' # 189 = usb_device major (see /proc/devices)
    restart: unless-stopped
```

A bind mount alone is not enough: the device cgroup must allow the nodes,
hence `device_cgroup_rules`. `189` is the `usb_device` major on Linux (check
`/proc/devices`). Whole-bus passthrough is deliberate — a replugged scanner
can come back on a new bus/device number, and single-node mounts or
`--device` snapshot the bus and freeze it.

### Running as your own user

The container runs as root by default, which needs **no host-side setup**:
root inside the container can open the scanner's device node regardless of
its host-side mode bits. It also runs as *any* uid (`docker run --user`) —
the image owns `/scans` as uid 1000 and the process itself needs nothing
privileged. Non-root runs have one host-side requirement: USB device nodes
are typically `root:root 0664` and SANE needs **write** access for its
control transfers, so grant it once with a udev rule
(`/etc/udev/rules.d/99-scansnap.rules`):

```
SUBSYSTEM=="usb", ATTRS{idVendor}=="04c5", ATTRS{idProduct}=="132b", MODE="0666"
```

```sh
sudo udevadm control --reload && sudo udevadm trigger
```

(That rule is for the ScanSnap iX500; adjust the ids for your scanner, or
use `GROUP="<gid>"` + `MODE="0660"` with `--group-add <gid>` for tighter
permissions.)

## Highlights

- **Physical button → one PDF.** The watcher polls the scanner's own button
  sensor (edge detection + debounce + optional paper check), scans
  everything loaded in the ADF as one batch, and assembles the PDF only if
  the batch completes — a failed or interrupted scan is never saved as a
  finished document. Press again any time; unplug/replug mid-flight and the
  job fails loudly instead of silently truncating.
- **Generic across SANE scanners.** Everything goes through `scanimage`;
  the image bakes in `sane-utils` and the Fujitsu backend. Device, source,
  mode, resolution and per-option arguments are all configurable, and the
  UI exposes a picker for the scanner's own options — with the DPI field
  bounded by the limits the scanner reports.
- **Live USB hot-plug.** `/dev/bus/usb` is bind-mounted, not snapshotted at
  container start, so udev events propagate instantly: a scanner replugged
  after start is detected without any restart.
- **No configuration file.** Every setting is a `WEBSCAN_*` environment
  variable; the settings modal edits them live in memory and can **export
  your current settings as copy-pasteable env lines** (non-defaults only)
  so UI tweaks survive a restart, plus a *reset-to-defaults* button.
- **Mock mode.** `WEBSCAN_MOCK=1` fakes an iX500 — button sensor, page
  images, even its reported resolution limits — for hardware-free trials
  and CI.
- **Small and boring.** ~28 MB Alpine image, one static Rust binary,
  vanilla HTML/JS UI, no build step anywhere, no credentials, runs
  non-root.

## Volumes

| Path | Purpose |
| --- | --- |
| `/scans` | The finished PDFs. Persist it; that is the only place webscan writes. |

The USB bus is **not** baked in — pass it with a bind mount of
`/dev/bus/usb` plus the `device_cgroup_rules` entry (see Quick start).

## Configuration

There is no configuration file. Settings resolve as: built-in defaults →
`--set key=value` CLI args / `WEBSCAN_DEFAULTS="k=v;k=v"` env → dedicated
`WEBSCAN_*` variables (these win) → live UI edits (in memory; a restart
returns to the previous layers). The settings modal's export box turns the
current state back into `WEBSCAN_*` lines.

| Variable | Default | Description |
| --- | --- | --- |
| `WEBSCAN_SERVER_BIND` | `0.0.0.0:8080` | Listen address |
| `WEBSCAN_SCANNER_DEVICE` | *(auto)* | SANE device id |
| `WEBSCAN_SCAN_TIMEOUT_SECS` | `600` | Kill a batch scan after this long |
| `WEBSCAN_PROBE_TIMEOUT_SECS` | `10` | Timeout for `scanimage -L`/`-A` probes |
| `WEBSCAN_SCAN_RESOLUTION` | `300` | DPI |
| `WEBSCAN_SCAN_MODE` | `Color` | `Color`/`Gray`/`Halftone`/`Lineart` |
| `WEBSCAN_SCAN_SOURCE` | `ADF Duplex` | e.g. `Flatbed`, `ADF Front` |
| `WEBSCAN_SCAN_FORMAT` | `png` | Page image format |
| `WEBSCAN_SCAN_MAX_PAGES` | — | Cap pages per batch |
| `WEBSCAN_OUTPUT_DIR` | `/scans` | PDF destination |
| `WEBSCAN_OUTPUT_TEMPLATE` | `scan-{timestamp}.pdf` | `{timestamp}` `{date}` `{time}` `{id}` |
| `WEBSCAN_OUTPUT_KEEP_PAGES` | `false` | Keep page images |
| `WEBSCAN_BUTTON_ENABLED` | `true` | Watch the button |
| `WEBSCAN_BUTTON_OPTION` | `scan` | Sensor option name |
| `WEBSCAN_BUTTON_POLL_MS` | `400` | Poll interval |
| `WEBSCAN_BUTTON_PRESS_DELAY_MS` | `2000` | Settle delay after press |
| `WEBSCAN_BUTTON_DEBOUNCE_MS` | `1000` | Debounce window |
| `WEBSCAN_BUTTON_REQUIRE_PAPER` | `false` | Ignore presses on empty feeder |
| `WEBSCAN_MOCK` | `false` | Virtual scanner + button |
| `WEBSCAN_MOCK_PAGES` | `3` | Fake pages per mock scan |
| `WEBSCAN_LOG_LEVEL` | `info` | Or use `RUST_LOG` |

Set `TZ` to taste for local-time filenames (the image ships `tzdata`).
Keys without a dedicated variable (`scan.page_width_mm`,
`scan.page_height_mm`, `scan.extra_args`, `output.pdf_compression`) are
reachable via `--set` / `WEBSCAN_DEFAULTS` and the settings modal.

## Security

- **There is no authentication.** Anyone who can reach the port can trigger
  scans, download everything scanned and change the settings. This is a
  trusted-LAN tool: publish on `127.0.0.1:8080:8080` to keep it local, or
  put it behind an authenticating reverse proxy / VPN for remote access.
- **No credentials exist anywhere** — not in the image, not in the UI.
- **Root by default**, arbitrary non-root supported (see *Running as your
  own user*); as a non-root uid the container can only touch what you hand
  it.

## Building from source

`make` prints help; `make doctor` checks prerequisites and prints
instructions for anything missing (it never changes the host itself).

```sh
make build     # build -> dist/*.tar (OCI layout)
make push      # build and push to the registry (run `make login` first)
make push-docs # publish DOCKERHUB.md as the Hub repo description
make dev       # build for this machine only and load into docker
make demo      # run the dev image with the mock scanner
```

The image name defaults to `cthelight/webscan` and the version is derived
from git: an exact `vA.B.C` tag produces that tag (plus `:latest`); otherwise
the most recent `vX.Y.Z` plus the current sha. Both are overridable:

```sh
make IMAGE=ghcr.io/me/webscan VERSION=1.2.3 push
```

Multi-arch is not wired up yet: images build for the build machine's own
architecture only. The Makefile makes no host changes — it only builds Docker
objects and writes artifacts under `dist/`.

## Notes

- The image bakes in the **Fujitsu ScanSnap backend**; for other scanner
  families, add the matching SANE backend package (`sane-backend-*` on
  Alpine) in a small derived image — everything above keeps working.
- If your scanner's backend exposes no button sensor, set
  `WEBSCAN_BUTTON_ENABLED=false` and use **Scan now** in the UI or
  `POST /api/scan`.
- Source and full documentation: the `webscan` repository README (the same
  tree that builds this image).
