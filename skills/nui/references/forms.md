# Formularios

`examples/login` tiene validación, envío, error, plazo y cancelación.
`examples/inventario` edita un dato con borrador.

```rust
struct Alta {
    nombre: Signal<String>,
    correo: Signal<String>,
    aviso: Signal<String>,
    campo_nombre: EditorRef,
    campo_correo: EditorRef,
}

impl Alta {
    fn guardar(&self) {
        let nombre = self.nombre.get().trim().to_owned();
        if nombre.is_empty() {
            return self.rechazar("Escribí tu nombre.", &self.campo_nombre);
        }
        if !self.correo.get().contains('@') {
            return self.rechazar("Revisá el correo.", &self.campo_correo);
        }
        self.aviso.set(String::new());
        // Acá se guarda o se envía.
    }

    /// Muestra el motivo y lleva a la persona al campo.
    fn rechazar(&self, motivo: &str, campo: &EditorRef) {
        self.aviso.set(motivo.to_owned());
        campo.focus();
    }
}

fn alta(ui: &mut UiContext<'_>) {
    let alta = Rc::new(Alta {
        nombre: Signal::new(String::new()),
        correo: Signal::new(String::new()),
        aviso: Signal::new(String::new()),
        campo_nombre: EditorRef::new(),
        campo_correo: EditorRef::new(),
    });
    let _ = ui::view!(ui => Scroll {
        key: "alta",
        height: "100%",
        padding: 20,
        gap: 12,
        TextField {
            key: "nombre",
            text: bind(alta.nombre),
            placeholder: "Nombre",
            ime_action: "next",
            editor_ref: ref(alta.campo_nombre)
        }
        TextField {
            key: "correo",
            text: bind(alta.correo),
            placeholder: "Correo",
            on_submit: action(alta.guardar),
            editor_ref: ref(alta.campo_correo)
        }
        Text { key: "aviso", text: bind(alta.aviso), color: token(error) }
        Button { key: "guardar", text: "Guardar", on_click: action(alta.guardar) }
    });
}
```

## Validar

- Al enviar, no en cada tecla: `on_change` sirve para borrar el aviso.
- El texto llega como `String`. Los números se convierten con `parse` y se rechaza lo
  que no sirve. El teclado numérico no se elige en `view!`.
- Un aviso por vez y el foco en el campo que falló. `focus()` también lo desplaza hasta
  que se vea, con el teclado abierto.
- Lo que valida la app ayuda a la persona. El servidor valida de nuevo.

## Foco y teclado

- `ime_action`: `next` pasa al siguiente, `done` cierra, `enter`.
- `on_submit` (solo `TextField`) responde a Enter o al botón del teclado.
- `EditorRef`: `focus()`, `is_focused()` y `set_text_and_caret(texto, posición)`. Las
  posiciones son caracteres, no bytes.
- Al volver a una página el foco no vuelve solo.
- La página se acomoda al teclado si el formulario está dentro de un `Scroll`.
- La persona puede seleccionar, copiar y pegar en los editores sin que hagas nada.

## Botones

`Button` no tiene propiedad `disabled` en `view!`. Mientras se envía, mostrá otra cosa
en su lugar:

```rust
struct Envio {
    enviando: Signal<bool>,
}

impl Envio {
    fn enviar(&self) {
        // Un segundo toque puede llegar antes del cuadro que oculta el botón.
        if self.enviando.get() {
            return;
        }
        self.enviando.set(true);
    }
}

fn boton(ui: &mut UiContext<'_>, envio: &Rc<Envio>) {
    let _ = ui::view!(ui => Column {
        key: "accion",
        if envio.enviando {
            Text { key: "espera", text: "Enviando…" }
        } else {
            Button { key: "enviar", text: "Enviar", on_click: action(envio.enviar) }
        }
    });
}
```

La comprobación dentro de `enviar` es la que evita el envío doble. Con un
[`Resource`](async.md), `is_loading()` cumple ese papel. Para pagos y pedidos hace falta
además una clave de idempotencia que controle el servidor.

## Campos sensibles

`secure: true` para contraseñas y `sensitive: true` para códigos o documentos. Excluyen
el valor de los registros de depuración, del estado de `nui dev` y de la restauración.

**`secure` no oculta los caracteres en pantalla.** Decíselo a la persona que pidió el
formulario. Después de enviar, vaciá la señal.
