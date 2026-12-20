# AetherDrop — Rust Native Edition

A native Windows implementation of the OrbitDrop concept, rebuilt from the ground up using Rust and Windows technologies.

AetherDrop brings a radial workflow menu to Windows, allowing you to convert files, access useful tools, and execute system actions directly from your desktop.

The project focuses on native performance, a lightweight architecture, and seamless Windows integration.

---

## Preview

The following animations demonstrate the original OrbitDrop interaction model that inspired AetherDrop. They are included as visual references and do not represent screenshots of the Rust implementation.

### Drag, open, and interact

![image alt](https://github.com/xyris-co/aetherdrop/blob/e12ca1d8e2a19109e0de87e47b9291ae55d269e1/guide-drag-dark.gif)

### 1. Drag & Tap Shift

Drag one or more files from File Explorer or your desktop, then tap `Shift` to open the radial wheel around your cursor.

![image alt](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-drag.gif)

### 2. Choose an action

Release your selection over an operation to perform it while keeping the original file untouched.

![image alt](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-release.gif)

### 3. Switch between modes

Tap `Shift` again to cycle between **Convert**, **Tools**, and **Actions**.

![image alt](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-modes.gif)

### 4. Explore grouped operations

Hover over options to reveal additional operations and available settings.

![image alt](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-groups.gif)

### 5. Keyboard interaction

Select files and press `Ctrl + Alt + Space` to open the radial wheel in click mode.

![image alt](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-keyboard.gif)

### 6. Customize your workflow

Customize the radial menu to organize operations according to your workflow.

![image alt](https://raw.githubusercontent.com/i3sam/OrbitDrop/main/docs/guide/guide-customize.gif)

---

## Key Features

### Native Windows Experience

- Developed in Rust.
- Native Windows integration using Win32 APIs.
- Direct2D and DirectWrite rendering.
- Per-pixel transparency using `UpdateLayeredWindow`.
- Lightweight radial interface designed around mouse and keyboard interaction.
- Explorer context menu integration.

### File Conversion

Convert files directly from the radial menu.

Supported conversion categories include:

- Images
- PDF documents
- Audio
- Video
- Documents

### Tools

- Image editing and compression.
- Image resizing.
- OCR text recognition.
- QR code generation.
- PDF utilities.
- Multimedia processing.
- ZIP, TAR, and GZ archive operations.
- Metadata inspection and GPS information.

### Actions & Productivity

Execute useful system and productivity operations directly from the radial interface.

### Web Downloads

Download online media using the integrated `yt-dlp` functionality.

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

### Click Mode

Select files and press:

`Ctrl + Alt + Space`

This opens the radial wheel without requiring drag-and-drop interaction.

### Explorer Context Menu

Use the AetherDrop entry in the Windows File Explorer context menu to access the integrated functionality.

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
| `aetherdrop-tools`          | File-processing tools                           |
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

- Windows 10 (build 19041 or later) or Windows 11.
- Rust toolchain.
- Cargo.
- Visual Studio Build Tools with the required Windows C++ build tools and Windows SDK.

### Clone the Repository

```powershell
git clone <YOUR_REPOSITORY_URL>
cd AetherDrop
