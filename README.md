# AetherDrop — Rust Native Edition

[![Listed on Rustyard](https://rustyard.store/badge.svg)](https://rustyard.store/apps/aetherdrop/)

A native Windows implementation of the OrbitDrop concept, rebuilt from the ground up using Rust and Windows technologies.

AetherDrop brings a radial workflow menu to Windows, allowing you to convert files, access useful tools, download online videos, add your own custom commands/scripts/apps to the Orbit wheel, and execute system actions directly from your desktop.

The project focuses on native performance, a lightweight architecture, and seamless Windows integration.

---

## Preview

The animations in steps 1–6 demonstrate the original OrbitDrop interaction model that inspired AetherDrop, while steps 7 and 8 showcase AetherDrop's integrated `yt-dlp` video downloader and custom Orbit commands & apps.

### Drag, open, and interact

![AetherDrop drag and radial wheel dark preview](https://github.com/xyris-co/aetherdrop/blob/e12ca1d8e2a19109e0de87e47b9291ae55d269e1/guide-drag-dark.gif)

### 1. Drag & Tap Shift

Drag one or more files from File Explorer or your desktop, then tap `Shift` to open the radial wheel around your cursor.

![Drag and tap Shift](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-drag.gif)

### 2. Choose an action

Release your selection over an operation to perform it while keeping the original file untouched.

![Choose an action](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-release.gif)

### 3. Switch between modes

Tap `Shift` again to cycle between **Convert**, **Tools**, and **Actions**.

![Switch between modes](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-modes.gif)

### 4. Explore grouped operations

Hover over options to reveal additional operations and available settings.

![Explore grouped operations](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-groups.gif)

### 5. Keyboard interaction

Select files and press `Ctrl + Alt + Space` to open the radial wheel in click mode.

![Keyboard interaction](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-keyboard.gif)

### 6. Customize your workflow

Customize the radial menu to organize operations according to your workflow.

![Customize your workflow](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-customize.gif)

### 7. Download online videos & audio

Copy or drag a supported video link (YouTube, TikTok, Instagram, X, Facebook), press `Ctrl + Alt + Space`, pick your quality (`1080p`, `720p`, `480p`, `Best`, or `MP3`), and AetherDrop downloads it locally via `yt-dlp`.

![image](https://github.com/xyris-co/aetherdrop/blob/f6748235d8c2b97f7333baa372fecad687405ebf/guide-video-download.gif)

### 8. Add custom commands, scripts & apps to the Orbit

Turn the radial wheel into your personal launcher and automation hub. From **Settings → Wheel**, add your own **Apps (`APP`)**, **Console commands (`CMD`)**, or **Batch scripts (`BAT`)** with dynamic file placeholders (`{file}`, `{files}`, `{dir}`, `{name}`, `{stem}`, `{ext}`), then trigger them on any dropped file straight from the Orbit.

![image](https://github.com/xyris-co/aetherdrop/blob/f6748235d8c2b97f7333baa372fecad687405ebf/guide-custom-actions.gif)

---

## Key Features

### Native Windows Experience

- Developed in Rust.
- Native Windows integration using Win32 APIs.
- Direct2D and DirectWrite rendering.
- Per-pixel transparency using `UpdateLayeredWindow`.
- Lightweight radial interface designed around mouse and keyboard interaction.
- Explorer context menu integration (`IExplorerCommand`).

### File Conversion

Convert files directly from the radial menu.

Supported conversion categories include:

- Images (PNG, JPG, WebP, JFIF, BMP, TIFF, GIF, PDF, TGA, QOI, DDS, ICO, PNM, plus SVG input)
- PDF documents
- Audio (MP3, M4A, WAV, WMA, FLAC, OGG, Opus)
- Video (MP4, MKV, WMV, MOV, WebM to GIF or extracted audio)
- Documents (Word, Excel, PowerPoint to PDF; DOCX merge)

### Tools

- Image editing and compression (percentage or target size budgets).
- Image resizing (including exact file-size output).
- OCR text recognition.
- QR code reading.
- PDF utilities (merge, split, compress, rotate).
- Multimedia processing (trim, compress, snapshots, join, normalize, BPM detection).
- ZIP, TAR, TAR.GZ, and GZ archive operations.
- Lossless metadata and GPS location stripping.

### Actions & Productivity

Execute useful system and productivity operations directly from the radial interface: show in folder, copy path/name, open terminal, quick copy/move, floating Shelf, wallpaper, zip, print, file-lock detector (**Who's using it?**), custom wheel actions, **Input Lock**, **Focus follows mouse**, and **App Sleep**.

### Custom Commands, Scripts & Apps on the Orbit

Extend the radial wheel with your own tools and workflows directly from **Settings → Wheel → Custom Elements**:

- **Open / Share with App (`APP`):** Pin any `.exe` or `.lnk` application (e.g., VS Code, Photoshop, VLC) directly onto the wheel to open dropped files instantly.
- **Console Commands (`CMD`):** Run any CLI command template (e.g., `certutil -hashfile {file} SHA256`, `ffmpeg`, Python/Node scripts) with dynamic placeholders: `{file}`, `{files}`, `{dir}`, `{name}`, `{stem}`, and `{ext}`.
- **Batch Scripts (`BAT`):** Bind `.bat` or `.cmd` automation scripts straight to a wheel slice.
- **Smart Controls:** Assign each custom slice to **Convert**, **Tools**, or **Actions**, filter by file extension (e.g., `.png, .jpg`), choose single-batch or per-file execution, and toggle whether to show the console window.

### Web Downloads

Copy or drag links from **YouTube, TikTok, Instagram, Facebook, and X** and press `Ctrl + Alt + Space` to pick a video resolution (`Best`, `1080p`, `720p`, `480p`, or detected formats) or extract audio as **MP3** using the integrated `yt-dlp` provider with live download progress notifications.

---

## How to Use

### Radial Wheel

1. Select one or more files in Windows File Explorer or on your desktop.
2. Drag the selected files.
3. Press `Shift` to open the radial wheel around your cursor.
4. Select the desired operation.

### Switch Modes

Press `Shift` again to cycle through:

- **Convert**
- **Tools**
- **Actions**

### Click Mode & Video Links

Select files — or copy a supported video URL — and press:

`Ctrl + Alt + Space`

This opens the radial wheel in click mode without requiring drag-and-drop interaction.

### Explorer Context Menu

Right-click files or folders in Windows File Explorer and select **AetherDrop** to access the integrated functionality.

### Custom Orbit Commands & Apps

Open **Settings → Wheel**, click **+ Add** under **Custom Elements**, choose **APP**, **CMD**, or **BAT**, configure your command or executable with placeholders like `{file}` / `{files}`, and click **Save**. Your new slice immediately appears on the Orbit wheel.

---

## Architecture

AetherDrop is organized as a modular Rust workspace.

| Crate                       | Responsibility                                  |
| --------------------------- | ----------------------------------------------- |
| `aetherdrop-core`           | Core application logic and shared functionality |
| `aetherdrop-infrastructure` | Infrastructure and external integrations        |
| `aetherdrop-jobs`           | Background jobs and task execution              |
| `aetherdrop-windows`        | Windows API integration                         |
| `aetherdrop-conversion`     | File conversion functionality                   |
| `aetherdrop-tools`          | File-processing tools & `yt-dlp` integration    |
| `aetherdrop-ui`             | User interface and rendering                    |
| `aetherdrop-app`            | Main application entry point                    |
| `aetherdrop-shellmenu`      | Windows Explorer context menu integration       |

---

## Technologies

- **Rust** — Core application development.
- **Win32 API** — Native Windows integration.
- **Direct2D** — 2D rendering.
- **DirectWrite** — Text rendering.
- **UpdateLayeredWindow** — Per-pixel window transparency.
- **COM / IExplorerCommand** — Windows Explorer context menu integration.
- **FFmpeg / FFprobe** — Multimedia processing.
- **ExifTool** — Metadata operations.
- **yt-dlp** — Online media downloads.

---

## Building from Source

### Requirements

- Windows 10 (build 19041 or later) or Windows 11 (64-bit).
- Rust toolchain & Cargo.
- Windows C++ / MinGW build tools (`windres` for application icon resources).
- Optional: [Inno Setup 6](https://jrsoftware.org/isinfo.php) to build the Windows installer.

### Clone & Build

```powershell
git clone https://github.com/xyris-co/aetherdrop.git
cd aetherdrop
cargo test --workspace
cargo build --workspace --release
```

### Package Portable Build & Windows Installer

```powershell
.\package-release.ps1 -Installer
```

Outputs are generated in `dist\AetherDrop\` (portable) and `dist\AetherDrop-1.0.6-win-x64-setup.exe` (installer).

---

## Credits & License

Created by **Mitsu** · Based on [OrbitDrop](https://github.com/i3sam/OrbitDrop) by Mohammed Essam.

Licensed under the **MIT License**. See [LICENSE](LICENSE) for details.
