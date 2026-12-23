# Comandos de `nui`

Hay dos versiones en uso. Se distinguen con `nui --version`: si responde
`subcomando desconocido`, es la **anterior**, que solo entiende la segunda columna.
La segunda columna funciona en las dos. `doctor.py --json` lo informa en
`forma_corta`.

| Para | Forma corta | En las dos versiones |
|---|---|---|
| Crear una app | `nui new mi-app` | `nui new mi-app` |
| Convertir la carpeta actual | `nui init` | No existe |
| Abrir y ver cambios al guardar | `nui dev` | `nui dev -mac` |
| Lo mismo en el emulador | `nui dev android` | `nui dev -android` |
| Abrir una vez | `nui run` | `cargo run` |
| APK de prueba | `nui build apk` | `nui build` |
| APK firmado | `nui build apk --release` | `nui build --release` (APK y AAB) |
| AAB para la tienda | `nui build aab` | `nui build --release` (APK y AAB) |
| Aplicación de macOS | `nui build mac` | `nui build -mac` |
| Instalar en Android | `nui install android` | `nui install -android` |
| Ver dispositivos | `nui devices` | `nui devices` |
| Revisar el proyecto | `nui doctor` | `nui doctor` |
| Ver qué cambió de Android | `nui sync android` | `nui sync android` |
| Corregir rutas al mover carpetas | `nui sync engine` | Editar `Cargo.toml` y `android/app/build.gradle.kts` |
| Liberar espacio | `nui clean` | `cargo clean` |
| Ayuda | `nui help dev` | `nui help` |

## Lo que conviene saber

- `nui new` acepta un nombre, no una ruta: entrá antes en la carpeta de proyectos.
  Con espacios o tildes agregá `--name`: `nui new "Mi tienda" --name mi-tienda`.
- `--app-id com.empresa.app` fija el identificador de Android. Después de publicar no
  se puede cambiar.
- `nui dev` no termina solo. Ejecutalo en segundo plano y cerralo con Ctrl+C.
- `nui dev -android` e `install -android` usan el único dispositivo conectado, aunque
  sea un teléfono. Para elegir: `--serial ID` (o `--device ID` en la forma corta). No
  uses el teléfono de nadie sin permiso.
- `nui sync` sin `--apply` solo muestra los cambios.
- `nui --version` no dice qué motor usa. Eso lo muestra `doctor.py`.
- No uses `nui setup --yes`: acepta las licencias de Android sin mostrarlas.
