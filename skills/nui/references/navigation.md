# Navegación

`examples/navegacion` es una app completa con tres secciones, detalle y BACK.

```rust
struct Tienda {
    nav: Navigator,
}

impl Tienda {
    fn ver(&self, id: u32) {
        self.nav.push_with("producto", id.to_string());
    }

    fn volver(&self) {
        self.nav.pop();
    }
}

pub fn demo_config() -> EngineConfig {
    let nav = Navigator::new();
    let tienda = Rc::new(Tienda { nav: nav.clone() });
    let para_detalle = Rc::clone(&tienda);
    nav.route("inicio", move |ui, _| inicio(ui, &tienda));
    nav.route("producto", move |ui, id| producto(ui, &para_detalle, &id));
    nav.start("inicio");
    ui::app::config(App::new("Tienda").navigator(nav))
}

fn inicio(ui: &mut UiContext<'_>, tienda: &Rc<Tienda>) {
    let _ = ui::view!(ui => Column {
        key: "inicio",
        Button { key: "ver", text: "Ver el producto 7", on_click: action(tienda.ver(7)) }
    });
}

fn producto(ui: &mut UiContext<'_>, tienda: &Rc<Tienda>, parametro: &str) {
    let titulo = match parametro.parse::<u32>() {
        Ok(id) => format!("Producto {id}"),
        Err(_) => "Producto no encontrado".to_owned(),
    };
    let _ = ui::view!(ui => Column {
        key: "producto",
        Text { key: "titulo", text: { titulo } }
        Button { key: "volver", text: "Volver", on_click: action(tienda.volver) }
    });
}
```

| Método | Hace |
|---|---|
| `push(ruta)` | Abre encima. La de abajo sigue viva, con su estado |
| `push_with(ruta, texto)` | Igual, con un parámetro `String` |
| `pop()` | Vuelve. `false` si no hay adónde |
| `replace(ruta)` | Cambia la actual. Para barras de secciones |
| `reset_to(ruta)` | Cierra todas y deja una |
| `switch_session(ruta, limpiar, entrar)` | Cambio de cuenta (abajo) |
| `current()` | Nombre de la ruta visible |
| `transition(ms)` | Activa la transición, apagada por defecto |

- Registrá todas las rutas antes de `start`.
- Las rutas se ejecutan al abrir la página, no antes. Cada apertura es una página nueva.
- El parámetro es texto y puede venir de una restauración: validalo siempre. Nunca
  pongas un token ni datos personales.
- Si guardás el `Navigator` en el modelo, no lo metas en un `Computed` ni en otro hilo:
  es del hilo de la interfaz.

## Volver

BACK de Android y Escape en escritorio cierran primero el teclado, después llaman a
`pop`, y en la última página salen de la app. No hay que escribir nada.

Para interceptarlo, por ejemplo con cambios sin guardar, `on_back` en la raíz de la
página, con un método que devuelve `bool`: `true` lo consume.

## Rutas privadas

No hay permisos por ruta. Comprobá la sesión al montar la página y, si no hay, mostrá
el ingreso sin pedir datos. Proteger la pantalla no protege los datos: eso lo hace el
servidor.

## Cambio de cuenta

Para entrar o salir usá `switch_session`, no `replace`:

```rust
struct Sesion {
    nav: Navigator,
    nombre: Signal<String>,
    pedidos: Resource<Vec<String>, String>,
}

impl Sesion {
    fn salir(self: &Rc<Self>) {
        let sale = Rc::clone(self);
        let aceptado = self.nav.switch_session(
            "ingreso",
            move || {
                sale.nombre.set(String::new());
                sale.pedidos.reset();
            },
            || {},
        );
        if !aceptado {
            eprintln!("la ruta no existe o la app se está cerrando");
        }
    }
}
```

Cierra todas las páginas, ejecuta `limpiar`, espera a que los derivados reaccionen,
ejecuta `entrar` y abre la ruta. La cuenta nueva no ve ningún cuadro con datos de la
anterior, **si `limpiar` borró todo**: el motor no conoce lo que guarda la app. Lo más
seguro es un modelo por cuenta, que se suelta entero.

- Borrá las credenciales guardadas **antes** de llamar.
- Si algo falla, abre la ruta inicial y `switch_failure()` da el motivo. Esa ruta no debe
  mostrar datos.
- Cerrá antes la sesión de tareas de la cuenta que sale, con
  `close(Duration::ZERO)`. Si no, una respuesta tardía puede llegar después.
