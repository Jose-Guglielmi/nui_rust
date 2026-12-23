# Tareas y servidor

El hilo de la interfaz no espera nunca. Lo que tarda va en un `Resource`: corre en un
grupo limitado de hilos y publica el resultado en una señal.

```rust
type Pedidos = Resource<Vec<String>, String>;

struct Pagina {
    pedidos: Pedidos,
    aviso: Signal<String>,
    cargando: Signal<bool>,
    texto: Signal<String>,
    scope: Scope,
    _derivados: (Computed<bool>, Computed<String>),
}

/// Reemplazá el cuerpo por tu cliente HTTP, con un tiempo límite propio.
fn traer_pedidos(token: &CancelToken) -> Result<Vec<String>, String> {
    if token.is_cancelled() {
        return Err("cancelado".to_owned());
    }
    Ok(vec!["Pedido 1".to_owned()])
}

impl Pagina {
    fn nueva(scope: Scope) -> Self {
        let pedidos = Pedidos::new();
        let leidos = pedidos.clone();
        let cargando = Computed::new(move || leidos.is_loading());
        let leidos = pedidos.clone();
        let texto = Computed::new(move || match leidos.snapshot_with_failure() {
            (_, Some(TaskFailure::TimedOut)) => "El servidor no respondió.".to_owned(),
            (_, Some(_)) => "No se pudo completar.".to_owned(),
            (ResourceState::Failed(motivo), _) => motivo,
            (ResourceState::Ready(pedidos), _) => format!("{} pedidos", pedidos.len()),
            _ => String::new(),
        });
        Self {
            pedidos,
            aviso: Signal::new(String::new()),
            cargando: cargando.signal().clone(),
            texto: texto.signal().clone(),
            scope,
            _derivados: (cargando, texto),
        }
    }

    fn cargar(&self) {
        if self.pedidos.is_loading() {
            return;
        }
        let opciones = TaskOptions {
            deadline: Some(Duration::from_secs(10)),
            ..TaskOptions::default()
        };
        match self.pedidos.load_cancellable(opciones, traer_pedidos) {
            // Se cancela sola si la persona sale de la página.
            Admission::Accepted(tarea) | Admission::Replaced(tarea) => {
                let _ = self.scope.own_task(tarea);
                self.aviso.set(String::new());
            }
            Admission::Rejected(_) => {
                self.aviso.set("Hay demasiadas tareas. Probá de nuevo.".to_owned());
            }
        }
    }

    fn cancelar(&self) {
        let _ = self.pedidos.cancel();
    }
}

fn pagina(ui: &mut UiContext<'_>) {
    let pagina = Rc::new(Pagina::nueva(ui.scope().clone()));
    pagina.cargar();
    let _ = ui::view!(ui => Column {
        key: "pagina",
        gap: 12,
        Text { key: "texto", text: bind(pagina.texto) }
        Text { key: "aviso", text: bind(pagina.aviso) }
        if pagina.cargando {
            Button { key: "cancelar", text: "Cancelar", on_click: action(pagina.cancelar) }
        } else {
            Button { key: "cargar", text: "Actualizar", on_click: action(pagina.cargar) }
        }
    });
}
```

## Lo que hay que saber

- La tarea es `Send`: capturá copias de los datos, no `Rc`, señales de la vista ni el
  `Navigator`.
- Devuelve `Result<T, E>` con **tu** tipo de error. Un plazo vencido, un pánico o un
  rechazo no pasan por `E`: están en `failure()` y `snapshot_with_failure()`.
- **El plazo y la cancelación deciden el resultado; no interrumpen tu función.** Una
  llamada de red sigue ocupando un hilo hasta que retorna. Poné un tiempo límite en el
  cliente HTTP y consultá `token.is_cancelled()` entre pasos.
- Una carga nueva reemplaza a la anterior, y el resultado viejo no se publica. Sirve
  para un buscador. No hay demora incorporada entre teclas: buscá al enviar.
- `cancel()` vuelve a lo último que había: el dato anterior, o nada. `reset()` lo vacía:
  es lo que va al cambiar de cuenta. Cancelar un envío no lo deshace en el servidor.
- Una tarea que tiene que seguir al cerrar la página no lleva `own_task`.
- No uses `load_with`: crea un hilo por carga y no se cancela.

NUI no trae cliente HTTP ni usa Tokio. Un cliente **bloqueante** con tiempo límite, como
`ureq`, alcanza: la tarea ya corre fuera de la interfaz. Es una dependencia nueva, así
que pedí permiso. En Android falta además el permiso de Internet
([android.md](android.md#permisos)).

## Reaccionar cuando termina

Para mostrar, un `Computed`. Para hacer algo una vez, como cambiar de página, no uses el
`Computed`: corre en otro momento y no puede usar el `Navigator`. Montá un componente con
`if` cuando aparece el resultado y actuá ahí: así lo hace `Aceptado` en
`examples/login`.

## Errores

Distinguí lo que la persona puede hacer:

| Caso | Mensaje | Acción |
|---|---|---|
| Sin conexión o plazo vencido | «El servidor no respondió» | Reintentar a mano |
| Datos rechazados | El motivo del servidor | Corregir |
| Sesión vencida | «Volvé a ingresar» | `switch_session` al ingreso |
| Otro | «No se pudo completar» | Reintentar; el detalle, sin datos personales, al registro |

Reintentar solo es seguro en lecturas. Un pago o un pedido pudo haberse hecho aunque la
respuesta no llegara: consultá su estado antes de repetirlo.

## Tareas por cuenta

En una app con cuentas, abrí una sesión de tareas al ingresar y cerrala al salir. Nada
de la cuenta anterior publica después del cierre:

```rust
struct Cuenta {
    tareas: engine::state::SessionHandle,
    pedidos: Resource<Vec<String>, String>,
}

impl Cuenta {
    fn abrir() -> Option<Self> {
        let tareas = engine::state::default_executor().ok()?.open_session();
        Some(Self { tareas, pedidos: Resource::new() })
    }

    fn cargar(&self, tarea: fn(&CancelToken) -> Result<Vec<String>, String>) -> bool {
        let opciones = TaskOptions::default();
        let admision = self.pedidos.load_cancellable_in(&self.tareas, opciones, tarea);
        !matches!(admision, Admission::Rejected(_))
    }

    fn cerrar(self) {
        // Cero: no detiene la interfaz. Lo que siga corriendo ya no publica.
        let _ = self.tareas.close(Duration::ZERO);
    }
}
```

Orden al salir: borrar la credencial guardada, cerrar las tareas, y
[`switch_session`](navigation.md#cambio-de-cuenta).
