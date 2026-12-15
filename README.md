<p align="center">
  <img src="assets/shutter.svg" alt="Shutter Icon" width="96" height="96" />
</p>

<h1 align="center">Shutter</h1>

<p align="center">
  A fast, lightweight, single-instance native Windows snipping tool written in <strong>Rust + egui (glow)</strong> with hand-written Win32/DXGI FFI and custom GLSL shaders.
</p>

<p align="center">
  <img src="assets/demo.gif" alt="Shutter Demo" width="100%" />
</p>

Built to replace Windows Snipping Tool's laggy startup and background instance stacking with millisecond response, `0%` idle CPU/GPU, and `~2.7 MB` idle RAM.

## Highlights

- **~13.5 ms `PrtSc` → Overlay visible** (zero-copy **DXGI Desktop Duplication** + `WGL_NV_DX_interop2` GPU texture sharing + `DWMWA_CLOAK` instant uncloak)
- **~2 ms release → clipboard (`Ctrl + V`)** with crop-only GPU readback (`CF_DIB`) and asynchronous atomic PNG saving to `Pictures\Screenshots\Screenshot YYYY-MM-DD HHMMSS.png`
- **Full multi-monitor + Per-Monitor V2 DPI support** (including negative-coordinate and staggered mixed-DPI setups)
- **Single-instance guarantee** via a Windows named mutex — can never stack multiple background instances
- **Zero-bloat standalone binary** (~3.4 MB static-CRT `.exe`, zero external DLLs, no `windows`/`tokio`/`wgpu` crates)
- **Smooth custom GPU-rendered UI:**
  - Sharp-cornered animated light-green edge wave vignette on every monitor (smoothly tightens & softens while dragging)
  - Fluid animated green capsule pills (`Drag to capture` & live `W × H` dimensions)
  - Marching glowing green dotted selection border (`Shift` locks 1:1 square, `Esc` / Right-click cancels)
  - Single-pass GLSL SDF white arrow cursor with rounded mint-green outline, soft drop-shadow glow, and horizontal velocity tilt
- **System tray controls:** *Capture Now*, *Open Screenshots Folder*, *Start with Windows*, *Disable Windows Snipping Tool PrtSc* (both reversible), and *Quit*

## Measured Performance

Measured via manual testing (`shutter.exe --bench`) on Windows 11 — Intel Core i7-14700F, NVIDIA RTX 4070 SUPER, dual staggered monitors (`3440×1440` @ 165 Hz + `1920×1080` = `5360×1440` virtual desktop):

| Metric | DXGI + `DWMWA_CLOAK` (`n=16`) | Forced `BitBlt` Fallback (`n=5`) |
|---|---:|---:|
| Desktop capture | **0.41 ms** p50 | 68.66 ms p50 |
| `PrtSc` → Overlay visible | **13.48 ms** p50 (`14.05 ms` mean) | 116.67 ms p50 |
| Release → Clipboard (`Ctrl + V`) | **1.95 ms** p50 | 1.41 ms p50 |
| Active drag frame pacing | **6.05 ms** p50 · `6.61 ms` p95 (locked 165 Hz, 0 hitches) | 6.06 ms p50 |
| Active CPU / GPU | **0.45%** p50 / **2.09%** p50 | 1.12% / 2.37% |
| Active RAM (Working Set) | **13.94 MB** p50 (`29.84 MB` max) | 107.88 MB p50 |
| True Idle CPU / GPU (`>= 10 s`) | **0.00%** / **0.00%** | 0.00% / 0.00% |
| True Idle RAM (normal mode) | **~2.7 MB** | ~2.7 MB |
| Binary size | **3.41 MB** | 3.41 MB |

> **Note on Idle VRAM:** Keeping the cloaked dual-monitor `5360×1440` OpenGL swapchain + DXGI duplication warm uses ~236 MB dedicated VRAM at idle (~46 MB DXGI + ~190 MB GL swapchain) for the 13.5 ms reveal. See the Roadmap below for the planned low-memory idle mode for integrated-GPU laptops.

## Build & Install

Requires Rust (`x86_64-pc-windows-msvc`).

```powershell
# Build, install to %LOCALAPPDATA%\Shutter\shutter.exe, register startup, and launch:
.\install.ps1
```

Or build manually:

```powershell
cargo build --release
.\target\release\shutter.exe
```

## CLI Flags (Diagnostics & Testing)

- `--bench <label>` — Enables the 3-phase manual telemetry logger (`active`, `cooldown`, `true_idle`) using Windows PDH GPU counters and QPC stage timers; writes `bench_<label>.log` on Quit.
- `--bitblt` — Forces the GDI `BitBlt` fallback path instead of DXGI Desktop Duplication.
- `--release-idle <secs>` — Releases DXGI capture resources after `<secs>` of idle.
- Press **`F3`** while the overlay is open to toggle the live latency & RAM HUD.

## Roadmap (Public Release & Low-End Device Addons)

- [ ] **Low-Memory Idle Mode (for 8 GB / iGPU laptops):** Optional tray toggle (*Fast Mode* vs. *Low Memory Mode*) that releases the GL swapchain + DXGI session after ~5 minutes of inactivity, reclaiming idle VRAM/unified RAM while keeping instant captures during active sessions.
- [ ] **Configurable Hotkey:** Support custom capture shortcuts (including `Win + Shift + S` via low-level hook interception alongside `PrtSc`).
- [ ] **Custom Accent Theme:** Let users pick their preferred vignette/pill/cursor accent color from the tray menu.
- [ ] **Automated GitHub Releases + Winget / Scoop packaging.**

## License

MIT — see [LICENSE](LICENSE).
