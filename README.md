# NUI · Interfaces nativas con Rust

NUI es un motor de interfaces gráficas para crear aplicaciones de escritorio y Android. Permite compartir la vista, el estado y las acciones de una pantalla entre plataformas. El motor dibuja los controles con GPU y conecta la ventana, el teclado y el ciclo de vida con el sistema operativo.

Una aplicación puede declarar un formulario con `view!`, enlazar cada campo a una señal y guardar un borrador mientras consulta una API. Durante el desarrollo, `nui dev` aplica los cambios compatibles a la ventana abierta. En Android, la restauración opcional permite volver al formulario después de que el sistema cierre el proceso.

**Estado del proyecto** · En desarrollo activo. La API puede cambiar entre revisiones. Las pruebas se concentran en macOS y en el emulador Android 14 (API 34). La compatibilidad con otros dispositivos, teclados y controladores gráficos necesita validación adicional.

[Instalación con un agente de IA](#instalación-con-un-agente-de-ia) · [Instalación manual](#instalación-manual) · [Primer ejemplo](#primer-ejemplo) · [Crear una app](#crear-una-app) · [Hot reload](#hot-reload) · [Android](#android) · [Arquitectura](#arquitectura) · [Pruebas](#pruebas)

## Instalación con un agente de IA

Copiá este mensaje en Claude Code, Codex o tu agente de programación preferido:

```text
Instalá NUI en esta computadora siguiendo la guía INSTALL.md de
https://github.com/Jose-Guglielmi/nui_rust
Mostrame qué falta y qué vas a instalar antes de hacerlo.
Al terminar, creá una app de prueba llamada mi-app, comprobá que abre
y explicame cómo usarla.
```

El agente revisa la computadora, te muestra un plan y espera tu permiso. Reutiliza lo que ya tengas. Para apps de Android agregá «con soporte para Android» al mensaje; las licencias de Google las aceptás vos.

Después podés pedirle, en la carpeta de tu app: «agregá una pantalla de clientes» o «no me funciona el hot reload». La [skill de NUI](skills/nui/SKILL.md) le enseña a programar con las APIs de este repositorio.

## Instalación manual

Necesitás Git, el compilador de tu sistema y Rust 1.90 o posterior ([rustup.rs](https://rustup.rs)).

```bash
git clone https://github.com/Jose-Guglielmi/nui_rust.git
cd nui_rust
cargo install --path tools/uidectl --bin nui --locked
cd ..
nui new mi-app
cd mi-app
cargo run
```

| Sistema | Antes de empezar | Estado |
|---|---|---|
| macOS, Apple Silicon | `xcode-select --install` | Probado |
| macOS, Intel | `xcode-select --install` | Sin probar en un equipo real |
| Windows | Visual Studio Build Tools, con C++ | Sin probar en un equipo real |
| Linux | Compilador, fontconfig, Vulkan y X11 o Wayland ([paquetes](INSTALL.md#si-lo-hacés-a-mano)) | Sin probar en un equipo real |
| Android | JDK 17, SDK 35, NDK 27.2 | Probado en emulador, desde macOS |

[Guía de instalación](INSTALL.md) · [Plataformas](skills/nui/references/platforms.md) · [Guía de desarrollo](docs/guia-apps/README.md) · [Ejemplos](skills/nui/examples) · [Comandos de nui](tools/uidectl/README.md) · [Android](ANDROID.md)

## Primer ejemplo

Los ejemplos del repositorio se abren sin instalar `nui`. Desde la carpeta `nui_rust`, en una terminal con acceso a una sesión gráfica:

```bash
cargo run --locked -p ui --example app_basica
```

Se abre una ventana con una tarjeta, un texto y un botón. Al pulsar **Cambiar**, el mensaje enlazado se actualiza. Podés seguir el recorrido desde el botón hasta la señal en [app_basica.rs](ui/examples/app_basica.rs).

| Para explorar | Comando desde la raíz |
|---|---|
| Campos de texto, área multilínea y scroll | `cargo run --locked -p ui --example estado_editores` |
| Navegación, imágenes y almacenamiento | `cargo run --locked -p ui --example navegacion_persistencia` |
| Interruptores y deslizadores | `cargo run --locked -p ui --example controles` |
| Pantalla de ajustes completa | `cargo run --locked -p demo18` |

## Crear una app

Con `nui` [instalado](#instalación-manual), en la carpeta donde guardás tus proyectos:

```bash
nui new mi-app
cd mi-app
nui dev
```

Se abre una ventana con un contador. Editá `src/ui.rs`, guardá y el cambio aparece sin cerrar la app ni perder el valor del contador. La primera vez tarda más porque compila las dependencias. `nui new` no descarga ni instala nada.

| Para | Comando |
|---|---|
| Trabajar con recarga en esta computadora | `nui dev` |
| Trabajar con recarga en Android | `nui dev android` |
| Abrir la app sin recarga | `nui run` |
| Generar un APK o una app de macOS | `nui build apk` · `nui build mac` |
| Recuperar espacio en disco | `nui clean --dry-run` y después `nui clean` |
| Revisar qué falta instalar | `nui doctor` |

`nui help` muestra todos los comandos y `nui help dev` explica uno. La [referencia de nui](tools/uidectl/README.md) cubre las opciones avanzadas, cómo usar el motor desde otra carpeta y cómo compartir un proyecto. Si actualizás el motor, volvé a instalar la CLI desde ese mismo checkout.

| Archivo generado | Responsabilidad |
|---|---|
| `src/ui.rs` | Define la interfaz compartida y la función `demo_config()`. |
| `src/main.rs` | Abre la ventana de escritorio. |
| `src/lib.rs` | Exporta el punto de entrada para Android. |
| `android/` | Contiene el proyecto Gradle, el manifiesto y los recursos de la app. |
| `Cargo.toml` | Declara el binario, la biblioteca y las dependencias locales. |

### Una pantalla reactiva

La app generada usa la misma forma que este ejemplo mínimo. Podés probarlo reemplazando el contenido de **`src/ui.rs`**.

```rust
use engine::state::Signal;
use std::rc::Rc;

struct Modelo {
    mensaje: Signal<String>,
}

impl Modelo {
    fn saludar(&self) {
        self.mensaje.set("¡Hola desde NUI!".to_owned());
    }
}

pub fn demo_config() -> engine::EngineConfig {
    let modelo = Rc::new(Modelo {
        mensaje: Signal::new("Tocá el botón".to_owned()),
    });

    ui::app::config(
        ui::app::App::new("Mi primera app")
            .background("#10141E")
            .root(move |ui| {
                let _ = ui::view!(ui => Column {
                    key: "principal",
                    padding: 24,
                    gap: 12,
                    Text {
                        key: "mensaje",
                        text: bind(modelo.mensaje),
                        color: "#F5F7FA"
                    }
                    Button {
                        key: "saludar",
                        text: "Saludar",
                        on_click: action(modelo.saludar)
                    }
                });
            }),
    )
}
```

Al montar la pantalla, `Column` organiza los controles. `bind` mantiene el texto conectado a la señal. `action` llama a un método del modelo cuando se pulsa el botón. La señal notifica el cambio y la vista actualiza el control ya montado.

Las claves permiten identificar controles entre reconstrucciones. En una lista de pedidos, la clave de cada fila sale del pedido, nunca de su posición. Si la fila muestra datos que cambian, incluí esos datos en la clave ([listas](skills/nui/references/state.md#listas)). Un índice cambia al insertar un elemento al principio y puede asociar el borrador a otra fila. Para componentes repetidos montados a mano, consultá [identidad de instancias](ui/README.md#identidad-de-instancias).

## Hot reload

Desde el directorio de la app:

```bash
nui dev
# O bien, con un emulador Android iniciado
nui dev android
```

Probá cambiar `gap: 12` por `gap: 24` en el ejemplo y guardá el archivo. La consola indica si pudo actualizar la vista o si necesita recompilar.

| Cambio | Resultado esperado |
|---|---|
| Texto literal, espaciado o color en una vista compatible | Se actualiza la interfaz en el proceso actual. |
| Reordenar controles identificados | Se conserva el estado de los controles compatibles. |
| Enlazar otro modelo o cambiar el tipo de editor | Pueden cambiar el texto y el estado local según la identidad y el enlace. |
| Cambiar lógica Rust, agregar acciones nuevas o modificar ciertas estructuras de control | La CLI recompila y reinicia la aplicación. |
| Guardar código inválido | La consola informa el error y permite corregirlo. |

Una recarga en caliente puede mantener cursor, selección, foco, teclado y scroll porque el proceso sigue vivo. Una recompilación reconstruye el proceso y solo recupera el estado que el mecanismo de desarrollo pudo guardar. Los mecanismos de desarrollo y de restauración de Android tienen ciclos de vida distintos.

La CLI vigila el proyecto de la app. Para incluir dependencias locales durante el desarrollo del motor, consultá `--watch-deps` en la [referencia de nui](tools/uidectl/README.md).

## Estado, navegación y tareas

| Necesidad | Herramienta | Ejemplo |
|---|---|---|
| Un valor observable | `Signal<T>` | Búsqueda escrita por el usuario. |
| Un dato calculado | `Computed` | Total de las líneas de un pedido. |
| Agrupar cambios de negocio | `Store` | Agregar un producto y recalcular cantidades. |
| Cargar datos en segundo plano | `Resource` | Consultar el inventario y representar carga, resultado o error. |
| Organizar pantallas | `Navigator` | Abrir un pedido y volver a la lista con BACK. |
| Liberar recursos de una página | `Scope` | Asociar suscripciones y tareas con su ciclo de vida. |

### Ejemplo de flujo con una API

1. La vista inicia una carga con `Resource::load_cancellable_in` y comprueba el resultado de admisión. Ejecutá la llamada HTTP fuera del hilo de interfaz.
2. La pantalla representa el estado del recurso y permite seguir navegando. Configurá plazos tanto en la tarea como en el cliente HTTP.
3. Si falla la carga, consultá `Resource::failure()`. Un plazo vencido puede dejar la operación subyacente ocupando un trabajador hasta que retorne.
4. Para acciones como crear un pedido, evitá envíos simultáneos y usá una clave de idempotencia en el servidor. Que la interfaz agote su espera no permite saber si el servidor procesó el pedido.
5. Al cambiar de cuenta, usá `Navigator::switch_session` para coordinar la limpieza y el ingreso. Cerrá la sesión de tareas anterior, limpiá el estado privado y actualizá el dueño de la restauración. Preferí recursos independientes por cuenta si quedan escritores antiguos.

Consultá los contratos y ejemplos en [Resource](engine/src/state/resource.rs), [Navigator](ui/src/nav.rs) y la [guía de aplicaciones](docs/guia-apps/README.md).

### Qué estado conservar

| Estado | Mecanismo |
|---|---|
| Texto y selección mientras editás la vista | Identidad de controles y hot reload. |
| Pila de páginas, pestaña, borrador o desplazamiento tras una recreación | Registro de restauración de la interfaz. |
| Pedidos confirmados y datos que deben sobrevivir a un arranque nuevo | Almacenamiento persistente de la app o servidor. |
| Credenciales y tokens | Almacenamiento seguro elegido por la aplicación. Excluilos de las capturas de UI. |

La restauración es opcional y experimental. Configurá `RestorationRegistry` con el identificador de la app, su versión y el dueño de los datos. Conectalo con `.restoration(...)` y registrá los valores propios con `restore::value`. Las rutas parametrizadas requieren una política explícita mediante `restore_with`. Usá `no_restore` para pantallas privadas.

Marcá los campos privados con `sensitive: true` o `secure: true` y las señales independientes con `mark_sensitive()`. La exclusión del guardado no cifra los datos, no protege copias independientes y no implica que el texto quede enmascarado en pantalla. No incluyas secretos en las claves de identidad ni en los parámetros de navegación.

## Android

La plantilla genera una biblioteca Rust y un proyecto Gradle. Android carga el código nativo y las clases del motor conectan el editor con el teclado del sistema. La configuración actual de la plantilla usa `minSdk 26`, `compileSdk 35` y `targetSdk 35`. El mínimo declarado no garantiza cobertura de pruebas en todas esas versiones.

Prepará el entorno con Android SDK, NDK, JDK, ADB y `cargo-ndk`. Desde la app generada, verificá el proyecto y elegí un dispositivo.

```bash
rustup target add aarch64-linux-android x86_64-linux-android
nui doctor
nui build apk
```

`nui setup` instala lo que falte y pregunta antes de cada paso. `nui emu` arranca un emulador. Con un solo emulador abierto, `nui dev android` lo usa directamente. Con varios dispositivos muestra la lista, y nunca instala en un teléfono sin que lo elijas:

```bash
nui devices
nui dev android --device emulator-5554
```

`nui build apk` genera el APK sin instalarlo. `nui run android` compila, instala y abre la app. Para revisar un proyecto generado con una versión anterior, ejecutá `nui sync android --check` antes de aplicar cambios. Mantené el código Java y el motor Rust en versiones compatibles.

Guías de referencia · [Android](ANDROID.md) · [Puente de entrada de texto](engine/android/README.md) · [Fork de winit](vendor/README.md).

## Arquitectura

NUI conserva un árbol de controles entre cuadros. La aplicación monta una vista, el motor calcula su distribución y el renderizador dibuja el resultado. Los cambios de estado y los eventos de entrada marcan las partes que requieren actualización. Una animación activa o el cursor de un editor pueden solicitar cuadros adicionales.

| Directorio | Función |
|---|---|
| [ui](ui/README.md) | Controles, composición, navegación, accesibilidad y restauración. Es el punto de entrada recomendado para apps. |
| [ui-macros](ui-macros/README.md) | Macros de componentes y vistas que generan código Rust. |
| [ui-view](ui-view/) | Representación y análisis de las vistas compartidos con las herramientas de desarrollo. |
| [engine](engine/README.md) | Árbol de widgets, eventos, foco, layout, texto, renderizado y estado reactivo. |
| [tools/uidectl](tools/uidectl/README.md) | CLI para crear, comprobar, compilar y ejecutar proyectos. |
| [tools/nui-app-icons](tools/nui-app-icons/) | Preparación de iconos de aplicación. |
| [ui-mcp](ui-mcp/) | Servidor MCP y herramientas de inspección de interfaces. |
| [demo18](demo18/) | Aplicación de referencia incluida en el workspace. |
| [vendor](vendor/README.md) | Variante de winit para Android, procedencia, licencia y parche reproducible. |

El renderizador usa **wgpu**, la ventana y los eventos se integran con **winit**, la distribución se calcula con **Taffy** y el texto usa **Parley**, **Fontique** y **Swash**. Las aplicaciones pueden combinar vistas declarativas y constructores imperativos sobre el mismo árbol.

## Pruebas

Ejecutá estos comandos desde la raíz del motor.

```bash
cargo check --locked --workspace --all-targets
cargo test --locked -p engine -p ui --lib
cargo test --locked -p ui --test hot_partial_restore
cargo test --locked -p uidectl --bin nui
cargo test --locked -p engine -p ui --doc
cargo check --locked --workspace --release
```

Las pruebas de ventana, notificaciones de archivos y dispositivos dependen de los servicios del sistema. Para comprobar una app Android, probá también el regreso desde Recientes, la recreación de pantalla, el teclado y el cambio de cuenta con solicitudes pendientes.

### Problemas frecuentes

| Problema | Solución |
|---|---|
| La terminal no encuentra `nui` o `cargo` | Abrí una terminal nueva. Si sigue, revisá que `~/.cargo/bin` esté en el `PATH`. |
| No sé qué falta instalar | `python3 skills/nui/scripts/doctor.py`, desde la carpeta del motor. |
| La app no encuentra el motor después de mover una carpeta | Corregí las rutas de `engine` y `ui` en `Cargo.toml` y la de `java.srcDir` en `android/app/build.gradle.kts`. |
| Falta el proyecto Android | Ejecutá la CLI en la carpeta que contiene `Cargo.toml` y `android/`. |
| Hay varios dispositivos conectados | Elegí uno con `--serial`. |
| La aplicación recompila en cada edición | Es normal fuera de `view!`. La consola muestra el motivo. |
| Un ejemplo antiguo ya no compila | La CLI, las dependencias y el código Java tienen que ser de la misma revisión. |

Más casos en [Problemas frecuentes de la skill](skills/nui/references/troubleshooting.md).

## Licencias

Este repositorio todavía no declara una licencia general para el código propio de NUI. La herramienta [nui-app-icons](tools/nui-app-icons/Cargo.toml) declara `MIT OR Apache-2.0` para ese paquete. Los componentes de terceros conservan sus licencias y atribuciones. La copia de winit para Android incluye su [licencia Apache 2.0](vendor/winit-android/LICENSE).
