# Estado

- [`Signal`](#signal)
- [`Computed`](#computed)
- [`Effect` y suscripciones](#effect-y-suscripciones)
- [`Store`](#store)
- [Listas](#listas)
- [Compartir estado](#compartir-estado)
- [Vida de cada cosa](#vida-de-cada-cosa)

## `Signal`

Un valor que avisa cuando cambia. `T` necesita `Clone + PartialEq + Send + Sync`.

| Método | Hace |
|---|---|
| `get()` | Copia el valor |
| `with(\|v\| …)` | Lo lee sin copiarlo |
| `set(v)` | Lo reemplaza. Si es igual, no avisa |
| `update(\|v\| …)` | Lo modifica en el lugar |

`set` cambia el valor en el acto y la pantalla en el próximo cuadro. Se puede llamar
desde otro hilo. Si hay varios cambios antes del cuadro, la pantalla muestra el
último: no es una cola de eventos.

Clonar una `Signal` no copia el valor: es otra referencia a la misma.

## `Computed`

Un valor derivado que se recalcula solo cuando cambia algo que leyó.

```rust
struct Carrito {
    cantidad: Signal<u32>,
    total: Signal<String>,
    _total: Computed<String>,
}

impl Carrito {
    fn nuevo(precio: u32) -> Self {
        let cantidad = Signal::new(1);
        let leida = cantidad.clone();
        let total = Computed::new(move || format!("$ {}", leida.get() * precio));
        Self {
            cantidad,
            total: total.signal().clone(),
            _total: total,
        }
    }
}
```

- **Guardá el `Computed`.** Si se suelta, su señal deja de actualizarse, sin error. Por
  eso `Carrito` tiene `_total`. Crear uno en la función que monta la página y enlazar
  solo su `signal()` es un fallo común.
- La función es `Send + Sync`: capturá clones de señales, nunca `Rc`, el árbol ni el
  `Scope`.
- Un `Computed` que depende de otro se actualiza un cuadro después. No leas `get()`
  enseguida de un `set` esperando el valor nuevo.
- No escribas señales dentro de un `Computed`.

## `Effect` y suscripciones

`Effect::new(|| …)` se ejecuta cuando cambia algo que lee. Es para efectos externos:
registrar, avisar a otra biblioteca. También hay que guardarlo.

- Para mostrar un dato no hace falta: usá `bind`.
- No dispares pagos ni envíos desde un `Effect`: puede ejecutarse más de una vez.
- No escribas la misma señal que lee.

## `Store`

Para un estado con varios campos que cambian juntos, o que se guarda en disco.
`dispatch` hace un cambio y avisa una vez:

```rust
#[derive(Clone, PartialEq)]
struct Preferencias {
    moneda: String,
    oscuro: bool,
}

fn cambiar_moneda(preferencias: &Store<Preferencias>, moneda: &str) {
    let moneda = moneda.to_owned();
    preferencias.dispatch(|actual| actual.moneda = moneda);
}

fn moneda(preferencias: &Store<Preferencias>) -> String {
    preferencias.with(|actual| actual.moneda.clone())
}
```

Se guarda con [`persist_fallible`](persistence.md).

## Listas

`for elemento in modelo.señal, key = …`, con una `Signal<Vec<T>>`. El cuerpo es un
nodo.

**En release, una fila que conserva su clave no se vuelve a dibujar aunque cambie el
dato.** En debug sí, por el hot reload: el error se ve recién en la versión final. Hay
dos formas correctas.

**1. El dato completo como clave**, para filas que solo muestran. Si cambia algo, la
fila se reemplaza:

```rust
#[derive(Clone, PartialEq, Eq, Hash)]
struct Tarea {
    id: u32,
    titulo: String,
}

struct Tareas {
    todas: Signal<Vec<Tarea>>,
}

impl Tareas {
    fn abrir(&self, id: u32) {
        println!("tarea {id}");
    }
}

fn tareas(ui: &mut UiContext<'_>, tareas: &Rc<Tareas>) {
    let _ = ui::view!(ui => Column {
        key: "tareas",
        gap: 8,
        for tarea in tareas.todas, key = tarea.clone() {
            Row {
                key: "fila",
                on_click: action(tareas.abrir(tarea.id)),
                Text { key: "titulo", text: { tarea.titulo.clone() } }
            }
        }
    });
}
```

**Dentro de un `for`, `{ expresión }` no puede llamar a tus funciones.** En debug la fila
se interpreta: compila, y al abrir muestra `Error de vista (debug)… falta text válido`.
Valen los campos del elemento, `format!`, `if` y métodos como `clone`, `to_string`,
`to_uppercase` y `trim`. Para lo demás, dejá el texto ya hecho en un campo:

```rust
#[derive(Clone, PartialEq, Eq, Hash)]
struct Fila {
    id: u32,
    precio: String, // "$ 1.200", hecho al armar la lista
}

fn precios(ui: &mut UiContext<'_>, filas: Signal<Vec<Fila>>) {
    let _ = ui::view!(ui => Column {
        key: "precios",
        for fila in filas, key = fila.clone() {
            Text { key: "precio", text: { fila.precio.clone() } }
        }
    });
}
```

Con campos `f32`, que no son `Hash`, la clave es una tupla con lo que se muestra:
`key = (tarea.id, tarea.precio.to_bits())`.

**2. Señales dentro del elemento**, para filas con controles o que cambian mucho. La
fila sigue siendo la misma y conserva el foco. La clave es el identificador:

```rust
struct Pendiente {
    id: u32,
    titulo: Signal<String>,
    hecha: Signal<bool>,
}

impl PartialEq for Pendiente {
    fn eq(&self, otra: &Self) -> bool {
        self.id == otra.id
    }
}

struct Pendientes {
    todos: Signal<Vec<Arc<Pendiente>>>,
}

fn pendientes(ui: &mut UiContext<'_>, lista: &Rc<Pendientes>) {
    let _ = ui::view!(ui => Column {
        key: "pendientes",
        for pendiente in lista.todos, key = pendiente.id {
            Row {
                key: "fila",
                gap: 8,
                Checkbox { key: "hecha", label: "Hecha", checked: bind(pendiente.hecha) }
                TextField { key: "titulo", text: bind(pendiente.titulo) }
            }
        }
    });
}
```

- Dos claves iguales hacen fallar la app. El identificador sale del dato, nunca de la
  posición.
- `for` mantiene montadas todas las filas. Con más de unos cientos, paginá, o usá
  `ui::VirtualList` a mano (`MOTOR/ui/src/virtual_list.rs`): no está en `view!`.
- Para recordar el desplazamiento al reabrir hace falta una clave entera o
  `StableKey` ([persistence.md](persistence.md#recuperar-la-pantalla)). Con la forma 1
  vuelve la posición, no la fila.

## Compartir estado

Pasá un `Rc<Modelo>` a cada página al registrar las rutas. Es lo que hace
`examples/navegacion`. Una variable global sobrevive al cierre de la ventana en
Android y se mezcla entre cuentas: evitala.

`engine::state::Context` guarda valores por tipo (`insert`, `get`) y `ui::ContextStore`
los hereda por la interfaz (`provide`, `resolve`). Ninguno avisa cuando cambia. Para
una app común alcanza el `Rc`.

## Vida de cada cosa

Cada página tiene un `Scope`, `ui.scope()`. Al cerrarla, libera lo que se le entregó:

| Método | Al cerrar la página |
|---|---|
| `own_task(handle)` | Cancela la tarea |
| `own_persist(handle)` | Guarda lo pendiente y desconecta |
| `own_subscription(sub)` | Quita la suscripción |
| `on_cleanup(\|\| …)` | Ejecuta la función |

Lo que creó `view!` se libera solo. No guardes un `WidgetId` como identidad: deja de
valer al desmontar.
