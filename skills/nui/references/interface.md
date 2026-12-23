# Interfaz: controles, medidas y colores

- [Sintaxis de `view!`](#sintaxis-de-view)
- [Controles](#controles)
- [Medidas y disposición](#medidas-y-disposición)
- [Colores y tema](#colores-y-tema)
- [Imágenes](#imágenes)
- [Componentes propios](#componentes-propios)
- [Tamaños de pantalla](#tamaños-de-pantalla)

## Sintaxis de `view!`

```rust
struct Perfil {
    nombre: Signal<String>,
    editando: Signal<bool>,
}

impl Perfil {
    fn editar(&self) {
        self.editando.set(true);
    }
}

fn perfil(ui: &mut UiContext<'_>, perfil: &Rc<Perfil>) {
    let version = env!("CARGO_PKG_VERSION");
    let _ = ui::view!(ui => Column {
        key: "perfil",
        width: "100%",
        padding: 20,
        gap: 12,
        Text { key: "nombre", text: bind(perfil.nombre), font_size: 22 }
        Text { key: "version", text: { format!("Versión {version}") } }
        if perfil.editando {
            TextField { key: "campo", text: bind(perfil.nombre) }
        } else {
            Button { key: "editar", text: "Editar", on_click: action(perfil.editar) }
        }
    });
}
```

- Una sola raíz. Primero las propiedades, separadas por coma; después los hijos.
- `key` es obligatoria y única dentro de la vista. Usá nombres fijos: identifican el
  control para hot reload y restauración.
- Valores: literal, `"#RRGGBB"` o `"#RRGGBBAA"`, `token(nombre)`, `bind(señal)`,
  `action(objeto.método)` y `{ expresión }`.
- `{ expresión }` se calcula **una vez**, al montar. Para que cambie, `bind`. Dentro de un
  `for` no puede llamar a tus funciones ([listas](state.md#listas)).
- `if` pide una `Signal<bool>` (o un campo que lo sea). El cuerpo tiene **un** nodo.
- `action` clona el receptor: el modelo es `Clone` o está en un `Rc`.
- Dentro de `{ }` escribí `modelo.clone()`, no `Rc::clone(&modelo)`: no compila.

## Controles

| Control | Propias | Hijos |
|---|---|---|
| `Column`, `Row` | `gap`, `align`, `justify`, `wrap`, `on_click`, `on_back` (solo en la raíz) | Sí |
| `Scroll` | `direction`, `gap`, `align`, `justify`, `wrap`, `restore`, `on_back` | Sí |
| `Text` | `text`, `max_lines` | No |
| `Button` | `text`, `on_click` | No |
| `TextField` | `text`, `placeholder`, `placeholder_color`, `ime_action`, `on_submit`, `on_enter`, `on_change`, `on_backspace_at_start`, `editor_ref`, `secure`, `sensitive`, `restore`, `restore_focus` | No |
| `TextArea` | Las de `TextField` sin `ime_action` ni `on_submit` | No |
| `Checkbox` | `label`, `checked`, `on_change`, `check_color` | No |
| `Switch` | `label`, `checked`, `on_change` | No |
| `Slider` | `label`, `value`, `min`, `max`, `step`, `on_change` | No |
| `Image` | `src`, `fit`, `placeholder`, `alt` | No |

En todos: `background`, `color`, `radius`, `padding`, `margin`, `width`, `height`,
`min_width`, `max_width`, `min_height`, `max_height`, `grow`, `shrink`, `font_size`,
`weight`, `line_height`, `text_align`, `border`, `border_color`, `opacity`,
`align_self`, `a11y_label`.

La lista sale de `MOTOR/ui-view/src/ir.rs` (`Kind::allows`). Una propiedad que no
está ahí no compila.

```rust
struct Ajustes {
    avisos: Signal<bool>,
    volumen: Signal<f32>,
    notas: Signal<String>,
}

impl Ajustes {
    fn cambio(&self) {
        println!("avisos: {}", self.avisos.get());
    }
}

fn ajustes(ui: &mut UiContext<'_>, ajustes: &Rc<Ajustes>) {
    let _ = ui::view!(ui => Scroll {
        key: "ajustes",
        height: "100%",
        padding: 20,
        gap: 16,
        Switch {
            key: "avisos",
            label: "Recibir avisos",
            checked: bind(ajustes.avisos),
            on_change: action(ajustes.cambio)
        }
        Slider {
            key: "volumen",
            label: "Volumen",
            value: bind(ajustes.volumen),
            min: 0,
            max: 100,
            step: 5
        }
        TextArea { key: "notas", text: bind(ajustes.notas), placeholder: "Notas", height: 120 }
    });
}
```

Un contenedor con `on_click` funciona como botón con contenido propio.

## Medidas y disposición

- Es flexbox. `Column` apila hacia abajo y `Row` hacia el costado. No hay grilla.
- Medidas: número (píxeles lógicos), `"100%"` o `"auto"`.
- `padding` y `margin` son iguales en los cuatro lados. Para un lado solo, usá un
  contenedor o `gap`.
- `align` (eje cruzado): `start`, `center`, `end`, `stretch`. `justify` (eje
  principal): `start`, `center`, `end`, `between`.
- `grow: 1` ocupa el espacio que sobra.
- `Scroll` necesita un alto limitado: `grow: 1` dentro de una `Column` con
  `height: "100%"`. Sin eso crece con su contenido y no se desplaza.
- Texto que se sale de una `Row`: `min_width: 0` y `grow: 1` en la columna que lo
  contiene.
- `font_size`, `weight` y `color` no se heredan: ponelos en cada `Text`.
- `background` en un `Text` no hace nada: envolvelo en una `Column`.

## Colores y tema

Los colores del tema se piden con `token(…)`:

```rust
#[ui::component]
fn Tarjeta(ui: &mut UiContext<'_>, titulo: String, detalle: String) -> WidgetId {
    ui::view!(ui => Column {
        key: "tarjeta",
        width: "100%",
        padding: token(space_lg),
        gap: 8,
        radius: token(radius_md),
        background: token(surface),
        Text { key: "titulo", text: { titulo }, color: token(on_surface), weight: "bold" }
        Text { key: "detalle", text: { detalle }, color: token(on_surface) }
    })
}

fn inicio(ui: &mut UiContext<'_>) {
    // El tema vale para lo que se monta después, en esta página y en las demás.
    if let Some(contexto) = ui.context_store() {
        contexto.provide(ui::theme::Theme::dark());
    }
    let _ = ui::view!(ui => Column {
        key: "inicio",
        padding: 20,
        Tarjeta { key: "pedidos", titulo: "Pedidos", detalle: "3 pendientes" }
    });
}
```

- Colores: `background`, `surface`, `on_surface`, `primary`, `on_primary`,
  `secondary`, `on_secondary`, `error`, `focus_ring`, `hover_overlay`,
  `pressed_overlay`, `disabled_overlay`. Medidas: `space_sm|md|lg` en `padding` y
  `margin`, `radius_sm|md` en `radius`, `font_size`, y `control_height` en `width` y
  `height`.
- `token` **no compila** en `gap`, en `min_*` y `max_*`, ni en `background` y `radius` de
  un `Button`. El botón ya usa los colores del tema si no le ponés ninguno.
- Sin un tema en el contexto se usa el claro. Los botones y campos lo toman al
  montarse.
- Cambiar el tema con la app abierta no repinta lo que ya está montado. Para un modo
  oscuro elegible, guardá la preferencia y volvé a montar las páginas
  (`nav.reset_to("inicio")`).
- Con colores fijos, un color de marca va en una constante de `tema.rs` y se usa
  como `background: { MARCA }`.

## Imágenes

```rust
fn foto(ui: &mut UiContext<'_>, archivo: std::path::PathBuf) {
    let _ = ui::view!(ui => Image {
        key: "foto",
        src: { archivo },
        width: 160,
        height: 120,
        fit: "cover",
        radius: 12,
        placeholder: "#1A2233",
        alt: "Foto del producto"
    });
}
```

- Para que viaje dentro de la app:
  `src: { ui::ImageSource::Asset(include_bytes!("../assets/logo.png")) }`. Es lo que
  corresponde en Android.
- `src: "assets/logo.png"` lee el archivo de la carpeta desde la que se ejecuta:
  sirve para desarrollar, no para distribuir.
- Dale siempre `width` y `height`. `fit`: `contain`, `cover`, `fill`, `none`.
- No descarga de Internet: bajá los bytes con un [`Resource`](async.md) y pasalos con
  `ImageSource::Bytes`.

## Componentes propios

`Tarjeta`, arriba, es uno. Reglas:

- `#[ui::component]`, primer parámetro `&mut UiContext<'_>`, devuelve `WidgetId`. Sin
  genéricos ni `async`.
- Los tipos de las propiedades llevan la **ruta completa**:
  `std::rc::Rc<crate::ui::Modelo>`. Con `Rc<Modelo>` no compila («cannot find type»).
- `Option<T>` es opcional. `#[default(expresión)]` da un valor por defecto. El resto es
  obligatorio.
- Un número para una propiedad `f32` va entre llaves: `tamano: { 28.0 }`. Sin ellas,
  `28.0` se toma como entero y no compila.
- Se usa como un control más, con su `key`, y sus propiedades se calculan una vez. Para
  que algo cambie, pasá la `Signal`.

```rust
#[ui::component]
fn Precio(
    ui: &mut UiContext<'_>,
    importe: engine::state::Signal<String>,
    moneda: Option<String>,
    #[default(18.0)] tamano: f32,
) -> WidgetId {
    let moneda = moneda.unwrap_or_else(|| "$".to_owned());
    ui::view!(ui => Row {
        key: "precio",
        gap: 4,
        Text { key: "moneda", text: { moneda }, font_size: { tamano } }
        Text { key: "importe", text: bind(importe), font_size: { tamano } }
    })
}

fn total(ui: &mut UiContext<'_>, importe: &Signal<String>) {
    let _ = ui::view!(ui => Column {
        key: "total",
        Precio { key: "precio", importe: { importe.clone() }, tamano: { 28.0 } }
    });
}
```

## Tamaños de pantalla

- `width: "100%"` con `max_width: 480`, dentro de una `Column` con `align: "center"`,
  sirve para teléfono y escritorio.
- `wrap: "wrap"` en una `Row` pasa a otra línea lo que no entra.
- Poné la página dentro de un `Scroll`: en pantallas bajas, o con el teclado abierto, el
  contenido sigue accesible.
- No hay consultas de tamaño en `view!`.
