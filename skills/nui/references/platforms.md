# Plataformas

«Compila» no es «funciona». Esta tabla separa lo que se comprobó de lo que no.

| Sistema | Implementado | Compila | Probado con ventana |
|---|---|---|---|
| macOS, Apple Silicon | Sí | Sí | **Sí** |
| Android, arm64, desde macOS | Sí | Sí | **Sí**, en emulador |
| macOS, Intel | Sí, mismo código | Comprobación de tipos | No |
| Windows | Parcial | Comprobación de tipos | No |
| Linux | Parcial | Comprobación de tipos | No |
| iOS, web | No | No | No |

En un sistema sin probar, decilo antes de empezar y ejecutá
`verify.py --window` apenas esté instalado: es la primera prueba real.

## Requisitos comunes

- Rust 1.90 o posterior. Una app creada con un Rust más nuevo puede pedir ese mismo:
  Cargo elige las dependencias según el Rust que encuentra. Lo mejor es el estable actual.
- Git y unos 4 GB libres. Con Android, 8 GB.

## macOS

- `xcode-select --install`. No hace falta Xcode completo.
- **Intel**: el código no distingue la arquitectura, pero nadie lo ejecutó en una
  Mac Intel. Rust 1.90 pasó ese destino a nivel 2: se sigue publicando, sin pruebas
  automáticas garantizadas. La GPU tiene que soportar Metal.
- `nui build mac` genera `.app` solo en macOS.

## Windows

- Rust con MSVC, Visual Studio Build Tools y el SDK de Windows.
- Python: `winget install --id Python.Python.3.12`. Usá `py` en lugar de `python3`.
- `nui dev` y `nui build mac` se pensaron para macOS y Android. En Windows empezá con
  `cargo run`.
- `engine::storage_dir` da error: para guardar datos, la app elige la carpeta.
- El SDK de Android se busca en `ANDROID_HOME`, `%LOCALAPPDATA%\Android\Sdk` (Android
  Studio), `~\Android\Sdk` y `~\android-sdk`. El JDK, en `JAVA_HOME` y `Program Files`.

## Linux

- Debian o Ubuntu: `sudo apt install build-essential pkg-config libfontconfig-dev
  libvulkan1 mesa-vulkan-drivers libxkbcommon0`. En otras distribuciones, los
  equivalentes. Sin `libfontconfig-dev` no compila.
- Hace falta X11 o Wayland y un controlador Vulkan. En un contenedor o por SSH
  compila, pero no abre la ventana.

## Android

| Herramienta | Versión |
|---|---|
| JDK | 17 (Gradle 8.9 admite hasta 22) |
| Plataforma del SDK | `android-35` |
| Build Tools | 34.0.0 |
| NDK | **27.2.12479018**. Con 28.2 la app se cuelga en el emulador |
| Android mínimo | 8.0 (API 26) |
| Arquitectura | arm64-v8a, también en el emulador |
