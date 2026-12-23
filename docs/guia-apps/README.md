# Guía para apps consumidoras de `ui`

Guía breve basada en la API pública presente en `ui/src`, `ui-macros/src` y
`engine/src` al **2026-12-08**. Los ejemplos completos, compilables desde el
workspace, están en [`ui/examples`](../../ui/examples/):

1. [`app_basica.rs`](../../ui/examples/app_basica.rs): `ui::app`, `view!`,
   `Signal`, `bind`, `action` y `#[ui::component]`.
2. [`estado_editores.rs`](../../ui/examples/estado_editores.rs):
   `TextField`, `TextArea`, `Scroll`, `grow` y `shrink`.
3. [`navegacion_persistencia.rs`](../../ui/examples/navegacion_persistencia.rs):
   `Navigator`, `Image`, accesibilidad y persistencia de un `Store`.
4. [`controles.rs`](../../ui/examples/controles.rs): `Switch`, `Slider`,
   `on_change`, teclado y colores para un tema oscuro.

Validación desde la raíz:

```bash
cargo build -p ui --examples --offline
cargo run -p ui --example app_basica
```

## Crear y arrancar una app

Para crear una app y abrirla con recarga:

```bash
nui new mi-app
cd mi-app
nui dev
```

Usa el motor del checkout desde el que se instaló `nui`. Para otro, ver
«Mover o compartir una app» en la [referencia de nui](../../tools/uidectl/README.md).

En escritorio, el punto de entrada mínimo puede delegar el loop al framework:

```rust,ignore
fn main() -> Result<(), engine::EngineError> {
    ui::app::run(
        ui::app::App::new("Mi app")
            .background("#10141E")
            .root(|ui| {
                let _vista = ui::view!(ui => Text {
                    key: "saludo",
                    text: "Hola"
                });
            }),
    )
}
```

`App::new`, `background`, `root`, `navigator`, `lazy`, `ui::app::run` y
`ui::app::config` están en `ui/src/app.rs`. `root` monta una vez dentro de un
`UiContext`; los nodos quedan retenidos y el motor recalcula layout al cambiar
la ventana. Para Android, el scaffold define `android_main` y llama al runner
del engine con `ui::app::config(App::new("Mi app").lazy(|app| ...))`. La
fábrica diferida es importante si el modelo inicializa persistencia:
`engine::storage_dir` necesita que el runner Android haya inyectado antes el
directorio de datos. El título de ventana se declara en el `App::new(...)`
exterior, antes de `.lazy(...)`.

Una app quieta no consume: sin cambios el loop duerme. En Android, mientras la
app está en segundo plano o su ventana todavía no se creó, no se piden frames y
las animaciones no despiertan el proceso; al volver siguen donde marca el reloj.
Una señal que cambia desde otro hilo con la app en reposo la despierta y repinta.

## Vistas declarativas

`ui::view!(ui => ...)` admite `Column`, `Row`, `Scroll`, `Text`, `Button`,
`TextField`, `TextArea`, `Checkbox`, `Switch`, `Slider`, `Image` y componentes
propios. Asigná `key` estables a los nodos para reconciliar cambios y habilitar
el hot reload. Las propiedades usan sintaxis de vista (por ejemplo
`font_size`, `grow`, `direction`), no nombres de métodos Rust.

### Tokens del tema en `view!`

Las props visuales pueden referenciar el `Theme` actual con `token(nombre)`:

```rust,ignore
Column {
    key: "tarjeta",
    padding: token(space_lg),
    radius: token(radius_md),
    background: token(surface),
    Text {
        key: "titulo",
        text: "Cuenta",
        font_size: token(font_size),
        color: token(on_surface),
    }
}
```

Los colores disponibles son `background`, `surface`, `on_surface`, `primary`,
`on_primary`, `secondary`, `on_secondary`, `error`, `focus_ring`,
`hover_overlay`, `pressed_overlay` y `disabled_overlay`. Para
`padding`/`margin`/`gap` se usan `space_sm`, `space_md` o `space_lg`; para
`radius`, `radius_sm` o `radius_md`; para `font_size`, `font_size`; y para
dimensiones (`width`, `height`, mínimos y máximos), `control_height`. El parser verifica en
compilación que el nombre exista y que su tipo coincida con la prop.

`view!` resuelve los tokens con el tema provisto por
`UiContext::with_context_store`; sin `Theme` en el store se usa `Theme::light()`.
Una actualización hot vuelve a resolver los tokens con el tema vigente y admite
cambios entre un token y un literal sin reemplazar el nodo. `ContextStore` no
notifica cambios por sí mismo, así que reemplazar el `Theme` en runtime no
repinta automáticamente: hace falta montar de nuevo o recibir otra
actualización hot.

### Estado reactivo: `bind` y `action`

`bind(ruta)` conecta una propiedad a un `engine::state::Signal<T>`; en campos
de texto el enlace es de ida y vuelta. En eventos generales como `on_click`,
`on_change` y `on_submit`, `action(ruta)` conecta una función o método sin
argumentos. Para métodos, la ruta receptora debe ser `Clone`: la macro clona
ese receptor al crear el callback. Los interceptores de bloque de editores
admiten llamadas con argumentos capturados y añaden el snapshot de evento;
se detallan en la sección de `TextField`/`TextArea`. Ejemplo:

```rust,ignore
Text {
    key: "estado",
    text: bind(modelo.mensaje)
}
Button {
    key: "actualizar",
    text: "Actualizar",
    on_click: action(modelo.actualizar)
}
```

`Switch` se controla con `checked: bind(modelo.habilitado)` y publica cada
cambio por `on_change: action(modelo.al_cambiar)`. `Slider` requiere
`value: bind(modelo.nivel)`, `min`, `max` y `label`; `step` es opcional. Ambos
reciben foco; el switch alterna con `Enter`/`Space`, y el slider responde a las
flechas y a `Home`/`End`, además de admitir puntero y toque. `on_change` se
notifica solo cuando cambia el valor. El ejemplo `controles.rs` contiene la
sintaxis completa.

Las notificaciones de señales se entregan al hilo UI durante el drenaje del
runtime; no hace falta polling. `if modelo.visible { ... } else { ... }` monta
y desmonta ramas reactivas. `for item in modelo.items, key = item.id { ... }`
reconcilia una lista por clave y preserva identidad de filas reordenadas.
Estas formas están probadas por `ui/tests/view_flow.rs` y
`ui/tests/view_flow_structure.rs`.

### Componentes propios

Marcá una función de montaje con `#[ui::component]`. Su primer parámetro es
`&mut UiContext<'_>`; cada prop tiene nombre y tipo. Las props sin default son
requeridas, `Option<T>` es opcional y `#[default(expr)]` define un valor por
defecto. La vista la invoca con el nombre de la función:

```rust,ignore
#[ui::component]
fn Etiqueta(
    ui: &mut ui::UiContext<'_>,
    texto: String,
    #[default(false)] importante: bool,
) -> engine::tree::WidgetId {
    let _ = importante;
    ui::view!(ui => Text { key: "texto", text: { texto } })
}

// Dentro de otra vista:
Etiqueta { key: "titulo", texto: "Cuenta" }
```

El macro genera el módulo de props y el punto de montaje consumido por
`view!`; la función no puede ser genérica ni `async`. Cada instancia tiene un
scope de ownership independiente. Para hot reload de componentes, los tipos
literales admitidos pueden cambiar y las instancias se validan en conjunto;
expresiones Rust nuevas y componentes sin constructor generado requieren
rebuild.

## Navegación

`ui::nav::Navigator` registra closures con
`route(nombre, |ui, parametro: String| ...)`, elige la ruta inicial con
`start`, y expone `push`, `push_with`, `pop` y `replace`. Pasalo a
`App::navigator(nav)`. `push_with` transporta un parámetro `String`; cada
página conserva su scope mientras queda debajo de la actual. Back de Android
y Escape usan `pop` antes de cerrar la app, cuando hay una página previa.
La transición entre páginas está desactivada por defecto y se puede activar
con `nav.transition(milliseconds)`.

Al hacer `push`, el editor enfocado de la página que se tapa recibe `blur` y se
cierra el teclado; su texto se conserva. Al volver, la página no recupera el foco:
si hace falta, enfocá el editor explícitamente. `push`, `pop` y `replace` se
pueden llamar desde `on_cleanup` o desde un `blur`. Contrato completo en
[`ui/README.md`](../../ui/README.md#foco-y-teclado-al-navegar).

## Layout: `Scroll`, `grow` y `shrink`

`Scroll` usa `direction: "vertical"` (por defecto) o `"horizontal"`. `grow`
y `shrink` son factores flex del hijo, por ejemplo:

```rust,ignore
Column {
    key: "pantalla",
    height: "100%",
    TextField { key: "filtro", placeholder: "Buscar" }
    Scroll {
        key: "resultados",
        direction: "vertical",
        grow: 1,
        shrink: 1,
        Text { key: "fila", text: "Resultado" }
    }
}
```

Un `Scroll` con `grow` recibe mínimo cero en el eje de crecimiento para poder
reducirse cuando se muestra el teclado o se achica la ventana. Es una regla de
layout útil, no una garantía de que cualquier jerarquía se adapte sin revisar
sus constraints.

## `Image`

`Image` admite `src` como ruta (`&str`/`String`/`PathBuf`) o como expresión
`ui::ImageSource::Asset(include_bytes!(...))` / `ImageSource::Bytes`. El
fit de `view!` es `"contain"`, `"cover"`, `"fill"` o `"none"`; se pueden fijar
`width`, `height`, `radius`, `placeholder` y `alt`. `radius` recorta tanto la
textura como el placeholder con esquinas redondeadas. La carga y decodificación se hacen
por el recurso de imagen del engine; el widget mantiene un placeholder ante
carga fallida. `image-processing` es una feature opcional para resize, crop,
rotate y thumbnail; no hace falta para mostrar una imagen.

## `TextField` y `TextArea`

Las contraseñas llevan `secure: true`, y los datos privados que se muestran
(códigos, tokens) `sensitive: true`; sin esa marca `nui dev` los guarda en disco
entre rebuilds. `secure` no enmascara los caracteres en pantalla. Detalle en
«Campos sensibles» de `ui/README.md`.

En `view!`, ambos aceptan `text: bind(...)`, `placeholder`, tamaño y estilo
tipográfico propio del editor: `font_size`, `weight` (alias
`font_weight`, con `"normal"`/`"regular"` o `"bold"`), `line_height`,
`text_align: "start" | "center" | "end"`, `color` y `placeholder_color`.
`background: "#00000000"` lo hace transparente; `border: 0` quita el grosor
del borde, y `padding: 0` quita el padding interno para alinear texto, caret,
selección y hit-testing con un `Text` normal. En `TextField`, un `background`
explícito también prevalece sobre los colores de foco, error y disabled; al
quitarlo se restauran los colores de estado del tema. En una `Column`, los
editores ocupan por defecto el ancho disponible; en una `Row` crecen para
ocupar el espacio restante. `width` explícito prevalece sobre ese valor
automático. Si una `Column` flex con `grow`/`shrink` contiene texto o editores
dentro de una `Row`, poné `min_width: 0` en esa columna para que el contenido
intrínseco pueda contraerse al ancho disponible. Eliminar una prop en hot
reload restaura el valor del montaje/tema.

`TextField` es de una línea y conserva `on_submit: action(...)` para el Enter
normal. `ime_action: "enter" | "done" | "next"` selecciona la acción anunciada
al teclado virtual; si se omite, `TextField` conserva su acción predeterminada
`"done"`. `"enter"` anuncia la tecla de retorno (`None` en el protocolo IME),
sin cambiar por sí sola el comportamiento de Enter de la app.

En ambos editores, `on_enter: action(...)` recibe un
`&ui::TextEditSnapshot` y debe devolver `bool`; `true` consume Enter y `false`
mantiene el comportamiento normal. Por ejemplo,
`on_enter: action(modelo.enter_bloque(bloque.id))` llama a
`fn enter_bloque(&self, id: u64, evento: &TextEditSnapshot) -> bool`.
En `TextField` el interceptor tiene precedencia sobre `on_submit`.
`TextArea` es multilínea: sin interceptor, Enter inserta un salto; con el
interceptor la app puede dividir el bloque en el caret. En Android el
interceptor también puede consumir `PerformEditorAction(None|Done|Next)` del
IME; sin callback, el área conserva su no-op de acción de editor. Un
commit IME terminado en LF, CRLF o CR se trata como Enter en ambas rutas
(legacy y Android): primero confirma el prefijo del commit —o el preedit
vigente si el payload solo trae el salto— y el callback recibe el texto/caret
confirmados. `Preedit`, incluso uno vacío que cancela composición, nunca
dispara `on_enter`. Si el callback devuelve `false` o no existe, `TextArea`
inserta el salto normal; `TextField` continúa a `on_submit`/`Next`. Los saltos
interiores de un commit siguen siendo texto normal. `on_backspace_at_start: action(...)` también
recibe `&TextEditSnapshot`; su resultado se descarta y la app decide si une o
elimina bloques. Solo se dispara con caret en cero y sin selección, incluso si
el control está vacío.

`on_change: action(...)` está disponible en `TextField` y `TextArea`. Con
`text: bind(...)`, primero se actualiza la señal enlazada y después se ejecuta
la acción sin argumentos. La app puede usarlo, por ejemplo, para convertir un
prefijo `## ` en un subtítulo.

Para enfocar un editor de `view!` sin retener el árbol, el modelo conserva una
`ui::EditorRef` y la vincula con `editor_ref: ref(modelo.editor)`. Una fila con
clave usa su referencia estable del item, por ejemplo
`editor_ref: ref(bloque.editor)` dentro de
`for bloque in modelo.bloques, key = bloque.id`. `EditorRef::focus()` solicita
foco; `set_text_and_caret(texto, caret)` reemplaza texto y fija el caret en
índice de caracteres; e
`is_focused()` consulta el estado de foco. Las solicitudes quedan en cola hasta
el siguiente frame en que el widget esté montado, así que también sirven para
una fila recién insertada. Se aplican en el orden en que se pidieron; si se pide
el foco de varios editores antes del frame, lo recibe el último que pueda.

Enfocar un editor lo deja a la vista, sin que la app calcule posiciones. Para
marcar un campo inválido basta con mostrar el mensaje y pedir el foco:

```rust
fn guardar(&self) {
    if !correo_valido(&self.correo.get()) {
        self.error_correo.set(true); // inserta el mensaje: cambia el layout
        self.ref_correo.focus();     // se muestra con la geometría nueva
    }
}
```

Sirve en cualquier orden, con el campo dentro de otro `Scroll` que está fuera de
la vista, con el teclado abierto y cuando la validación llega de una tarea
asíncrona. Pedir el foco del campo que ya lo tiene lo vuelve a mostrar. No se
mueve nada si el editor pierde el foco, se oculta o se desmonta antes del frame,
ni si el usuario o la app desplazan después uno de esos scrolls. Una vez pintado,
el contenido que llegue más tarde tampoco mueve la página. `focus()` no despierta
la ventana por sí solo: desde otro hilo, pedilo antes de cambiar la señal.

En hot reload, una ruta de acción se actualiza in situ solo si la app compilada
registró esa ruta con la firma adecuada para la prop. Cambiar a una acción o
firma no registrada produce `REBUILD` con motivo y no muta el árbol; hace falta
recompilar para incorporar handlers nuevos. Las condiciones `if` sobre
`Signal<bool>` sí son reactivas: si un toggle no cambia la vista, verificá que
la condición use la señal (y no un literal fijo como `if false`).

Los builders públicos `UiContext::text_field()` y `UiContext::text_area()`
exponen `.weight()`, `.line_height()`, `.text_align()`, `.background()` y
`.placeholder_color()`, además de sus opciones de padding. Sus callbacks
`.on_enter(...)` reciben `(&mut WidgetTree, &TextEditSnapshot) -> bool`
(`true` consume Enter; `false` conserva el comportamiento normal), y
`.on_backspace_at_start(...)` recibe `(&mut WidgetTree, &TextEditSnapshot)`.
Los handles permiten cambiar texto y caret de forma coordinada con
`set_text_and_caret(tree, text, caret)`, o actualizar selección/caret con
`set_selection(...)` y `set_caret(...)`; las posiciones son índices de
caracteres Unicode, no offsets de bytes UTF-8.

`TextFieldBuilder` también incluye `keyboard`, `input_filter`, `on_change` y
`on_submit`; `TextAreaBuilder` incluye `height`, `auto_height`, `min_height`,
`max_height` y `on_change`. Los builders de editores necesitan un
`ContextStore`; el montaje gestionado por `ui::app` prepara ese contexto para
sus propias vistas. En Android la evitación externa del teclado revela la
línea del caret del editor enfocado dentro de su `Scroll` ancestro, y reevalúa
el objetivo cuando cambian foco, caret o inset. El `TextArea` además conserva
su autoscroll interno. Verificá especialmente títulos y últimos párrafos en
un dispositivo antes de depender de ese comportamiento.

Solo el editor con foco desplaza los `Scroll` que lo contienen. Cambiar el
texto, el cursor o la selección de otro editor (por ejemplo, al llegar una
respuesta del servidor) ajusta su scroll interno y no mueve la página. Para
llevar la página a un editor, enfocalo o pedilo con `ensure_rect_visible`.

### Atajos globales antes de los editores

`WidgetTree::set_on_key` y `add_key_handler` pertenecen al despacho del widget
enfocado. En un editor, su handler interno se ejecuta antes que el handler
aditivo de la app; además, las teclas distintas de `Tab` no burbujean a la
raíz. Para combinaciones que deban ganarle al editor, registrá el hook global
`WidgetTree::set_on_pre_dispatch_key`:

```rust,ignore
tree.set_on_pre_dispatch_key(Box::new(move |tree, evento| {
    if evento.key.modifiers.alt
        && engine::keyboard::physical_shortcut_key(evento.physical_key)
            == Some(engine::EngineKey::Character('e'))
    {
        alternar_modo();
        true // consumida: no se llama route_key ni se modifica el editor
    } else {
        false // continúa el despacho normal al foco
    }
}));
```

La firma exacta es
`WidgetTree::set_on_pre_dispatch_key(&mut self, PreDispatchKeyHandler)`, donde
`PreDispatchKeyHandler` es
`Box<dyn FnMut(&mut WidgetTree, &PreDispatchKeyInfo) -> bool>`.
`PreDispatchKeyInfo` tiene `key: KeyInfo` y `physical_key: PhysicalKey`.
Ambos tipos físicos se reexportan desde `engine::keyboard`, sin agregar una
dependencia directa de winit al consumidor:

```rust,ignore
use engine::keyboard::{KeyCode, PhysicalKey, PreDispatchKeyInfo};

let evento = PreDispatchKeyInfo::new(
    key_info,
    PhysicalKey::Code(KeyCode::KeyE),
);
```

`PreDispatchKeyInfo::new(key, physical_key)` es un atajo opcional para
construir el valor. `WidgetTree::invoke_pre_dispatch_key(&PreDispatchKeyInfo)
-> bool` expone el mismo paso para integraciones con un bucle de eventos
propio.

En la ruta normal de ventana, el orden es: pulsación no sintética →
`KeyInfo`/tecla física → hook global → `route_key` → editor enfocado. Retornar
`true` consume la pulsación completa antes del editor; retornar `false` deja
intacto el ruteo actual. El hook sigue registrado al cambiar la raíz y otra
llamada lo reemplaza. Solo recibe eventos `Pressed` admitidos por el
traductor: releases y pulsaciones sintéticas no llegan. La repetición conserva
la política existente de plataforma. Las teclas muertas de macOS pueden
producir `KeyInfo.key = Other` o un carácter lógico alterno: para atajos
Option/Alt de letras o dígitos, compará
`physical_shortcut_key(evento.physical_key)`. Las teclas nombradas se conservan
en `KeyInfo`. Eventos `WindowEvent::Ime` y commits/preedit no pasan por el
hook y siguen su despacho IME independiente.

El motor entrega `physical_key` y modificadores según lo que reporta winit. En
Android, Ctrl/Alt y el código físico dependen del teclado y del backend que los
reporte; la API no sintetiza modificadores ausentes. Para conservar la
edición, el hook debe retornar `false` para combinaciones no reconocidas.

En Android 11 o posterior, si el usuario cierra el teclado virtual, el editor
conserva el foco pero `WidgetTree::ime_active()` pasa a `None`: el teclado no
vuelve a abrirse al regresar de Home, al cambiar el texto ni al bloquear y
desbloquear el editor. Lo abren un toque, un foco nuevo o
`WidgetTree::set_ime_active(id, true)`. Si estaba abierto al salir de la app, se
abre al volver. La app no tiene que hacer nada.

## Persistencia de `Store`

`engine::state::persistence` ofrece `file_codec`, `persist_fallible` y
`persist_fallible_with_options`. El codec deja el formato en manos de la app;
por ejemplo, el ejemplo compilable usa texto UTF-8, sin agregar crates. La
implementación de producción debouncea cambios, escribe en un worker con
reemplazo atómico, fuerza flush en suspensión/salida y archiva como
`.corrupt-<timestamp>` los archivos que `decode` declara corruptos. Ante otros
errores de lectura conserva el original y rechaza los guardados.
`flush_with_timeout` informa el resultado del guardado. `persist_fallible` distingue ausencia
de datos (`Ok(None)`) de error y acepta un `ErrorHook`.

Conservá el `PersistHandle` si necesitás desconectar luego con `detach()`:
soltar el handle por sí solo no cancela la suscripción retenida por el engine.
`detach()` descarta lo que falte guardar; `detach_and_save()` lo conserva sin
esperar al disco. En una pantalla, `ui.scope().own_persist(handle)` conserva el
último estado al cerrarla, y al reabrirla se parte de él aunque el archivo
todavía no se haya escrito. Para descartar (p. ej. un borrador cancelado), usá
`own_persist_with(handle, PersistOnDismount::Discard)`.
En Android, conectá persistencia dentro de la fábrica de
`App::new("Mi app").lazy(...)`, no antes del arranque del runner. Las funciones
`config_lazy` y `run_lazy` se conservan por compatibilidad y usan el título
predeterminado `"UI Engine"`.

## Hot reload con `nui dev`

Desde la raíz de este checkout, instalá/actualizá `nui` sin red y ejecutá en
debug:

```bash
cargo install --path tools/uidectl --bin nui --locked --offline
cd mi-app
nui dev                          # escritorio
nui dev android                  # el único emulador abierto
nui dev android --device <ID>    # un dispositivo concreto
```

Por defecto se vigila el código de la app; `--watch-deps` incluye dependencias
locales. Los cambios compatibles dentro de `view!` se aplican sin recompilar
y conservan estado. Los cambios de Rust fuera de la vista, expresiones nuevas
no representables en la IR o casos no compatibles disparan rebuild/restart.
Para componentes propios se soportan en caliente cambios de props literales,
altas, bajas y reordenamientos cuando cada instancia tiene constructor; las
expresiones nuevas, componentes sin constructor y ciertos cambios de
componentes dentro de `if`/`for` siguen requiriendo rebuild. Un revert del
fuente al último `view!` compilado vuelve a enviar la IR compilada a la app.
Las mejoras de `nui dev` para Android dependen del manifest debug con permiso
INTERNET que añade `nui new`; no agregues ese permiso al manifest release
solo para hot reload.

Cada instancia conserva lo suyo: dos `Direccion` con `key` distinta, las filas
de un `for` con clave propia y las páginas abiertas con la misma ruta no se
mezclan. Si montás a mano el mismo componente varias veces, dale una clave a
cada uno:

```rust
for tipo in ["entrega", "facturacion"] {
    ui.with_key(tipo, |ui| Direccion::mount(ui, props(tipo)))?;
}
```

Sin esa clave las instancias son indistinguibles y, al reconstruirse, empiezan
vacías en lugar de recibir el contenido de otra.

## Accesibilidad: lo disponible y sus límites

La semántica se declara en `view!` con `a11y_label`; una imagen informativa
debe tener `alt` (sin `alt` ni `a11y_label` queda fuera del árbol semántico).
`Text`, `Button`, `Checkbox`, `Switch`, `Slider`, editores, `Image` y `Scroll`
se proyectan con roles semánticos; Slider expone valor, límites, paso y
acciones de incremento/decremento, y Scroll expone métricas y acciones de
desplazamiento. La
dependencia `ui` ofrece la feature `a11y-android`, que activa el adaptador
AccessKit de Android; `ui::app` instala el handle de semántica para sus vistas.
Los bounds ya se publican en píxeles físicos en macOS y Android, y el scroll
usa las posiciones absolutas y puede revelar los hijos enfocados.

Esto es avance verificable, **no accesibilidad completa**: R06 sigue pendiente
de auditoría y cobertura completa de atributos, roles, acciones, foco y QA
por plataforma/consumidor. Validá con VoiceOver y TalkBack en los dispositivos
objetivo y no supongas que un control no documentado tiene semántica completa.

## Tests headless y fase post-layout

`WidgetTree::compute_layout` calcula geometría pero no despacha los hooks
post-layout. El runner del engine invoca `WidgetTree::run_post_layout_hooks()`
después de cada layout que corrió y antes de construir la escena. Un test que
monta una vista sobre un árbol propio debe replicar explícitamente ese paso.
Para cada frame que modifica estado reactivo o foco:

```rust,ignore
let _ = engine::state::binding::drain_ui(&runtime, &mut tree);
ui::focus::apply_pending(&mut tree); // solo si se prueban solicitudes de foco
if tree.compute_layout(root, viewport) {
    let _hooks = tree.run_post_layout_hooks();
}
```

`viewport` usa `engine::taffy::Size<f32>`. Ejecutá las aserciones que dependan
de posiciones después de `run_post_layout_hooks()`. Si el despacho deja el
árbol necesitando layout, repetí layout y post-layout; el runner real programa
un redraw acotado para completar ese asentamiento.

## Fuentes de verificación de API

- `ui/src/app.rs`, `ui/src/nav.rs`, `ui/src/image.rs`:
  arranque, navegación e imágenes.
- `ui/src/lib.rs`, `ui/src/ui_context.rs`, `ui/src/builders/`:
  exports, contexto y builders.
- `ui-macros/src/lib.rs` y `ui-view/src/ir.rs`:
  sintaxis, propiedades admitidas, `bind`, `action` y `#[ui::component]`.
- `engine/src/state/persistence.rs`, `engine/src/storage.rs`:
  codec, persistencia y directorio por plataforma.
- `engine/src/semantics.rs`, `engine/src/app.rs`:
  modelo semántico y proyección.

Los ejemplos enlazados arriba se compilan en la validación de
`cargo build -p ui --examples --release --offline`.
