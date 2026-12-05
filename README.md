<div align="center">

<img src="assets/brand/app_icon.svg" width="88" height="88" alt="ClipboardX Logo" />

# ClipboardX

[English](README.md) · [简体中文](README.zh-CN.md)

<p align="center" style="display: flex; justify-content: center; align-items: center; gap: 6px; flex-wrap: wrap;">
  <a href="https://github.com/GXSZone/ClipboardX/releases/latest" style="display: inline-flex; align-items: center;"><img src="https://img.shields.io/github/v/release/GXSZone/ClipboardX?style=flat-square&amp;color=3B82F6" width="94" height="20" alt="Release" style="display: inline-block; vertical-align: middle;" /></a>
  <a href="https://github.com/GXSZone/ClipboardX/blob/main/LICENSE-MIT" style="display: inline-flex; align-items: center;"><img src="https://img.shields.io/badge/License-MIT-22C55E?style=flat-square" width="82" height="20" alt="License: MIT" style="display: inline-block; vertical-align: middle;" /></a>
  <a href="https://www.rust-lang.org/" style="display: inline-flex; align-items: center;"><img src="https://img.shields.io/badge/Rust-2024%20Edition-F59E0B?style=flat-square" width="114" height="20" alt="Rust" style="display: inline-block; vertical-align: middle;" /></a>
  <a href="https://github.com/GXSZone/ClipboardX/releases/latest" style="display: inline-flex; align-items: center;"><img src="https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-A78BFA?style=flat-square" width="210" height="20" alt="Platforms" style="display: inline-block; vertical-align: middle;" /></a>
  <a href="https://linux.do/" style="display: inline-flex; align-items: center;"><img src="https://img.shields.io/badge/Community-LINUX%20DO-06B6D4?style=flat-square" width="138" height="20" alt="LINUX DO" style="display: inline-block; vertical-align: middle;" /></a>
</p>

[Download Latest Release](https://github.com/GXSZone/ClipboardX/releases/latest) · [Watch Full 50s Video (with Audio)](https://github.com/GXSZone/ClipboardX/releases/download/v0.1.0/clipboardx-promo-en-preview.mp4)

<br />

<img src="assets/screenshots/promo-en.gif" width="840" alt="ClipboardX Feature Reel" />

</div>

---

## Visual Showcase (Apple Liquid Glass v2 · Beta)

> Preview branch `feat/ui-apple-liquid-glass-v2` — isolated from the stable `main` branch (`v0.7.1`).

| Dual-Pane: Image Preview & Offline OCR | Dual-Pane: Code Highlight & Group Popover |
| :---: | :---: |
| ![Dual-Pane Image and OCR](docs/preview/01-dual-panel-image-ocr.png) | ![Dual-Pane Code and Groups](docs/preview/02-dual-panel-code-groups.png) |

| Compact Slim Panel & Quick Paste | Encrypted Password Vault & Auto-Fill |
| :---: | :---: |
| ![Compact Slim Panel](docs/preview/03-slim-panel-quick-paste.png) | ![Encrypted Password Vault](docs/preview/04-password-vault.png) |

| Settings Center: Appearance & Themes | Desktop Pin Stickers HUD |
| :---: | :---: |
| ![Settings Appearance](docs/preview/05-settings-appearance.png) | ![Desktop Pin Stickers](docs/preview/06-pin-stickers-hud.png) |

---

## Core Features

- **Native Rust + GPUI Low Memory Footprint**: Pure native GPU-accelerated rendering with measured Private Working Set around **2.2 MB** in standby capsule mode and **< 20 MB** peak across active multi-window interactions.
- **Floating Panel ↔ Liquid Frosted Capsule & Custom Popup Position**: Automatically glides into a `38×58` edge-docked glass capsule on blur, pulses softly on every new copy, pops back on hover, and supports edge-snapping drag; choose between **Auto Edge**, **Follow Cursor**, or **Remember Last Position** when summoning, and press `Ctrl + \` for `180ms` dual (`680×420`) ↔ compact (`328×420`) morphing.
- **Desktop Stickers (Pin to Screen)**: Pin any screenshot, text/code snippet, file list, or color swatch onto your desktop in independent borderless always-on-top floating windows (`Ctrl + T`, right-click menu, or preview button); supports drag-anywhere, wheel zoom (`50%–250%`), `Ctrl + Wheel` opacity (`30%–100%`), one-click copy/OCR, and configurable double-click close & default opacity.
- **Global Proportional UI Scale & Custom Palette**: Customize global UI scaling (`90%–150%` in 5% steps) so window geometry, fonts, row heights, and spacing scale together cleanly on HiDPI displays; pick any custom `#HEX` **Panel Surface** and **Accent Color** (plus curated low-saturation presets) with automatic WCAG contrast protection and 4-level borderless tonal derivation.
- **Smart Hybrid Hotkey & Direct Paste**: `Alt + V` (`Cmd + Shift + V` on macOS, plus optional Windows `Win + V` override) taps to toggle and holds to peek with OS auto-repeat suppression; click or press `Enter` to paste straight into your previous window, or hit `Ctrl + 1~9` for instant top-9 paste.
- **Sub-Millisecond Search & Smart Previews**: Combines FTS5 full-text, Chinese Pinyin, fuzzy, regex (`/pattern/`), and prefix filters (`type:image`, `app:chrome`); renders dedicated previews for code, JSON, JWT, colors (WCAG / OKLCH), cleaned URLs, and offline native/plugin OCR (supports WinRT, macOS Vision, RapidOCR ONNX / PP-OCRv4 & custom offline packages).
- **Dual-DB Encryption, Account Vault & Ditto Migration**: Isolated `history.db` and `vault.db` secured with SQLCipher, OS keyring envelope keys, and `XChaCha20-Poly1305` blobs; supports `User → Tab → Pass → Enter` sequential auto-fill with automatic clipboard restoration, password-manager blacklisting, **Never Prune / Unlimited** retention, one-click read-only **Ditto (`Ditto.db`)** migration, `.cbx` encrypted backup, native Linux Wayland support, and 100% offline zero-telemetry operation.

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Alt + V` (`Cmd + Shift + V` on macOS) | Smart Hybrid summon / hide (tap to toggle, hold to peek) |
| `Ctrl + \` | `180ms` morph between `680×420` dual-pane and `328×420` compact view |
| `Ctrl + Alt + P` | Pause / resume clipboard monitoring |
| `Enter` / Left-Click | Direct paste into previous window (**Auto-Fill** in Vault) |
| `Shift + Enter` | Paste plain text (or password only in Vault) |
| `Ctrl + 1` – `Ctrl + 9` | Direct-paste item #1 – #9 immediately |
| `Ctrl + T` (`Cmd + T` on macOS) | Pin selected item to screen as an always-on-top desktop sticker |
| `Esc` | Clear search query, press again to collapse to capsule/tray (or close active sticker) |

---

## Download

Pre-built binaries are available on [GitHub Releases](https://github.com/GXSZone/ClipboardX/releases/latest):

| Platform | Package |
| :--- | :--- |
| **Windows (x86_64)** | `clipboardx-windows-x86_64-setup.exe` (Installer) · `clipboardx-windows-x86_64-portable.zip` (Portable) |
| **macOS (Apple Silicon)** | `clipboardx-macos-aarch64.dmg` · `clipboardx-macos-aarch64.zip` |
| **Linux (x86_64)** | `clipboardx-linux-x86_64.AppImage` · `clipboardx-linux-x86_64.tar.gz` |

> **macOS First Launch Note**: Release builds use ad-hoc signing (not Apple notarized). If macOS Gatekeeper blocks the downloaded app, run once after dragging `ClipboardX.app` into `/Applications`:
> ```bash
> xattr -dr com.apple.quarantine /Applications/ClipboardX.app
> ```

---

## Architecture

ClipboardX uses a **44-crate physically isolated architecture** with a strictly acyclic DAG. Eighteen crates (model, 8 pure-safe platform contracts, platform bundle facade, blob & SQLite storage, OCR, updater, core engine, shell FSM, UI primitives, and GPUI app) enforce `#![forbid(unsafe_code)]`; all OS FFI lives strictly inside 26 mutually independent per-capability platform crates under `crates/platform/{win,macos,linux}/` linked conditionally per target OS with **zero `enigo` and zero `syntect` dependencies**, OS sequence-number anti-loopback, pre-paste target verification, and capability-driven UI decoupling via `PlatformCapabilities`.

| Layer / Crate Group | Responsibility |
| :--- | :--- |
| `cbx-model` | Single source of truth (SSOT) for domain models, `PlatformCapabilities`, `HoverPopupSurfaceStrategy`, `DisplaySession`, `SelfUpdateStrategy`, themes, shortcuts, config schema, and architectural axiom tests |
| `crates/platform/contracts/cbx-plat-*` (8 crates) | Pure-safe orthogonal OS backend contracts: window frame, window focus & popups, display, clipboard, input & hotkeys, drag-out, desktop (tray/autostart/wakeup IPC), and system (keyring/power/OCR/updater) |
| `crates/platform/win/cbx-win-*` (8 crates) | Isolated Windows native backends (`unsafe` boundary): Win32/DWM/OLE, `WH_KEYBOARD_LL` hotkey hook, `SendInput` atomic paste, zero-dep COM OLE drag-out, Named Event wakeup IPC, WinRT OCR, and `.exe/.old` atomic updates |
| `crates/platform/macos/cbx-macos-*` (8 crates) | Isolated macOS native backends (`unsafe` boundary): AppKit/CoreGraphics/AX, `CGEvent` atomic paste, fit-to-card native-shadow popups, full-screen Spaces overlay, `NSDraggingSession` drag-out, Vision OCR, and `.app` bundle transactions |
| `crates/platform/linux/cbx-linux-*` (10 crates) | Isolated Linux native backends (`unsafe` boundary): shared display/desktop/system + X11 `dlopen` `libX11`/`libXrandr`/`libXtst` & XDND v5 + Wayland protocol backends |
| `cbx-platform-bundle` | Pure-safe unified platform facade linking only the active target OS crate group and assembling `PlatformBundle` |
| `cbx-storage-blob` · `cbx-storage-sqlite` | SQLCipher dual-DB persistence (`history.db` + `vault.db`), `XChaCha20-Poly1305` CAS blobs, and policy-driven secret storage |
| `cbx-engine` · `cbx-shell-fsm` | SoA hot index + single-writer actor publishing lock-free `RenderSnapshot`, deduplication, `.cbx` encrypted archive, and pure-function shell/focus state machines |
| `cbx-ocr` · `cbx-updater` | Native OS OCR + sandboxed plugin manager; Ed25519 + SHA-256 verified cross-platform self-updater |
| `cbx-ui-primitives` · `cbx-app` | Slim GPUI component primitives (`UiScale` 100%–140%, `GlassTokensCache`, curated local SVG icons) and desktop application (`clipboardx` binary) driven strictly by `PlatformCapabilities` |

---

## Build & Run

```bash
# Run the desktop application
cargo run -p cbx-app

# Run all workspace checks, linter, and tests
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

---

## License

Licensed under the [MIT License](LICENSE-MIT).
