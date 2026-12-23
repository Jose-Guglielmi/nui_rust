//! Inicio de sesión contra un servidor **simulado**.
//!
//! Muestra el recorrido completo de una operación de red: validar, enviar sin
//! duplicar, esperar, cancelar, vencer el plazo, mostrar el error y navegar.
//!
//! No es autenticación de producción: `servidor` compara textos fijos. Tampoco
//! oculta la contraseña: `secure: true` la saca de los guardados y de la
//! accesibilidad, pero el motor todavía dibuja los caracteres.

use std::rc::Rc;
use std::time::Duration;

use engine::EngineConfig;
use engine::state::{
    Admission, Computed, Resource, ResourceState, Signal, TaskFailure, TaskOptions,
};
use engine::tree::WidgetId;
use ui::app::App;
use ui::nav::Navigator;
use ui::{EditorRef, Scope, UiContext};

/// Plazo de la app. Un cliente HTTP real necesita además el suyo propio.
const PLAZO: Duration = if cfg!(test) {
    Duration::from_millis(80)
} else {
    Duration::from_secs(5)
};

#[derive(Clone, Debug, PartialEq)]
struct Cuenta {
    nombre: String,
}

/// Lo que responde el servidor. El plazo vencido no está acá: lo informa
/// `Resource::failure`, porque no es una respuesta.
#[derive(Clone, Debug, PartialEq)]
enum Rechazo {
    Credenciales,
}

struct Modelo {
    nav: Navigator,
    ingreso: Resource<Cuenta, Rechazo>,
    nombre: Signal<String>,
}

impl Modelo {
    fn entrar(self: &Rc<Self>, cuenta: Cuenta) {
        let (sale, llega) = (Rc::clone(self), Rc::clone(self));
        let aceptado = self.nav.switch_session(
            "inicio",
            move || sale.limpiar(),
            move || {
                llega.nombre.set(cuenta.nombre);
            },
        );
        debug_assert!(aceptado, "la ruta `inicio` está registrada");
    }

    fn salir(self: &Rc<Self>) {
        let sale = Rc::clone(self);
        let aceptado = self
            .nav
            .switch_session("ingreso", move || sale.limpiar(), || {});
        debug_assert!(aceptado, "la ruta `ingreso` está registrada");
    }

    /// Nada de la cuenta anterior queda en memoria de la app.
    fn limpiar(&self) {
        self.ingreso.reset();
        self.nombre.set(String::new());
    }
}

pub fn demo_config() -> EngineConfig {
    ui::app::config(App::new("Ingreso").background("#0F1420").lazy(|app| {
        let nav = Navigator::new();
        let modelo = Rc::new(Modelo {
            nav: nav.clone(),
            ingreso: Resource::new(),
            nombre: Signal::new(String::new()),
        });
        let para_inicio = Rc::clone(&modelo);
        nav.route("ingreso", move |ui, _| ingreso(ui, &modelo))
            .route("inicio", move |ui, _| inicio(ui, &para_inicio))
            // Esta página nunca se guarda ni vuelve sola.
            .no_restore("ingreso")
            .start("ingreso");
        app.navigator(nav)
    }))
}

// ------------------------------------------------------------------ ingreso

/// Estado de la página. Vive lo que vive la página.
struct Ingreso {
    modelo: Rc<Modelo>,
    scope: Scope,
    usuario: Signal<String>,
    clave: Signal<String>,
    aviso: Signal<String>,
    campo_usuario: EditorRef,
    campo_clave: EditorRef,
    cargando: Signal<bool>,
    aceptado: Signal<bool>,
    mensaje: Signal<String>,
    /// Un `Computed` que se suelta deja de actualizar su señal. Acá viven
    /// mientras viva la página, porque las acciones retienen a `Ingreso`.
    _derivados: (Computed<bool>, Computed<bool>, Computed<String>),
}

impl Ingreso {
    fn nuevo(modelo: &Rc<Modelo>, scope: Scope) -> Self {
        let aviso = Signal::new(String::new());
        let recurso = modelo.ingreso.clone();
        let cargando = Computed::new(move || recurso.is_loading());
        let recurso = modelo.ingreso.clone();
        let aceptado = Computed::new(move || recurso.value().is_some());
        let (recurso, de_validacion) = (modelo.ingreso.clone(), aviso.clone());
        let mensaje = Computed::new(move || match recurso.snapshot_with_failure() {
            (ResourceState::Loading, _) => String::new(),
            (_, Some(TaskFailure::TimedOut)) => "El servidor no respondió a tiempo.".to_owned(),
            (_, Some(_)) => "No se pudo completar. Probá de nuevo.".to_owned(),
            (ResourceState::Failed(Rechazo::Credenciales), _) => {
                "Usuario o contraseña incorrectos.".to_owned()
            }
            _ => de_validacion.get(),
        });
        Self {
            modelo: Rc::clone(modelo),
            scope,
            usuario: Signal::new(String::new()),
            clave: Signal::new(String::new()),
            aviso,
            campo_usuario: EditorRef::new(),
            campo_clave: EditorRef::new(),
            cargando: cargando.signal().clone(),
            aceptado: aceptado.signal().clone(),
            mensaje: mensaje.signal().clone(),
            _derivados: (cargando, aceptado, mensaje),
        }
    }

    fn enviar(&self) {
        // Un toque doble no envía dos veces.
        if self.modelo.ingreso.is_loading() {
            return;
        }
        let usuario = self.usuario.get().trim().to_owned();
        let clave = self.clave.get();
        if usuario.is_empty() {
            self.aviso.set("Escribí tu usuario.".to_owned());
            self.campo_usuario.focus();
            return;
        }
        if clave.chars().count() < 8 {
            self.aviso
                .set("La contraseña tiene al menos 8 caracteres.".to_owned());
            self.campo_clave.focus();
            return;
        }
        self.aviso.set(String::new());

        let opciones = TaskOptions {
            deadline: Some(PLAZO),
        };
        // La closure corre en otro hilo: recibe copias, nunca la interfaz.
        let admision = self
            .modelo
            .ingreso
            .load_cancellable(opciones, move |token| {
                servidor::ingresar(&usuario, &clave, token)
            });
        match admision {
            // Si la página se cierra, la tarea se cancela.
            Admission::Accepted(tarea) | Admission::Replaced(tarea) => {
                let _ = self.scope.own_task(tarea);
            }
            Admission::Rejected(_) => {
                self.aviso
                    .set("Hay demasiadas tareas en curso. Probá de nuevo.".to_owned());
            }
        }
    }

    fn cancelar(&self) {
        self.modelo.ingreso.cancel();
        self.aviso.set("Cancelaste el ingreso.".to_owned());
    }
}

fn ingreso(ui: &mut UiContext<'_>, modelo: &Rc<Modelo>) {
    let pagina = Rc::new(Ingreso::nuevo(modelo, ui.scope().clone()));

    let _ = ui::view!(ui => Column {
        key: "ingreso",
        width: "100%",
        height: "100%",
        padding: 24,
        gap: 12,
        justify: "center",
        Text { key: "titulo", text: "Ingresar", font_size: 28, color: "#F5F7FA" }
        Text { key: "simulado", text: "Servidor simulado: demo / demostracion", font_size: 14, color: "#9AA4B8" }
        TextField {
            key: "usuario",
            text: bind(pagina.usuario),
            placeholder: "Usuario",
            ime_action: "next",
            editor_ref: ref(pagina.campo_usuario)
        }
        TextField {
            key: "clave",
            text: bind(pagina.clave),
            placeholder: "Contraseña",
            secure: true,
            on_submit: action(pagina.enviar),
            editor_ref: ref(pagina.campo_clave)
        }
        Text { key: "mensaje", text: bind(pagina.mensaje), color: "#FFB4A9" }
        if pagina.cargando {
            Column {
                key: "espera",
                gap: 8,
                Text { key: "cargando", text: "Ingresando…", color: "#9AA4B8" }
                Button { key: "cancelar", text: "Cancelar", on_click: action(pagina.cancelar) }
            }
        } else {
            Button {
                key: "enviar",
                text: "Entrar",
                height: 48,
                background: "#3D7BFF",
                color: "#FFFFFF",
                on_click: action(pagina.enviar)
            }
        }
        if pagina.aceptado {
            Aceptado { key: "aceptado", modelo: { pagina.modelo.clone() } }
        }
    });
}

/// Se monta cuando el servidor acepta: es la forma de reaccionar una vez, en el
/// hilo de la interfaz, al resultado de una tarea. Los tipos de las props se
/// escriben con su ruta completa: la macro los usa dentro de otro módulo.
#[ui::component]
fn Aceptado(ui: &mut UiContext<'_>, modelo: std::rc::Rc<crate::ui::Modelo>) -> WidgetId {
    if let Some(cuenta) = modelo.ingreso.value() {
        modelo.entrar(cuenta);
    }
    ui::view!(ui => Text { key: "listo", text: "Listo", color: "#9AA4B8" })
}

// ------------------------------------------------------------------- inicio

struct Inicio {
    modelo: Rc<Modelo>,
}

impl Inicio {
    fn salir(&self) {
        self.modelo.salir();
    }
}

fn inicio(ui: &mut UiContext<'_>, modelo: &Rc<Modelo>) {
    let pagina = Rc::new(Inicio {
        modelo: Rc::clone(modelo),
    });
    let _ = ui::view!(ui => Column {
        key: "inicio",
        width: "100%",
        height: "100%",
        padding: 24,
        gap: 12,
        justify: "center",
        Text { key: "saludo", text: "Sesión iniciada", font_size: 28, color: "#F5F7FA" }
        Text { key: "nombre", text: bind(modelo.nombre), color: "#9AA4B8" }
        Button { key: "salir", text: "Cerrar sesión", on_click: action(pagina.salir) }
    });
}

// ----------------------------------------------------------------- servidor

/// Reemplazá este módulo por tu cliente HTTP. Corre en un hilo de trabajo.
mod servidor {
    use std::time::Duration;

    use engine::state::CancelToken;

    use super::{Cuenta, Rechazo};

    pub fn ingresar(usuario: &str, clave: &str, token: &CancelToken) -> Result<Cuenta, Rechazo> {
        // "lento" nunca contesta a tiempo: sirve para ver el plazo y Cancelar.
        let vueltas = if usuario == "lento" { 1000 } else { 2 };
        for _ in 0..vueltas {
            if token.is_cancelled() {
                break; // Nadie va a leer el resultado: liberar el hilo.
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if usuario == "demo" && clave == "demostracion" {
            Ok(Cuenta {
                nombre: "Cuenta de demostración".to_owned(),
            })
        } else {
            Err(Rechazo::Credenciales)
        }
    }
}

#[cfg(test)]
#[path = "banco.rs"]
mod banco;

#[cfg(test)]
mod pruebas {
    use super::{banco::Banco, demo_config};

    fn completar(app: &mut Banco, usuario: &str, clave: &str) {
        app.escribir("Usuario", usuario);
        app.escribir("Contraseña", clave);
        app.tocar("Entrar");
    }

    #[test]
    fn valida_antes_de_enviar() {
        let mut app = Banco::abrir(demo_config);
        app.tocar("Entrar");
        assert!(app.hay("Escribí tu usuario."));
        app.escribir("Usuario", "demo");
        app.tocar("Entrar");
        assert!(app.hay("La contraseña tiene al menos 8 caracteres."));
        assert!(!app.hay("Ingresando…"));
    }

    #[test]
    fn entra_y_sale_sin_dejar_datos() {
        let mut app = Banco::abrir(demo_config);
        completar(&mut app, "demo", "demostracion");
        app.hasta("abrir inicio", |a| a.hay("Cuenta de demostración"));
        app.tocar("Cerrar sesión");
        app.hasta("volver al ingreso", |a| a.hay("Ingresar"));
        assert!(!app.hay("Cuenta de demostración"));
        // El formulario es otro: no recuerda lo escrito.
        assert!(app.hay("Usuario") && app.hay("Contraseña"));
    }

    #[test]
    fn muestra_el_rechazo_y_permite_reintentar() {
        let mut app = Banco::abrir(demo_config);
        completar(&mut app, "demo", "incorrecta");
        app.hasta("rechazo", |a| a.hay("Usuario o contraseña incorrectos."));
        assert!(app.hay("Entrar"));
    }

    #[test]
    fn vence_el_plazo() {
        let mut app = Banco::abrir(demo_config);
        completar(&mut app, "lento", "demostracion");
        app.hasta("plazo", |a| a.hay("El servidor no respondió a tiempo."));
        assert!(app.hay("Entrar"));
    }

    #[test]
    fn cancela() {
        let mut app = Banco::abrir(demo_config);
        completar(&mut app, "lento", "demostracion");
        app.tocar("Cancelar");
        assert!(app.hay("Cancelaste el ingreso."));
        assert!(app.hay("Entrar") && !app.hay("Ingresando…"));
    }
}
