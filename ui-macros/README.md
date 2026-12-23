# ui-macros

Macro declarativa `view!` para el crate `ui`. Convierte una vista de texto en
las mismas llamadas de la API retained-mode que se escribirían a mano.

## Uso

Dentro de una función con `ui: &mut ui::UiContext` en alcance:

```rust
use std::rc::Rc;

fn montar(ui: &mut ui::UiContext<'_>, modelo: Rc<Modelo>) {
    let _vista = ui::view!(Column {
        key: "tarjeta", padding: 20, background: "#1E2638", radius: 16,
        Text { key: "saludo", text: bind(modelo.mensaje), font_size: 16 }
        Button { key: "saludar", text: "Saludar", on_click: action(modelo.saludar) }
    });
}

fn montar_con_otra_variable(ui: &mut ui::UiContext<'_>, modelo: Rc<Modelo>) {
    let mi_ui = ui;
    let _vista = ui::view!(mi_ui => Row { key: "fila", Text { key: "t", text: "Hola" } });
}
```

## Sintaxis

- Una sola raíz. La macro devuelve el handle del nodo raíz.
- Kinds: `Column`, `Row`, `Scroll`, `Text`, `Button`, `TextField`, `TextArea`, `Checkbox`, `Image`.
- `key` es obligatoria. Fuera de bloques de flujo es única en la vista; dentro
  de un bloque, es única en cada rama/cuerpo por instancia.
- Props separadas por coma (coma final opcional), antes de los hijos.
- Hijos: `Column`, `Row` y `Scroll`, como nodos `Kind { ... }` después de las props.
  `Scroll` monta un contenedor scrolleable; `direction` admite `vertical`
  (por defecto) u `horizontal`.
- Los hijos también pueden ser bloques reactivos:

  ```rust,ignore
  view!(ui => Column { key: "root",
      if modelo.visible {
          Text { key: "on", text: "Visible" }
      } else {
          Text { key: "off", text: "Oculto" }
      }
      for it in modelo.items, key = it.id {
          Row { key: "fila",
              Text { key: "nombre", text: bind(it.nombre) }
              Button { key: "borrar", text: "Borrar", on_click: action(it.borrar) }
          }
      }
  })
  ```

  `if <ruta>` requiere una ruta a `Signal<bool>` y puede omitir `else`. Monta y
  desmonta la rama con el ciclo de vida de `Show`. `for <ident> in <ruta>,
  key = <expr>` requiere una ruta a `Signal<Vec<T>>`; `key` es obligatoria,
  estable y su expresión se evalúa sobre cada elemento. La lista usa
  reconciliación por clave: push/remove actualizan las filas y reordenar
  conserva los `WidgetId` de las claves existentes. El cuerpo, cada rama y
  `else` admiten exactamente un nodo raíz `Column`, `Row` o control.

  Estos bloques **son reactivos**: no se evalúan una sola vez al invocar
  `view!`. Sus señales se reconcilian durante `drain_ui`; `bind` y `action`
  dentro del cuerpo acceden al elemento (`it`) vigente. Las `key` de nodos
  internas deben ser únicas dentro de cada instancia del bloque; pueden
  repetirse entre instancias de `for` y entre ramas alternativas.

  `Signal<T>` del motor también exige `T: PartialEq + Send + Sync`. Por eso,
  para listas de elementos con señales, usá normalmente `Arc<Item>` (no
  `Rc<Item>`); `Item` debe implementar `PartialEq` de forma coherente con su
  identidad. Los campos del elemento pueden ser `Signal<...>`, y
  `action(it.metodo)` clona el receptor `Arc` como cualquier otra acción.
- Valores: string literal, número, `"#RRGGBB"`/`"#RRGGBBAA"` en props de color,
  `token(nombre)` en props visuales compatibles, `bind(<ruta>)` en `text` de
  `Text`/editores y `checked` de `Checkbox`, y `action(<ruta>)` en
  `on_click`/`on_change`, `on_submit` de `TextField`, y los eventos de bloque
  `on_enter`/`on_backspace_at_start` de `TextField` y `TextArea`.
- `on_back: action(modelo.handle_back)` se declara únicamente en la raíz de
  `view!` (un `Column`, `Row` o `Scroll`). La acción no recibe argumentos y
  debe devolver `bool`: `true` consume Back; `false` permite que se consulte el
  siguiente handler. Android despacha `KEYCODE_BACK`; para gesto/back del
  sistema en API 33+ se requiere `ImeNativeActivity` o
  `ActionModeNativeActivity`, que reenvía `OnBackInvokedCallback` al runner.
  Escritorio usa Escape como fallback tras el teclado enfocado. El montaje
  compilado y hot/IR comparten la misma política y orden LIFO.
- Props: `Column`/`Row` → `padding`, `gap`, `background`, `radius`, `width`,
  `height`, `grow`, `shrink`, `min_width`, `max_width`, `min_height`,
  `max_height`, `align`, `justify`, `wrap: "wrap" | "nowrap"` y
  `on_click: action(modelo.abrir)`; solo la raíz admite además
  `on_back: action(modelo.handle_back)`; `Text` → `text`, `font_size`, `color`,
  `weight`; `Button` → `text`, `on_click`, `background`, `color`, `radius`,
  `font_size`; `TextField`/`TextArea` →
  `text` opcional (literal local o `bind(...)` two-way), `placeholder`,
  `font_size`, `weight` (alias `font_weight`), `line_height`,
  `text_align: "start" | "center" | "end"`, `color`, `placeholder_color`,
  `background`, `border`, `border_color`, `padding`, `width`, `height`,
  `on_enter`, `on_backspace_at_start`; solo `TextField` admite
  `ime_action: "enter" | "done" | "next"` (por defecto `"done"`);
  `Checkbox` → `label`, `a11y_label`, `color`,
  `checked: bind(...)`
  opcional (si se omite, el estado es local), `on_change` opcional.
- `Scroll` admite props de contenedor (`padding`, `gap`, `background`, `radius`,
  `width`, `height`, `align`, `justify`, `wrap`) y
  `direction: "vertical" | "horizontal"`. Su offset se opera mediante las
  APIs de `WidgetTree` (`scroll_to`, `scroll_by`, `scroll_offset`). Cambiar el
  estilo de una fila durante hot reload conserva el offset.
- `wrap` configura `flex-wrap` en el builder retained (no solo en el IR de hot
  reload). `for` reconcilia elementos por clave, pero mantiene montado todo el
  conjunto; para listas grandes usá la API manual `ui::VirtualList`, que
  requiere que el consumidor sincronice el viewport y refine medidas.
- `Image` admite `src: "assets/foto.png"` o `src: {expresion}` (un valor
  convertible a `ImageSource`, por ejemplo `&str` o `ImageSource::Asset(...)`),
  `width`, `height`, `fit: "contain" | "cover" | "fill" | "none"`,
  `placeholder: "#RRGGBB"`/`"#RRGGBBAA"` y `radius`. Las rutas literales se
  cargan como archivos; los assets embebidos se pasan mediante
  `ImageSource::Asset(include_bytes!(...))`. En debug, `view!` registra la
  ruta literal de `src` bajo `assets/` o el literal de `include_bytes!`,
  resuelto respecto del archivo fuente. Al editar el archivo, `nui dev` envía
  sus bytes y reemplaza todas las imágenes vivas asociadas a esa ruta, sin
  rebuild; el siguiente binario también incluye los bytes nuevos. La ruta se
  limita a `assets/` del proyecto y a 10 MiB por archivo. El montaje
  interpretado `mount_ir` admite rutas literales, no expresiones Rust. Si
  cambia el código de la expresión `src` o se borra el asset, se requiere
  rebuild.
- `TextField` admite `on_submit: action(modelo.enviar)`. Se ejecuta al
  confirmar con Enter/acción IME; el callback nativo recibe el texto actual,
  mientras que `action` no recibe argumentos. En hot reload puede cambiarse a
  otra acción ya registrada en la vista compilada; una ruta no registrada
  produce `REBUILD` sin mutar el árbol.
- `on_enter: action(modelo.enter_bloque(bloque.id))` intercepta Enter en
  `TextField` y `TextArea`. El método recibe al final
  `&ui::TextEditSnapshot` y devuelve `bool`:
  `fn enter_bloque(&self, id: u64, evento: &TextEditSnapshot) -> bool`.
  `true` consume Enter; `false` conserva el comportamiento normal. En
  `TextField` el interceptor tiene precedencia sobre `on_submit`; en `TextArea`
  un Enter no consumido inserta `\n`. `on_backspace_at_start:
  action(modelo.unir_anterior(bloque.id))` recibe el mismo snapshot, pero el
  valor devuelto se descarta. Se invoca solo con caret en cero y sin selección,
  incluso si el editor está vacío.
- `on_change: action(modelo.texto_cambio)` es compatible con ambos editores y
  no recibe argumentos. Si `text` usa `bind(...)`, la señal se actualiza antes
  de ejecutar la acción. El IME Android enruta `commitText("\n")`,
  `PerformEditorAction(None|Done|Next)` en `TextArea` y el borrado hacia atrás
  por los mismos interceptores; `commitText("\n")` confirma primero cualquier
  preedit. Sin interceptor, `TextArea` conserva su no-op histórico ante
  acciones IME de editor.
- Para foco y caret sin acceder al `WidgetTree`, el modelo conserva un
  `ui::EditorRef`, conectado con `editor_ref: ref(modelo.editor)`. En un `for`
  keyed, cada item puede guardar su propia referencia:
  `editor_ref: ref(bloque.editor)`. `focus()` y
  `set_text_and_caret(texto, caret)` encolan solicitudes hasta el próximo frame
  en que el editor esté montado; `is_focused()` consulta su foco. Esto admite
  pedir foco para una fila nueva antes de que `view!` la monte.
- En hot reload, cambiar el callback por otra ruta registrada con la firma
  adecuada actualiza el handler del editor en el mismo nodo. Una ruta nueva o
  registrada solo con otra firma produce `REBUILD` con motivo concreto y sin
  mutar el árbol; requiere recompilar el consumidor.
- Los estilos del botón son opcionales. `background` es su fondo base,
  `color` el texto, `radius` el radio y `font_size` el tamaño de fuente.
  Se aceptan valores literales y expresiones Rust entre llaves, por ejemplo
  `background: { color_actual }` o `radius: { modelo.radio }`. Hover, press,
  disabled y focus conservan la resolución visual del control; hover/press/
  disabled mezclan sus overlays del tema sobre el fondo personalizado. Al
  quitar una prop en hot reload se restaura el valor del control/tema.
- Estilos comunes (Column, Row, Scroll, Text, Button, TextField, TextArea, Checkbox e Image):
  `background`, `color`, `radius`, `padding`, `margin`, `width`, `height`,
  `min_width`, `max_width`, `min_height`, `max_height`, `font_size`, `weight`,
  `line_height`, `text_align`, `grow`, `shrink`, `border`, `border_color`,
  `opacity` y `align_self`.
  `grow` y `shrink` son números que establecen `flex-grow` y `flex-shrink`;
  un `Scroll` con `grow > 0` usa altura mínima cero por defecto para poder
  encogerse por debajo de su contenido (un `min_height` explícito prevalece).
  `gap`, `align`, `justify`
  y `wrap` solo aplican a Column/Row; `placeholder_color` solo a editores;
  `check_color` solo a Checkbox. Se actualizan en el mismo nodo durante hot
  reload y al quitarse vuelven al snapshot tomado al montar. `font_size`,
  `weight` y `color` en Column/Row son no-op (no hay herencia tipográfica).
- En editores `padding` es el padding INTERIOR del texto (no se suma al
  border-box); `padding: 0`, `border: 0` y `background: "#00000000"` permiten
  que el modo edición no enfocado coincida visualmente con un `Text`. Los
  estilos de editor se actualizan en el mismo subárbol, incluido placeholder,
  caret, selección, alineación y wrapping del `TextArea`. Un fondo explícito
  de `TextField` también prevalece en foco, error y disabled; al quitar la prop
  se restauran los colores de estado del tema.
- `background` en Text es no-op: el nodo de texto del motor solo puede tener
  un paint (glifos o fondo), y reemplazarlo ocultaría el texto. `caret_color`
  y `focus_border_color` se reconocen pero se rechazan con error: el motor no
  expone primitivas para esos estilos del editor. No se aceptan silenciosamente.
- `width`/`height`: número = px lógicos, `"100%"` = 100 % y `"auto"` =
  tamaño intrínseco. `align` acepta `start|center|end|stretch`; `justify`
  acepta `start|center|end|between`. `weight`/`font_weight` acepta
  `normal|regular|bold`; `line_height` es un múltiplo del tamaño de fuente y
  `text_align` acepta `start|center|end`.
- **Tokens de tema**: se escriben como identificadores tipados, por ejemplo
  `color: token(primary)`, `padding: token(space_lg)` o
  `radius: token(radius_md)`. El parser valida la existencia y la familia del
  token según la prop; un token desconocido o de otro tipo es un error de
  compilación. Se resuelven con el `Theme` provisto en el `ContextStore` del
  `UiContext`; sin tema provisto se usa `Theme::light()`.

  | Familia/props compatibles | Tokens |
  |---|---|
  | Color: `background`, `color`, `border_color`, `placeholder_color`, `check_color` y `Image.placeholder` | `background`, `surface`, `on_surface`, `primary`, `on_primary`, `secondary`, `on_secondary`, `error`, `focus_ring`, `hover_overlay`, `pressed_overlay`, `disabled_overlay` |
  | Espaciado: `padding`, `margin`, `gap` | `space_sm`, `space_md`, `space_lg` |
  | Esquinas: `radius` | `radius_sm`, `radius_md` |
  | Tipografía: `font_size` | `font_size` |
  | Dimensiones: `width`, `height`, `min_width`, `max_width`, `min_height`, `max_height` | `control_height` |

  La IR conserva `token(nombre)` para comparar cambios token↔literal durante
  hot reload. Al aplicar un cambio, se vuelve a resolver contra el tema vigente.
  `ContextStore::provide` reemplaza el valor del contexto, pero el store no es
  reactivo: un cambio de tema por sí solo no repinta widgets hasta un montaje o
  una actualización hot posterior.
- `TextField` y `TextArea` se adaptan al padre: en `Column` ocupan su ancho
  disponible; en `Row` crecen para ocupar el espacio sobrante y pueden
  encogerse sin imponer un ancho mínimo. `width` explícito prevalece en ambos
  casos; también admiten `height` igual que los contenedores. No requieren
  `ContextStore`: sin uno usan un store vacío y el fallback de tema del control.
  Si una columna intermedia con `grow`/`shrink` contiene ese editor dentro de
  una `Row`, dale `min_width: 0` para que también pueda reducirse bajo el ancho
  intrínseco del contenido.
- En Android, el scroll ancestro revela la línea del caret del editor enfocado
  ante cambios de foco, caret o inset del teclado; el `TextArea` mantiene su
  desplazamiento interno para la línea activa.
- `text` omitido equivale a `""` local; un literal establece el valor inicial
  local, y `text: bind(...)` conecta edición y señal en ambas direcciones. La
  escritura del usuario actualiza su señal mediante `on_change_with_tree`;
  cambios externos de la señal se aplican al editor durante `drain_ui`, sin
  reescribir el campo si el valor ya coincide.

### `secure` y `sensitive`

`TextField` y `TextArea` aceptan `secure: true` y `sensitive: true` (solo
literales). La macro protege las señales enlazadas antes de registrar cualquier
autocaptura de la vista. El contrato está en `ui/README.md`, «Campos sensibles».

## Interpretar IR en runtime

`ui::view_runtime::mount_ir(&mut ui, &node, &ui::view_runtime::Env::default())`
monta IR estática también en release. La feature opt-in
`ui = { features = ["view-runtime"] }` habilita
`ui::view_runtime::parse(tokens)` para parsear la sintaxis textual.
El intérprete admite nodos estáticos y props literales; `bind`, `action`,
expresiones Rust entre llaves y bloques reactivos `if`/`for` producen
`MountError`, porque requieren resolvers y código compilado de una instancia.
La macro `view!` conserva el soporte completo de esos casos.

## Componentes

`#[ui::component]` convierte una función de montaje en un componente nombrado
disponible dentro de `view!`. El primer argumento es el `UiContext`; los
restantes se convierten en props tipadas:

```rust
#[ui::component]
fn Tarjeta(ui: &mut UiContext<'_>, titulo: String, destacado: bool) -> WidgetId {
    ui::view!(ui => Column {
        key: "contenido",
        Text { key: "titulo", text: { titulo } }
    })
}

let _ = ui::view!(ui => Column {
    key: "lista",
    Tarjeta { key: "tarjeta-1", titulo: "Café", destacado: true }
});
```

El atributo genera `Tarjeta::mount` y `Tarjeta::Props`. Las props dinámicas
usan `{expresion}`; los literales admitidos son strings, booleanos y números.
Un parámetro `Option<T>` omitido recibe `None`; `#[default(expr)]` establece
un valor usado cuando se omite esa prop. Las props sin default ni `Option<T>`
son obligatorias: si faltan, la expansión no compila; una prop desconocida
también se rechaza en la llamada:

```rust,ignore
#[ui::component]
fn Etiqueta(
    ui: &mut UiContext<'_>,
    #[default("Sin título".to_string())] titulo: String,
    detalle: Option<String>,
) -> WidgetId { /* ... */ }
```

Cada ejecución conserva su propio montaje interno de `view!`.
Los componentes pueden anidarse en nodos, ramas `if`/`else` y filas `for`;
las expresiones de props se evalúan con el entorno de montaje de esa rama o
fila. El hot reload del `view!` interno actualiza todas las instancias vivas
del componente. En debug, el padre también puede cambiar props literales
(incluyendo omitirlas para usar defaults), agregar o quitar instancias
compiladas y reordenar instancias con key. Las nuevas instancias se montan en
su posición visual; al reordenar, las existentes conservan sus `WidgetId`.
Cambiar props literales reconstruye solo el subárbol de esa instancia y
reutiliza sus señales locales por índice/tipo; los editores internos restauran
texto, selección/caret y foco cuando es posible. Al quitar una instancia se
desmonta su scope y se liberan sus listeners. Una prop nueva con expresión
Rust, un componente cuyo constructor no está en el binario actual, o un cambio
estructural de componentes dentro de `if`/`for` requiere rebuild sin aplicar
cambios parciales.

## Ownership

### Hot reload (debug)

La app consumidora puede llamar `ui::hot::install(&mut config)` antes de
`engine::run`. Si `NUI_HOT_RELOAD_ADDR` está definida, el cliente TCP conecta
con `nui dev`; el protocolo usa `VIEW <view_id> <len>\n` seguido por exactamente
`len` bytes de IR UTF-8. La respuesta es `OK <view_id> <changed> <added>
<removed> <reordered>` o `REBUILD <view_id> <motivo>`, terminada en newline.
El servidor también puede enviar `ERROR <len>\n` seguido de `len` bytes de
diagnóstico UTF-8 para mostrar el overlay de hot reload, y `CLEAR\n` para
quitarlo. Para assets, recibe `ASSET 1 <path_len> <len> <sha256>\n`, seguido
por la ruta UTF-8 relativa y luego exactamente `len` bytes. Valida SHA-256 y
el límite de 10 MiB; responde `ASSET_OK <sha256> <cantidad>` o
`ASSET_REJECT <motivo>`. La ruta debe ser normalizada dentro de `assets/`; el
host valida además que el archivo canónico permanezca en la carpeta de assets
del proyecto, sin symlinks que escapen. Una app antigua que no reconoce
`ASSET` lleva al fallback de rebuild. Otros comandos desconocidos se ignoran.
La conexión se reintenta con backoff. En release, o sin la variable, no se
activa el transporte.

- `bind(<ruta>)`: la ruta debe ser un `engine::state::Signal<T>` visible en el
  punto de expansión. La macro monta el texto con el valor actual y registra el
  binding; descartar el `BindingHandle` es seguro porque el binding vive
  mientras el nodo viva.
- `action(<ruta>)`: el receptor (todo menos el último segmento) debe ser
  `Clone` **y** el clon debe poder capturarse en un closure `'static`. En la
  práctica, usá un `Rc<Modelo>` en alcance (`modelo.saludar`); la macro hace
  `let destino = modelo.clone(); move || destino.saludar()`. Una ruta de un solo
  segmento se trata como función libre (`move || nombre()`).

En debug la expansión incluye además la IR serializada (`__UI_VIEW_IR`) y
registra cada montaje en `ui::hot`: id estable de llamada
(`concat!(file!(), ":", line!(), ":", column!())`), id único de instancia,
mapa `key → WidgetId`, referencias `bind`/`action` resueltas y `Scope` dueño.
Varios montajes del mismo componente comparten el id estable, pero mantienen
registros independientes. `ui::hot::apply(&mut tree, view_id, ir_nueva)`
valida todas las instancias del árbol antes de aplicar cambios a cualquiera.
En release no se emite nada de eso y `ui::hot` es no-op.

Props escalares admiten expresiones Rust entre llaves, por ejemplo
`Text { key: "nombre", text: {producto.nombre.clone()} }` o
`Column { key: "card", padding: {12.0} }`. Se evalúan al montar cada instancia
y se representan en la IR como `expr("...")`. En hot reload, una expresión
nueva o modificada solo se evalúa si pertenece al subconjunto seguro de abajo;
el runtime no compila ni ejecuta código Rust recibido en la IR.

En debug, la macro registra lectores de cada ruta escalar usada por las
expresiones compiladas en su scope. En un `for`, también genera accesores
`&Item -> HotValue` para las rutas del item usadas por el cuerpo y por la key;
al cambiar un elemento con la misma key, vuelve a leerlas y actualiza los
widgets retenidos sin recrear la fila. Se admiten strings, booleanos, números,
`Option` de esos escalares y rutas capturadas del entorno cuando su tipo tiene
conversión. Un tipo no convertible simplemente no genera un lector.

Una expresión hot solo puede referirse a rutas registradas en el binario
vigente y en el mismo scope de fila, rama o vista. Reutilizar una ruta
compilada permite cambiar operadores y métodos del subconjunto; introducir una
ruta nueva requiere rebuild y se informa como `ruta no registrada en el
binario: <ruta>`. Las rutas de otra rama o de otra fila no se consideran
registradas para este scope. Este registro solo existe en debug.

El intérprete hot admite `true`/`false`, números finitos sin sufijo, strings
con escapes `\n`, `\r`, `\t`, `\0`, `\\` y `\"`, y paths/campos anidados que
estén disponibles en los bindings de la vista. También admite paréntesis,
campos de tupla, indexación comprobada (`items[i]`), tuplas, `-` numérico,
`!` booleano, casts entre tipos numéricos primitivos (`as i32`, `as f64`),
aritmética, comparaciones, booleanos, concatenación de strings, expresiones
`if/else` y `match` simples. `match` admite literales, variantes de enum sin
binding y requiere un brazo `_`.

Los métodos de lectura soportados son `.clone()`, `.to_string()`, `.len()`,
`.is_empty()`, `.get()` para una señal, `.get(i)`/`.contains(x)` para
secuencias, `.to_uppercase()`, `.to_lowercase()`, `.trim()`,
`.starts_with(x)`, `.unwrap_or(x)`, `.is_some()`, `.is_none()`, `.abs()`,
`.min(x)`, `.max(x)`, `.round()`, `.floor()` y `.ceil()`. `format!` admite
argumentos posicionales y nombrados (`{name}`), escapes `{{`/`}}`, depuración
`{:?}`, alineación simple (`{:>5}`, `{:^5}`, `{:<5}`) y precisión (`{:.2}`).
El runtime debe poder leer el path y convertir su valor a un tipo admitido; no
evalúa código Rust ni accede a objetos arbitrarios.

La gramática/intérprete conoce contenedores y opciones; los accesores de
expresión publican valores escalares y `Option` de escalares cuando hay una
conversión disponible. Otros valores (por ejemplo, `Vec` o enums) no se
registran como rutas escalares; una expresión que los necesite solicita
`REBUILD` antes de aplicar la IR. `.get()` sin índice funciona sobre una señal
escalar ya enlazada; no implica que cualquier `Signal<T>` sea convertible.
Paths de filas (`it`) solo son evaluables cuando el runtime los haya enlazado
para ese scope.

La inferencia es dinámica y conservadora: un path no enlazado, un método no
admitido, un índice fuera de rango, un tipo incompatible, una construcción
compleja de `match` o un valor incompatible con la prop produce `REBUILD` con
el motivo concreto, antes de aplicar la IR. No se admiten llamadas a funciones,
macros arbitrarias, closures, referencias mutables, bloques con varias
sentencias, patrones con binding/guardas ni casts no numéricos. Por ejemplo,
`String::from("x")`, `item.name.delete()` y
`match estado { Some(x) => x }` requieren rebuild con un diagnóstico concreto.

#### Contrato por edición

| Se aplica en caliente (debug) | Requiere rebuild (motivo) |
|---|---|
| Literales y expresiones del subconjunto anterior en props compatibles de nodos retenidos y en plantillas `if`/`for` anidadas. `Column`/`Row` actualizan `a11y_label` y publican semántica de contenedor; `Switch` actualiza label, a11y y estilos. En `Slider`, `label`, `min`, `max`, `step` y `a11y_label`; en `Image`, `alt`, `src` literal, `fit`, dimensiones, radio y placeholder. Los tokens tipados `token(...)` se resuelven con el tema vigente. | Expresión fuera del subconjunto, ruta no enlazada, método no admitido, índice inválido, tipo incompatible, token que no se puede resolver o `Image.src` dinámico/eliminado. |
| Cambiar el bind de texto en `TextField`/`TextArea`, `checked` en `Checkbox`/`Switch` o `value` en `Slider`, si la nueva señal compatible está registrada en la vista compilada. Se remonta solo el control afectado; valor, selección/caret y foco del editor se restauran cuando es posible. | Bind no registrado o de tipo incompatible: `REBUILD` con motivo y sin mutar el árbol. |
| Cambiar `on_click`, `TextField`/`TextArea.on_enter`, `on_backspace_at_start`, `on_change` o `TextField.on_submit` a otra `action(...)` ya registrada en la vista compilada y con la firma requerida. El callback se actualiza in situ; los editores conservan identidad, foco, selección/caret y preedit. | Una acción no registrada o registrada solo para otra firma de evento produce `REBUILD` con motivo y sin mutar el árbol. El código del handler sigue siendo Rust compilado. |
| Cambiar una condición `if` por una expresión del subconjunto que produzca `bool` y use rutas ya registradas en ese scope; cambiar el iterable de un `for` de primer nivel a otra señal registrada del mismo tipo `Signal<Vec<T>>`, reconciliando solo ese flujo. | Una condición o expresión que introduce una ruta no registrada requiere rebuild. Agregar/quitar `else` requiere rebuild porque la rama constructora está compilada. Cambiar `item` o `key` de `for` requiere rebuild porque la función de clave está compilada; también cambiar el iterable de un flujo anidado. Los cambios de cantidad, tipo, orden o ubicación de flujos requieren rebuild. |
| Agregar, quitar o reordenar nodos y componentes dentro de ramas/filas, incluso en plantillas de flujos anidados. Las instancias no afectadas conservan identidad por key. Props literales de componentes con constructor registrado y tipos convertibles se actualizan en caliente. En debug, `Signal::new(...)` dentro de `#[ui::component]` se reutiliza por índice y `TypeId` si la lista coincide; texto/caret y foco de editores internos se restauran por key cuando es posible. | Constructor/prop ausente o no convertible. Si cambia la cantidad o el tipo de señales locales, se remonta solo esa instancia y se informa `[nui-hot] componente <Nombre> remontado: <motivo>`. |
| Cambiar una ruta literal ya declarada de `Image`; se refrescan sus props y semánticas. | Referencia nueva no registrada o incompatible; una expresión dinámica o la eliminación de `Image.src` requiere rebuild. |
| Cambian bytes de un archivo bajo `<proyecto>/assets/` usado por `src` literal o `ImageSource::Asset(include_bytes!("…"))`; se actualizan las instancias vivas que registraron esa ruta. | Asset borrado, ilegible, fuera de `assets/`, symlink fuera del proyecto o mayor a 10 MiB: fallback a rebuild. |

Las plantillas anidadas mantienen registros independientes por rama y fila; las
filas se identifican por su `key` de dominio. Los nodos no afectados conservan
IDs y estado. La validación de IR, referencias, props requeridas y plantillas
de flujo ocurre antes de aplicar mutaciones; un error deja el árbol y el IR
baseline como estaban. Cualquier actualización en release requiere rebuild.

#### Identidad de vistas

El ID hot combina la ruta de archivo, la ruta de módulos/función contenedora y
el ordinal de `view!` dentro de esa función. Insertar líneas antes de una vista
no cambia su identidad. Si la herramienta detecta una cantidad distinta de
invocaciones en una función, o no puede resolver una identidad única, solicita
`REBUILD` antes de enviar una actualización.
