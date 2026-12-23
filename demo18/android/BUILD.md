# Build Android de Settings demo18

Port Android del motor: **NativeActivity sin código Java** (`android:hasCode="false"`,
sin AARs de Google). El APK es literalmente `libdemo18.so` (producido por cargo-ndk) +
`AndroidManifest.xml`. El glue de ciclo de vida/input es `android-activity` 0.6,
enlazado dentro del `.so` vía winit (feature `android-native-activity` activada SOLO
para el target android en `demo18/Cargo.toml` — **sin dependencia directa** de
`android-activity`, se consume el re-export `winit::platform::android::activity`).

## Prerequisitos

| Herramienta | Versión | Nota |
|---|---|---|
| rustup targets | `aarch64-linux-android`, `x86_64-linux-android` | `rustup target list --installed` |
| cargo-ndk | 4.1.2 | `cargo ndk --version` |
| NDK | 27.2.12479018 o 28.2 | en `$ANDROID_HOME/ndk` |
| SDK platform | 35 (o el mayor instalado) | `ls $ANDROID_HOME/platforms` |
| adb | en PATH | `adb version` |

Exporta el entorno antes de compilar (cargo-ndk autodetecta, pero con DOS NDKs
instalados conviene fijarlo explícito):

```bash
export ANDROID_HOME=$HOME/Library/Android/sdk
export ANDROID_NDK_HOME=$ANDROID_HOME/ndk/27.2.12479018   # o el 28.x que haya: ls $ANDROID_HOME/ndk
```

## 0. Gradle wrapper (una sola vez)

Este directorio incluye `gradlew`, `gradlew.bat` y `gradle/wrapper/gradle-wrapper.properties`
(distribución Gradle 8.9). Si falta `gradle/wrapper/gradle-wrapper.jar` (binario, no se
versiona en algunos entornos), regénéralo con cualquiera de estas dos opciones:

```bash
# Opción A — con un gradle instalado en el sistema:
cd demo18/android && gradle wrapper --gradle-version 8.9 --distribution-type bin

# Opción B — descargando el jar oficial de la release:
mkdir -p gradle/wrapper
curl -fsSL -o gradle/wrapper/gradle-wrapper.jar \
  https://raw.githubusercontent.com/gradle/gradle/v8.9.0/gradle/wrapper/gradle-wrapper.jar
chmod +x gradlew
```

## 1. Compilar el `.so`

```bash
# desde la RAÍZ del workspace (ui_rust/):
cargo ndk -t arm64-v8a -o demo18/android/app/src/main/jniLibs build --release -p demo18
```

Esto deja `demo18/android/app/src/main/jniLibs/arm64-v8a/libdemo18.so`. El nombre
`demo18` debe coincidir con el `meta-data android.app.lib_name` del manifest (crate
cdylib `demo18` → `libdemo18.so`).

## 2. Generar el APK (scaffold Gradle en este directorio)

Opción A — Android Studio (recomendada): abrir la carpeta `demo18/android/` como
proyecto, esperar la sync (descarga AGP 8.7.2 + Gradle 8.9 + platform 35 si faltan)
y Run ▶ sobre un emulador/dispositivo arm64.

Opción B — CLI con el wrapper ya copiado en este directorio (`gradlew` +
`gradle/wrapper/*`, Gradle 8.9; requiere JDK 17 en PATH):

```bash
cd demo18/android
./gradlew assembleDebug
```

Salida: `demo18/android/app/build/outputs/apk/debug/app-debug.apk`.

> Si `compileSdk = 35` no compila por falta de platform, o bien deja que Android
> Studio la descargue, o cambia `compileSdk`/`targetSdk` en `app/build.gradle.kts`
> al mayor de `ls $ANDROID_HOME/platforms` (minSdk 26 no se toca).

## 3. Instalar y arrancar en el emulador

```bash
adb install -r demo18/android/app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n com.thinkly.uidemo18/android.app.NativeActivity
```

(NOTA: la actividad es `android.app.NativeActivity` — el componente usa la clase
COMPLETA, no `.MainActivity`.)

## Identificadores de la app

| Elemento | Valor |
|---|---|
| `namespace` / `applicationId` | `com.thinkly.uidemo18` |
| `rootProject.name` | `UIEngineDemo18` |
| `android:label` | `Settings demo18` |
| `android.app.lib_name` | `demo18` |
| crate / cdylib | `demo18` → `libdemo18.so` |
| minSdk / targetSdk / compileSdk | 26 / 35 / 35 |
| ABI | `arm64-v8a` |

## Safe area (F14b)

La app usa un tema dividido por qualifier de API para controlar cómo la ventana
invade el display cutout (el "notch"/agujero de la cámara en landscape):

- `res/values/themes.xml` (API 26/27): `AppTheme` extiende
  `Theme.DeviceDefault.NoActionBar` sin atributo de cutout — ese atributo no
  existe por debajo de API 27.
- `res/values-v28/themes.xml` (API 28/29): añade
  `android:windowLayoutInDisplayCutoutMode="shortEdges"`, permitiendo que la
  ventana se extienda por el borde corto (donde está el cutout en landscape).
- `res/values-v30/themes.xml` (API 30+): usa
  `android:windowLayoutInDisplayCutoutMode="always"`, invadiendo los cuatro
  bordes. En Android 15 (targetSdk 35) el edge-to-edge ya está forzado por el
  sistema; el valor explícito lo hace determinista.

**Por qué:** por defecto (sin este atributo) Android aplica letterboxing:
deja una **banda negra** alrededor de la ventana para que el contenido nunca
quede debajo del cutout. En landscape sobre un dispositivo con notch en el
borde corto, esa banda recorta el área usable de la UI. Con `shortEdges` /
`always` la ventana usa todo el ancho y el motor lee los insets seguros vía
JNI (`FrameInfo.safe_area`) para no dibujar debajo del cutout ni de los
bordes redondeados.

## QA Android (checklist del tester)

Con el AVD `thinkly_test` **arm64** en marcha (el ABI del AVD manda: si es
x86_64, compila también `cargo ndk -t x86_64-linux-android -o
demo18/android/app/src/main/jniLibs build --release -p demo18` y añade `"x86_64"`
a `abiFilters`; arm64-v8a es el obligatorio de la fase). Sugerido: emulador en
**landscape** (`adb shell settings put system accelerometer_rotation 0 &&
adb shell settings put system user_rotation 1`).

### Arranque y render

1. `adb logcat -c` antes de arrancar. Tras el start:
   `adb logcat -d | grep -E "libdemo18|NativeActivity|AndroidRuntime|Vulkan|RustStd"` —
   no debe haber `AndroidRuntime` FATAL ni panics de Rust; debe verse el adapter
   de Vulkan (o GLES fallback) de wgpu.
2. La UI aparece YA PINTADA (sin flash gris): la ventana oculta→primer present
   corre igual (en Android `set_visible` es no-op, el guard no rompe).
3. `adb exec-out screencap -p > qa_android_boot.png` — comparar con la demo
   desktop: mismo fondo, header/sidebar/cards/footer, texto nítido.

### Touch = input

4. **Tap** sobre un botón (`adb shell input tap <x> <y>`) → el estado cambia
   (tap = click de la máquina táctil).
5. **Tap corto con micro-drift** (tap con 2-3px de arrastre) → TAMBIÉN cuenta
   (slop de 8 px lógicos: tap vs pan).
6. **Pan de la lista del sidebar**: `adb shell input swipe <x> <y1> <x> <y2> 300`
   con `(x,y)` sobre la lista → swipe hacia ARRIBA → la lista sube; swipe hacia
   ABAJO en el tope → no se mueve (clamp a 0). El scissor corta limpio.
7. **Drag largo SIN scroll en zona no-scrolleable** → nada se mueve y al soltar
   NO hay click fantasma.
8. **Screenshot tras pan**: los items desplazados se ven cortados por el borde
   del sidebar, no sobre el content.

### Ciclo de vida (el crash clásico)

9. **HOME + volver**: `adb shell input keyevent KEYCODE_HOME` (la app va a
   background: winit emite `Suspended` → el engine suelta el renderer) y
   reabrir desde el launcher/recents (`adb shell am start -n
   com.thinkly.uidemo18/android.app.NativeActivity` de nuevo o el icono) →
   `Resumed` re-crea la superficie y la UI reaparece YA PINTADA, con el estado
   previo (el árbol sobrevive; solo muere la GPU-surface).
   En `adb logcat -d | grep -E "FATAL|panic"` no debe aparecer nada tras el
   ciclo completo.
10. **Rotación** (si el AVD rota): la Activity NO se recrea (configChanges en
     el manifest); llega `Resized` → re-layout automático. La safe area
     (`FrameInfo.safe_area`) se re-lee tras cada `Resized`.

### CPU quieta

11. `adb shell top -n 1 | grep uidemo` con la app en primer plano sin tocar
     nada → ~0% CPU (event-driven, `ControlFlow::Wait` también en Android).

## Arquitectura del port (decisiones, ver código)

- **Entry point**: `demo18/src/lib.rs` exporta `android_main`
  (`#[unsafe(no_mangle)]`; android-activity 0.6 NO tiene macro — el glue busca
  el símbolo sin manglar) → `engine::run_android(app, config)` (cfg android en
  `engine/src/app.rs`).
- **Ciclo de vida**: `suspended` → `renderer = None` (device+surface mueren con
  el NativeWindow); `resumed` → re-crear renderer completo (`Option<Renderer>`,
  patrón canónico de los ejemplos android de winit 0.30); el árbol/input/escena
  sobreviven. Superficie muerta FUERA del par (`Lost`/`Validation` de
  `get_current_texture`) → re-create al vuelo con presupuesto de 8 intentos
  (restaurado con cada present), no fatal en Android.
- **Touch → motor**: `WindowEvent::Touch` → `InputState::handle_touch` (máquina
  cfg-agnostic, testeada en CPU): `Started` = hover+press+focus y ACTUALIZA el
  cursor del hit-test; `Moved` = pan sobre el primer scrolleable de la cadena
  del widget PRESIONADO; `Ended` = click solo si el gesto ≤ 8 px lógicos y no
  hubo pan; `Cancelled` limpia sin click; ids de otros dedos se ignoran
  (v1 single-touch).
- **GameActivity** queda como upgrade documentado (mejor input/teclado para
  fases futuras); v1 NativeActivity minimiza el scaffold.

> **QA de rotación**: para probar orientación usa `adb shell settings put system accelerometer_rotation 0` + `user_rotation 0` (portrait) / `1` (landscape), y SIEMPRE restaura `user_rotation 0` al terminar (si queda en 1, otras apps se ven rotadas en el emulador).
