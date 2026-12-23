# Pruebas

`assets/banco.rs` monta la app sin ventana, toca botones y escribe en los campos. Copialo
a `src/banco.rs` y declaralo al final de `src/ui.rs`:

```rust
struct Modelo {
    texto: Signal<String>,
}

impl Modelo {
    fn saludar(&self) {
        self.texto.set("Hola".to_owned());
    }
}

pub fn demo_config() -> EngineConfig {
    ui::app::config(App::new("Saludo").root(|ui| {
        let modelo = Rc::new(Modelo { texto: Signal::new(String::new()) });
        let _ = ui::view!(ui => Column {
            key: "saludo",
            Text { key: "texto", text: bind(modelo.texto) }
            Button { key: "saludar", text: "Saludar", on_click: action(modelo.saludar) }
        });
    }))
}

#[cfg(test)]
#[path = "banco.rs"]
mod banco;

#[cfg(test)]
mod pruebas {
    use super::{banco::Banco, demo_config};

    #[test]
    fn saluda_al_tocar() {
        let mut app = Banco::abrir(demo_config);
        assert!(!app.hay("Hola"));
        app.tocar("Saludar");
        assert!(app.hay("Hola"));
    }
}
```

| Método | Hace |
|---|---|
| `Banco::abrir(demo_config)` | Monta la app |
| `tocar("Guardar")` | Toca el botón o la fila que muestra ese texto |
| `escribir("Nombre", "Ana")` | Escribe en el campo que muestra ese texto, sin quitar lo que había |
| `reemplazar("Ana", "Eva")` | Cambia todo el contenido. Con `""`, lo vacía |
| `atras()` | BACK. `false`: la app se cerraría |
| `hay("Hola")`, `textos()` | Lo que se ve. Sirven para comprobar |
| `hasta("qué espero", \|app\| …)` | Avanza hasta que se cumpla. Para tareas y servidor |
| `cuadro()` | Avanza un cuadro |

```sh
cargo test --lib
cargo test --lib --release     # obligatorio antes de entregar
```

Release no es un detalle: hay fallos que en debug no se ven ([listas](state.md#listas)).

Junto a una prueba que falla puede aparecer `ui::Scope destruido sin desmontar`. Es
consecuencia de haberla cortado, no otro fallo.

## Qué probar

- Reglas y conversiones, como funciones comunes, sin el banco.
- Cada recorrido: lo que funciona, lo que se rechaza y volver.
- Con servidor: respuesta, error, plazo y cancelación. Pasá la función como parámetro o
  usá una simulada, como `examples/login`. Nunca el servidor real.
- Con archivos: una carpeta temporal por prueba, y `flush_with_timeout` antes de borrarla.
  El guardado es de todo el proceso: uno pendiente de otra prueba también cuenta. Está
  hecho en `examples/inventario`.

## Lo que el banco no prueba

No dibuja: no comprueba colores, posiciones, gestos ni el teclado real. Para eso abrí la
app (`verify.py --window` hace una apertura básica) y mirala. En Android, `nui install`
en un emulador y, si querés automatizar, `adb shell input tap X Y` y
`adb exec-out screencap -p`.

`handle_back_for_test`, que usa el banco, es un punto de prueba del motor y puede cambiar.
No lo uses en la app.
