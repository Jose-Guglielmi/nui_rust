//! Ayuda de `nui`: portada agrupada y una página por comando.

/// Portada: qué hace cada comando y cómo empezar.
pub const OVERVIEW: &str = "\
nui — crear, ejecutar y compilar aplicaciones NUI

PRIMERA APP
    nui new mi-app
    cd mi-app
    nui dev

COMENZAR
    new <nombre>        Crea una aplicación en una carpeta nueva
    init                Convierte la carpeta actual en una aplicación
    doctor              Revisa el proyecto y las herramientas instaladas
    setup               Instala lo que falta para compilar Android

DESARROLLAR
    dev [mac|android]   Abre la app y aplica los cambios al guardar
    run [mac|android]   Abre la app una vez, sin recarga
    devices             Muestra teléfonos y emuladores conectados
    emu                 Arranca un emulador
    logcat              Muestra los errores de la app en Android

COMPILAR
    build apk|aab|mac   Genera el archivo para instalar o distribuir
    install             Compila en release, instala y abre

MANTENIMIENTO
    clean               Recupera espacio de compilaciones anteriores
    sync android        Actualiza la configuración Android de la app
    sync engine         Corrige las rutas si moviste la app o el motor

CONEXIÓN INALÁMBRICA
    pair, connect, disconnect

Sin `mac` ni `android`, `dev` y `run` abren la app en esta computadora.
Agregá --verbose a cualquier comando para ver el detalle técnico.

Ayuda de un comando:   nui help <comando>
Todas las opciones:    nui help all
";

/// Página de `topic`, o `None` si no hay una propia.
pub fn topic(topic: &str) -> Option<&'static str> {
    Some(match topic {
        "new" | "create" => NEW,
        "init" => INIT,
        "dev" => DEV,
        "run" => RUN,
        "build" => BUILD,
        "install" => INSTALL,
        "clean" => CLEAN,
        "doctor" => DOCTOR,
        "devices" => DEVICES,
        "sync" => SYNC,
        "setup" => SETUP,
        "emu" => EMU,
        "logcat" => LOGCAT,
        "pair" | "connect" | "disconnect" => PAIR,
        _ => return None,
    })
}

const NEW: &str = "\
nui new <nombre> — crea una aplicación en una carpeta nueva

    nui new mi-app
    nui new mi-app --app-id com.ejemplo.miapp
    nui new \"Mi tienda\" --name mi-tienda

Crea la carpeta con la app de ejemplo, Android, escritorio, icono, README.md y
.gitignore. No compila, no usa Internet y no instala nada. La carpeta debe no
existir o estar vacía.

OPCIONES
    --app-id <id>       Identificador Android (default: com.uidemo.<nombre>).
                        Elegilo antes de publicar: después no se puede cambiar.
    --name <paquete>    Nombre del paquete si la carpeta tiene espacios o tildes.

AVANZADO
    --engine <ruta>     Usar otro motor en lugar del que trae esta `nui`.
    --ui <ruta>         Usar otra biblioteca de componentes.

`nui create <nombre>` hace lo mismo. Para la carpeta actual: `nui init`.
";

const INIT: &str = "\
nui init — convierte la carpeta actual en una aplicación

    mkdir tienda && cd tienda
    nui init
    nui dev

El nombre sale de la carpeta. Nunca sobrescribe: si la carpeta ya tiene README.md
o .gitignore se conservan, y si algo choca muestra la lista y no escribe nada.

OPCIONES
    --name <paquete>    Otro nombre de paquete.
    --app-id <id>       Identificador Android.
    --engine, --ui      Avanzado; ver `nui help new`.

`nui create .` hace lo mismo.
";

const DEV: &str = "\
nui dev [mac|android] — abre la app y aplica los cambios al guardar

    nui dev                              En esta computadora
    nui dev android                      En el emulador que esté abierto
    nui dev android --device <id>        En un dispositivo concreto (ver `nui devices`)

Los cambios dentro de `view!` y las imágenes se ven al instante y conservan el
estado. Si cambiás otro código Rust, la app se recompila y se vuelve a abrir. Un
error de sintaxis no cierra la app: corregilo y guardá. Ctrl+C termina.

Un teléfono físico solo se usa si lo elegís con --device.

OPCIONES
    --device <id>       Dispositivo exacto (igual que --serial <id>).
    --emulator          Solo emuladores.
    --project <ruta>    Otra carpeta de proyecto.
    --release           Compilar en release; se reinicia en cada cambio.
    --watch-deps        Vigilar también el código de dependencias locales.

También valen `nui dev -mac` y `nui dev -android`. La forma con guion usa el
único dispositivo conectado aunque sea un teléfono.
";

const RUN: &str = "\
nui run [mac|android] — abre la app una vez, sin recarga

    nui run
    nui run --release
    nui run android
    nui run android --device <id> --release

Compila en debug, o en release con --release. En Android instala y abre la app.

OPCIONES
    --release           Perfil optimizado.
    --device <id>       Dispositivo Android exacto.
    --emulator          Solo emuladores.
    --project <ruta>    Otra carpeta de proyecto.
    --create-key        Android --release: crear la clave de firma local si falta.
    -- <args>           Argumentos para la app (solo escritorio).

Para trabajar con recarga usá `nui dev`; para generar archivos, `nui build`.
";

const BUILD: &str = "\
nui build apk|aab|mac — genera el archivo, sin instalarlo ni abrirlo

    nui build apk                APK de prueba
    nui build apk --release      APK optimizado y firmado
    nui build aab                Android App Bundle para la tienda (siempre release)
    nui build mac                Aplicación .app de macOS
    nui build mac --release

El APK se instala en un dispositivo. El AAB se sube a la tienda y no se instala
directo. Al terminar muestra ruta, tamaño, duración, perfil y firma.

FIRMA ANDROID
    En release hace falta una clave. Para usar la tuya definí NUI_KEYSTORE,
    NUI_KEYSTORE_PASSWORD, NUI_KEY_ALIAS y NUI_KEY_PASSWORD. Con --create-key se
    crea una local en ~/.nui. Guardá una copia: sin la misma clave no se puede
    actualizar una app ya distribuida.

FIRMA MACOS
    En release la firma es local (ad-hoc). NUI_MAC_SIGN_IDENTITY usa tu Developer
    ID. La notarización se hace aparte.

OPCIONES
    --project <ruta>    Otra carpeta de proyecto.
    --create-key        Crear la clave de firma local si falta.

Siguen valiendo `nui build` (APK debug), `nui build --release` (APK y AAB) y
`nui build -mac`.
";

const INSTALL: &str = "\
nui install mac|android — compila en release, instala y abre

    nui install android
    nui install android --debug
    nui install mac

`nui run` hace lo mismo en debug por defecto. También valen -mac y -android.

OPCIONES
    --debug             Compilar en debug.
    --apk               Solo generar el APK (Android).
    --device <id>       Dispositivo Android exacto; --emulator: solo emuladores.
    --project <ruta>    Otra carpeta de proyecto.
    -- <args>           Argumentos para la app (solo escritorio).
";

const CLEAN: &str = "\
nui clean — recupera espacio de compilaciones anteriores

    nui clean --dry-run     Muestra qué borraría y cuánto ocupa
    nui clean               Muestra lo mismo y pide confirmación
    nui clean --yes         Sin preguntar (para scripts)

Solo borra archivos que Cargo y Gradle vuelven a generar dentro del proyecto.
Conserva tu código, Cargo.lock, claves, assets, bases de datos, el estado de
`nui dev` y los archivos release ya generados (.app, APK y AAB). No sigue enlaces
simbólicos, no toca carpetas externas o compartidas ni el motor, y omite lo que
esté usando otra compilación. La próxima compilación tarda más.

OPCIONES
    --project <ruta>    Otra carpeta de proyecto.
";

const DOCTOR: &str = "\
nui doctor — revisa el proyecto y las herramientas instaladas

    nui doctor
    nui doctor --project ../otra-app

Solo lee archivos: no compila, no instala y no usa Internet. Termina con código 1
si algo impide compilar. Para instalar lo que falta de Android: `nui setup`.
";

const DEVICES: &str = "\
nui devices — muestra teléfonos y emuladores conectados

    nui devices
    nui dev android --device <SERIAL>

ESTADO
    device              Listo para usar.
    unauthorized        Desbloqueá el teléfono y aceptá la depuración USB.
    offline             Reconectá el cable o reiniciá el emulador.
";

const SYNC: &str = "\
nui sync android — actualiza la configuración Android de la app
nui sync engine  — corrige las rutas si moviste la app o el motor

    nui sync android                       Muestra los cambios
    nui sync android --check               Termina con código 2 si hay cambios
    nui sync android --apply               Los escribe
    nui sync engine                        Muestra las rutas nuevas
    nui sync engine --apply                Las escribe
    nui sync engine --engine <ruta> --apply

Sin --apply no escriben nada. Lo personalizado se informa y no se toca.

OPCIONES
    --project <ruta>    Otra carpeta de proyecto.
    --engine, --ui      `sync engine`: dónde está el motor. Sin ellas usa el que
                        trae esta `nui`.
";

const SETUP: &str = "\
nui setup — instala lo que falta para compilar Android

    nui setup --dry-run     Muestra los comandos sin ejecutarlos
    nui setup               Pregunta antes de cada instalación
    nui setup --with-avd    Agrega un emulador de prueba (~1,2 GB)
    nui setup --yes         Acepta todo

El escritorio no lo necesita: alcanza con Rust.
";

const EMU: &str = "\
nui emu — arranca un emulador y espera a que esté listo

    nui emu
    nui emu --avd <nombre>

`nui devices` muestra los emuladores creados. Para crear uno: `nui setup --with-avd`.
";

const LOGCAT: &str = "\
nui logcat — muestra los errores de la app en Android

    nui logcat
    nui logcat --serial <id>

Vuelca el registro filtrado: FATAL, AndroidRuntime, ANR y la biblioteca de la app.
";

const PAIR: &str = "\
nui pair — conecta un teléfono por Wi-Fi

    nui pair                            Con código QR
    nui pair --code                     Con código de 6 dígitos
    nui connect 192.168.1.10:5555       Un teléfono ya emparejado
    nui disconnect 192.168.1.10:5555

OPCIONES de pair
    --light-bg          Terminal de fondo claro.
    --ascii             QR en caracteres simples.
    --timeout <seg>     Espera máxima (default: 120).
";
