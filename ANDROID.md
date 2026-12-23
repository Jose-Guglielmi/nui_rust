# Android con NUI

La forma más directa de probar el motor es crear una aplicación con `nui new`. Para el primer proyecto, seguí el [ejemplo del README](README.md#crear-una-app). Esta guía explica cómo se conecta una app Rust con Android y qué verificar antes de distribuirla.

## 1. Estructura

El escritorio arranca en `src/main.rs`. Android llama a `android_main` en `src/lib.rs`. Ambos consumen la configuración de `src/ui.rs`. En la plantilla, la Activity es `ActionModeNativeActivity`, con soporte para selección de texto y teclado mediante las [clases Java del motor](engine/android/README.md).

## 2. Entorno

- Instalá Rust con rustup, JDK 17, Android SDK con la plataforma 35, Platform Tools y un NDK compatible.
- Configurá `JAVA_HOME` y `ANDROID_HOME`. Agregá `$ANDROID_HOME/platform-tools` al PATH y comprobá que `adb version` funcione.
- Instalá las herramientas de Rust necesarias para las arquitecturas que vas a usar.

```bash
rustup target add aarch64-linux-android x86_64-linux-android
cargo install cargo-ndk --locked
cargo ndk --version
```

## 3. Proyecto y arquitectura

Desde el proyecto creado por la CLI, ejecutá `nui doctor`. Este diagnóstico estático verifica el manifiesto, las rutas de las dependencias y Gradle. Para revisar diferencias con la plantilla actual usá `nui sync android --check`.

La plantilla usa la ABI `arm64-v8a` de forma predeterminada. Comprobá la arquitectura del emulador antes de instalar. Agregar un target de Rust por sí solo no modifica los filtros de ABI de Gradle.

```bash
adb devices -l
adb -s emulator-5554 shell getprop ro.product.cpu.abilist
```

Reemplazá `emulator-5554` por el identificador de tu equipo.

## 4. Compilación e instalación

```bash
nui build
nui install -android --serial emulator-5554
nui logcat --serial emulator-5554
```

La CLI compila la biblioteca Rust con cargo-ndk y Gradle arma el APK. Si el dispositivo rechaza una actualización, verificá el identificador de paquete y el certificado antes de desinstalar. Desinstalar borra los datos locales de la app.

## 5. Desarrollo

Iniciá `nui dev -android --serial emulator-5554` desde la carpeta de la app. Probá un cambio de color dentro de una vista y otro en la lógica Rust para distinguir una recarga de una recompilación. Cerrá la sesión con Ctrl+C. Consultá el [manual de la CLI](tools/uidectl/README.md) para conocer las opciones de dispositivo y compilación.

## 6. Restauración

Habilitá la [restauración](ui/README.md#restauración-de-estado-temporal-experimental) y verificá la vuelta desde Recientes tras cerrar el proceso en segundo plano. Comprobá que la cuenta coincide antes de mostrar datos privados. El estado temporal puede descartarse. Guardá los datos de negocio por separado.

## 7. Distribución

Antes de publicar, probá un APK de release firmado y verificá el arranque, la navegación, el teclado y la recuperación de estado en dispositivos representativos. Consultá la [configuración de firma](tools/uidectl/README.md#firma-android). Mantené las claves, contraseñas y propiedades locales fuera del repositorio.

## 8. `launchMode` de la Activity del motor

Las apps nuevas (`nui new`) declaran la Activity del motor con
`android:launchMode="singleTop"`; el resto del `<activity>` (`exported`,
`configChanges`, meta-data `android.app.lib_name`, filtro MAIN/LAUNCHER) no
cambia. No se agregan `singleTask`, `singleInstance`, `taskAffinity`,
`clearTaskOnLaunch`, filtros de deep links ni permisos.

**Qué hace `singleTop`.** Si ya hay una instancia de la Activity **arriba de
su task**, Android no crea otra: entrega el intent a la instancia existente
mediante `onNewIntent`. Con `standard` (el valor por defecto) crearía una
segunda instancia, y el motor admite una sola Activity por proceso.

**Cuándo Android reutiliza la Activity** (`singleTop`): la instancia está en el
tope de su task y el intent llega a esa task (reapertura desde el launcher o
con `am start`, notificaciones o intents lanzados con la app visible, vuelta
desde Home).

**Cuándo todavía puede crear otra instancia:**

- la instancia existe pero **no está arriba** (hay otra Activity encima);
- el intent entra en **otra task** (`FLAG_ACTIVITY_NEW_TASK` con otra afinidad,
  `FLAG_ACTIVITY_MULTIPLE_TASK`, share targets, multiventana);
- la instancia anterior ya terminó (BACK, `finish()`, proceso muerto);
- se usa `android:process` en otra Activity del motor.

En esos casos el intent no se pierde: lo transfiere el motor (siguiente
apartado).

**Segunda Activity con el motor en uso (tarea 012-D).** Solo una Activity tiene
el motor. Si Android crea otra instancia de la **misma clase** mientras la
primera (A) vive en el mismo proceso, la segunda (B) no arranca otro motor:

| Situación | Resultado |
|---|---|
| A está en una task de la app. Es el caso habitual: compartir, selector de apps o retorno de autenticación sin `NEW_TASK` | B reenvía sus intents a A (`NEW_TASK`, `CLEAR_TOP`, `SINGLE_TOP`) y se cierra. Android trae A al frente y el handler los recibe como `New`, con el contenido y los flags originales. El estado y la navegación de A se conservan. |
| A quedó en la task de **otra app** (por ejemplo, la app se abrió en frío desde «Compartir» con `singleTop`) | Android no permite traer esa task. A se cierra como con Back (guarda la persistencia) y B toma el motor con su intent como `Initial`. La navegación en memoria de A se pierde. |
| Igual que la anterior, pero el usuario no está viendo B | A sigue, recibe los intents dentro del proceso y B se cierra. |
| A falló (cuarentena) | A se cierra y B toma el motor. |
| A es de **otra clase** de Activity | No se transfiere nada: B se cierra, `run_android*` devuelve `RecreationAttempt` y se cuenta en `dropped_secondary_incompatible`. |

Las Activities Java que estuvieran encima de A se cierran (`CLEAR_TOP`), igual
que con `singleTask`: si no, taparían la pantalla a la que lleva el intent. Back
recorre la navegación de A y, en su raíz, sale hacia la task que esté debajo.

**`singleTop` o `singleTask`.** Con las dos llegan los intents de otras apps. Se
mantiene `singleTop` porque con `singleTask` el icono del launcher cierra las
Activities Java abiertas: el usuario que pasa por Home durante un login o una
captura de cámara vuelve sin ella. `singleTask` evita crear B (entrega más
rápida, sobre todo si llegan varios intents seguidos) y es buena opción si la
app no abre Activities Java propias.

**Limitaciones.**

- No hay dos ventanas del motor a la vez (multiventana con dos instancias).
- Una Activity del motor en otro `android:process` es otro motor, con su propia
  persistencia: no hay transferencia entre procesos.
- Si otra app lanza varios intents seguidos sin `NEW_TASK`, Android apila una
  Activity por intent y solo crea la de arriba. El motor las recoge en orden
  desde Android 11 (API 30). En versiones anteriores, y si la app no estaba
  abierta, las de abajo entregan su intent cuando Android las crea (al volver a
  esa task).

**Recepción de intents.** `singleTop` solo evita la segunda instancia. El
intent nuevo llega a Rust por el puente de la sección 9 (`onNewIntent`). Si la
app no registra un handler, el motor lo descarta.

**Verificación.** `nui doctor` informa el estado del `launchMode` (ver
`tools/uidectl/README.md`). Para ver el valor realmente empaquetado:

```bash
$ANDROID_HOME/build-tools/<versión>/aapt2 dump xmltree --file AndroidManifest.xml app-debug.apk | grep launchMode
# launchMode=1 → singleTop (0 standard, 2 singleTask, 3 singleInstance, 4 singleInstancePerTask)
```

**Actualizar una app existente (migración manual mínima).** Una línea en
`android/app/src/main/AndroidManifest.xml`, dentro del `<activity>` del motor:

```xml
<activity
    android:name="com.thinkly.engine.android.ActionModeNativeActivity"
    android:exported="true"
    android:launchMode="singleTop"
    ... >
```

`nui sync android --apply` no lo hace por vos (respeta tu manifest) y no
modifica las demás Activities. Comprobación: `nui doctor --project <ruta>`.

**`launchMode` personalizado.** Si ya usás `singleTask`, `singleInstance` o
`singleInstancePerTask`, `nui doctor` lo informa como «personalizado» y no lo
cambia: son políticas con otras consecuencias para el back stack y la
navegación (por ejemplo `singleTask` descarta las Activities que estén encima
al reabrir). Se respetan; elegirlas es decisión de la app.

## 9. Intents en Rust (deep links, extras)

Desde la tarea 012-B la app recibe en Rust el intent de arranque y los
posteriores sin escribir Java ni JNI. El puente vive en las clases Java del
motor (`ImeNativeActivity`, que hereda `ActionModeNativeActivity`), así que
funciona con el manifest que genera `nui new`. Una Activity `NativeActivity`
sin las clases del motor no recibe intents (el motor lo registra una vez en
logcat).

### API

Un único handler recibe todos los eventos con su origen:

| Origen | Cuándo |
|---|---|
| `AndroidIntentOrigin::Initial` | El intent que creó la Activity: launcher, deep link en frío, reapertura tras Back. |
| `AndroidIntentOrigin::New` | Intent nuevo con la Activity abierta (`onNewIntent`, `singleTop` o `FLAG_ACTIVITY_CLEAR_TOP`). |
| `AndroidIntentOrigin::Restored` | Android recreó la Activity tras la muerte del proceso y volvió a entregar el intent que conservaba. Pudo procesarse antes. |

Con el crate `ui`:

```rust
use engine::AndroidIntentOrigin;
use ui::nav::Navigator;

let navigator = Navigator::new();
// ... rutas ...
let links = navigator.clone();
let app = ui::app::App::new("Mi app")
    .navigator(navigator)
    .on_android_intent(move |_tree, event| {
        if event.origin() == AndroidIntentOrigin::Restored {
            return; // Decidir según el estado persistido de la app.
        }
        let Some(uri) = event.intent().data() else { return };
        // Validar esquema, host y ruta: el intent puede venir de cualquier app.
        match uri {
            "miapp://ajustes" => links.push("ajustes"),
            _ => {}
        }
    });
```

Con `engine` directo, se registra en el hilo de UI, normalmente dentro de
`build_ui`, donde ya existen el `Store` y el `Navigator`:

```rust
engine::set_android_intent_handler(move |tree, event| {
    // ...
})
.expect("build_ui corre en el hilo de UI del motor");
```

`AndroidIntent` expone `action()`, `data()` (la URI original, sin
normalizar), `mime_type()`, `categories()`, `has_category()`, `flags()` y los
extras: `extra(key)`, `extra_text`, `extra_bool`, `extra_i32`, `extra_i64`,
`extra_f32` y `extra_f64`. `None` es ausente; `Some("")` es presente y vacío.
Los getters tipados devuelven `None` si el extra tiene otro tipo: no
convierten.

Ejemplo de extras (`adb shell am start ... --es origen push --el pedido 42`):

```rust
let intent = event.intent();
if let (Some("push"), Some(pedido)) = (intent.extra_text("origen"), intent.extra_i64("pedido")) {
    // Validar `pedido` antes de usarlo.
}
```

Una app sin handler no necesita cambios: el motor descarta los intents con el
motivo `no_handler`. Para probar el handler en escritorio, `AndroidIntent::new()`
y sus `with_*` arman un intent, y `AndroidIntentEvent::new` el evento.

### Manifest

Los filtros de deep links son decisión de cada app; `nui new` no agrega
ninguno. Ejemplo dentro del `<activity>` del motor:

```xml
<intent-filter>
    <action android:name="android.intent.action.VIEW" />
    <category android:name="android.intent.category.DEFAULT" />
    <category android:name="android.intent.category.BROWSABLE" />
    <data android:scheme="miapp" />
</intent-filter>
```

Prueba: `adb shell am start -a android.intent.action.VIEW -d 'miapp://ajustes' <applicationId>`.

### Contrato de entrega

- El handler corre en el hilo de UI del motor, después de `build_ui` y nunca
  sobre una generación cerrada o en cuarentena. Tras cada entrega el motor
  pide un frame.
- Cada evento aceptado se entrega como máximo una vez y en orden de llegada.
  Dos intents iguales son dos eventos con `id()` distinto: no se deduplica por
  URI, contenido ni hora.
- Una recreación de la Activity en el mismo proceso (rotación sin
  `configChanges`, idioma, `recreate()`) no vuelve a entregar el intent ya
  entregado. Una reapertura tras Back es una apertura nueva (`Initial`).
- Los eventos que siguen en cola cuando la generación se cierra (Back,
  `finish`, recreación, panic) se descartan; un evento tardío de una
  generación anterior no llega a la nueva.
- Sin persistencia propia no hay garantía tras una muerte abrupta del
  proceso: un evento aceptado y no entregado se pierde. `Restored` permite a
  la app decidir con su estado persistido.
- Si el handler entra en panic, rige la misma contención que el resto de
  callbacks (fase `android_intent`): la generación queda en cuarentena, no se
  entregan más intents, se espera `Destroy` y la reapertura funciona.

- `id()` identifica al evento dentro del proceso; no indica el orden. El de un
  intent que esperó en otra Activity puede ser menor que uno ya entregado.

`singleTop` reutiliza la Activity solo si está arriba de su task. Si Android
crea otra instancia con el motor en uso, el intent pasa a la que lo tiene
(sección 8): llega una sola vez y con la app a la vista. No hay que hacer nada
en la app para recibir texto compartido ni retornos de autenticación de apps que
no agregan `FLAG_ACTIVITY_NEW_TASK`. Si Android no completa el reenvío (por
ejemplo, el usuario ya pasó a otra app), el handler lo recibe igual, pero la app
no pasa al frente (`secondary_direct`).

### Límites y saturación

| Límite | Valor |
|---|---|
| Eventos en cola por generación | 64; con la cola llena se descarta el evento nuevo (`queue_full`) y se conservan los aceptados en orden |
| Eventos guardados en Java antes de habilitar el puente | 16; luego se descarta el nuevo (`java_buffer`) |
| Evento serializado | 64 Ki unidades UTF-16 |
| URI | 8 Ki unidades UTF-16; más larga descarta el evento (`too_large`) |
| Acción, MIME, cada categoría y cada clave | 256 unidades UTF-16 |
| Categorías / extras por intent | 16 / 32; el resto se cuenta en `omitted_categories()` / `omitted_extras()` |
| Extra de texto | 4 Ki unidades; más largo queda como `AndroidIntentExtra::TooLarge` |
| Entregas por vuelta del loop | 16; si quedan más, el motor se vuelve a despertar |

No hay polling por frame, render continuo ni hilos por intent: Java llama a
Rust una vez por intent y el loop se despierta con un evento. Contadores:
`engine::android_intent_diagnostics()` (recibidos, aceptados, entregados y
descartes por motivo).

Los `secondary_*` cuentan lo que pasa antes, en una segunda Activity
(sección 8). No duplican a los otros: un intent transferido suma uno en
`secondary_received`, uno en `secondary_forwarded` (o `secondary_direct`) y,
cuando llega a Rust, uno en `received`. Descartes propios:
`dropped_secondary_incompatible`, `dropped_secondary_failed` (nadie podía
recibirlo) y `dropped_java_destroyed` (la Activity se destruyó sin enviarlo).

### Seguridad

La Activity launcher está exportada: cualquier app puede enviarle un intent.

- El motor no ejecuta acciones, no abre URLs, no navega y no lee archivos ni
  `content://`. Solo copia campos simples. La app decide qué acciones,
  esquemas, hosts y parámetros acepta y valida todo antes de usarlo.
- Extras admitidos: `String`, `boolean`, `int`, `long`, `float`, `double` y
  `null`. El resto (`Parcelable`, `Serializable`, arrays, `Bundle`, intents
  anidados) aparece como `Unsupported`, sin valor. Java lee el `Bundle` con el
  cargador de clases de arranque, así que no instancia clases de la app. Un
  `Bundle` ilegible se informa con `extras_unreadable()`.
- UTF-16 inválido: en acción, URI, MIME, categorías o claves descarta el
  evento (`invalid_text`); en un extra de texto queda `InvalidText`. Ninguna
  entrada provoca panic.
- `Debug` de `AndroidIntent` no muestra la URI ni los valores de los extras
  (solo esquema, tamaños y cantidades), y los logs del motor registran
  identificador, generación, tamaño y motivo. No imprimir intents completos en
  los logs de la app: pueden llevar tokens o códigos OAuth.
- OAuth no está implementado en el motor: la app valida `state`, el redirect
  y el intercambio de códigos.

### Migración de apps existentes

1. `nui sync android --apply` mantiene el source set Java del motor; las
   clases nuevas (`EngineIntentBridge`) entran solas al recompilar.
2. Agregar `android:launchMode="singleTop"` (sección 8) si falta, para que el
   intent llegue a la Activity abierta en lugar de crear otra.
3. Agregar los filtros de deep links propios.
4. Registrar el handler (`on_android_intent` o
   `engine::set_android_intent_handler`). Sin handler, nada cambia.
5. Desde 012-D, recompilar Java y Rust juntos basta: no cambian la API ni el
   manifest. Una app que ya usa `singleTask` sigue igual. Si la app redefine
   `finish()` u `onNewIntent()` en su subclase, debe llamar a `super`. Con R8 y
   reglas propias, conservar `EngineIntentBridge` (ver
   `engine/android/consumer-rules.pro`).
6. Desde 012-E2, BACK funciona también con `OnBackInvokedCallback` (Android 13+
   con `enableOnBackInvokedCallback`, o `targetSdk` 36 en Android 16). Basta
   recompilar Java y Rust juntos. Con reglas R8 propias, conservar
   `EngineBackBridge`.
7. Desde 013-I1, Android avisa al motor de cada cambio del teclado. Basta
   recompilar Java y Rust juntos. Con reglas R8 propias, conservar
   `EngineInsetsBridge`.
