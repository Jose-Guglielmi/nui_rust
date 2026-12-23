# `ui`

`ui` brinda composición retained sobre `engine`. La app monta cada vista una
sola vez; las señales actualizan controles ya existentes.

## Arranque

```rust,no_run
ui::app::run(
    ui::app::App::new("Mi app")
        .background("#10141E")
        .root(|ui: &mut ui::UiContext<'_>| {
            let _ = ui::view!(ui => Text { key: "saludo", text: "Hola" });
        }),
)?;
# Ok::<(), engine::EngineError>(())
```

Para Android, `ui::app::config(app)` devuelve `EngineConfig` compatible con
`engine::run_android(android_app, config)`. Si el modelo se construye al crear
la app y conecta persistencia, Android todavía no fijó `storage_dir`; usá
`App::lazy` para construirlo dentro de `build_ui`, después de preparar el
almacenamiento. El título se declara en `App::new` antes de abrir la ventana:

```rust,no_run
let config = ui::app::config(ui::app::App::new("Mi app").lazy(|app| {
    let modelo = Modelo::cargar_y_conectar_persistencia();
    app.root(move |ui| {
        let _ = ui::view!(ui => Text { key: "estado", text: bind(modelo.resumen) });
    })
}));
// Si la función que crea `config` puede fallar, pasarla sin llamar a
// `engine::run_android_with`: el motor contiene también sus panics.
engine::run_android(android_app, config)?;
# Ok::<(), engine::EngineError>(())
```

`ui::app::run(ui::app::App::new("Mi app").lazy(|app| ...))` ofrece el mismo
orden en desktop. La fábrica corre una vez al construir la UI, no al crear
`EngineConfig`. La configuración de ventana (`title`, `safe_area`) se fija en
el `App::new(...)` exterior antes de `.lazy(...)`. `config_lazy` y `run_lazy`
se conservan por compatibilidad y usan el título predeterminado `"UI Engine"`.
`.background(...)` pinta la raíz.
`nui new` genera `App::new(...).background(...).root(...)` con `ui::app::config`;
para usar la fábrica diferida reemplazá `.root(...)` por `.lazy(...)`.
La safe area del engine está habilitada por defecto; `config(app)` traduce
`.safe_area(false)` a `EdgeToEdge`.

`.on_android_intent(|tree, event| ...)` recibe en Android el intent de
arranque y los posteriores (deep links, extras). Se registra al terminar de
montar la raíz o el navegador, también con `.lazy(...)`, y corre en el hilo de
UI. Validar esquema, host y parámetros antes de navegar: ver `ANDROID.md`,
sección 9. En desktop nunca se invoca.

## Navegación Back y safe area de diálogos

Un handler imperativo queda ligado a su `Scope`:

```rust,ignore
ui::back::on_back(&scope, ui.tree_mut(), move |_tree| {
    if modelo.cerrar_capa_actual() {
        true // consumir Back
    } else {
        false // dejar que lo atienda el handler anterior
    }
})?;
```

También se puede declarar en la raíz de `view!`:

```rust,ignore
ui::view!(ui => Column {
    key: "root",
    on_back: action(modelo.handle_back),
    // ...
});
```

`handle_back` no recibe argumentos y devuelve `bool`. Los handlers se consultan
en orden LIFO: primero el overlay más reciente; `false` propaga la consulta.
En Android el motor atiende antes IME/editor y el menú nativo de selección, y
solo finaliza la Activity (no el proceso) si ningún handler consume Back. El botón llega por
`KEYCODE_BACK`; para gesto/back del sistema en Android 13+, la app debe usar la
Activity Java del motor (`ImeNativeActivity` o `ActionModeNativeActivity`),
que reenvía `OnBackInvokedCallback` a esa misma pila. En desktop Escape
alcanza la misma pila después del ruteo de teclado normal. `on_back` solo se
admite en el contenedor raíz (`Column`, `Row` o `Scroll`). La expansión
compilada/release y hot/IR de debug conservan el mismo contrato; el hot reload
puede cambiarla por una acción ya compilada y registrada con retorno `bool`.

`Dialog` registra su propio handler mientras está abierto y se retira al
cerrarse; `dismiss_on_escape` controla también si consume Back de plataforma.
En apps edge-to-edge, el engine actualiza `WidgetTree::root_system_insets()`
antes de los callbacks de frame. `Dialog` mantiene el scrim de pantalla
completa y confina el panel al rect seguro, incluidos los insets inferior y
superior. Si una app dibuja overlays fullscreen propios, debe conservar los
insets de `FrameInfo` para los controles, aunque el fondo llegue detrás de las
barras.

La semántica de accesibilidad se crea y publica automáticamente en el runner
para las vistas `ui`; no hace falta instalar un `SemanticsHandle` manualmente.
Para incluir el adaptador TalkBack en una app Android, habilitá la feature
reexportada por `ui`:

```toml
ui = { path = "../ui", features = ["a11y-android"] }
```

`nui new` puede agregar esta feature después de generar el proyecto.

## Verificación de features de consumidores

El runtime de hot reload de `ui` en debug no debe requerir la feature `parse`
ni depender de las dev-dependencies que la habilitan para los tests. Para
verificar la configuración sin features de test y una app consumidora
independiente (en debug y release), ejecutá desde la raíz con Python 3 y
las dependencias de Cargo descargadas. El script copia `app_basica.rs` y el
lockfile a un directorio temporal, compila la app sin features opcionales y
repite release con `ui/a11y-android`. Esa compilación usa el host. Para probar
Android necesitás además el target de Rust y el SDK correspondiente.

```sh
bash ui/scripts/check-consumer-features.sh
```

En builds debug de `nui dev`, el auto-keep de `view!` persiste binds de entrada
de `TextField`/`TextArea.text`, `Checkbox.checked`, `Switch.checked`,
`Slider.value` y condiciones `if` (`Signal<bool>`). Se limita a señales
serializables admitidas por los controles (`String`, `bool` y números), con
rutas estables fuera de elementos locales de `for`; no captura valores
arbitrarios ni estado derivado. Un `Text.text` ligado con `bind(...)` es de
solo lectura y no se restaura como estado independiente: debe recalcularse
desde el modelo. Los campos de texto enlazados restauran el valor de la señal,
por lo que también reaparece el texto que el usuario estaba editando.

Para otros estados serializables usá `ui::hot::keep`; para tipos propios,
`ui::hot::keep_with` con codecs explícitos. El formato de snapshot está
versionado e incluye el tipo de cada señal: si cambió el tipo, desapareció la
clave o el codec ya no acepta el valor, se descarta con un aviso. Solo se
restaura dentro de la misma sesión activa de `nui dev`; no es persistencia de
dominio y en release es no-op. `HotCodec` trae implementaciones para
`String`, `bool`, los tipos numéricos, `Vec<T>` y `Option<T>` cuando `T`
también tiene codec.

### Identidad de instancias

En debug, cada instancia tiene una identidad formada por su recorrido: la
página del `Navigator` que la contiene, los componentes que la rodean (por su
`key` en `view!`), la lista y la clave de su fila en `for`, y las claves puestas
con `UiContext::with_key`. El hot reload devuelve cada texto, cursor, selección,
foco y señal local a la misma identidad, y a ninguna otra.

| Situación | Qué hacer |
|---|---|
| El mismo componente varias veces en `view!` | nada: alcanza con su `key` |
| Componentes en un `for` | una clave propia del elemento, nunca el índice |
| Varias listas `for` en la misma pantalla, aunque compartan claves | nada: cada `for` es su propia lista |
| Dos `for` iguales en todo (colección, clave, contenedor y cuerpo) | otra `key` en el cuerpo de uno |
| Una función sin `#[component]` que monta la misma lista varias veces | `ui.with_key("reservados", \|ui\| tabla(ui, …))` en cada llamada |
| Una `KeyedList` o `VirtualList` construida a mano | `ui.with_key("reservados", \|ui\| …)` alrededor de cada una |
| El mismo componente montado a mano varias veces | `ui.with_key("entrega", \|ui\| …)` |
| Fila con clave de texto cuyo estado debe sobrevivir a una recompilación | `key = StableKey::new(id)` con un identificador no privado |
| La misma ruta abierta varias veces | nada: cada apertura es otra instancia |
| Estado que no pertenece a una página | `ui::hot::keep("carrito.nota", &signal)` |

Si dos instancias son indistinguibles, no se adivina: se descarta solo lo que
habría que restaurar, se avisa con `[nui-hot]` y el contenido que ya está en
pantalla no se toca. Cerrar una página descarta su estado de desarrollo: volver
a abrir la ruta empieza de cero. Las claves de `with_key` se escriben en el
snapshot; no pongas en ellas datos del usuario. Cada clave de `keep` debe
corresponder a una sola señal de la aplicación.

### Restauración de estado temporal (experimental)

`ui::restore` captura y restaura en memoria el estado de interfaz que la app
declara. Funciona igual en debug y en release, y sin activarlo nada cambia.

```rust
use ui::restore::{self, Config, RestorationRegistry, StableKey};

let registry = RestorationRegistry::new(Config::new("pedidos").owner(id_de_cuenta));
App::new("Pedidos").restoration(registry.clone()).navigator(nav);

// En cualquier vista o componente, al crear la señal:
restore::value(ui, "pestaña", &pestaña);

// Filas cuya clave es un texto estable y no privado:
for pedido in pedidos, key = StableKey::new(pedido.id.as_str()) { … }

let snapshot = registry.capture();   // antes de destruir la app
siguiente.load(snapshot)?;           // en el registro de la nueva generación
```

- Admite `bool`, enteros de hasta 64 bits, `f32`, `f64`, `String` y `Option`.
- No participan las señales sensibles, las identidades repetidas ni las filas
  con claves que no son enteros ni `StableKey`.
- Una señal modificada después de registrarla conserva su valor.
- Al cerrar sesión, `registry.change_owner(…)` y reconstruir la interfaz.
- Dos `for` de `view!` no se mezclan aunque usen las mismas claves. Una lista
  construida a mano no participa sin un `with_key` propio alrededor.
- Cambiar la colección, la expresión de la clave, la `key` del contenedor o la
  del cuerpo de un `for` crea otra lista: lo guardado con la anterior se descarta.

Con un `Navigator`, la pila de páginas vuelve sola: rutas, orden, la identidad
de cada página y sus valores. La app no la reconstruye.

```rust
nav.route("inicio", inicio)
    .route("pedido", pedido)
    .route("login", login)
    // Los parámetros no se guardan sin autorizarlos. `allow` valida y decide
    // qué se guarda; devuelve `None` para no restaurar esa página.
    .restore_with("pedido", |id| id.parse::<u64>().ok().map(|id| id.to_string()))
    .no_restore("login")
    .start("inicio");
```

- Solo se monta la página visible. Las de debajo esperan sin ejecutarse y se
  montan, con sus valores, al volver a ellas.
- Una ruta abierta sin parámetros participa sola; una con parámetros, solo con
  `restore_with`. `no_restore` excluye la ruta y lo que se abra encima.
- Una página que no puede volver (ruta eliminada, sin autorizar, rechazada)
  corta la pila: vuelven las de debajo. Si no queda ninguna, la app empieza en
  su ruta inicial.
- La primera pantalla pintada ya es la restaurada. Una navegación pedida después
  de montar, como la de un intent, va encima.
- `registry.is_restoring()` sigue en `true` hasta que esa pantalla se pintó con
  sus valores: sirve para detectar un arranque que falla siempre.

Entre procesos, el mismo estado viaja como bytes (formato `NRS1`, o `NRS2` con
pila):

```rust
let config = Config::new("pedidos").version(env!("CARGO_PKG_VERSION")).owner(id_de_cuenta);
let registry = RestorationRegistry::new(config);

let bytes = registry.save_bytes()?;             // proceso que termina
if let Err(error) = registry.load_bytes(&bytes) // proceso que empieza
{
    eprintln!("sin estado anterior: {error}");  // la app arranca igual
}
```

- `version` descarta lo guardado al actualizar la app. Sin ella, aumentar
  `schema` cuando un nombre cambie de significado o un campo pase a ser sensible.
- Por omisión caben 64 KiB, 8 KiB por texto y 4096 valores (`Config::limits`). Lo
  que no cabe se omite entero y se cuenta en `registry.stats()`. La pila tiene
  prioridad: hasta 100 páginas, 1 KiB de parámetros cada una y 16 KiB en total;
  de una más grande se guarda el principio, sin los valores del resto.
- Los bytes no van cifrados ni firmados: no son un sitio para credenciales.

En Android no hace falta nada de eso: con `.restoration(...)` el motor guarda la
captura en el SavedState de la Activity (`onSaveInstanceState`) y la carga antes
del primer montaje cuando Android recrea la Activity, también tras matar el
proceso en segundo plano. Sin Java, sin JNI y sin llamar a `save_bytes` ni
`load_bytes`. Un cierre deliberado (Back en la raíz, quitar la tarea, forzar la
detención) no deja nada: Android descarta ese estado.

- Una captura que se empezó a restaurar y no llegó a pintarse no se vuelve a
  aplicar: el siguiente arranque con esos mismos bytes empieza limpio.
- Si al arrancar no se sabe quién es el usuario, declarar `.await_owner()`: la
  app arranca en su ruta inicial, sin mostrar nada de la captura, y la conserva
  aunque Android vuelva a guardar. Al confirmarlo, `registry.confirm_owner(cuenta)`
  la aplica si es de esa cuenta; `registry.discard_saved()` la descarta.

```rust
let config = Config::new("pedidos")
    .version(env!("CARGO_PKG_VERSION"))
    .owner(cuenta_recordada)
    .await_owner();
let registry = RestorationRegistry::new(config);
// …al terminar el inicio de sesión:
registry.confirm_owner(cuenta_confirmada);
```

En escritorio, o fuera del ciclo de vida de Android, los bytes los transporta la
app. No restaura el foco. En una sesión de `nui dev`,
una señal que el hot reload ya restauró no la toca el registro, y una pila del
registro manda sobre la del hot reload. Una captura de Android que no se aplica
tampoco deja paso a la pila de `nui dev`.

### Scroll

Con `.restoration(...)`, cada `Scroll` de `view!` vuelve solo, también tras
matar el proceso en Android: no hace falta escribir nada. Se guarda la primera
fila visible y su distancia al borde, no el número de píxeles; si arriba
aparecen veinte filas nuevas, se ve la misma fila en el mismo sitio.

```rust
Scroll { key: "productos", direction: "vertical",
    for p in productos, key = p.id { Fila { key: "fila", producto: { p.clone() } } }
}
Scroll { key: "aviso", direction: "vertical", restore: false, … } // no participa
```

- La fila se reconoce por su ruta estable (clave entera o `StableKey`), guardada
  como huella: ni claves ni texto entran en la captura. Con claves de texto sin
  `StableKey`, o sin filas, vuelve la posición.
- Si la fila de referencia ya no está, se usa la siguiente de las ocho guardadas;
  si no queda ninguna, la posición guardada, acotada al contenido.
- Otro tamaño de ventana o la rotación conservan la fila; sin filas, la
  proporción.
- Si el usuario o la app desplazan antes de terminar, se cancela: nunca lo
  devuelve atrás. No se restauran velocidades ni animaciones.
- Datos que llegan más tarde: un `restore::hold(ui)` antes de montar y soltarlo
  al tenerlos. Mientras tanto no se mueve nada. Con paginación, la app carga más
  mientras `handle.wants_more()`; el motor no pide datos.
- A mano: `restore::scroll(ui, "id", widget)` (posición) o
  `restore::scroll_anchor(ui, "id", widget)`. Para una `VirtualList`, montarla
  bajo `ui.with_key(..)` y llamar `handle.virtual_list(tree, &list)` tras cada
  `sync`; si devuelve `true`, volver a sincronizar.
- Una página cubierta por otra conserva su scroll al volver.
- Si la captura no cabe en el presupuesto, el scroll es lo primero que se omite.

### Campos sensibles

`nui dev` guarda en disco los campos de texto enlazados para recuperarlos tras
un rebuild. Declará en la vista los que no deben salir de la memoria del
proceso:

```rust
TextField { key: "clave", text: bind(m.clave), secure: true }      // contraseña
TextField { key: "codigo", text: bind(m.codigo), sensitive: true } // visible, pero privado
```

| | `sensitive: true` | `secure: true` |
| --- | --- | --- |
| Excluido del snapshot y de la reconstrucción de componentes | sí | sí |
| Valor oculto para accesibilidad | no | sí |
| Caracteres enmascarados en pantalla | no | **no: el motor todavía no enmascara** |

Ambas props aceptan solo `true` o `false` literales. En la API imperativa hay
que enlazar la señal, porque el motor no puede deducirla de `on_change`:

```rust
ui.text_field().secure(true).link_signal(&clave).on_change(/* ... */).mount()?;
let clave = Signal::new(String::new());
clave.mark_sensitive(); // equivalente para cualquier señal, en cualquier momento
```

Las tres formas ponen la misma marca, que vive en la `Signal` y comparten todos
sus clones:

- La exclusión siempre gana, aunque otro campo normal o un `ui::hot::keep`
  usen la misma señal. Marcar no borra ni cambia el valor vivo.
- Es irreversible mientras viva la señal. Si quitás la prop, el campo vuelve a
  conservarse después del siguiente rebuild y empieza vacío.
- Tras un rebuild, el campo arranca con su valor de construcción.

Si `nui dev` no logra leer o interpretar un fuente (error de sintaxis, archivo
a medio escribir, `view!` dentro de otra macro, identidad que depende de línea y
columna o que cambió de estructura), no asume que no hay campos sensibles: el
`SAVE` indica qué vistas quedaron sin verificar y el runtime las deja fuera del
snapshot, sin borrar lo que escribís en la app viva. Al corregir el fuente, el
siguiente rebuild vuelve a guardar el estado normal. Ver «Fallos del análisis»
en `tools/uidectl/README.md`.

No cubre copias: un `Computed`, otra señal, un log, los parámetros de una ruta o
la persistencia propia de la app son responsabilidad de la app. Tampoco borra la
memoria ni garantiza el borrado físico de versiones anteriores del archivo.

## Layout de flujos `if` y `for`

Los hosts visuales sintéticos de `view!` son columnas transparentes con
`min_width: 0`; no aportan un mínimo intrínseco a sus hijos. Así, un `Text` o
editor con `width: "100%"` dentro de `if`/`for` puede reducirse al ancho de un
`Scroll` vertical y envolver texto en lugar de ensanchar la página. Un `for`
conserva en su host la dirección, el gap, el wrap y las alineaciones del padre,
por lo que los elementos mantienen el espaciado declarado en la columna o fila
que los contiene.

En `view!`, `Row`/`Column` aplican `wrap: "wrap" | "nowrap"` y las props
flexivas `grow`, `shrink`, `min_width`, `max_width`, `min_height` y
`max_height` al builder retained desde el montaje inicial. `for` conserva la
identidad por clave, pero no virtualiza; para una colección grande, `ui::VirtualList`
requiere sincronizar explícitamente el viewport y las medidas.

### Paridad del montaje compilado y hot/IR

`ui_view::Kind::allows` enumera las props por tipo y
`PropName::is_common_view_prop` centraliza las que se aplican después del
builder específico. La expansión compilada de `view!` (incluido release) y el
montaje hot/IR de debug comparten esta clasificación y deben aceptar las
mismas props que `ui_view::parse_view` admite. Props específicas:

| Nodo | Props |
| --- | --- |
| `Column` / `Row` | `gap`, `align`, `justify`, `wrap`, `on_click`; `on_back` solo en la raíz |
| `Scroll` | `gap`, `align`, `justify`, `wrap`, `direction`, `restore`; `on_back` solo en la raíz |
| `Text` | `text`, `max_lines` |
| `Button` | `text`, `on_click` |
| `TextField` | `text`, `placeholder`, `placeholder_color`, `ime_action`, `on_submit`, `on_enter`, `on_backspace_at_start`, `on_change`, `editor_ref` |
| `TextArea` | `text`, `placeholder`, `placeholder_color`, `on_enter`, `on_backspace_at_start`, `on_change`, `editor_ref` |
| `Checkbox` | `label`, `a11y_label`, `checked`, `on_change`, `check_color` |
| `Switch` | `label`, `checked`, `on_change` |
| `Slider` | `label` o `a11y_label`, `value`, `min`, `max`, `step`, `on_change` |
| `Image` | `src`, `fit`, `placeholder`, `alt` |

Además, los estilos comunes permitidos (`width`/`height`, límites flexivos,
`grow`/`shrink`, `margin`, `padding`, borde, opacidad, tipografía y colores)
se aplican tras montar el nodo. `max_lines` solo pertenece a `Text`: admite
un entero positivo y trunca al último grafema que cabe, añadiendo `…`. Se
configura con `Text { max_lines: 1, ... }` o `ui.text(...).max_lines(1)`;
el shaping y las cachés de layout aplican la misma semántica tanto en
`view!` compilado como en hot/IR. `caret_color` y `focus_border_color` son
intencionalmente rechazadas por `parse_view`: los builders de editor no
exponen hoy una API estable para ellas. `Column`/`Row` permiten
`on_click: action(...)` sobre la tarjeta completa; `Scroll` acepta
`direction: "vertical" | "horizontal"`.

El montaje hot instala las acciones iniciales en los contenedores y actualiza
`on_click` al aplicar cambios de IR, igual que el montaje compilado.
`Image.src` que depende del item actual de un `for` conserva un lector Rust
tipado generado por la macro: hot/IR lo usa al montar y al reconciliar una
fila retenida, y actualiza el mismo `ImageHandle` cuando cambia el item con la
misma key. La fuente puede ser `PathBuf`, bytes o `ImageSource`; la expresión
Rust nueva que llegue solo como IR no es ejecutable sin recompilar el
consumidor.

El intérprete general `view_runtime::mount_ir` es deliberadamente más acotado:
su `Env` no tiene resolvers tipados, por lo que sigue rechazando `Expr`,
`Bind`, `Action`, `if`/`for` y componentes. En hot/IR compilado, los rebuilds
que quedan se limitan a estos casos auditados:

* **Flows**: agregar, quitar, mover o cambiar de orden bloques `if`/`for`;
  cambiar la estructura de ramas `else`, el nombre del item o la expresión de
  key; o sustituir el iterable por uno no registrado/incompatible.
* **Componentes**: identidad distinta, componente nuevo sin constructor
  registrado, o reordenar su estructura en una plantilla que también tiene
  flows. Cambiar props de una instancia con constructor ya registrado está
  soportado; hot vuelve a montar solo esa instancia.
* **Referencias/código**: un bind, action, `editor_ref` o expresión Rust que
  no fue emitida/registrada por la compilación inicial; una expresión escalar
  nueva fuera del subconjunto evaluable; o un cambio de binding que requiere
  volver a montar un control por su ciclo de vida (solo el control, no la vista).
  Cambiar datos detrás de los resolvers originales sí se aplica al nodo
  retained.
* **IR/runtime inválidos**: prop/tipo incompatible, referencia obligatoria
  ausente, handle/padre/scope ya desmontado o nodo registrado que dejó de
  existir. Son errores de contrato, no props omitidas de la tabla.

En particular, `Image.src` dinámico de un item de `for` **no** requiere
remontaje: la macro genera un lector Rust tipado para `PathBuf`, bytes o
`ImageSource`, que hot/IR consulta al crear la fila y al actualizar el item
con la misma key, aplicándolo al mismo `ImageHandle`. Una expresión `src`
Rust distinta que solo aparece en una IR posterior no tiene lector tipado en
el binario y sí requiere recompilar; el diagnóstico lo distingue de una
actualización de datos.

El intérprete separado `view_runtime::mount_ir` conserva límites propios: el
`Env` público es vacío y no puede resolver `Expr`, `Bind` ni `Action`, ni
instanciar `if`/`for` o componentes. No es el camino usado por `view!` hot/IR.
Si una vista hot no se puede montar por datos o IR inválidos, debug muestra
`Error de vista (debug)`; release sigue usando la expansión compilada de
`view!`.

## Navegación

`ui::nav::Navigator` mantiene una pila retained y una ruta visible. Registrar
rutas y conectarlo a la app:

```rust,no_run
let nav = ui::nav::Navigator::new();
nav.route("inicio", |ui, _params| {
    let _ = ui::view!(ui => Text { key: "inicio", text: "Inicio" });
})
.route("detalle", |ui, params| {
    let _ = ui::view!(ui => Text { key: "detalle", text: { params } });
});
nav.start("inicio");
let app = ui::app::App::new("Ejemplo").navigator(nav.clone());
```

`push`/`push_with`, `pop`, `replace`, `current` y `stack` son la superficie
imperativa. `pop` devuelve `false` en la raíz. Al ocultar una página se
conservan su árbol, controles y señales; al retirarla, se desmonta su `Scope`.
Cada ruta recibe parámetros como `String`. La instancia de `Navigator` también
se provee en el `ContextStore` raíz. Para activar/desactivar el crossfade
opcional usá `nav.transition(180.0)` o `nav.without_transition()`.

Navegar a una ruta que no está registrada no hace nada: `push` y `replace`
conservan la página actual con su scope, foco, tareas y suscripciones, sin
transición ni aviso en `stack()`. Los cambios que siguen en la cola se aplican
igual. En debug se avisa por la consola. Con una ruta válida, `replace` cierra la
página actual **antes** de construir la nueva: si esa ruta entra en pánico, la
anterior ya no vuelve.

### Foco y teclado al navegar

| Operación | Editor enfocado en la página anterior |
|---|---|
| `push` | Recibe un `blur`, confirma su composición y conserva el texto. El teclado se cierra, salvo que la página nueva enfoque un editor. |
| `pop` / `replace` | La página que se retira se elimina: foco y teclado se sueltan **sin** `blur` (como en cualquier `remove`). |
| Volver con `pop` | La página reaparece con su texto, sin foco y con el teclado cerrado. |

Un editor ajeno a la página tapada (por ejemplo, una barra fuera del
`Navigator`) conserva el foco. El `blur` corre con la página ya oculta: no puede
volver a enfocar un editor de ella.

La misma regla vale sin `Navigator`: un widget oculto por `Display::None`,
propio o de un ancestro, deja de ser `focused()` en el acto, no recibe teclas,
IME ni acciones de accesibilidad, y no puede tomar el foco. Su `blur` se entrega
antes de la siguiente entrada, frame o layout; si se vuelve a mostrar antes, no
hay `blur`. Estar fuera del viewport, recortado, con opacidad 0 o en transición
no quita el foco.

### Gestos en curso al ocultar

Un gesto termina cuando su destino se oculta (`Display::None`, propio o de un
ancestro, también por un `push`), se descuelga o se elimina. Vale para arrastres,
pulsaciones, pulsación prolongada, pinza, scroll, inercia, barra de scroll y
selección de texto:

- El destino recibe `Cancelled` una vez, si seguía vivo y ya había recibido
  `Started`. Nunca recibe `Ended`, otro movimiento ni un click.
- El gesto no pasa a otro widget ni continúa si el destino vuelve a mostrarse.
  Hay que soltar y empezar de nuevo.
- Los valores ya aplicados durante el arrastre quedan como están. Deshacerlos al
  recibir `Cancelled` es decisión de la app. La selección de texto en curso sí se
  deshace.

La cancelación llega antes del siguiente evento o, sin eventos, en la siguiente
vuelta del bucle. Para esconder el propio elemento arrastrado, por ejemplo mientras
se dibuja una copia bajo el dedo, usá opacidad 0 en lugar de `Display::None`.

### Navegar desde callbacks

`push`, `replace` y `pop` encolan: se pueden llamar desde una ruta, un `blur` o
un `on_cleanup`, también mientras se aplica otra navegación. Lo pedido se aplica
después de lo que ya estaba en cola y, normalmente, en el mismo frame. Una pasada
aplica todo lo que había en cola y hasta 32 cambios pedidos por callbacks; el
resto sigue en el frame siguiente, en orden.

Dentro de un `on_cleanup`, `current()` es la página que queda debajo y `stack()`
conserva el valor anterior hasta terminar la pasada. `pop()` responde como si se
hubiera llamado justo antes de la operación en curso.

Durante el crossfade, la página anterior es solo una imagen. Los toques sobre la
app se ignoran hasta que termina; Back, Escape y el teclado actúan sobre la
página nueva.

Durante un rebuild de `nui dev` en debug también vuelve la pila, con las mismas
reglas que la restauración: solo el tramo desde la raíz que el registro
guardaría. Una ruta `no_restore`, o abierta con parámetros sin `restore_with`,
no llega al archivo de desarrollo y corta la pila; de una autorizada se guarda
lo que devolvió la regla. Las reglas del código nuevo se vuelven a aplicar
antes de ejecutar ninguna ruta, así que declarar privada una ruta basta para
que deje de volver en el rebuild siguiente. Si el código nuevo quitó una ruta
de la pila, no vuelve ninguna página. Tampoco vuelve si la app arranca con
otro dueño, app, versión, esquema o canal, ni si el registro rechazó una
captura. Las rutas se ejecutan otra vez para reconstruir la navegación. El
snapshot no retiene árboles de widgets ni valores locales no ligados a señales,
y no escribe los valores de una página que no vuelve.

### Cierre de la app

Al salir, o al destruir el `WidgetTree`, la app se desmonta entera: corren los
`on_cleanup` de la raíz, de cada página (también las cubiertas) y de cada
componente, y se sueltan sus señales, suscripciones, tareas y persistencias. No
hace falta cerrar páginas a mano.

- Cada limpieza corre una vez. Durante el cierre ya no se puede navegar:
  `push`, `replace` y `route` no hacen nada, `pop()` devuelve `false` y
  `current()` es `None`. `stack()` conserva el último valor sin avisar.
- El `Navigator` pertenece a la app que lo recibe. Un clon guardado fuera no
  retiene páginas, pero tampoco sirve para otra app: creá uno por app.
- Lo confirmado se guarda como al cerrar una página: el desmontaje no espera al
  disco.
- La app sigue reteniendo lo que ella misma guarde fuera: un `Signal`, un `Scope`
  o un `static`.
- Un host propio sin el runner puede llamar a `tree.teardown()`. Si contiene un
  pánico, debe llamar antes a `tree.abandon()`: se sueltan los recursos sin
  ejecutar limpiezas.

## Imágenes runtime y ciclo de vida Android

`Image` admite `ui::ImageSource::File(PathBuf)` para rutas conocidas en runtime
y `ui::ImageSource::Bytes(Arc<[u8]>)` para bytes codificados (por ejemplo, una
miniatura PNG creada por un worker). `fit: "cover"` recorta la imagen dentro
de su rectángulo; `radius` redondea y recorta las esquinas. Las cargas de
archivos/bytes se ejecutan mediante los recursos del engine, no en el callback
de dibujo. Para galerías grandes, mantener un número limitado de `Image`
montadas o usar `ui::VirtualList`; `for` reconcilia identidad pero no
virtualiza por sí solo los elementos fuera del viewport.

### `VirtualList` dentro de un `Scroll`

`VirtualList::mount` recibe el `WidgetId` del contenedor retenido que actuará
como viewport. Para una lista vertical de producción, ese nodo debe estar vivo,
tener el eje vertical habilitado (`ScrollMode::Auto`) y no tener hijos: la
lista monta bajo él su propio host de contenido, spacers y filas. Un
`Scroll { ... }` sin hijos en `view!` es un viewport válido; `view!` no inserta
un host de contenido implícito.

No uses `tree.scroll_policy(id).is_some()` para reconocer un scroll: este
getter devuelve `Some(ScrollPolicy)` para cualquier nodo vivo, incluidos los
que tienen ambos ejes deshabilitados. Comprueba el eje requerido, por ejemplo:

```rust,ignore
let scroll = find_node(tree, root, |id| {
    tree.scroll_policy(id)
        .is_some_and(|policy| policy.vertical == engine::tree::ScrollMode::Auto)
});
let list = ui::VirtualList::mount(tree, scope, scroll, options);
```

La app conserva el ownership del offset y debe pasar el viewport y refinar las
medidas según el ciclo de layout documentado por `VirtualList`.

El engine expone `EngineConfig::with_resume` para volver a comprobar permisos
al regresar desde Ajustes. En Android,
`engine::android_external_storage::ExternalStorageAccess` permite consultar
`Environment.isExternalStorageManager()`, abrir los ajustes específicos de la
app y notificar cambios a MediaStore; el manifiesto consumidor debe declarar
`MANAGE_EXTERNAL_STORAGE`. En macOS `engine::trash_file(path)` mueve un archivo
a la Papelera mediante Foundation. Las apps deben pedir confirmación antes de
usar cualquier operación de borrado.

## Contenedores tocables en `view!`

`Column` y `Row` admiten `on_click: action(model.abrir)` para que una tarjeta
completa reciba el listener de click de `ContainerBuilder::on_click`:

```rust,no_run
let _ = ui::view!(ui => Column {
    key: "tarjeta",
    on_click: action(model.abrir),
    Text { key: "titulo", text: "Abrir detalle" }
});
```

El callback se registra como listener observador en el `Scope` de la vista,
se ejecuta en el hilo de UI y puede recibir el árbol y el `WidgetId` mediante
la API imperativa `on_click`. En `view!`, `action(...)` adapta una acción sin
argumentos.

## Gesto pinch

El builder retained `ContainerBuilder::on_pinch` captura el gesto de
magnificación en ese contenedor y sus descendientes. El handler recibe
`PinchInfo` con fase, centro lógico y `scale_delta` multiplicativo (`> 1.0`
acerca; entre `0.0` y `1.0` aleja). Android lo deriva de dos contactos táctiles;
macOS lo recibe del gesto nativo de winit. Al comenzar se cancela el gesto
single-touch que estuviera activo, por lo que no termina como tap, pan ni
click. El gesto puede cancelarse por pérdida de foco o suspensión.

```rust,no_run
let _ = ui.column().on_pinch(Box::new(|tree, id, info| {
    if info.phase == ui::PinchPhase::Moved {
        // Actualizar el zoom retained asociado a `id` usando info.scale_delta.
        let _ = tree.contains(id);
    }
}));
```

`ContainerBuilder::on_double_tap` recibe el doble tap táctil confirmado y, en
macOS, el `DoubleTapGesture` nativo de smart magnification del trackpad. No
captura el doble click del ratón; su `DoubleTapInfo` incluye posición y target
crudo para aplicar, por ejemplo, un zoom retenido.

`ContainerBuilder::on_touch_drag` permite capturar un gesto táctil para una
zona de agarre. Un target capturado deja de hacer pan/scroll; por eso conviene
instalarlo en el handle del bottom sheet y no en el panel que contiene una
lista scrolleable.

## Gradientes retained

`ui::compose::mount_linear_gradient` monta un contenedor retained y una única
primitiva `Paint::LinearGradient` que interpola de forma continua en el shader
wgpu (vertical u horizontal). Los dos stops sRGB se convierten a RGBA lineal
premultiplicado antes de interpolar; no hay bandas/nodos auxiliares, y se
conservan el clip redondeado, el borde y los hijos encima del fondo. La API es:

```rust,ignore
mount_linear_gradient(tree, scope, parent, props, from_rgba, to_rgba, GradientDirection::Vertical);
```
