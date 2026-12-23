//! P052: cada instancia de un componente conserva su propio estado cuando se
//! reconstruye el componente que la contiene.
//!
//! Los valores son sintéticos y distintos en cada instancia: cualquier cruce
//! se ve como el valor de otra.
#![cfg(debug_assertions)]

use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use ui::hot::EditorHandle;
use ui::{Scope, UiContext};

#[derive(Clone)]
struct Direccion_ {
    calle: EditorHandle,
    ciudad: EditorHandle,
    nota: EditorHandle,
    visitas: Signal<u32>,
}

thread_local! {
    /// Última instancia montada con cada nombre.
    static MONTADAS: RefCell<HashMap<String, Direccion_>> = RefCell::new(HashMap::new());
    static EDITORES: RefCell<HashMap<String, EditorHandle>> = RefCell::new(HashMap::new());
    static FILAS: RefCell<Option<Rc<Lista_>>> = const { RefCell::new(None) };
}

struct Fila {
    id: u32,
    nombre: String,
}

impl PartialEq for Fila {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

struct Lista_ {
    filas: Signal<Vec<std::sync::Arc<Fila>>>,
}

fn ultimo_editor(key: &str) -> EditorHandle {
    let vista = ui::hot::last_registered_view_id().expect("vista registrada");
    ui::hot::editor_handles_for_test(&vista, key)
        .pop()
        .unwrap_or_else(|| panic!("editor {key}"))
}

/// `calle` y `nota` no tienen señal; `ciudad` enlaza una señal local.
#[ui::component]
fn Direccion(ui: &mut UiContext<'_>, nombre: String, #[default(12.0)] texto: f32) -> WidgetId {
    let ciudad = Signal::new(String::new());
    let visitas = Signal::new(0_u32);
    let root = ui::view!(ui => Column {
        key: "direccion",
        Text { key: "nombre", text: { format!("{nombre} {texto}") } }
        TextField { key: "calle", text: "" }
        TextField { key: "ciudad", text: bind(ciudad) }
        TextArea { key: "nota", text: "" }
        Text { key: "visitas", text: bind(visitas) }
    });
    let montada = Direccion_ {
        calle: ultimo_editor("calle"),
        ciudad: ultimo_editor("ciudad"),
        nota: ultimo_editor("nota"),
        visitas,
    };
    MONTADAS.with(|montadas| montadas.borrow_mut().insert(nombre, montada));
    root
}

#[ui::component]
fn Formulario(ui: &mut UiContext<'_>, titulo: String) -> WidgetId {
    ui::view!(ui => Column {
        key: "formulario",
        Text { key: "titulo", text: { titulo.clone() } }
        Direccion { key: "entrega", nombre: "entrega" }
        Direccion { key: "facturacion", nombre: "facturacion" }
        Direccion { key: "legal", nombre: "legal" }
    })
}

#[ui::component]
fn Diez(ui: &mut UiContext<'_>, titulo: String) -> WidgetId {
    ui::view!(ui => Column {
        key: "diez",
        Text { key: "titulo", text: { titulo.clone() } }
        Direccion { key: "d0", nombre: "d0" }
        Direccion { key: "d1", nombre: "d1" }
        Direccion { key: "d2", nombre: "d2" }
        Direccion { key: "d3", nombre: "d3" }
        Direccion { key: "d4", nombre: "d4" }
        Direccion { key: "d5", nombre: "d5" }
        Direccion { key: "d6", nombre: "d6" }
        Direccion { key: "d7", nombre: "d7" }
        Direccion { key: "d8", nombre: "d8" }
        Direccion { key: "d9", nombre: "d9" }
    })
}

/// Nivel intermedio: distingue sus direcciones solo por la ruta completa.
#[ui::component]
fn Persona(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    let (casa, trabajo) = (format!("{nombre}/casa"), format!("{nombre}/trabajo"));
    ui::view!(ui => Column {
        key: "persona",
        Direccion { key: "casa", nombre: { casa.clone() } }
        Direccion { key: "trabajo", nombre: { trabajo.clone() } }
    })
}

#[ui::component]
fn Pareja(ui: &mut UiContext<'_>, titulo: String) -> WidgetId {
    ui::view!(ui => Column {
        key: "pareja",
        Text { key: "titulo", text: { titulo.clone() } }
        Persona { key: "titular", nombre: "titular" }
        Persona { key: "conyuge", nombre: "conyuge" }
    })
}

/// Señal derivada de las props: a diferencia de las locales del componente, no
/// se reutiliza al reconstruirlo.
fn bandera(valor: bool) -> Signal<bool> {
    Signal::new(valor)
}

#[ui::component]
fn Condicional(ui: &mut UiContext<'_>, modo: String) -> WidgetId {
    let con_legal = bandera(modo == "legal");
    let con_fiscal = bandera(modo != "legal");
    ui::view!(ui => Column {
        key: "condicional",
        if con_legal {
            Direccion { key: "legal", nombre: "legal" }
        }
        if con_fiscal {
            Direccion { key: "fiscal", nombre: "fiscal" }
        }
        Direccion { key: "fija", nombre: "fija" }
    })
}

#[ui::component]
fn Coleccion(ui: &mut UiContext<'_>, titulo: String) -> WidgetId {
    let lista = FILAS.with(|filas| filas.borrow().clone().expect("lista instalada"));
    ui::view!(ui => Column {
        key: "coleccion",
        Text { key: "titulo", text: { titulo.clone() } }
        for fila in lista.filas, key = fila.id {
            Direccion { key: "fila", nombre: { fila.nombre.clone() } }
        }
    })
}

/// Monta direcciones a mano, en el orden que dice `orden`: con `con_clave` usa
/// `with_key`; sin ella no hay forma de distinguirlas.
#[ui::component]
fn Manual(ui: &mut UiContext<'_>, orden: String, con_clave: bool) -> WidgetId {
    let root = ui::view!(ui => Column { key: "manual", Text { key: "n", text: "manual" } });
    ui.with_parent(root, |ui| {
        for nombre in orden.split(',') {
            let props = Direccion::Props::default().with_nombre(nombre);
            if con_clave {
                ui.with_key(nombre, |ui| Direccion::mount(ui, props))
                    .unwrap();
            } else {
                let _ = Direccion::mount(ui, props);
            }
        }
    })
    .unwrap();
    root
}

/// Editores directamente dentro de `if` y `for`, sin componente propio.
#[ui::component]
fn ConFlujos(ui: &mut UiContext<'_>, titulo: String) -> WidgetId {
    let lista = FILAS.with(|filas| filas.borrow().clone().expect("lista instalada"));
    let visible = bandera(true);
    ui::view!(ui => Column {
        key: "flujos",
        Text { key: "titulo", text: { titulo.clone() } }
        if visible {
            TextField { key: "en-if", text: "" }
        }
        for fila in lista.filas, key = fila.nombre.clone() {
            TextField { key: "en-for", text: "" }
        }
    })
}

/// `clave` es sensible; `pin` comparte la señal que la app marca aparte.
#[ui::component]
fn Acceso(ui: &mut UiContext<'_>, titulo: String) -> WidgetId {
    let usuario = Signal::new(String::new());
    let clave = Signal::new(String::new());
    let pin = Signal::new(String::new());
    if titulo == "marca" {
        pin.mark_sensitive();
    }
    let root = ui::view!(ui => Column {
        key: "acceso",
        Text { key: "titulo", text: { titulo.clone() } }
        TextField { key: "usuario", text: bind(usuario) }
        TextField { key: "clave", secure: true, text: bind(clave) }
        TextField { key: "libre", secure: true, text: "" }
        TextField { key: "pin", text: bind(pin) }
    });
    for campo in ["usuario", "clave", "libre", "pin"] {
        EDITORES.with(|editores| {
            editores
                .borrow_mut()
                .insert(campo.to_string(), ultimo_editor(campo))
        });
    }
    root
}

struct Pantalla {
    tree: WidgetTree,
    scope: Scope,
    vista: String,
}

impl Pantalla {
    fn new(montar: impl FnOnce(&mut UiContext<'_>)) -> Self {
        MONTADAS.with(|montadas| montadas.borrow_mut().clear());
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        montar(&mut ui);
        Self {
            tree,
            scope,
            vista: ui::hot::last_registered_view_id().unwrap(),
        }
    }

    fn aplicar(&mut self, dsl: &str) {
        let ir = ui_view::encode(&ui_view::parse_view(dsl.parse().unwrap()).unwrap());
        ui::hot::apply(&mut self.tree, &self.vista, &ir).expect("cambio hot");
        self.drenar();
    }

    fn drenar(&mut self) {
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    /// Valores propios y reconocibles para la instancia `nombre`.
    fn llenar(&mut self, nombre: &str) {
        let d = direccion(nombre);
        poner(&mut self.tree, &d.calle, &format!("Calle ñ {nombre} 123"));
        poner(&mut self.tree, &d.ciudad, &format!("Ciudad é {nombre}"));
        poner(
            &mut self.tree,
            &d.nota,
            &format!("línea 1 {nombre}\nlínea 2"),
        );
        d.visitas.set(nombre.len() as u32 + 1);
        self.drenar();
        let largo = nombre.len();
        seleccionar(&mut self.tree, &d.calle, 9, 9 + largo);
    }

    /// Reúne todas las diferencias de las instancias antes de fallar.
    fn comprobar(&self, nombres: &[&str]) {
        let mut cruces = Vec::new();
        for nombre in nombres {
            let d = direccion(nombre);
            let mut exigir = |campo: &str, actual: String, esperado: String| {
                if actual != esperado {
                    cruces.push(format!(
                        "{nombre}.{campo}: {actual:?} en vez de {esperado:?}"
                    ));
                }
            };
            exigir(
                "calle",
                valor(&self.tree, &d.calle),
                format!("Calle ñ {nombre} 123"),
            );
            exigir(
                "ciudad",
                valor(&self.tree, &d.ciudad),
                format!("Ciudad é {nombre}"),
            );
            exigir(
                "nota",
                valor(&self.tree, &d.nota),
                format!("línea 1 {nombre}\nlínea 2"),
            );
            exigir(
                "selección",
                format!("{:?}", seleccion(&d.calle)),
                format!("{:?}", Some((9, 9 + nombre.len()))),
            );
            exigir(
                "estado local",
                d.visitas.get().to_string(),
                (nombre.len() + 1).to_string(),
            );
        }
        assert!(cruces.is_empty(), "\n  {}", cruces.join("\n  "));
    }

    fn vacia(&self, nombre: &str) {
        let d = direccion(nombre);
        assert_eq!(valor(&self.tree, &d.calle), "", "calle de {nombre}");
        assert_eq!(valor(&self.tree, &d.ciudad), "", "ciudad de {nombre}");
        assert_eq!(valor(&self.tree, &d.nota), "", "nota de {nombre}");
    }
}

impl Drop for Pantalla {
    fn drop(&mut self) {
        self.scope.dismount(&mut self.tree);
    }
}

fn direccion(nombre: &str) -> Direccion_ {
    MONTADAS.with(|montadas| {
        montadas
            .borrow()
            .get(nombre)
            .unwrap_or_else(|| panic!("{nombre} montada"))
            .clone()
    })
}

fn id(editor: &EditorHandle) -> WidgetId {
    match editor {
        EditorHandle::TextField(handle) => handle.borrow().id(),
        EditorHandle::TextArea(handle) => handle.borrow().id(),
    }
}

fn valor(tree: &WidgetTree, editor: &EditorHandle) -> String {
    match editor {
        EditorHandle::TextField(handle) => handle.borrow().value(tree),
        EditorHandle::TextArea(handle) => handle.borrow().value(tree),
    }
}

fn poner(tree: &mut WidgetTree, editor: &EditorHandle, valor: &str) {
    match editor {
        EditorHandle::TextField(handle) => handle.borrow_mut().set_value(tree, valor),
        EditorHandle::TextArea(handle) => handle.borrow().set_value(tree, valor),
    }
}

fn seleccionar(tree: &mut WidgetTree, editor: &EditorHandle, ancla: usize, cursor: usize) {
    match editor {
        EditorHandle::TextField(handle) => handle.borrow().set_selection(tree, ancla, cursor),
        EditorHandle::TextArea(handle) => handle.borrow().set_selection(tree, ancla, cursor),
    }
}

fn seleccion(editor: &EditorHandle) -> Option<(usize, usize)> {
    match editor {
        EditorHandle::TextField(handle) => handle.borrow().selection(),
        EditorHandle::TextArea(handle) => handle.borrow().selection(),
    }
}

fn enfocar(tree: &mut WidgetTree, editor: &EditorHandle) {
    match editor {
        EditorHandle::TextField(handle) => handle.borrow_mut().focus(tree),
        EditorHandle::TextArea(handle) => handle.borrow_mut().focus(tree),
    }
}

#[test]
fn tres_hermanas_conservan_lo_suyo_al_reconstruir_el_padre() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column { key: "pagina", Formulario { key: "f", titulo: "v0" } });
    });
    let nombres = ["entrega", "facturacion", "legal"];
    for nombre in nombres {
        p.llenar(nombre);
    }
    enfocar(&mut p.tree, &direccion("facturacion").calle);
    for vuelta in 1..=10 {
        p.aplicar(&format!(
            r#"Column {{ key: "pagina", Formulario {{ key: "f", titulo: "v{vuelta}" }} }}"#
        ));
        p.comprobar(&nombres);
        assert_eq!(
            p.tree.focused(),
            Some(id(&direccion("facturacion").calle)),
            "el foco sigue en la misma instancia"
        );
    }
}

#[test]
fn diez_hermanas_conservan_lo_suyo() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column { key: "pagina", Diez { key: "f", titulo: "v0" } });
    });
    let nombres: Vec<String> = (0..10).map(|n| format!("d{n}")).collect();
    for nombre in &nombres {
        p.llenar(nombre);
    }
    p.aplicar(r#"Column { key: "pagina", Diez { key: "f", titulo: "v1" } }"#);
    p.comprobar(&nombres.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn tres_niveles_con_las_mismas_claves_locales() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column { key: "pagina", Pareja { key: "p", titulo: "v0" } });
    });
    let nombres = [
        "titular/casa",
        "titular/trabajo",
        "conyuge/casa",
        "conyuge/trabajo",
    ];
    for nombre in nombres {
        p.llenar(nombre);
    }
    p.aplicar(r#"Column { key: "pagina", Pareja { key: "p", titulo: "v1" } }"#);
    p.comprobar(&nombres);
}

#[test]
fn una_instancia_eliminada_no_cede_su_estado_a_la_que_ocupa_su_lugar() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column { key: "pagina", Condicional { key: "c", modo: "legal" } });
    });
    p.llenar("legal");
    p.llenar("fija");
    p.aplicar(r#"Column { key: "pagina", Condicional { key: "c", modo: "fiscal" } }"#);
    p.vacia("fiscal");
    p.comprobar(&["fija"]);
}

#[test]
fn filas_con_clave_siguen_a_su_elemento_aunque_cambie_el_orden() {
    let fila = |id: u32| {
        std::sync::Arc::new(Fila {
            id,
            nombre: format!("fila-{id}"),
        })
    };
    let lista = Rc::new(Lista_ {
        filas: Signal::new(vec![fila(1), fila(2), fila(3)]),
    });
    FILAS.with(|filas| *filas.borrow_mut() = Some(Rc::clone(&lista)));
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column { key: "pagina", Coleccion { key: "c", titulo: "v0" } });
    });
    for nombre in ["fila-1", "fila-2", "fila-3"] {
        p.llenar(nombre);
    }
    // La reconstrucción ve la lista reordenada, sin la 2 y con una nueva.
    lista.filas.set(vec![fila(3), fila(4), fila(1)]);
    p.aplicar(r#"Column { key: "pagina", Coleccion { key: "c", titulo: "v1" } }"#);
    p.comprobar(&["fila-1"]);
    p.comprobar(&["fila-3"]);
    p.vacia("fila-4");
}

#[test]
fn reconstruir_una_hija_no_toca_a_sus_hermanas() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Direccion { key: "a", nombre: "a" }
            Direccion { key: "b", nombre: "b" }
        });
    });
    p.llenar("a");
    p.llenar("b");
    let b = id(&direccion("b").calle);
    p.aplicar(
        r#"Column { key: "pagina",
            Direccion { key: "a", nombre: "a", texto: 20.0 }
            Direccion { key: "b", nombre: "b" } }"#,
    );
    p.comprobar(&["a"]);
    p.comprobar(&["b"]);
    assert_eq!(id(&direccion("b").calle), b, "b no se remontó");
}

#[test]
fn reordenar_insertar_y_eliminar_hermanas_en_el_dsl() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Direccion { key: "a", nombre: "a" }
            Direccion { key: "b", nombre: "b" }
            Direccion { key: "c", nombre: "c" }
        });
    });
    for nombre in ["a", "b", "c"] {
        p.llenar(nombre);
    }
    p.aplicar(
        r#"Column { key: "pagina",
            Direccion { key: "nueva", nombre: "nueva" }
            Direccion { key: "c", nombre: "c" }
            Direccion { key: "a", nombre: "a" } }"#,
    );
    p.vacia("nueva");
    p.comprobar(&["c"]);
    p.comprobar(&["a"]);
    // Reinsertar `b` es una instancia nueva: no hereda la eliminada.
    p.aplicar(
        r#"Column { key: "pagina",
            Direccion { key: "b", nombre: "b" }
            Direccion { key: "a", nombre: "a" }
            Direccion { key: "c", nombre: "c" } }"#,
    );
    p.vacia("b");
    p.comprobar(&["a"]);
    p.comprobar(&["c"]);
}

fn fila(id: u32) -> std::sync::Arc<Fila> {
    std::sync::Arc::new(Fila {
        id,
        nombre: format!("fila-{id}"),
    })
}

fn instalar_lista(ids: &[u32]) -> Rc<Lista_> {
    let lista = Rc::new(Lista_ {
        filas: Signal::new(ids.iter().copied().map(fila).collect()),
    });
    FILAS.with(|filas| *filas.borrow_mut() = Some(Rc::clone(&lista)));
    lista
}

/// Instancias montadas a mano con `with_key`: siguen a su clave.
#[test]
fn con_clave_explicita_se_reordenan_agregan_y_quitan() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Manual { key: "m", orden: "a,b,c", con_clave: true }
        });
    });
    for nombre in ["a", "b", "c"] {
        p.llenar(nombre);
    }
    p.aplicar(
        r#"Column { key: "pagina", Manual { key: "m", orden: "c,nueva,a", con_clave: true } }"#,
    );
    p.comprobar(&["a", "c"]);
    p.vacia("nueva");
    p.aplicar(r#"Column { key: "pagina", Manual { key: "m", orden: "b,a,c", con_clave: true } }"#);
    p.comprobar(&["a", "c"]);
    p.vacia("b");
}

/// Sin clave se descarta la edición ambigua; nunca aparece la de otra.
#[test]
fn sin_clave_se_descarta_en_vez_de_adivinar() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Manual { key: "m", orden: "a,b", con_clave: false }
        });
    });
    for orden in ["b,a", "a,b,c", "c"] {
        for nombre in ["a", "b"] {
            p.llenar(nombre);
        }
        p.aplicar(&format!(
            r#"Column {{ key: "pagina", Manual {{ key: "m", orden: "{orden}", con_clave: false }} }}"#
        ));
        for nombre in orden.split(',') {
            p.vacia(nombre);
            assert_eq!(direccion(nombre).visitas.get(), 0, "estado de {nombre}");
        }
        p.aplicar(
            r#"Column { key: "pagina", Manual { key: "m", orden: "a,b", con_clave: false } }"#,
        );
    }
}

/// Una sola instancia sin clave sí es inequívoca, hasta que aparece otra.
#[test]
fn una_segunda_instancia_sin_clave_no_hereda_de_la_primera() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Manual { key: "m", orden: "a", con_clave: false }
        });
    });
    p.llenar("a");
    p.aplicar(r#"Column { key: "pagina", Manual { key: "m", orden: "b,a", con_clave: false } }"#);
    p.vacia("a");
    p.vacia("b");
    assert_eq!(direccion("b").visitas.get(), 0);
}

#[test]
fn editores_dentro_de_if_y_for_vuelven_a_su_fila() {
    let lista = instalar_lista(&[1, 2, 3]);
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column { key: "pagina", ConFlujos { key: "c", titulo: "v0" } });
    });
    let raiz = p.tree.children(p.tree.root().unwrap())[0];
    let campos = |p: &Pantalla| editores_en(&p.tree, raiz);
    for (n, (_, editor)) in campos(&p).iter().enumerate() {
        poner(&mut p.tree, editor, &format!("valor {n}"));
    }
    lista.filas.set(vec![fila(3), fila(9), fila(1)]);
    p.aplicar(r#"Column { key: "pagina", ConFlujos { key: "c", titulo: "v1" } }"#);
    let valores: Vec<String> = campos(&p).into_iter().map(|(valor, _)| valor).collect();
    assert_eq!(valores, ["valor 0", "valor 3", "", "valor 1"]);
}

/// Editores del subárbol en orden visual.
fn editores_en(tree: &WidgetTree, raiz: WidgetId) -> Vec<(String, EditorHandle)> {
    let mut pendientes = vec![raiz];
    let mut encontrados = Vec::new();
    while let Some(nodo) = pendientes.pop() {
        if let Some(editor) = ui::hot::live_editor_for_test(tree.id(), nodo) {
            encontrados.push((valor(tree, &editor), editor));
        }
        pendientes.extend(tree.children(nodo).iter().rev());
    }
    encontrados
}

#[test]
fn texto_unicode_cursor_y_selecciones_por_instancia() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column { key: "pagina", Formulario { key: "f", titulo: "v0" } });
    });
    let casos = [
        ("entrega", "José Ñandú 東京 🙂", "ascii\nñandú\n🙂🙂"),
        ("facturacion", "a", "única línea"),
        ("legal", "", "\n\n"),
    ];
    for (vuelta, posicion) in ["inicio", "fin", "todo", "parcial"].into_iter().enumerate() {
        let mut esperado = Vec::new();
        for (nombre, linea, parrafo) in casos {
            let d = direccion(nombre);
            for (editor, texto) in [(&d.calle, linea), (&d.nota, parrafo)] {
                poner(&mut p.tree, editor, texto);
                let largo = texto.chars().count();
                let (ancla, cursor) = match posicion {
                    "inicio" => (0, 0),
                    "fin" => (largo, largo),
                    "todo" => (0, largo),
                    _ => (largo, largo.min(1)),
                };
                seleccionar(&mut p.tree, editor, ancla, cursor);
                esperado.push((texto, seleccion(editor), cursor_de(editor)));
            }
        }
        p.aplicar(&format!(
            r#"Column {{ key: "pagina", Formulario {{ key: "f", titulo: "{posicion}{vuelta}" }} }}"#
        ));
        let mut obtenido = Vec::new();
        let valores: Vec<_> = casos
            .iter()
            .flat_map(|(nombre, ..)| {
                let d = direccion(nombre);
                [d.calle, d.nota]
            })
            .map(|editor| (valor(&p.tree, &editor), editor))
            .collect();
        for (texto, editor) in &valores {
            let cursor = cursor_de(editor);
            // El motor cuenta en `char`, nunca en bytes.
            assert!(cursor <= texto.chars().count(), "{cursor} en {texto:?}");
            obtenido.push((texto.as_str(), seleccion(editor), cursor));
        }
        assert_eq!(obtenido, esperado, "{posicion}");
    }
}

fn cursor_de(editor: &EditorHandle) -> usize {
    match editor {
        EditorHandle::TextField(handle) => handle.borrow().caret(),
        EditorHandle::TextArea(handle) => handle.borrow().caret(),
    }
}

#[test]
fn el_foco_de_una_instancia_eliminada_no_pasa_a_otra() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column { key: "pagina", Condicional { key: "c", modo: "legal" } });
    });
    p.llenar("legal");
    p.llenar("fija");
    let legal = direccion("legal").calle;
    enfocar(&mut p.tree, &legal);
    let perdidas = Rc::new(RefCell::new(0));
    let contador = Rc::clone(&perdidas);
    let _ = p.tree.add_blur_listener(
        id(&legal),
        Box::new(move |_, _| *contador.borrow_mut() += 1),
    );
    p.aplicar(r#"Column { key: "pagina", Condicional { key: "c", modo: "fiscal" } }"#);
    assert_eq!(p.tree.focused(), None);
    assert!(*perdidas.borrow() <= 1, "un solo blur");
    p.comprobar(&["fija"]);
    p.vacia("fiscal");
}

#[test]
fn un_editor_sensible_no_traslada_texto_ni_posiciones() {
    const SECRETO: &str = "QA_SECRET_013B3_7F92";
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column { key: "pagina", Acceso { key: "a", titulo: "v0" } });
    });
    let campo = |nombre: &str| EDITORES.with(|editores| editores.borrow()[nombre].clone());
    for nombre in ["usuario", "clave", "libre", "pin"] {
        let texto = if nombre == "usuario" { "ana" } else { SECRETO };
        poner(&mut p.tree, &campo(nombre), texto);
        seleccionar(&mut p.tree, &campo(nombre), 0, texto.len());
    }
    p.aplicar(r#"Column { key: "pagina", Acceso { key: "a", titulo: "v1" } }"#);
    assert_eq!(valor(&p.tree, &campo("usuario")), "ana");
    assert_eq!(seleccion(&campo("usuario")), Some((0, 3)));
    assert_eq!(valor(&p.tree, &campo("pin")), SECRETO, "todavía es normal");
    for nombre in ["clave", "libre"] {
        assert_eq!(valor(&p.tree, &campo(nombre)), "", "{nombre}");
        assert_eq!(seleccion(&campo(nombre)), None, "{nombre}");
        assert_eq!(cursor_de(&campo(nombre)), 0, "{nombre}");
    }
    // `pin` se vuelve sensible durante la reconstrucción, ya capturado: la
    // señal viva conserva su valor, pero el editor no recibe cursor ni
    // selección de la captura.
    p.aplicar(r#"Column { key: "pagina", Acceso { key: "a", titulo: "marca" } }"#);
    assert_eq!(seleccion(&campo("pin")), None);
    assert_eq!(valor(&p.tree, &campo("usuario")), "ana");
    p.aplicar(r#"Column { key: "pagina", Acceso { key: "a", titulo: "v2" } }"#);
    assert_eq!(valor(&p.tree, &campo("pin")), "", "ya era sensible");
}

/// Cien reconstrucciones no dejan registros de instancias desmontadas.
#[test]
fn las_instancias_desmontadas_no_quedan_registradas() {
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column { key: "pagina", Formulario { key: "f", titulo: "v0" } });
    });
    let antes = ui::hot::live_instances_for_test(p.tree.id());
    assert_eq!(antes, (9, 3), "editores y componentes vivos");
    for vuelta in 0..100 {
        p.aplicar(&format!(
            r#"Column {{ key: "pagina", Formulario {{ key: "f", titulo: "w{vuelta}" }} }}"#
        ));
    }
    assert_eq!(ui::hot::live_instances_for_test(p.tree.id()), antes);
    p.scope.clone().dismount(&mut p.tree);
    assert_eq!(ui::hot::live_instances_for_test(p.tree.id()), (0, 0));
}
