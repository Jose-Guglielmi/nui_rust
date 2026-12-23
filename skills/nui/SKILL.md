---
name: nui
description: Instala y usa NUI, el motor de interfaces en Rust (crates engine y ui, comando nui). Usala para configurar una computadora con NUI, crear apps de escritorio o Android, agregar pantallas, formularios, listas, navegación, llamadas a una API o guardado de datos en una app de NUI, y para resolver fallos de nui dev, hot reload, compilación o Android. También cuando un proyecto tenga engine y ui como dependencias por ruta, ui::view! o ui::app.
compatibility: Requiere Python 3.9 o posterior para los scripts. Probada en macOS con Apple Silicon.
metadata:
  version: "1.0.0"
---

# NUI

Motor de interfaces en Rust. La vista se declara con `ui::view!`, el estado vive
en `Signal` y `nui dev` aplica los cambios al guardar, sin perder el estado.

Dos carpetas que se nombran en estos documentos:

- **SKILL**: la carpeta de este archivo.
- **MOTOR**: el código de NUI. `python3 SKILL/scripts/doctor.py` muestra cuál es.
  Ahí está la fuente de verdad: ante una duda, leé el código antes de suponer.

## Elegí el modo

### Instalar NUI

- **Leé** [installation.md](references/installation.md).
- **Comprobá** con `doctor.py`; con `--android` si van a usar Android.
- **Hacé** `bootstrap.py --desktop --dry-run`, mostrá el plan y ejecutalo con `--yes`.
- **Pedí permiso** una vez, con el plan completo. Aparte: reemplazar un `nui`
  existente. Las licencias de Android las acepta la persona.
- **Termina** cuando `verify.py` dice «Todo funciona».

### Crear una aplicación

- **Leé** [project-structure.md](references/project-structure.md) y el ejemplo más
  parecido de `SKILL/examples/`.
- **Comprobá** que `doctor.py` esté bien y que la carpeta no exista.
- **Hacé** `nui new <nombre>` donde la persona guarda sus proyectos, nunca dentro de
  MOTOR. Después, la vista en `src/ui.rs`.
- **Pedí permiso** para el identificador de Android si se va a publicar: no se puede
  cambiar después.
- **Termina** cuando `cargo test` pasa y la app abre con `nui dev`.

### Modificar una aplicación

- **Leé** `src/ui.rs` de la app y solo la referencia del tema.
- **Comprobá** que compile antes de tocarla.
- **Hacé** el cambio más chico que lo resuelve y su prueba.
- **Pedí permiso** para dependencias nuevas o para cambiar datos ya guardados.
- **Termina** cuando pasan las pruebas en debug **y** con `--release`: hay
  diferencias reales entre los dos ([listas](references/state.md#listas)).

### Diagnosticar

- **Leé** [troubleshooting.md](references/troubleshooting.md).
- **Comprobá** con `doctor.py --app RUTA` y reproducí el fallo.
- **Hacé** el arreglo de la causa, no del síntoma.
- **Pedí permiso** antes de borrar, reinstalar o cambiar variables de entorno.
- **Termina** cuando el mismo comando que fallaba funciona. Si era un error de la app,
  dejá una prueba que falle sin el arreglo.

### Actualizar

- **Leé** «Actualizar» en [installation.md](references/installation.md#actualizar).
- **Comprobá** cambios locales en MOTOR y la revisión actual.
- **Hacé** la actualización del motor, la CLI y la skill, en ese orden.
- **Pedí permiso** siempre: afecta a todas las apps que usan ese motor.
- **Termina** cuando `verify.py` y las pruebas de cada app pasan.

## Una app completa

```rust
use engine::EngineConfig;
use engine::state::Signal;
use ui::UiContext;
use ui::app::App;

#[derive(Clone)]
struct Modelo {
    cuenta: Signal<i32>,
    texto: Signal<String>,
}

impl Modelo {
    fn sumar(&self) {
        self.cuenta.set(self.cuenta.get() + 1);
        self.texto.set(format!("Contador: {}", self.cuenta.get()));
    }
}

pub fn demo_config() -> EngineConfig {
    ui::app::config(App::new("Mi app").root(pantalla))
}

fn pantalla(ui: &mut UiContext<'_>) {
    let modelo = Modelo {
        cuenta: Signal::new(0),
        texto: Signal::new("Contador: 0".to_owned()),
    };
    let _ = ui::view!(ui => Column {
        key: "pantalla",
        padding: 24,
        gap: 16,
        Text { key: "cuenta", text: bind(modelo.texto), font_size: 28, color: "#F5F7FA" }
        Button { key: "sumar", text: "Sumar", on_click: action(modelo.sumar) }
    });
}
```

`demo_config` es el nombre que esperan `main.rs` y `lib.rs` generados por `nui new`.

## Reglas

1. Usá `ui::app` y `ui::view!`. Bajá a `engine` solo si no alcanza.
2. No inventes: si una prop, un método o un evento no está en estas referencias,
   buscalo en MOTOR. Lo que falta está en [limitations.md](references/limitations.md).
3. Cambiá el estado, no la interfaz. No reconstruyas la vista por cada cambio.
4. Red, disco y cálculo largo van en un [`Resource`](references/async.md), nunca en
   el hilo de la interfaz. Tampoco `sleep` ni hilos propios sin límite.
5. Revisá siempre `Admission`: una carga puede ser rechazada.
6. No reintentes pagos ni pedidos sin una clave de idempotencia del servidor.
7. En listas, la clave es el dato, nunca la posición.
8. `secure: true` no oculta los caracteres en pantalla. Avisalo.
9. Contraseñas y tokens: ni en registros, ni en archivos sin cifrar, ni en parámetros
   de ruta ([security.md](references/security.md)).
10. No modifiques MOTOR para arreglar una app. Si parece un defecto del motor,
    reproducilo en una app mínima y avisá.
11. No agregues dependencias si la biblioteca estándar alcanza.

## Referencias

Leé solo la que necesites.

| Para | Archivo |
|---|---|
| Instalar, actualizar, quitar | [installation.md](references/installation.md) |
| Qué sistemas están probados | [platforms.md](references/platforms.md) |
| Comandos de `nui` | [cli.md](references/cli.md) |
| Organizar una app chica, mediana o comercial | [project-structure.md](references/project-structure.md) |
| Controles, tamaños, colores, imágenes, componentes | [interface.md](references/interface.md) |
| `Signal`, `Computed`, `Store`, listas | [state.md](references/state.md) |
| Pantallas, volver, parámetros, cambio de cuenta | [navigation.md](references/navigation.md) |
| Validación, foco, teclado, envío | [forms.md](references/forms.md) |
| API, carga, cancelación, plazos | [async.md](references/async.md) |
| Guardar datos y recuperar la pantalla | [persistence.md](references/persistence.md) |
| Qué se aplica al guardar y qué recompila | [hot-reload.md](references/hot-reload.md) |
| Emulador, APK, firma, permisos | [android.md](references/android.md) |
| Probar sin abrir la ventana | [testing.md](references/testing.md) |
| Errores frecuentes | [troubleshooting.md](references/troubleshooting.md) |
| Revisar la seguridad de una app | [security.md](references/security.md) |
| Lo que NUI todavía no hace | [limitations.md](references/limitations.md) |

Ejemplos completos y probados, para copiar sobre una app de `nui new`:
`examples/contador`, `examples/login`, `examples/inventario`, `examples/navegacion`.
