<div align="center">

# ◆ rex·monitor

**English** · [한국어](README.ko.md)

**Monitor CPU, memory, GPUs, network and disk across your Linux hosts in Rex.**
Open a shell on a busy host directly from the dashboard. No SSH or separate monitoring agent required.

[![CI](https://github.com/ColdTbrew/rex-monitor/actions/workflows/ci.yml/badge.svg)](https://github.com/ColdTbrew/rex-monitor/actions/workflows/ci.yml)
[![Release](https://github.com/ColdTbrew/rex-monitor/actions/workflows/release.yml/badge.svg)](https://github.com/ColdTbrew/rex-monitor/releases)
![Rust](https://img.shields.io/badge/rust-2024-orange?logo=rust)
![Platforms](https://img.shields.io/badge/Windows%20·%20macOS%20·%20Linux-lightgrey)

<img src="docs/screenshots/overview-168x51.png" alt="Three hosts with CPU trends, four GPU cards, a PULSE comparison and recent events" width="100%">

</div>

> Screenshots show v0.5.1 with simulated workloads and accelerated sampling.

## Quick start

Intel Mac support ended with [v0.5.3](https://github.com/ColdTbrew/rex-monitor/releases/tag/v0.5.3). Linux x86-64 and ARM64 remain supported.

You need the Rex CLI on Windows x64, Apple Silicon or Linux. Register your Linux hosts in Rex first. Each host needs Bash and `/proc`. NVIDIA GPU metrics also require `nvidia-smi` on that host.

### Windows x64

Run the native dashboard on Windows 10/11 x64 without WSL. The monitored hosts must run Linux. Download the `x86_64-pc-windows-msvc.zip` archive and its matching `.zip.sha256` from [Releases](https://github.com/ColdTbrew/rex-monitor/releases/latest) into an empty folder. Open a non-elevated PowerShell there and run the following commands.

```powershell
$zip = Get-Item .\rex-monitor-v*-x86_64-pc-windows-msvc.zip
$expected = (Get-Content "$($zip.FullName).sha256" -Raw).Split(' ')[0]
if ((Get-FileHash $zip.FullName -Algorithm SHA256).Hash -ne $expected) {
    throw "SHA-256 mismatch"
}
$dest = Join-Path $env:LOCALAPPDATA 'Programs\rex-monitor'
Expand-Archive -LiteralPath $zip.FullName -DestinationPath $dest -Force
$exe = Join-Path $dest "$($zip.BaseName)\rex-monitor.exe"
rex hosts list --json
& $exe rex install
& $exe rex status
& $exe
```

Skip the `rex install` and `rex status` lines for a standalone dashboard. Otherwise, press **Ctrl+B** followed by **M** to reopen it. Rex uses `%APPDATA%\rex\init.lua` unless `REX_CONFIG` is set. For automatic updates, keep the executable in a writable folder under your profile and run without elevation. To update manually in the same PowerShell session, run `& $exe --update`.

### 1. Install the CLI locally

On macOS or Linux, with an authenticated [GitHub CLI](https://cli.github.com/), run this block to download the latest stable release, check its SHA-256 checksum and install it in `~/.local/bin`. It replaces any existing binary at that path. For other options, see [manual installation](#manual-installation).

```sh
(
  set -eu
  case "$(uname -s)-$(uname -m)" in
    Darwin-arm64)  target=aarch64-apple-darwin ;;
    Linux-aarch64) target=aarch64-unknown-linux-gnu ;;
    Linux-x86_64)  target=x86_64-unknown-linux-gnu ;;
    *) echo "Unsupported platform" >&2; exit 1 ;;
  esac
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  cd "$work"
  gh release download -R ColdTbrew/rex-monitor -p "*-$target.tar.gz*"
  if command -v sha256sum >/dev/null; then
    sha256sum -c ./*.sha256
  else
    shasum -a 256 -c ./*.sha256
  fi
  tar xzf ./*.tar.gz
  mkdir -p "$HOME/.local/bin"
  install -m 755 ./rex-monitor-*/rex-monitor "$HOME/.local/bin/rex-monitor"
)
```

### 2. Connect the dashboard to Rex

Check that Rex lists the hosts you expect, then register the actions and shortcuts. Add the export line to your shell profile if the directory is missing from your PATH.

```sh
export PATH="$HOME/.local/bin:$PATH"
rex hosts list --json
rex-monitor rex install
rex-monitor rex status
```

Press **Ctrl+B**, release it, then press **M**. Use the arrow keys to select a host, **Enter** to inspect it and **o** to open a shell there. To use the dashboard without changing your Rex configuration, skip the last two commands and run `rex-monitor`.

## Explore your hosts

- **Find a busy server.** Compare utilization across hosts in PULSE. Press **s** to sort by CPU, memory, load per core or alerts. Press **/** to filter by name.
- **Inspect a workload.** Check CPU history, individual cores, memory and processes. Larger cards show utilization and VRAM for each GPU. Smaller terminals switch to a summary.
- **Compare GPU and VRAM usage.** The solid line shows GPU utilization and the purple dashed line shows VRAM usage on the same 0–100% scale. In one- or two-row charts, GPU history is on the left and VRAM on the right. Average and peak values refer to GPU utilization.
- **GPU refresh rates.** Utilization, VRAM and temperature are sampled every two seconds. On hosts with four or more GPUs, the overview refreshes power, clocks, fan speed, memory activity and throttle flags about every 20 seconds. Detail view also refreshes these readings on entry and every five frames. Brief power or throttle changes between samples may be missed.
- **Follow a spike.** Press **z** to cycle through 2, 5 and 15 minutes of history. Press **p** to freeze the current view while other views continue updating.

<table>
<tr>
<td width="62%"><img src="docs/screenshots/drilldown-s15.png" alt="Host detail with CPU history, cores, processes and four GPUs"></td>
<td width="38%"><img src="docs/screenshots/compact-80x24.png" alt="Three hosts in an 80 by 24 terminal"></td>
</tr>
<tr><td align="center">Host detail</td><td align="center">Compact view at 80×24</td></tr>
</table>

## Usage

```sh
rex-monitor                     # All Rex hosts, sampled every two seconds
rex-monitor --hosts s15,s2      # Replace these labels with your own
rex-monitor --interval 5        # Sample every five seconds
rex-monitor --dump --count 30   # Print 30 JSON lines per host and exit
```

### Rex actions

| Command palette | Shortcut | Action |
|---|---|---|
| Rex Monitor | Ctrl+B → M | Open a floating dashboard |
| Rex Monitor in a Tab | — | Open in a new tab |
| Rex Monitor: Jump to Host… | Ctrl+B → Shift+M | Pick a host and open a shell |

From a remote session, the dashboard opens in a new local monitoring session. The picker uses the last saved readings and shows their age after 15 seconds.

The installer registers the executable path and writes `plugins/rex-monitor/init.lua` beside your Rex config. On macOS and Linux it checks `REX_CONFIG`, then `$XDG_CONFIG_HOME/rex/init.lua`, then `~/.config/rex/init.lua`. If validation or reload fails, it restores the previous files.

- **Missing actions?** Run `rex config check`, then `rex config reload`. Look for `rex_monitor_open`, `rex_monitor_tab` and `rex_monitor_pick` in `rex actions`.
- **Shortcut conflict?** Check `rex keymap`. Remove any legacy manual `require("resource_monitor").setup(...)` call before reinstalling.
- **Moved the binary?** Run `rex-monitor rex install` from its new location. Normal CLI updates also sync the installed plugin.
- **Remove the integration** with `rex-monitor rex uninstall`. This keeps the CLI and unrelated Rex settings.

### Keyboard shortcuts

| Key | Action |
|---|---|
| Arrows or `hjkl` | Select a host |
| Enter or Space | Inspect the selected host |
| Tab or ←/→ | Switch hosts in detail view |
| `z` | Cycle chart history |
| `o` | Open a shell on the selected host |
| `s` | Cycle sort order, starting with natural host name order |
| `v` | Cycle auto, full, compact and list layouts |
| `H` | Change the first PULSE metric |
| `/` | Filter hosts |
| `p` | Pause the current view |
| `a` | Acknowledge alerts and hide the banner |
| `t` / `m` | Toggle color / motion |
| Esc or `q` | Close details. Press `q` in the overview to quit |

## Manual installation

On Windows, follow the [PowerShell instructions](#windows-x64). On macOS and Linux, download one archive and its matching `.sha256` file from [Releases](https://github.com/ColdTbrew/rex-monitor/releases/latest) into an empty directory.

| Platform | Archive suffix |
|---|---|
| macOS Apple Silicon | `aarch64-apple-darwin.tar.gz` |
| Linux ARM64 (glibc) | `aarch64-unknown-linux-gnu.tar.gz` |
| Linux x86-64 (glibc) | `x86_64-unknown-linux-gnu.tar.gz` |

Run `shasum -a 256 -c ./*.sha256` on macOS or `sha256sum -c ./*.sha256` on Linux. After the check passes, run the following commands and continue with [step 2](#2-connect-the-dashboard-to-rex).

```sh
mkdir -p ~/.local/bin
tar xzf rex-monitor-*.tar.gz
install -m 755 rex-monitor-*/rex-monitor ~/.local/bin/
```

### Build from source

With a current stable Rust toolchain, run the following commands. Cargo normally installs to `~/.cargo/bin`. Make sure that directory is on your PATH.

```sh
git clone https://github.com/ColdTbrew/rex-monitor.git
cd rex-monitor
cargo install --locked --path .
```

## Updates

The dashboard checks GitHub for stable releases every 24 hours by default and when it encounters a newer remote collector. For a user-owned binary under your home directory, it checks the GitHub digest, release checksum and executable version before replacing the file and restarting with the same arguments. Restarting resets selection and chart history.

```sh
rex-monitor --check-update          # Check without installing
rex-monitor --update                # Check and install now
rex-monitor --no-auto-update        # Disable for this run
export REX_MONITOR_NO_AUTO_UPDATE=1 # Disable for this environment
```

Updates need local `curl` and a writable install directory. Automatic checks skip root, debug builds, paths under `target` and `--dump`. If a check fails, the existing binary keeps running. Use `--update` to see the error.

## How it works

The Rust dashboard discovers hosts with `rex hosts list --json`. A local Lua collector runs under `rex do` and starts a temporary Bash probe in a hidden Rex block on each server. The probe reads Linux metrics and exits when keepalives expire. The collector only manages sessions labeled `rex-monitor`.

Local dashboards with the same user, version, host list and interval share a collector via Unix sockets or local Windows named pipes. Different devices can reuse the same remote probe at the same version. The first probe sets the sampling interval. After two consecutive control read failures on a previously healthy host, the local collector restarts. Other hosts may briefly pause.

Only matching collector versions supply data. An older probe is asked to stop before its replacement starts. If the remote version is newer and automatic updates are disabled, run `rex-monitor --update` and restart. In this case `--dump` exits with an error. When upgrading from v0.2.0 or earlier, first move unrelated shells out of old monitoring sessions and close old dashboards and dumps on all devices.

## Development

Run these from the repository root. The simulated hosts require Lua 5.1.

```sh
cargo test
lua5.1 tests/collector_harness.lua .
PATH="$PWD/tests/fake-bin:$PATH" cargo run -- --dump --count 3 --interval 1
PATH="$PWD/tests/fake-bin:$PATH" cargo run
```

See the [Korean development guide](README.ko.md#개발) for the source layout and release process, and the [project plan](https://github.com/ColdTbrew/rex-monitor/blob/main/PLAN.md) for validation status.

## License

[MIT](https://github.com/ColdTbrew/rex-monitor/blob/main/LICENSE)
