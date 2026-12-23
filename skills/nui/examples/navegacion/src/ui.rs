//! Tres secciones con una barra compartida y una página de detalle.
//!
//! La barra usa `replace`: las secciones no se apilan y BACK en una sección
//! cierra la app. El detalle usa `push`: BACK vuelve a la lista tal como estaba.

use std::rc::Rc;

use engine::EngineConfig;
use engine::state::Signal;
use engine::tree::WidgetId;
use ui::UiContext;
use ui::app::App;
use ui::nav::Navigator;

const CLIENTES: [(u32, &str, &str); 3] = [
    (1, "Ana Pérez", "Montevideo"),
    (2, "Bruno Díaz", "Salto"),
    (3, "Carla Núñez", "Rocha"),
];

/// Lo que comparten las páginas. Vive toda la app, no una página.
struct Modelo {
    nav: Navigator,
    clientes: Signal<Vec<Cliente>>,
    mostrar_ciudad: Signal<bool>,
}

#[derive(Clone, Debug, PartialEq)]
struct Cliente {
    id: u32,
    nombre: String,
    ciudad: String,
}

impl Modelo {
    fn ir_a_inicio(&self) {
        self.ir("inicio");
    }

    fn ir_a_clientes(&self) {
        self.ir("clientes");
    }

    fn ir_a_configuracion(&self) {
        self.ir("configuracion");
    }

    fn ir(&self, seccion: &str) {
        if self.nav.current().as_deref() != Some(seccion) {
            self.nav.replace(seccion);
        }
    }

    fn abrir(&self, id: u32) {
        self.nav.push_with("cliente", id.to_string());
    }

    fn volver(&self) {
        self.nav.pop();
    }
}

pub fn demo_config() -> EngineConfig {
    let clientes = CLIENTES
        .iter()
        .map(|(id, nombre, ciudad)| Cliente {
            id: *id,
            nombre: (*nombre).to_owned(),
            ciudad: (*ciudad).to_owned(),
        })
        .collect();
    let nav = Navigator::new();
    let modelo = Rc::new(Modelo {
        nav: nav.clone(),
        clientes: Signal::new(clientes),
        mostrar_ciudad: Signal::new(true),
    });
    ui::hot::keep("mostrar_ciudad", &modelo.mostrar_ciudad);

    // Cada ruta captura su propia referencia al modelo.
    let m = Rc::clone(&modelo);
    nav.route("inicio", move |ui, _| inicio(ui, &m));
    let m = Rc::clone(&modelo);
    nav.route("clientes", move |ui, _| clientes_(ui, &m));
    let m = Rc::clone(&modelo);
    nav.route("configuracion", move |ui, _| configuracion(ui, &m));
    nav.route("cliente", move |ui, id| cliente(ui, &modelo, &id));
    nav.start("inicio");
    ui::app::config(App::new("Clientes").background("#0F1420").navigator(nav))
}

// ------------------------------------------------- componentes compartidos

#[ui::component]
fn Titulo(ui: &mut UiContext<'_>, texto: String) -> WidgetId {
    ui::view!(ui => Text { key: "titulo", text: { texto }, font_size: 28, color: "#F5F7FA" })
}

/// Las props usan rutas completas (`crate::ui::Modelo`).
#[ui::component]
fn Barra(ui: &mut UiContext<'_>, modelo: std::rc::Rc<crate::ui::Modelo>) -> WidgetId {
    ui::view!(ui => Row {
        key: "barra",
        width: "100%",
        gap: 8,
        justify: "between",
        Button { key: "inicio", text: "Ir a inicio", on_click: action(modelo.ir_a_inicio) }
        Button { key: "clientes", text: "Ir a clientes", on_click: action(modelo.ir_a_clientes) }
        Button { key: "configuracion", text: "Ajustes", on_click: action(modelo.ir_a_configuracion) }
    })
}

// ------------------------------------------------------------------ páginas

fn inicio(ui: &mut UiContext<'_>, modelo: &Rc<Modelo>) {
    let cantidad = format!("{} clientes", modelo.clientes.with(Vec::len));
    let _ = ui::view!(ui => Column {
        key: "inicio",
        width: "100%",
        height: "100%",
        padding: 20,
        gap: 12,
        Titulo { key: "titulo", texto: "Inicio" }
        Column {
            key: "contenido",
            grow: 1,
            Text { key: "cantidad", text: { cantidad }, color: "#9AA4B8" }
        }
        Barra { key: "barra", modelo: { modelo.clone() } }
    });
}

fn clientes_(ui: &mut UiContext<'_>, modelo: &Rc<Modelo>) {
    let _ = ui::view!(ui => Column {
        key: "clientes",
        width: "100%",
        height: "100%",
        padding: 20,
        gap: 12,
        Titulo { key: "titulo", texto: "Clientes" }
        Scroll {
            key: "lista",
            width: "100%",
            grow: 1,
            gap: 8,
            // Alcanza con el id porque los clientes no cambian en esta app.
            for cliente in modelo.clientes, key = cliente.id {
                Column {
                    key: "fila",
                    width: "100%",
                    padding: 14,
                    gap: 4,
                    radius: 12,
                    background: "#1A2233",
                    on_click: action(modelo.abrir(cliente.id)),
                    Text { key: "nombre", text: { cliente.nombre.clone() }, color: "#F5F7FA" }
                    if modelo.mostrar_ciudad {
                        Text { key: "ciudad", text: { cliente.ciudad.clone() }, font_size: 14, color: "#9AA4B8" }
                    }
                }
            }
        }
        Barra { key: "barra", modelo: { modelo.clone() } }
    });
}

fn cliente(ui: &mut UiContext<'_>, modelo: &Rc<Modelo>, parametro: &str) {
    // El parámetro es texto: puede venir de un enlace. Validarlo siempre.
    let nombre = parametro
        .parse::<u32>()
        .ok()
        .and_then(|id| {
            modelo
                .clientes
                .with(|todos| todos.iter().find(|c| c.id == id).map(|c| c.nombre.clone()))
        })
        .unwrap_or_else(|| "Cliente no encontrado".to_owned());
    let _ = ui::view!(ui => Column {
        key: "cliente",
        width: "100%",
        height: "100%",
        padding: 20,
        gap: 12,
        Titulo { key: "titulo", texto: "Ficha" }
        Text { key: "nombre", text: { nombre }, color: "#F5F7FA" }
        Button { key: "volver", text: "Volver", on_click: action(modelo.volver) }
    });
}

fn configuracion(ui: &mut UiContext<'_>, modelo: &Rc<Modelo>) {
    let _ = ui::view!(ui => Column {
        key: "configuracion",
        width: "100%",
        height: "100%",
        padding: 20,
        gap: 12,
        Titulo { key: "titulo", texto: "Configuración" }
        Column {
            key: "contenido",
            grow: 1,
            Switch {
                key: "ciudad",
                label: "Mostrar la ciudad",
                checked: bind(modelo.mostrar_ciudad),
                color: "#F5F7FA"
            }
        }
        Barra { key: "barra", modelo: { modelo.clone() } }
    });
}

#[cfg(test)]
#[path = "banco.rs"]
mod banco;

#[cfg(test)]
mod pruebas {
    use super::{banco::Banco, demo_config};

    #[test]
    fn recorre_las_secciones_y_vuelve_del_detalle() {
        let mut app = Banco::abrir(demo_config);
        assert!(app.hay("Inicio") && app.hay("3 clientes"));
        app.tocar("Ir a clientes");
        assert!(app.hay("Clientes") && !app.hay("Inicio"));
        app.tocar("Bruno Díaz");
        assert!(app.hay("Ficha") && app.hay("Bruno Díaz") && !app.hay("Clientes"));
        app.tocar("Volver");
        assert!(app.hay("Clientes") && !app.hay("Ficha"));
    }

    #[test]
    fn back_cierra_el_detalle_antes_que_la_app() {
        let mut app = Banco::abrir(demo_config);
        app.tocar("Ir a clientes");
        app.tocar("Ana Pérez");
        assert!(app.atras(), "BACK vuelve a la lista");
        assert!(app.hay("Clientes"));
        assert!(!app.atras(), "en una sección, BACK sale de la app");
    }

    #[test]
    fn el_ajuste_vale_en_otra_seccion() {
        let mut app = Banco::abrir(demo_config);
        app.tocar("Ajustes");
        app.tocar("Mostrar la ciudad");
        app.tocar("Ir a clientes");
        assert!(app.hay("Ana Pérez") && !app.hay("Montevideo"));
    }
}
