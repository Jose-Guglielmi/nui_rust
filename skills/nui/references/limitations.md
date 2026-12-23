# Lo que NUI todavía no hace

Si te piden algo de esta lista, decilo antes de empezar y ofrecé la alternativa. No lo
simules.

| No existe | Alternativa |
|---|---|
| Ocultar los caracteres de una contraseña | Ninguna en `view!`. Avisar |
| `disabled` en `Button` de `view!` | Mostrar otro control con `if` ([forms.md](forms.md#botones)) |
| Elegir el tamaño de la ventana | Ninguna |
| Grilla, posición absoluta y consultas de tamaño en `view!` | `Row` con `wrap: "wrap"`, `max_width` |
| `padding` o `margin` distintos por lado | Contenedores y `gap` |
| Elegir el teclado numérico en `view!` | Validar el texto |
| Actualizar en release una fila que conserva su clave | [Listas](state.md#listas) |
| Lista virtual en `view!` | `ui::VirtualList` a mano, o paginar |
| Menú, diálogo o pestañas en `view!` | Para confirmar algo, una `Signal` y un `if`. Si no, una página, o `ui::controls::{menu, dialog}` con la API de `MOTOR/ui/src/controls` |
| Indicador de carga animado en `view!` | Un texto, como en `examples/login` |
| Repintar al cambiar de tema | Volver a montar las páginas |
| `storage_dir` en Windows | Elegir la carpeta en la app |
| Cliente HTTP, base de datos, JSON | Dependencias de Rust, con permiso |
| Almacén seguro de credenciales | No guardar el token |
| Cámara, ubicación, notificaciones, archivos del sistema | Código nativo propio, fuera de `view!` |
| Cargar una imagen desde una dirección web | Descargar los bytes con un `Resource` |
| iOS y web | Ninguna |
| Ver con `nui --version` qué motor usa | `doctor.py` |
| Instalar NUI sin compilar, o desde crates.io | Clonar el repositorio |

Si dudás de una API, buscala en MOTOR: `ui/src`, `engine/src/state`,
`ui-view/src/ir.rs`. Si no está, no existe, aunque otras bibliotecas la tengan.
