# Hot reload

`nui dev` vigila la app y, al guardar, aplica el cambio en la ventana abierta. Solo en
debug.

| Se aplica al instante y conserva el estado | Recompila y vuelve a abrir |
|---|---|
| Textos, colores, medidas y otras propiedades literales de `view!` | Código Rust fuera de `view!` |
| Agregar, quitar o mover controles | Un campo o método nuevo del modelo |
| Propiedades literales de componentes | Una `{ expresión }` nueva con datos no usados antes |
| Imágenes de `assets/` | Dependencias, `Cargo.toml` |
| `bind` o `action` a algo que ya se usaba en esa vista | `bind` o `action` a algo que no se usaba |

Un error de sintaxis no cierra la app: muestra el error y espera el próximo guardado.

## Conservar el estado

- Al aplicar en caliente no se pierde nada.
- Al recompilar se conservan los textos, las páginas abiertas, el desplazamiento y las
  señales creadas en la función que monta la página.
- Lo que vive en un modelo compartido se registra por nombre, en `demo_config`:

```rust
struct Modelo {
    cantidad: Signal<i32>,
}

pub fn demo_config() -> EngineConfig {
    let modelo = Rc::new(Modelo { cantidad: Signal::new(0) });
    ui::hot::keep("cantidad", &modelo.cantidad);
    ui::app::config(App::new("Ejemplo").root(move |ui| {
        let _ = ui::view!(ui => Text { key: "titulo", text: "Hola" });
        let _ = &modelo;
    }))
}
```

- `key` fijas y distintas. Si una cambia, ese control se crea de nuevo.
- Los campos `secure` y `sensitive` no se conservan al recompilar. Es a propósito.
- En release `keep` no hace nada: para la versión final, ver
  [persistence.md](persistence.md).

## Trabajar con un agente

`nui dev` no termina: ejecutalo en segundo plano y leé su salida después de guardar.
Cerralo al terminar.

| Dice | Qué pasó |
|---|---|
| `hot reload:` | Se aplicó en la ventana abierta |
| `rebuild:` | Recompila y vuelve a abrir. Al lado está el motivo |
| `error en view!` | Hay un error, con archivo y línea. La app sigue abierta |

Un cambio que se ve bien con `nui dev` se prueba también con
`cargo test --release`: en debug, el hot reload actualiza filas de listas que en release
no se actualizan ([listas](state.md#listas)).
