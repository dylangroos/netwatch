# netwatch

A live view of Wi-Fi **contention** — not signal strength, not throughput, but how
much your radio is fighting for airtime.

Built after a debugging session where a router's auto-channel picked a 5 GHz channel
shared with four neighbouring networks, producing 800 ms latency spikes and dropped
packets on an otherwise healthy link. Signal strength looked fine the whole time. The
number that would have shown the problem instantly was the retry rate.

## Install

**macOS**

```sh
curl -fsSL https://raw.githubusercontent.com/dylangroos/netwatch/main/install.sh | sh
```

**Windows**

```powershell
irm https://raw.githubusercontent.com/dylangroos/netwatch/main/install.ps1 | iex
```

Both fetch a prebuilt binary from the latest release — no toolchain needed. macOS
installs to `~/.local/bin`, Windows to `%LOCALAPPDATA%\netwatch` with that directory
added to your user PATH. Neither needs admin rights.

These builds are unsigned, so the macOS installer strips the Gatekeeper quarantine
attribute; without that step macOS refuses to launch the binary and does not explain
why. If piping a script into a shell makes you uncomfortable — reasonable — read
[install.sh](install.sh) first, or grab the binary directly from
[releases](https://github.com/dylangroos/netwatch/releases).

## What it measures

**Windows** reads 802.11 PHY frame counters through the Native Wifi API:

| Metric | Meaning |
|---|---|
| **retry %** | Share of transmitted frames needing retransmission. The headline contention number. |
| **ack failure %** | Frames that got no acknowledgement at all. |
| tx / rx frames per second | Traffic volume, for context — see the caveat below. |
| signal %, gateway latency | The conventional readouts, for correlation. |

A retry means the card transmitted and was stepped on. On an uncontended channel this
sits in low single digits; on a crowded one it climbs past 30%.

**macOS** has no equivalent counters in any public API — retry statistics require
monitor mode, which needs elevated privileges and disassociates the interface. CoreWLAN
does expose a noise floor that Windows does not, so the macOS build shows true SNR
instead and hides the contention panels. The UI adapts rather than faking a common
denominator.

### Caveat: retry % is noisy at low traffic

The percentage is a ratio, so when the link is nearly idle a handful of retries reads as
a large percentage. **Only trust retry % when frames/sec is high** — below roughly 100
frames/sec, ignore it.

Measured on the same link seconds apart, healthy throughout:

```
IDLE        12 frames/s     retry 22.9%   ackfail 80.0%    <- meaningless
UNDER LOAD  3,060 frames    retry  0.3%   ackfail  1.1%    <- the truth
```

A 76x difference from traffic volume alone. This is why the frames/sec plot sits directly
under the contention plot: its job is telling you whether to believe the one above it.

### Reference values, under real load

| retry % | reading |
|---|---|
| < 1% | excellent |
| 1-5% | normal |
| 5-15% | contended, noticeable in a game |
| > 20% | badly congested channel |

`ack failure %` normally tracks retry closely. When it runs *much* higher, that points at
range or a hidden node rather than congestion — the AP is not hearing you at all, as
opposed to hearing you and colliding.

### Correlating with latency

* retry and latency spike together -> local airtime contention; check the channel
* latency spikes while retry stays flat -> not the Wi-Fi; upstream or the remote server

## Building

### Windows

Rust with the **GNU** toolchain, plus a full MinGW-w64 for `dlltool` and the GNU
assembler. rustup's bundled `self-contained` directory has a linker but no `as.exe`, and
`dlltool` shells out to it — the failure mode is an opaque `CreateProcess` error.

```
rustup toolchain install stable-x86_64-pc-windows-gnu
```

Then get a standalone MinGW-w64 (no installer, just unzip) from
<https://github.com/brechtsanders/winlibs_mingw/releases> — the
`winlibs-x86_64-posix-seh-...msvcrt...zip` asset — and put its `bin` on PATH:

```powershell
$env:PATH = "C:\Users\<you>\mingw64\bin;$env:PATH"
cargo build --release
```

The MSVC toolchain also works and needs none of this, but pulls in several GB of Visual
Studio Build Tools.

### macOS

```
cargo build --release
```

**Not yet compiled.** `src/platform/macos.rs` was written on a Windows machine with no
macOS toolchain available. The design is sound and the APIs are the documented ones, but
expect to fix small signature mismatches in the CoreWLAN calls on first build.

## Architecture

```
src/
  main.rs              entry point, window setup
  app.rs               egui UI and plots
  sampler.rs           background threads, ring buffer, delta computation
  platform/
    mod.rs             WifiSource / Pinger traits, WifiSnapshot type
    windows.rs         wlanapi.dll + iphlpapi.dll via direct FFI
    macos.rs           CoreWLAN + unprivileged datagram ICMP
    unsupported.rs     compiles everywhere else, reports nothing
```

Two sampling threads, deliberately separate: Wi-Fi counters at 20 Hz, ICMP at 5 Hz. A
blocking ping must never stall counter sampling. The UI locks the shared state, clones
what it needs, and releases immediately — it never blocks on either thread.

The Windows backend declares `wlanapi.dll` and `iphlpapi.dll` as `extern "system"` and
reads `WLAN_STATISTICS` by byte offset rather than declaring the nested struct tree. The
offsets are documented and stable, and were verified against a live Intel AX201 before
being written — including confirming that this driver actually populates
`RetryCount` / `ACKFailureCount`, which many drivers leave at zero.

## Version pinning gotcha

`egui_plot`'s version does **not** track `egui`'s. `egui_plot 0.37` is the release built
against `egui 0.36`, which is what `eframe 0.36` pulls in. Getting this wrong puts two
`egui` versions in the tree and produces baffling `Color32: From<Color32>` errors. After
any dependency bump:

```
cargo tree -i egui
```

Exactly one version should appear.
