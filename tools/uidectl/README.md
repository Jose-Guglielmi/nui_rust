# nui

Herramienta de desarrollo de aplicaciones NUI. El comando es `nui`; el paquete
Cargo y la carpeta del crate se llaman `uidectl`.

```bash
nui new mi-app
cd mi-app
nui dev
```

## Instalar

Desde la raíz del repositorio, una sola vez:

```bash
cargo install --path tools/uidectl --bin nui --locked
command -v nui
```

Si `command -v nui` no lo encuentra, agregá `~/.cargo/bin` al `PATH`. Volvé a
ejecutar el mismo `cargo install` después de actualizar el motor: la CLI y el
motor tienen que ser de la misma versión.

## Comandos

| Comando | Qué hace |
|---|---|
| `nui new <nombre>` | Crea una app en una carpeta nueva. |
| `nui init` | Crea la app en la carpeta actual. `nui create .` es lo mismo. |
| `nui doctor` | Dice qué está listo y qué falta. |
| `nui dev [mac\|android]` | Abre la app y aplica los cambios al guardar. |
| `nui run [mac\|android]` | Compila y abre la app una vez, sin recarga. |
| `nui devices` | Muestra los dispositivos Android. |
| `nui build apk\|aab\|mac` | Genera un solo archivo y dice dónde quedó. |
| `nui install mac\|android` | Como `run`, en release. |
| `nui clean` | Borra compilaciones y recupera espacio. |
| `nui sync android\|engine` | Actualiza una app anterior o corrige las rutas del motor. |
| `nui setup`, `emu`, `pair`, `logcat` | Herramientas Android, emulador, Wi-Fi y registros. |

`nui help <comando>` explica cada uno. `--verbose` agrega rutas y comandos
completos. `nui help all` muestra la sintaxis clásica, que sigue funcionando.

### Desarrollar

`nui dev` sin nada más abre la ventana de escritorio en macOS y no usa ADB. En
otros sistemas el escritorio todavía no está verificado: el comando lo dice y
sugiere `nui dev android` o `cargo run`.

`nui dev android` elige el dispositivo así:

| Situación | Resultado |
|---|---|
| Un emulador y nada más | Lo usa. |
| Varios dispositivos | Muestra la lista y pregunta. Sin terminal, termina con la lista. |
| Un teléfono | Pregunta. Sin terminal, pide `--device <id>`. |
| Sin autorizar u `offline` | Explica qué hacer en el dispositivo. |
| Ninguno | Sugiere `nui emu`, `nui pair` o `nui dev`. |

`--device <id>` (o `--serial <id>`) elige uno. `nui run android` sigue las
mismas reglas.

Los cambios dentro de `view!` se ven sin reiniciar la app y conservan el estado.
Un error de sintaxis muestra el archivo y la línea, y la app sigue abierta. Un
cambio de lógica Rust recompila y vuelve a abrir la app: sobreviven los campos
enlazados y lo registrado con `ui::hot::keep`, como el contador de la plantilla.
El resto del estado en memoria empieza de cero.

### Generar archivos

```bash
nui build apk             # android/app/build/outputs/apk/debug/app-debug.apk
nui build apk --release   # firmado para distribuir
nui build aab             # para la tienda; siempre release
nui build mac --release   # target/release/<app>.app
```

Al terminar muestra la ruta, el tamaño, el perfil, la firma y la duración. Cada
comando genera solo lo pedido.

Para firmar Android en release hace falta una clave. Si no configuraste una,
`nui` pregunta antes de crear una local en `~/.nui`; sin terminal hay que
autorizarlo con `--create-key`. Ver [Firma Android](#firma-android).

### Limpiar

```bash
nui clean --dry-run   # muestra carpetas, tamaños y qué se conserva
nui clean             # muestra lo mismo y pregunta
nui clean --yes       # para guiones, sin preguntar
```

Borra solo lo que reconoce como salida intermedia de Cargo, Gradle o `nui`
dentro del proyecto. Conserva el código, `Cargo.lock`, `assets/`, claves,
certificados, bases de datos, el estado de `nui dev` y los archivos release
terminados (ejecutable, `.app`, APK y AAB). No sigue enlaces simbólicos. Omite,
y explica por qué, una carpeta de compilación externa, compartida por varios
paquetes o en uso por una compilación o una app abierta. El motor no se toca.

### Mover o compartir una app

La app apunta al motor con rutas relativas cuando comparten una carpeta de
trabajo. Si movés o copiás esa carpeta entera, todo sigue funcionando. Si movés
solo una de las dos, o clonás la app en otra computadora, los comandos avisan que
no encuentran el motor. Se corrige así:

```bash
nui sync engine                              # muestra los cambios
nui sync engine --apply                      # usa el motor de esta `nui`
nui sync engine --engine ../nui_rust/engine --apply
```

Cambia solo las rutas de `Cargo.toml` y `build.gradle.kts`. Quien recibe la app
necesita Rust, el repositorio del motor y la CLI instalada desde él. No subas
`target/` ni `android/app/build/`: el `.gitignore` generado ya los excluye.

### Problemas frecuentes

| Mensaje | Qué hacer |
|---|---|
| no se encontró `cargo` | Instalá Rust desde rustup.rs y abrí otra terminal. |
| falta instalar herramientas para compilar Android | `nui setup`. El escritorio no las necesita. |
| no se encuentra el motor NUI | `nui sync engine --apply`. |
| no autorizó a esta computadora | Desbloqueá el teléfono y aceptá la depuración USB. |
| Falta una clave para firmar | Configurá la tuya o repetí con `--create-key`. |
| no sirve como nombre de paquete | Agregá `--name <nombre>`. |

### Límites actuales

- El escritorio de `nui` está verificado solo en macOS.
- La app necesita el código fuente del motor en disco: todavía no se publica como
  paquete ni se descarga solo.
- `nui build apk` compila para `arm64-v8a`.
- La primera compilación tarda varios minutos en una computadora lenta y ocupa
  más de 1 GB en `target/`.

# Referencia avanzada

El resto del documento describe la sintaxis clásica (`-mac`, `-android`), que no
cambió, y los detalles internos.

## Identificación de un proyecto

Los comandos Android (`build`, `install`, `logcat`, `dev`) y la ejecución de
escritorio (`install -mac`) aceptan:

- `--project <ruta>` (absoluta o relativa al CWD),
- un posicional: un nombre del workspace (`demo18`), una ruta a un crate o la
  ruta a su `Cargo.toml`,
- **nada**: se usa el directorio de invocación (`.`) cuando se omite el
  proyecto.

No combines un posicional con `--project`: es un error. La ruta se normaliza y
valida **una sola vez** por invocación (canónica) y se aceptan proyectos
externos al workspace.

`doctor` y `sync` no aceptan un posicional de proyecto: usan siempre
`--project <ruta>` (o el CWD si se omite). Además, `sync` exige la plataforma
explícita: `nui sync android ...`. Los comandos globales (`setup`, `devices`,
`pair`, `connect`, `disconnect`, `emu`) y `new` rechazan `--project`.

```bash
nui build --project /ruta/a/mi-app
nui install -android --project ../mi-app
nui install -android --apk --project ../mi-app
nui install -mac --project ../mi-app
nui logcat --project .
nui doctor --project /ruta/a/mi-app
nui sync android --project /ruta/a/mi-app --check
```

El CWD (o `--project`) debe contener un `Cargo.toml`; para los comandos Android,
además el scaffold. `build` produce el APK sin instalarlo; `build --release`
produce APK y AAB firmados; `build -mac --release` arma y firma el bundle `.app`.
`install -android` compila, instala y abre la app (`--apk` solo genera los
artefactos); `install -mac` ejecuta el binario desktop; `logcat` lee logs.

Para `build`/`install`/`logcat`/`dev` la identidad Cargo (paquete,
target de librería, binarios) se obtiene con `cargo metadata --no-deps
--format-version 1`. `doctor`, `sync` y `new` **no** ejecutan Cargo: resuelven
todo de forma estática leyendo `Cargo.toml`, el manifest y Gradle.

## `nui doctor` (estático)

`nui doctor [--project <ruta>]` solo lee archivos: no ejecuta Cargo, Gradle,
ADB, rustup, red ni otros procesos. Revisa:

- herramientas del equipo (Cargo, SDK, NDK, JDK, `cargo-ndk`): lo que falta de
  Android es un aviso, porque el escritorio no lo necesita,
- estructura Cargo (paquete, `[lib]` cdylib, `edition`, workspace propio),
- dependencia `engine` (y `ui`) por path, y `engine/android/java`,
- manifest: `hasCode`, actividad, `android.app.lib_name`, tema y launcher, y
  `android:launchMode` de la Activity del motor (ver abajo),
- Gradle: `applicationId`/`namespace`, SDK, ABI, source set Java y wrapper,
- coherencia crate/lib/manifest y marcador `.nui/scaffold.toml`.

Cada check se clasifica como `OK`, `warning`, `BLOQUEANTE`, `legacy migrable` o
`personalizado`. Solo los bloqueantes hacen que el comando salga con código 1.
Una app sin carpeta `android/` es solo de escritorio y no se bloquea por eso.

### Check `manifest launchMode`

`nui new` genera la Activity del motor con `android:launchMode="singleTop"`.
`nui doctor` lee ese atributo **solo de la Activity del motor** (la que se llama
`ActionModeNativeActivity`/`NativeActivity` o declara el meta-data
`android.app.lib_name`; si hay varias, la que tiene el filtro MAIN/LAUNCHER).
Ignora comentarios XML, admite atributos en cualquier orden y en varias líneas,
y no confunde el `launchMode` de otras Activities con el del motor.

| `launchMode` de la Activity del motor | Estado | Significado |
|---|---|---|
| `singleTop` | OK | Configuración recomendada. |
| ausente o `standard` | warning | Android puede crear una segunda instancia; se sugiere `singleTop`. |
| `singleTask`, `singleInstance`, `singleInstancePerTask` | personalizado | Política propia con otras consecuencias para la navegación; no se toca. |
| valor no reconocido | personalizado | Se informa sin modificar. |
| placeholder (`${...}`) o recurso (`@...`) | warning | No se pudo verificar estáticamente; revisar el manifest del APK. |
| manifest con XML inválido | warning | No se pudo verificar. |
| sin Activity identificable del motor | personalizado | No se asume que otra Activity sea del motor. |

Ninguno de estos estados es bloqueante, `nui doctor` no modifica archivos y
`nui sync android --apply` **no agrega ni cambia** `launchMode`: un proyecto
antiguo se actualiza a mano (ver `ANDROID.md`, sección «launchMode»).

## `nui sync android`

```bash
nui sync android                 # plan (dry-run), no escribe
nui sync android --check         # no escribe; exit 2 si hay drift
nui sync android --apply         # aplica cambios seguros
nui sync android --project /ruta/a/mi-app --apply
```

`--apply` solo hace cambios estructurales seguros y preserva `lib_name`,
`namespace`, `applicationId`, versión, SDK, ABI, tema y el código Rust:

1. `android:hasCode="false"` → `"true"` (el APK necesita `classes.dex`);
2. `android.app.NativeActivity` → `com.thinkly.engine.android.ActionModeNativeActivity`;
3. añade `sourceSets { getByName("main") { java.srcDir(...) } }` apuntando a
   `engine/android/java`;
4. crea/migra `.nui/scaffold.toml` (`version = 2`, `platforms = ["android"]`).

Reglas y estados:

- `idéntico`: no hay cambios; `migrable`: aplica; `personalizado`: conflicto,
  no se escribe nada y se imprimen instrucciones manuales.
- Una versión de marcador desconocida/futura es un error (exit 4), no un estado.
- `--check` no escribe y sale 2 con drift. Un conflicto sale 3; una versión
  desconocida sale 4; errores de args/IO/validación salen 1.
- Nunca reemplaza archivos completos personalizados. Hace preflight, escritura
  atómica **por archivo** (temp + rename) y no sigue symlinks fuera del
  proyecto. No es una transacción multiarchivo: si un reemplazo posterior
  falla, los ya aplicados quedan y el error lo informa. No borra archivos
  ajenos.
- Es idempotente: una segunda ejecución no propone cambios.
- `--apply` no ejecuta builds, Gradle, ADB ni instalación.

El marcador `.nui/scaffold.toml` es mínimo (`version`, `platforms`). Su ausencia
se trata como legacy migrable, no como algo irreversible. No se usan hashes
completos como único criterio: `sync` reconoce transformaciones estructurales y
versiones.

## `nui sync engine`

```bash
nui sync engine                                   # plan, no escribe
nui sync engine --check                           # exit 2 si hay cambios
nui sync engine [--engine <ruta>] [--ui <ruta>] --apply
```

Corrige las rutas `engine` y `ui` de `Cargo.toml` y el `java.srcDir` de
`android/app/build.gradle.kts`. Sin rutas conserva el motor actual si existe y, si
no, usa el de esta `nui`. Con solo `--engine`, `ui` es su carpeta hermana. No
reemplaza dependencias que no sean rutas: informa el conflicto y sale con 3. Lo
demás de los archivos queda igual.

## Iconos de app

Un proyecto activa los iconos declarando `[package.metadata.nui.icon]` en su
`Cargo.toml`:

```toml
[package.metadata.nui.icon]
source = "assets/icon.png"            # obligatorio, PNG cuadrado
background = "#2350B4"                # opcional (adaptive Android)
foreground = "assets/icon-fg.png"     # opcional
monochrome = "assets/icon-mono.png"   # opcional (API 33+)
```

Las rutas son relativas al proyecto. Sin sección no hay icono y no es un error.
`nui` genera:

- `macos/AppIcon.icns` (y el iconset) para el bundle,
- `android/res/mipmap-*` (legacy y adaptive) y el fragment de manifest.

La generación se cachea en `<target_directory>/nui/icons/<hash>`: el hash cubre
las rutas, el color y los bytes de los PNG. Si la carpeta existe se reutiliza;
si no, se escribe en una carpeta temporal hermana y se publica con `rename`.

En Android, `nui build/install/dev` pasa `-Pnui.icon.res=<dir>/android/res`.
La plantilla de `nui new` ya incluye el hook en `app/build.gradle.kts` y
`android:icon="${nuiIcon}"` en el manifest. Un proyecto Android ya generado sin
ese hook no se reescribe: `nui` avisa en consola cómo agregarlo.

En macOS, `build -mac`, `install -mac` y `dev -mac` arman
`<target>/<perfil>/<Nombre>.app` con `Contents/MacOS/<bin>`,
`Contents/Info.plist` y, si hay icono, `Contents/Resources/AppIcon.icns`. El
`CFBundleName` sale del paquete Cargo; el identificador usa el `applicationId`
Android si existe y, si no, `com.nui.<paquete>`. El icono usa
`[package.metadata.nui.icon]`. El binario se copia/hardlinkea (nunca symlink).
Los bundles release se firman ad-hoc por defecto; `NUI_MAC_SIGN_IDENTITY` elige
una identidad Developer ID y activa hardened runtime con timestamp (codesign
puede consultar el servicio Apple de timestamp). No se ejecuta notarización
durante el build. `install -mac` y `dev -mac` lanzan
el ejecutable desde `Contents/MacOS` para que el Dock muestre el icono; si el
bundle falla, avisan y lanzan como antes.

## Publicar releases Android

```bash
# APK firmado y Android App Bundle firmado:
nui build --release /ruta/a/mi-app

# O generar artefactos sin instalar:
nui install -android --apk --project /ruta/a/mi-app
```

El APK queda en
`android/app/build/outputs/apk/release/app-release.apk` y el AAB en
`android/app/build/outputs/bundle/release/app-release.aab`. El build release
ejecuta `assembleRelease` y `bundleRelease` con la misma configuración de firma.
Gradle debe tener en caché su distribución, Android Gradle Plugin y dependencias
para un build sin red; el wrapper puede descargar la distribución en su primera
ejecución. `nui` no instala ese entorno automáticamente.

Antes de publicar, reemplazá el `applicationId` de ejemplo (`com.uidemo...`)
por el identificador definitivo y mantené `versionCode` creciente en
`android/app/build.gradle.kts`. El `applicationId` publicado y la clave de
firma son identidad permanente de la app; cambiar cualquiera crea otra app o
impide actualizar la existente.

### Firma Android

Sin configuración custom, `nui build --release` (y `install -android`/
`dev -android`, release por defecto) usa un keystore estable del usuario:

- `~/.nui/release.jks`: keystore RSA 4096 con alias `nui-release`.
- `~/.nui/release.properties`: `storeFile`, `storePassword`, `keyAlias` y
  `keyPassword`. El archivo es `0600` y el directorio `~/.nui` es `0700`.

La primera vez, `nui` crea ambos con `keytool` del JDK detectado
(`$JAVA_HOME/bin/keytool` o el `PATH`) y una contraseña aleatoria de 32 bytes
leída de `/dev/urandom`, que nunca se imprime. Si `keytool` no está disponible,
el error indica ejecutar `nui setup`. Las ejecuciones siguientes solo reutilizan
los archivos (idempotente).

> **Respaldá `~/.nui/release.jks` y `~/.nui/release.properties`.** Sin esos
> archivos no podrás actualizar apps ya instaladas o publicadas con esta firma.

También se puede usar un keystore propio. Configurá opcionalmente el path y el
alias en el manifiesto (ruta relativa al directorio del proyecto):

```toml
[package.metadata.nui.signing]
keystore = "release/upload.jks"
key_alias = "upload"
```

O configurá el keystore y alias en el entorno. Las variables de entorno tienen
precedencia sobre metadata; si no hay ninguna configuración custom se usa el
keystore `~/.nui`. Las rutas relativas de `NUI_KEYSTORE` también se resuelven
desde el directorio del proyecto. Las dos contraseñas se aceptan **solo** desde
variables de entorno, nunca desde Cargo.toml:

```bash
export NUI_KEYSTORE=/ruta/segura/upload.jks
export NUI_KEY_ALIAS=upload
# Pedí ambas sin eco o inyectalas desde el gestor de secretos de CI:
read -s -r -p "Store password: " NUI_KEYSTORE_PASSWORD; echo
export NUI_KEYSTORE_PASSWORD
read -s -r -p "Key password: " NUI_KEY_PASSWORD; echo
export NUI_KEY_PASSWORD
nui build --release
```

Si el keystore está en `[package.metadata.nui.signing]`, basta pasar las dos
variables de contraseña. Si `NUI_KEYSTORE`/`NUI_KEY_ALIAS` están definidas,
sobrescriben sus valores de metadata. Un keystore custom necesita que ambas
contraseñas estén presentes. `nui` materializa sus propiedades Gradle en un
archivo temporal con permisos `0600` (Unix), fuera del proyecto, y lo elimina
al terminar el build. El hook de `build.gradle.kts` generado por `nui new`
consume ese archivo; un scaffold custom debe tener el mismo hook de
`signingConfigs.release`. No guardes contraseñas ni keystores de producción en
el repositorio.

Respaldá `~/.nui/release.jks` y `~/.nui/release.properties` si publicaste con la
firma autogenerada: sin ellos no podrás actualizar apps ya distribuidas con
esa firma. Cuando el keystore o las propiedades no se puedan recuperar, `nui`
falla explícitamente; no rota la clave silenciosamente.

### Firma y notarización macOS

`nui build -mac --release` y los flujos release de `install -mac`/`dev -mac`
firman el `.app` con identidad ad-hoc (`codesign --sign -`) por defecto.
Para Developer ID, definí `NUI_MAC_SIGN_IDENTITY` al nombre exacto o hash de la
identidad en el llavero:

```bash
NUI_MAC_SIGN_IDENTITY="Developer ID Application: Nombre (TEAMID)" \
  nui build -mac --release /ruta/a/mi-app
```

La notarización no se ejecuta en `nui build` (requiere red y credenciales
Apple); la firma Developer ID sí puede requerir conectividad para el timestamp.
Después de firmar Developer ID, el flujo sugerido es empaquetar,
enviar, esperar y adherir el ticket:

```bash
ditto -c -k --keepParent "target/release/mi-app.app" "mi-app.zip"
xcrun notarytool submit "mi-app.zip" --keychain-profile "notary-profile" --wait
xcrun stapler staple "target/release/mi-app.app"
```

## Selección de dispositivo

`install -android` y `dev -android` comparten el selector de target. La forma
corta (`dev android`, `run android`) usa el mismo, salvo que nunca elige sola un
teléfono.

- Solo son candidatos los dispositivos con `state=device` para selección
  automática/física/emulador.
- 0 candidatos → error accionable actual.
- 1 candidato → se elige sin preguntar.
- Varios candidatos en TTY → lista numerada con serial completo (espacios
  incluidos) y modelo; se lee **una sola** opción `1..N`.
- EOF/Ctrl-D o línea vacía → cancelación accionable, sin default ni reintento.
- Opción no numérica o fuera de rango → error que indica el rango válido.
- Sin TTY (scripts) no se lee stdin: se mantiene el error legacy con la lista;
  nunca se bloquea esperando entrada.
- `--serial <serial>` evita el prompt y fija el serial exacto; `--emulator` y
  `--device` siguen filtrando candidatos.
- `dev -android` resuelve la selección **una vez** al arrancar el watch; no
  vuelve a preguntar en cada recarga. Ctrl-D/entrada vacía cancelan esa
  selección inicial y abortan el comando.

`build` valida primero fuentes/scaffold y, después de `cargo ndk`, el `.so`
compilado. La fase `cargo ndk` compila únicamente la biblioteca (`--lib`),
porque Android empaqueta el `.so`, no los binarios ejecutables del crate.
`install -android` compila siempre antes de instalar (debug o release), evitando
ejecutar un APK obsoleto. `--apk` solo genera el APK firmado y no requiere
dispositivo ni instala. Si en release quedan APKs de
compilaciones anteriores, se elige el de mtime más reciente; un empate de
mtimes es un error honesto (borrá el obsoleto o hacé una compilación limpia).

## Proyectos nuevos (`new`)

```bash
cd ~/proyectos
nui new mi-app
nui new "mi app" --name mi-app --app-id com.ejemplo.miapp
cd /otra/carpeta && nui new mi-app --engine /ruta/engine --ui /ruta/ui
mkdir otra-app && cd otra-app && nui init
```

`nui init` acepta las mismas opciones y escribe en la carpeta actual. Conserva un
`README.md` o un `.gitignore` que ya estén; con cualquier otro choque, o si `src/`
o `android/` tienen contenido, lista los conflictos y no escribe nada.

`nui new <nombre>` crea `<CWD>/<nombre>`: el posicional es UN nombre de
proyecto, no una ruta. Genera un crate Cargo independiente (con `[workspace]`
propio, edition 2024 y resolver 3), un binario de escritorio, la `lib`
`cdylib+rlib` para Android y un scaffold Android completo (`settings`, Gradle,
wrapper, manifest, temas `values`/`values-v28`/`values-v30`, marcador
`.nui/scaffold.toml`). La app de ejemplo usa las APIs actuales de `engine`/`ui`.
También genera `assets/icon.png` (1024×1024, cuadrado redondeado azul con un
círculo blanco) y la sección `[package.metadata.nui.icon]` con `source` y
`background`, para que el icono funcione desde el primer build.

El scaffold Android generado usa `android:hasCode="true"` y la Activity
`com.thinkly.engine.android.ActionModeNativeActivity` (puente IME + ActionMode
del motor). `app/build.gradle.kts` añade `engine/android/java` como source set
Java, de modo que el APK empaqueta `classes.dex` además del `.so`. La ruta del
source set se calcula al generar:

- se prefiere una ruta **relativa portable** desde `android/`;
- si no se puede relativizar, se usa la absoluta explícita;
- se valida que `engine/android/java` y la clase del ActionMode existan antes de
  escribir nada; los espacios y strings Kotlin se escapan correctamente.

No se hardcodean rutas locales: la ruta deriva del `--engine` elegido o del
checkout compile-time.

- El posicional `<nombre>` es UN componente de directorio: se rechazan `/`,
  `\`, `~`, `.`, `..`, NUL, vacío y rutas absolutas. El error recuerda ejecutar
  `nui new mi-app` en la carpeta deseada.
- El destino `<CWD>/<nombre>` debe **no existir o estar vacío**. `nui new` no
  sobrescribe un directorio no vacío y rechaza symlinks observables en el
  destino y el scaffold; no garantiza atomicidad frente a modificación
  concurrente (ver nota TOCTOU).
- `--name` define el paquete Cargo (default: `<nombre>`). Debe ser un paquete
  Cargo/Rust válido; para una carpeta simple con espacios, usá
  `--name mi-app`. **Nombres reservados:** el `lib_name` no puede ser
  `engine`, `ui` ni `winit` (dependencias de la plantilla).
- `--app-id` define el `applicationId` Android (default:
  `com.uidemo.<slug>` derivado del nombre). Debe tener al menos dos segmentos
  válidos.
- `nui new -h` y `--help` muestran la ayuda. Tras `--`, `-h` es un nombre
  literal: `nui new --name app -- -h`.
- `--engine` y `--ui` permiten apuntar a otro checkout. Sin flags se usan las
  rutas compile-time del `engine` y `ui` del repo; si moviste el binario, la
  CLI lo informa y sugiere las flags. El `--engine` elegido debe incluir
  `android/java` con la clase `ActionModeNativeActivity`.
- Las dependencias se escriben como rutas **relativas** si la app y el motor
  comparten una carpeta más específica que la raíz o la carpeta de usuarios, y
  absolutas si no. Se valida su `[package] name` con lectura de `Cargo.toml` (sin
  ejecutar Cargo). Si algo se mueve, `nui sync engine --apply` las corrige.
- `Cargo.lock` se genera con las versiones del `Cargo.lock` del motor, para que la
  primera compilación use dependencias ya probadas. Cargo agrega los paquetes
  locales y quita los que la app no usa.
- `nui new` **no** instala SDK/NDK/JDK ni ejecuta Cargo/Gradle. Para compilar el
  scaffold Android hace falta el entorno preparado (`nui doctor` ayuda a
  diagnosticarlo; `nui setup` puede instalar lo que falte).
- El wrapper Gradle se versiona en `tools/uidectl/templates/android/gradle-wrapper`
  (copia idéntica al antiguo scaffold de `demo9`) y se embebe en la CLI en
  compile-time: no hay dependencia runtime de los demos.
- Los tests de uidectl no dependen de un demo concreto: los fixtures de parseo
  son sintéticos y los que leen el workspace usan `demo18` (`demo9`
  fue eliminada).
- Las rutas se rechazan si no son UTF-8. La salida de `new` cita el nombre de la
  carpeta con quoting POSIX solo si hace falta (macOS/Linux; no está pensada para
  `cmd.exe` de Windows). El README generado no incluye rutas de esta computadora.
- La validación de symlinks y la limpieza son best-effort con `std`: no cierran
  atómicamente una carrera TOCTOU si un tercero modifica la jerarquía entre la
  comprobación y la syscall.

## `nui install` (Android/escritorio)

```bash
nui install -android
nui install -android --debug
nui install -android --apk
nui install -android --serial emulator-5554
nui install -mac
nui install -mac demo18 -- --perfil pruebas
```

Exactamente una plataforma: `-android` o `-mac`. Release por defecto; `--debug`
compila debug. `-android` compila (cargo-ndk + Gradle; release firmado), instala
y abre la actividad principal. `--apk` (solo `-android`) genera el APK firmado e
imprime su ruta, sin requerir dispositivo ni instalar. `-mac` compila con
`cargo build`, arma el bundle `.app` (ver “Iconos de app”), ejecuta el binario
desde `Contents/MacOS` con `cwd` en el crate y pasa al programa todo lo que va
tras `--` (sin shell). No exige scaffold Android y solo está disponible en
macOS. `--serial`/`--emulator`/`--device` solo valen con `-android`.
`nui run [mac|android]` hace lo mismo en debug. `nui run-mac` ya no existe.

`nui build -mac [demo|ruta] [--release]` hace la compilación y el bundle sin
ejecutar la app; imprime la ruta del `.app`.

## Desarrollo con recarga (`dev`)

```bash
nui dev -mac
nui dev -mac demo18
nui dev -mac /ruta/a/mi-crate --release

nui dev -android
nui dev -android --release
nui dev -android --serial emulator-5554
```

Por defecto `nui dev` vigila únicamente los archivos de la app. Usá
`--watch-deps` para volver a vigilar también sus dependencias Cargo locales.
En Android debug, cuando el cambio se limita a archivos Rust de la app, `nui`
intenta recompilar la `.so`, actualizar el APK debug existente y reinstalarlo
sin ejecutar Gradle; si falta alguna herramienta o falla un paso, vuelve
automáticamente al build Gradle completo. Si falla la compilación de Rust no
se repite con Gradle, que ejecutaría el mismo comando: se muestra el error y la
app sigue abierta.

- La forma clásica lleva la plataforma con guion: `-mac`/`--mac` o
  `-android`/`--android`. El proyecto es opcional y usa el CWD (`.`) si se omite.
- Ctrl+C, o terminar solo el proceso `nui`, cierra la app de escritorio y borra el
  estado temporal.
- Vigilancia de archivos: en macOS el sistema avisa de cada cambio (FSEvents,
  con una comparación de respaldo cada 3 s); en el resto se comparan los
  metadatos cada 250 ms. Solo se releen los archivos cuyos metadatos cambiaron.
  Un cambio que puede aplicarse en caliente espera 20 ms sin más escrituras
  (150 ms como máximo durante una ráfaga). Lo que pediría recompilar, no se
  interpreta, falta o no se puede leer suele ser un guardado a medias: espera
  500 ms de calma antes de darse por definitivo (10 s como máximo). Los cambios
  que aparecen durante un build quedan para un único ciclo posterior, y los que
  un error dejó sin aplicar siguen pendientes hasta que llegan a la app.
- Archivos que no participan en la app no producen ningún ciclo: temporales y
  respaldos de editores, metadatos del sistema, carpetas de herramientas,
  documentación y fuentes que ningún módulo declara. No se decide solo por el
  nombre: un archivo cuenta si Cargo lo incorporó en la última compilación o si
  un fuente o `Cargo.toml` lo nombra, aunque se llame `tabla.tmp`. Con un
  `build.rs` que no declara `rerun-if-changed` no se descarta nada por ese
  motivo. Lo que se descarta se informa una vez con
  `[nui] sin efecto en la app: <ruta> (<motivo>)`.
- Un archivo o una carpeta que no se puede leer no termina la sesión: se
  muestra el motivo, la app sigue como estaba y se reintenta cuando vuelve a
  estar disponible. El análisis de campos sensibles previo a guardar el estado
  siempre relee el disco; lo que no puede leer se trata como sensible.
- Vigila el proyecto y sus dependencias `path` **directas** de `cargo metadata` (las
  transitivas no se expanden todavía). No sigue symlinks. Excluye el
  `target_directory` real de Cargo, aunque se llame `out` o esté fuera del
  proyecto/roots, y los hijos llamados `target`, `.git`, `.gradle`, `jniLibs`
  y `build` dentro de `android/`. Un root vigilado que se llame `target` no se
  excluye por su propio nombre.
- El baseline IR del proceso recién compilado sale de una instantánea de los
  bytes de fuentes tomadas al iniciar cada build (Cargo/macOS, actualización
  rápida Android o Gradle/Android), no de releer el árbol al terminar. Si una
  fuente cambia durante la compilación o instalación, el watcher compara el
  árbol actual con ese baseline y encola otro ciclo; el cambio se aplica por
  hot reload si sus rutas están compiladas, o provoca el rebuild correspondiente.
- En `-mac`, los cambios exclusivamente dentro de cuerpos `view!` válidos se
  envían a la app en ejecución por TCP y conservan su estado. Cambios fuera de
  esas vistas o errores de protocolo hacen rebuild y restart. Tras un relaunch,
  la ausencia temporal de conexión o una respuesta incompleta se reintenta
  antes de decidir el fallback. Un `view!` con error de parseo muestra el
  diagnóstico y espera una corrección sin compilar. El `view_id` se conserva
  respecto del archivo de la última compilación exitosa.
- En `-android`, cambios únicamente dentro de `view!` se aplican por TCP a la
  app en ejecución y conservan su estado. Otros cambios hacen
  rebuild/install/relaunch. El scaffold de `nui new` agrega INTERNET solo al
  manifest debug. En proyectos existentes, agregá
  `android/app/src/debug/AndroidManifest.xml` con
  `<uses-permission android:name="android.permission.INTERNET" />`; si falta,
  `nui dev` avisa y continúa con rebuild/install/relaunch. El primer ciclo es
  inmediato.
- Cada trama hot lleva versión del protocolo, ID de sesión, generación del
  proceso de app y baseline de IR. La app descarta sesiones/generaciones
  obsoletas; si el baseline no coincide, `nui dev` resetea el contador y envía
  la IR completa antes de continuar. Antes del primer diff de cada generación,
  `nui dev` espera un ACK `READY` correlacionado por nonce, emitido desde el
  primer `on_frame` de la app; las respuestas vacías/sin sobre y la identidad
  vieja se reintentan con backoff hasta 15 s. El agotamiento fuerza rebuild
  con `[nui-hot] rebuild: ...`; incompatibilidades definitivas de protocolo se
  informan explícitamente. El sobre actual es `NUI 2`; el formato interno de
  assets sigue siendo `ASSET 1`.
- Contrato de una edición en `nui dev`:

  | Se aplica en caliente (debug) | Requiere rebuild/relaunch (motivo) |
  |---|---|
  | Literales y expresiones del subconjunto documentado en `ui-macros/README.md`, en props compatibles y plantillas `if`/`for` anidadas, si todas sus rutas existen en el scope compilado. Los lectores de campos escalares de cada `for` se vuelven a evaluar cuando cambia el elemento de una key retenida. También `Slider.min`/`max`/`step`/`a11y_label` e `Image.alt`/`src` literal. | Expresión fuera del subconjunto, ruta no registrada en el binario/scope, método no admitido, índice inválido, tipo incompatible, cambio de ruta de `Slider.value`, `Image.src` dinámico/eliminado o callback/bind/evento no registrado. |
  | Cambiar una condición `if` por otra expresión del subconjunto que produzca `bool` y use rutas compiladas; agregar, quitar o reordenar nodos/componentes dentro de ramas y filas, incluso en plantillas de flujos anidados. Las filas futuras usan la plantilla vigente; nodos e instancias no afectadas conservan identidad por key. | Una condición o expresión que agrega una ruta no registrada requiere rebuild. Cambia el item/iterable/key de `for`, la presencia de `else`, o la cantidad, tipo, orden o ubicación de los flujos. Una IR inválida pide rebuild sin aplicar parcialmente. |
  | Props literales de componentes con constructor registrado y tipos convertibles; se reconstruye solo la instancia afectada. `on_click` puede cambiar a otra `action(...)` registrada en la vista compilada. | Constructor o prop ausente/no convertible; acción/evento apunta a una ruta no compilada; callbacks `on_submit`/`on_change` no soportados. |
  | Edición/alta de un archivo de hasta 10 MiB bajo `<proyecto>/assets/`: `nui dev` envía bytes por TCP con SHA-256 y el runtime reemplaza todas las imágenes vivas que registraron esa ruta (`src` literal o `ImageSource::Asset(include_bytes!("…"))` literal). Las que se monten después (otra página, una fila, una rama o un componente recreado) también usan esa versión. Una imagen inválida muestra el error y conserva la anterior. | Imagen incorporada de otra forma (constante, prop de componente, `Cargo.toml`, `build.rs` u otra dependencia con la misma ruta), asset que no es una imagen, incorporado y borrado, mayor a 10 MiB, ruta fuera de `assets/` o symlink que escape la carpeta canónica; el fallback es rebuild/relaunch. |
  | Ediciones fuera de `view!` permanecen sin cambios; una edición estructural compatible conserva nodos no afectados. | Archivo no `.rs`, Rust no parseable, cantidad de `view!` distinta o `view!` nueva inválida; si el runtime responde `REBUILD`, falla la conexión/protocolo, hay desajuste de `ui-view` o se ejecuta `--release`, se usa rebuild/relaunch. |

  Los cambios solo de props preservan la identidad y el estado de widgets
  retenidos por key. Los cambios de forma admitidos pueden remontar las
  ramas/filas afectadas y reiniciar el estado local de sus editores; las
  plantillas de flujos anidados usan registros independientes. Cambiar props
  literales remonta solo el componente afectado y puede reiniciar su estado
  local. La tabla coincide con el clasificador del watcher y las validaciones
  del runtime. Una vista con error de parseo muestra el diagnóstico y espera
  una corrección, sin compilar.
  Las rutas de assets se canonicalizan en el host y se restringen al
  `<proyecto>/assets/`; el payload interno `ASSET 1` limita el tamaño a 10 MiB y
  verifica SHA-256 antes de tocar las imágenes vivas. Las versiones enviadas viven
  en el proceso de la app; si el proceso es otro, `nui dev` las reenvía con el
  siguiente cambio. Todas las tramas, también
  assets, están encapsuladas por el sobre de sesión/protocolo `NUI 2`. Si varias
  rutas cambian en el mismo ciclo, se procesan como mensajes independientes por
  el mismo transporte TCP.
- No hay un mecanismo central de temas/tokens compartidos (los colores de
  `view!` son valores por nodo y los defaults de estados de controles son
  internos). No se implementó hot reload de temas; queda diseñado para una
  fase futura con archivo de tokens versionado, referencias registradas y
  aplicación atómica sobre estilos base/estados derivados.
- Cada ciclo completo registra `[nui] ciclo hot N ms (motivo)` al recibir
  `Reply::Ok`, o `[nui] ciclo rebuild N ms (motivo)` al terminar el relaunch.
  El tiempo se cuenta desde que el watcher detecta el primer cambio del ciclo;
  un build fallido que no relanza no se registra como ciclo rebuild completo.
  Un rebuild esperado por la clasificación del hot reload o por una respuesta
  `REBUILD` se informa como `[nui-hot] rebuild: <motivo>` y no muestra overlay
  de error. `error` se reserva para fallos reales de sintaxis/protocolo/build.
- Antes de un rebuild/reinstalación debug, `nui dev` envía `SAVE` por la
  conexión hot y espera como máximo un segundo. La app también adelanta los
  guardados de dominio pendientes con un presupuesto de 500 ms. Se conservan
  las señales registradas con `ui::hot::keep`/`keep_with`, los binds de entrada de
  `TextField`/`TextArea`, `Checkbox`, `Switch` y `Slider`, y las señales `bool`
  usadas en `if <señal>` de `view!`. La autocaptura se limita a estos estados
  de UI serializables (`String`, booleanos y números) y excluye referencias a
  elementos locales de `for`; `Text.text` ligado es de solo lectura y debe
  recalcularse desde el modelo. Los campos de texto enlazados (incluidos
  `TextArea`) restauran el valor de su señal.
- El estado pertenece a una instancia, no a una ruta ni a un tipo de componente.
  Dos páginas abiertas con la misma ruta se guardan por separado y el estado de
  una página cerrada se descarta. Una identidad ambigua no se guarda ni se
  restaura, y no altera el valor en pantalla. Ver «Identidad de instancias» en
  `ui/README.md`.
- Los campos con `secure: true` o `sensitive: true` no se guardan. `nui` envía
  con `SAVE` la lista de los que declaran los fuentes en disco, así que marcar
  un campo lo excluye ya en ese mismo rebuild, aunque su ruta no esté montada.
  Un snapshot de un formato anterior se descarta y se borra. Ver «Campos
  sensibles» en `ui/README.md`.
- Fallos del análisis de fuentes. Antes de cada `SAVE`, `nui` analiza los
  fuentes en disco para saber qué campos acaban de volverse sensibles. Un fallo
  nunca equivale a «no hay campos sensibles». El resultado distingue: análisis
  completo sin campos sensibles (`SAVE`), completo con campos sensibles
  (`SAVE <len>` con una identidad por línea) e incompleto (además, una línea
  `*<prefijo>` por cada alcance sin verificar; el prefijo vacío abarca todas
  las vistas). Quedan sin verificar: un archivo Rust que no parsea, uno ilegible
  o que desapareció, un `view!` dentro de otra macro, un `view!` cuyo contenido
  no se interpreta (solo esa vista), identidades basadas en línea/columna o
  duplicadas, y una estructura de vistas que cambió respecto del proceso vivo.
  El runtime excluye del snapshot, y retira del archivo, el estado enlazado a
  esos prefijos, pero no marca la señal ni toca su valor en memoria: un error
  de sintaxis no cierra la app ni borra lo que se está editando. El alcance rige
  hasta el siguiente `SAVE`; uno completo lo reemplaza y vuelve a conservar el
  estado normal. Si el `SAVE` no se confirma y el análisis quedó incompleto,
  `nui dev -mac` descarta el snapshot anterior (en Android el archivo vive en
  el dispositivo y no se toca). El diagnóstico nombra archivos y motivos, nunca
  valores ni cuerpos de fuentes.
- El snapshot tiene cabecera de versión y etiqueta de tipo por señal. Una
  versión desconocida, un tipo cambiado o un codec que ya no puede decodificar
  se descartan con aviso, sin detener la app. Si una ruta guardada todavía no
  se montó después del relaunch, sus señales autocapturadas quedan pendientes
  por clave estable y tipo; los siguientes `SAVE` de la misma sesión las
  conservan hasta que la ruta se monta y las registra. Una clave ambigua entre
  señales distintas no restaura ningún valor. Los pendientes no cruzan el ID
  de sesión de `nui dev`. Para tipos propios, `keep_with` permite definir el
  codec/migración.
  También se guarda la pila de `Navigator` (nombre de ruta y parámetros
  `String`); al restaurarla se vuelven a montar las rutas y sus vistas, no se
  conserva el estado local de widgets que no esté respaldado por señales.
  Las rutas deben seguir registradas con el mismo nombre; ante una ruta
  eliminada o una pila inválida se avisa y se usa la ruta inicial. El snapshot
  se asocia a la sesión activa de `nui dev`; un arranque normal no restaura
  datos viejos. En `--release`, esta conservación es no-op.
  Para trazar el ciclo de captura/restauración en macOS, usá
  `NUI_TRACE_STATE=1 nui dev -mac`; en Android, iniciá con
  `NUI_TRACE_STATE=1 nui dev -android`. `nui dev` propaga esta opción por la
  propiedad de sesión `debug.nui.hot_trace`, y la app escribe los eventos
  `[nui-hot-state]` en stderr/logcat. La propiedad se desactiva al cerrar la
  sesión.
- En `-mac`, la salida `macOS rebuild + bundle + spawn` mide desde el pedido
  de `SAVE` hasta que el proceso hijo nuevo fue creado; no mide el primer frame
  visible. El reinicio no envía un `CLEAR` al proceso viejo justo antes de
  terminarlo, porque la instancia nueva comienza sin el overlay anterior.
  En `-android` se mantiene el flujo actual: `.so` rápido para cambios Rust,
  con fallback Gradle, force-stop y relaunch; el mismo snapshot recupera la
  pila y parámetros al iniciar la nueva instancia.
- El build Android debug de Cargo usa `CARGO_PROFILE_DEV_STRIP=debuginfo`:
  elimina DWARF del `.so` final y conserva su tabla de símbolos (nombres de
  función para backtraces; sin líneas/variables fuente). El ajuste se limita al
  perfil dev Android; no altera desktop ni release. El empaquetado rápido
  sustituye la `.so` manteniendo el APK firmado, luego mide `adb push`,
  `pm install -r` y el force-stop/start por separado. Si falla el push o
  `pm install`, usa `adb install -r` como fallback y lo informa.
  Si el `zipalign` elegido no admite `-P 16`, `nui dev` consulta y cachea
  `PAGE_SIZE` por dispositivo: usa `-p` (4 KiB) únicamente si confirma
  `PAGE_SIZE=4096`; ante 16 KiB, otro tamaño o consulta fallida, usa Gradle e
  indica instalar build-tools ≥35 (`sdkmanager "build-tools;35.0.0"`).
- No se intercepta la carga de `.so` con `System.load` desde la Activity:
  `NativeActivity.onCreate` resuelve la biblioteca por el classloader usando
  `android.app.lib_name` y entrega esa ruta al loader nativo. Sustituirlo por
  una copia en `filesDir` requiere cambiar ese contrato; precargar otra ruta
  Java podría cargar dos copias del motor. Por ese riesgo, la ruta elegida
  reduce debuginfo en vez de empujar una `.so` privada.
- `-mac` compila con `cargo build`, arma el bundle `.app` y ejecuta el binario
  desde `Contents/MacOS` (para el icono del Dock), sin `cargo run` intermedio.
  En reinicio mata/reapea solo su hijo exacto. Si la compilación falla, conserva
  la instancia anterior si seguía viva; si falla el bundle, avisa y lanza el
  binario directo. Las flags `--serial`/`--emulator`/`--device` se rechazan en
  `-mac` (son Android).
- `-android` reutiliza build/install/launch y elige el target ADB **una vez**;
  luego reutiliza el mismo `Adb` con serial. Configura `adb reverse` y
  `debug.nui.hot_addr` antes del lanzamiento. Hace `force-stop` antes de
  relanzar y elimina el reverse al salir o recibir Ctrl-C.
  Un fallo de compilación continúa el watch; un fallo ADB/instalación/lanzamiento
  lo detiene.
- Cambios durante una compilación no se descartan: se encola otro ciclo.
- Un `buildDir` custom de Gradle fuera de `android/**/build` no se excluye
  automáticamente: configurá la salida bajo `android/.../build` para evitar
  ciclos por artefactos; si cambiás esa configuración, reiniciá `nui dev`.
- Agregar/quitar dependencias `path` requiere reiniciar `nui dev` para releer
  metadata y ampliar los roots del watcher.
- Ctrl-C usa el grupo de procesos en primer plano estándar: CLI y app reciben
  SIGINT. Si la app instala un handler propio de SIGINT, su comportamiento es
  responsabilidad de la app.
- `dev -mac` está pensado para el target macOS actual; no se asume cross-runner.
