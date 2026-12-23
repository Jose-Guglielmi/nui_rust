# Guardar datos y recuperar la pantalla

Son dos cosas distintas:

| | Datos | Pantalla |
|---|---|---|
| Qué | Pedidos, productos, preferencias | Página abierta, borrador, desplazamiento |
| Con qué | `persist_fallible` | `App::restoration` |
| Dura | Hasta que la app lo borre | Hasta que el sistema cierra la app |
| Si se pierde | Grave | Molesto |

## Datos en un archivo

`examples/inventario` lo hace completo, con sus pruebas.

```rust
use engine::error::PersistError;
use engine::state::PersistHandle;
use engine::state::persistence::{ErrorHook, file_codec, persist_fallible};

fn conectar(
    notas: &Store<Vec<String>>,
    aviso: Signal<String>,
) -> std::io::Result<PersistHandle> {
    let archivo = engine::storage_dir("notas")?.join("notas.txt");
    let codec = file_codec(
        archivo,
        |notas: &Vec<String>| Ok(notas.join("\n").into_bytes()),
        |bytes: &[u8]| {
            let texto = std::str::from_utf8(bytes)
                .map_err(|error| PersistError::corrupt(error.to_string()))?;
            Ok(texto.lines().map(str::to_owned).collect())
        },
    );
    let al_fallar: ErrorHook = Arc::new(move |_error| {
        aviso.set("No se pudo guardar.".to_owned());
    });
    Ok(persist_fallible(notas, codec, Some(al_fallar)))
}
```

- Al conectar carga lo guardado en el `Store`, en el acto. Después guarda cada cambio, en
  otro hilo, y de nuevo al salir o pasar a segundo plano.
- Conectá dentro de `App::lazy`: en Android la carpeta no existe antes.
- `storage_dir("notas")` es una carpeta de la persona: en macOS,
  `~/Library/Application Support/notas`. Dos apps con el mismo nombre la comparten: usá el
  identificador de la app. **En Windows da error**: `storage_dir` no está hecho, y la app
  tiene que elegir la carpeta.
- El formato lo elige la app. Con varios campos o textos libres, `serde_json` evita
  errores de separadores: es una dependencia, pedí permiso.
- `PersistError::corrupt` aparta el archivo como `.corrupt-<fecha>` y sigue con el estado
  inicial. Ante otros errores no pisa el original.
- Guardá un número de versión en el archivo desde el primer día y leé también las
  versiones anteriores.
- Mostrá los fallos: sin el aviso, la persona cree que guardó. No hay un aviso de
  guardado correcto: borralo en la próxima acción.
- Soltar el `PersistHandle` no desconecta. Para eso, `detach_and_save()`, o
  `ui.scope().own_persist(handle)` en una página.
- El archivo **no va cifrado**: sin contraseñas ni tokens.

### Cuándo pasar a una base de datos

Un archivo se escribe entero en cada cambio. Con miles de registros, búsquedas o varias
tablas, usá SQLite (`rusqlite`, con pedido de permiso) y accedé siempre desde un
[`Resource`](async.md). NUI no trae ninguna.

## Recuperar la pantalla

Es optativo y experimental. En Android, el sistema puede cerrar una app en segundo plano:
con esto vuelve donde estaba.

```rust
use ui::restore::{self, Config};

pub fn demo_config() -> EngineConfig {
    let nav = Navigator::new();
    nav.route("inicio", |ui, _| borrador(ui));
    nav.start("inicio");
    let restauracion = Config::new("ejemplo.notas").version(env!("CARGO_PKG_VERSION"));
    ui::app::config(App::new("Notas").restoration(restauracion).navigator(nav))
}

fn borrador(ui: &mut UiContext<'_>) {
    let filtro = Signal::new(String::new());
    let _ = restore::value(ui, "filtro", &filtro);
    let _ = ui::view!(ui => Column {
        key: "inicio",
        TextField { key: "filtro", text: bind(filtro), placeholder: "Filtrar" }
    });
}
```

- Vuelven solos la pila de páginas, los textos de los editores y el desplazamiento de
  cada `Scroll`. `restore: false` excluye un control. El resto se declara con
  `restore::value`.
- Los parámetros de ruta vuelven solo si la ruta los acepta:
  `nav.restore_with("producto", |id| id.parse::<u32>().ok().map(|id| id.to_string()))`.
  Excluí páginas de pago o confirmación con `nav.no_restore("pago")`.
- Una página recuperada se monta de nuevo: montar no puede repetir un envío.
- Las filas de una lista se reconocen por una clave entera o
  `ui::restore::StableKey::new(id)`.
- Con cuentas, `Config::owner(id)` con un identificador opaco, nunca un correo. Así una
  cuenta no recibe la pantalla de otra.
- No va cifrado y no reemplaza a guardar los datos.

Contrato completo: `MOTOR/ui/README.md`.

## Al cerrar sesión

`limpiar`, en [`switch_session`](navigation.md#cambio-de-cuenta), vacía cada señal,
`Store` y `Resource` de la cuenta. Vaciar un `Store` conectado también vacía su archivo.
Si los datos son por cuenta, usá un archivo por cuenta y `detach_and_save()` antes.
