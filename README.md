# Jelly Reader — Version 1.0.0

High-performance multi-engine desktop PDF reader built **strictly in Rust and Slint**.

## Features
- **100% Native Slint UI**: Zero web/browser runtime, zero Electron/Tauri WebView.
- **Multi-Engine PDF Architecture** (`zpdf` pure-Rust default):
  - `engine-zpdf` (default, pure Rust with `flate2`, zero C/C++ dependencies)
  - `engine-mupdf` (optional native MuPDF backend)
  - `engine-pdfium` (optional native PDFium backend)
- **Performance & Memory Profiles**: Dedicated `rayon` render thread pool, byte-budgeted LRU page/thumbnail caches, generation cancellation tokens, and automatic unloading of off-screen pages and inactive tabs (`Ultra-Low`, `Balanced` <200 MB target, `Sharp`).
- **Themes & Comfort**: Light/Dark chrome (`Ctrl+D`), 4 accent palettes (`Classic`, `Ember`, `Indigo`, `Emerald`), Inverted/Night PDF colors (`Ctrl+I`), and adjustable Blue Light Filter (`Ctrl+B`) with presets (`Off`, `Soft`, `Reading`, `Amber`, `Night`), Warmth & Brightness sliders, and whole-window tint toggle.
- **Multi-PDF Workflow**: Centered tab switcher dropdown, continuous scroll & dual-page spread, thumbnails/outline/pages/bookmarks/attachments sidebar (`F9`), text search (`Ctrl+F`), document properties, presentation mode (`F5`), and printing (`Ctrl+P`).
- **About**: `JELLY READER VERSION 1.0.0` (visible in **Settings → About**).

---

## Automated Windows 11 Build (GitHub Actions)

Push this repository to GitHub (branch `main` or `master`, or push tag `v1.0.0`).  
The workflow `.github/workflows/build-windows.yml` runs automatically on `windows-latest` and produces **both**:

1. **Windows 11 Setup Installer**:  
   `dist/JellyReader-1.0.0-Windows-x64-Setup.exe` (Inno Setup 6 wizard, Start Menu/Desktop shortcuts, optional `.pdf` file association, clean uninstaller)
2. **Standalone Portable `.exe` & `.zip`**:  
   `dist/JellyReader-1.0.0-Windows-x64-Portable.exe`  
   `dist/JellyReader-1.0.0-Windows-x64-Portable.zip`
3. **Checksums**:  
   `dist/SHA256SUMS.txt`

Download them from the GitHub **Actions** run artifacts (or from **Releases** when pushing a `v*` tag like `v1.0.0`).

---

## Local Build & Run

### Run Unit Tests
```bash
cargo test
```

### Windows 11 (MSVC)
```powershell
cargo build --release --target x86_64-pc-windows-msvc
# Optional: compile Inno Setup installer locally
"C:\Program Files (x86)\Inno Setup 6\ISCC.exe" installer\jelly-reader.iss
```

### Linux (Wayland / X11)
```bash
# Debian/Ubuntu dependencies for Slint winit backend
sudo apt install libxkbcommon-dev libwayland-dev libx11-dev libfontconfig1-dev libgtk-3-dev
cargo build --release
./target/release/jelly-reader
```

### macOS
```bash
cargo build --release
./target/release/jelly-reader
```

### Optional Native Engines
```bash
# MuPDF (requires libmupdf installed)
cargo build --release --features engine-mupdf

# PDFium (requires pdfium dynamic library on PATH)
cargo build --release --features engine-pdfium
```

---

## Project Structure
```text
.github/workflows/build-windows.yml   GitHub Actions CI (Windows 11 .exe + Installer)
installer/jelly-reader.iss            Inno Setup 6 Windows 11 installer script
assets/logo.png                       Jelly Reader mascot icon
Cargo.toml                            Rust crate manifest (v1.0.0) & engine features
build.rs                              Slint UI compiler + Windows icon/version embedder
src/
  main.rs                             App bootstrap, Slint bindings, event loop
  config.rs                           Persistent config, zpdf default, profiles, tests
  cache.rs                            Byte-budgeted LRU page/thumbnail cache, tests
  tabs.rs                             Multi-PDF tab manager & state, tests
  worker.rs                           Background rayon pool & generation cancellation
  filters.rs                          Blue Light Filter & night invert helpers, tests
  engine/
    mod.rs                            PdfEngine trait, diagnostics, EngineFactory
    zpdf_engine.rs                    Default pure-Rust PDF backend (flate2)
    mupdf_engine.rs                   Optional native MuPDF backend
    pdfium_engine.rs                  Optional native PDFium backend
ui/
  main.slint                          MainWindow, shortcuts, popovers, overlays
  types.slint                         Shared Slint structs
  theme.slint                         Light/Dark + 4 color themes + Blue Light tokens
  components/                         TopBar, TabDropdown, Sidebar, Canvas, Popovers
  modals/                             Settings (with About v1.0.0), Shortcuts, Properties
```
