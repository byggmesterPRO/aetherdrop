# AetherDrop (Rust Native Edition)

Convierte, edita y gestiona archivos en Windows 10/11 sin abrir una aplicación dedicada, usando un menú radial nativo en **Rust + Win32 + Direct2D + DirectWrite** (con transparencia real por píxel mediante `UpdateLayeredWindow`).

Basado en el diseño e interacción de [OrbitDrop](https://github.com/i3sam/OrbitDrop) de Mohammed Essam (licencia MIT), reimplementado de forma nativa en Rust como workspace multi-crate.

## Características principales

- **Menú radial instantáneo:** arrastra uno o más archivos en el Explorador y pulsa `Shift`, o selecciona archivos y pulsa `Ctrl + Alt + Space`.
- **Conversión local:** imágenes (PNG, JPG, WebP, BMP, TIFF, GIF, TGA, QOI, DDS, ICO, PNM, SVG), PDF, audio y video (con `ffmpeg` / `ffprobe`), documentos y descargas multimedia (`yt-dlp`).
- **Herramientas rápidas:** compresión por porcentaje o tamaño objetivo (1 MB / 500 KB / 200 KB), redimensionado, recorte/edición, OCR, lectura de códigos QR, limpieza de metadatos/GPS (`ExifTool`), archivos comprimidos (ZIP/TAR/GZ) y cálculo de BPM.
- **Acciones del sistema:** menú contextual nativo en el Explorador (`IExplorerCommand`), estante flotante (*Shelf*), deshacer seguro, bloqueo de entrada (*Input Lock*), *Focus follows mouse*, *App Sleep* para juegos y 9 idiomas con detección automática del sistema.
- **Privado y local:** tus archivos se procesan directamente en tu PC.

## Estructura del workspace

| Crate | Contenido |
|---|---|
| `crates/aetherdrop-core` | Contratos de operaciones, `OperationRegistry`, menú/filtros/orden/memoria del wheel, `FileSet`, `SafeOutput` atómico, deshacer, metadatos, enlaces web y motor de localización (`Loc`, 9 idiomas + RTL). |
| `crates/aetherdrop-infrastructure` | `AppPaths`, `AppSettings`, `SettingsStore` atómico, copias de seguridad, sincronización portable (`ODS1.`), atajos (`KeyCombo`), `SleepApp`, logs diarios redactados y `UpdateService`. |
| `crates/aetherdrop-jobs` | `JobQueue` con concurrencia acotada, cancelación cooperativa, progreso y notificaciones. |
| `crates/aetherdrop-windows` | `SingleInstance`, detector de arrastre (`SetWinEventHook`), `IDropTarget` OLE, atajos globales, icono de bandeja, integración con Shell/Explorer, tema de Windows/DWM Acrylic, `AppSleep`, `FocusFollowsMouse`, `InputLock` y `MessageWindow`. |
| `crates/aetherdrop-conversion` | Proveedores de conversión de imágenes, PDF (`lopdf`), documentos, audio/video (`ffmpeg`) y análisis de BPM (`rustfft`). |
| `crates/aetherdrop-tools` | Edición/compresión de imágenes, archivos comprimidos, acciones de archivo, Restart Manager, lectura QR (`rqrr`), OCR, metadatos y soporte `yt-dlp`. |
| `crates/aetherdrop-ui` | Sistema de diseño (Light/Dark/Glass/Windows Accent), `WheelGeometry`, menú radial Direct2D/DirectWrite, toasts, bandeja, estante, guía y ventana de Ajustes. |
| `crates/aetherdrop-app` | Binario principal `AetherDrop.exe`: composición de proveedores, máquina de estados `InteractionController` y bucle Win32/OLE. |
| `crates/aetherdrop-shellmenu` | DLL COM nativa `aetherdrop_shellmenu.dll` (`IExplorerCommand`) para el menú contextual del Explorador de Windows. |

## Compilación y pruebas

Requisitos: Windows 10 (19041+) o Windows 11, toolchain de [Rust](https://rustup.rs/) (`cargo`) y opcionalmente [Inno Setup 6](https://jrsoftware.org/isinfo.php) para generar el instalador.

```powershell
cargo test --workspace
cargo build --workspace --release
```

Para empaquetar la versión portable y el instalador de Windows:

```powershell
.\package-release.ps1 -Installer
```

Los artefactos generados quedarán en `dist\AetherDrop\` y `dist\AetherDrop-1.0.5-win-x64-setup.exe`.

## Licencia

MIT. Consulta [LICENSE](LICENSE) para más detalles.
