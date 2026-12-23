//! P072: la pila de `nui dev` respeta las mismas reglas de restauración que el
//! registro. Una ruta `no_restore`, o con parámetros sin `restore_with`, no
//! llega al archivo de desarrollo ni vuelve en la generación siguiente.
//!
//! Usa el archivo real de `nui dev` y la app real sin ventana. Solo datos
//! sintéticos.
#![cfg(debug_assertions)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::tree::WidgetTree;

use ui::app::App;
use ui::hot::EditorHandle;
use ui::nav::Navigator;
use ui::restore::{Config, LoadError, RestorationRegistry};

static LOCK: Mutex<()> = Mutex::new(());

const ROUTES: [&str; 8] = [
    "inicio",
    "editar",
    "pedidos",
    "detalle",
    "login",
    "recuperar",
    "confirmacion",
    "configuracion",
];

/// Rutas con un campo de texto propio de la página.
const FIELDS: [&str; 2] = ["login", "configuracion"];

const STACK_KEY: &str = "ui.navigator.stack";

struct Dev {
    dir: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

impl Dev {
    fn new(name: &str) -> Self {
        let guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("p072-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        ui::hot::reset_kept_state_for_test();
        unsafe {
            std::env::set_var("NUI_HOT_STATE_FILE", dir.join("hot-state"));
            std::env::set_var("NUI_DEV_SESSION", "p072");
        }
        Self { dir, _guard: guard }
    }

    /// Guarda, termina el proceso y empieza otro.
    fn rebuild(&self, gen_: Gen) {
        let _ = ui::hot::save_kept_state();
        drop(gen_);
        ui::hot::reset_kept_state_for_test();
    }

    /// Todos los archivos de la sesión, incluidos los temporales, tal cual y
    /// con sus campos hexadecimales decodificados.
    fn file(&self) -> String {
        let mut all = String::new();
        for entry in std::fs::read_dir(&self.dir).unwrap().flatten() {
            let raw = String::from_utf8_lossy(&std::fs::read(entry.path()).unwrap_or_default())
                .into_owned();
            all.push_str(&raw);
            unwrap_fields(&raw, 4, &mut all);
        }
        all
    }

    /// Solo lo decodificado: para buscar números sin confundirlos con el
    /// hexadecimal.
    fn decoded(&self) -> String {
        let raw = std::fs::read_to_string(self.dir.join("hot-state")).unwrap_or_default();
        let mut decoded = String::new();
        unwrap_fields(&raw, 4, &mut decoded);
        decoded
    }

    /// Reemplaza la pila guardada en el archivo, como la dejaría otra versión.
    fn write_stack(&self, values: &[&str]) {
        let path = self.dir.join("hot-state");
        let raw = std::fs::read_to_string(&path).unwrap();
        let encoded = hex(&values.iter().map(|v| hex(v)).collect::<Vec<_>>().join(","));
        let mut found = false;
        let lines: Vec<String> = raw
            .lines()
            .map(|line| {
                let mut fields: Vec<String> = line.split('\t').map(str::to_owned).collect();
                if fields.len() == 4 && hex_decode(&fields[0]).as_deref() == Some(STACK_KEY) {
                    fields[2].clone_from(&encoded);
                    found = true;
                }
                fields.join("\t")
            })
            .collect();
        assert!(found, "el archivo trae una pila");
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    }
}

impl Drop for Dev {
    fn drop(&mut self) {
        ui::hot::reset_kept_state_for_test();
        unsafe {
            std::env::remove_var("NUI_HOT_STATE_FILE");
            std::env::remove_var("NUI_DEV_SESSION");
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Las listas van en hexadecimal dentro de otro campo hexadecimal: se
/// decodifican todos los niveles.
fn unwrap_fields(text: &str, depth: usize, out: &mut String) {
    if depth == 0 {
        return;
    }
    for field in text.split(['\t', '\n', ',']) {
        if let Some(inner) = hex_decode(field) {
            out.push('\n');
            out.push_str(&inner);
            unwrap_fields(&inner, depth - 1, out);
        }
    }
}

fn hex(value: &str) -> String {
    value.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn hex_decode(field: &str) -> Option<String> {
    if field.is_empty() || !field.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..field.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(field.get(at..at + 2)?, 16).ok())
        .collect();
    Some(String::from_utf8_lossy(&bytes?).into_owned())
}

/// Campo de una página abierta.
struct Field {
    route: &'static str,
    text: Signal<String>,
    editor: EditorHandle,
}

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    nav: Navigator,
    /// Rutas ejecutadas, con sus parámetros, en orden.
    built: Rc<RefCell<Vec<(String, String)>>>,
    fields: Rc<RefCell<Vec<Field>>>,
}

impl Gen {
    fn with(rules: impl Fn(&Navigator), registry: Option<RestorationRegistry>) -> Self {
        Self::build(&ROUTES, rules, registry)
    }

    fn build(
        routes: &[&'static str],
        rules: impl Fn(&Navigator),
        registry: Option<RestorationRegistry>,
    ) -> Self {
        let (nav, built) = (Navigator::new(), Rc::new(RefCell::new(Vec::new())));
        let fields = Rc::new(RefCell::new(Vec::new()));
        for &name in routes {
            let built = Rc::clone(&built);
            let fields = Rc::clone(&fields);
            nav.route(name, move |ui, params| {
                built.borrow_mut().push((name.to_owned(), params));
                if !FIELDS.contains(&name) {
                    let _ = ui.text("página").mount();
                    return;
                }
                let text = Signal::new(String::new());
                let _ = ui::view!(ui => Column {
                    key: "formulario",
                    TextField { key: "campo", text: bind(text) }
                });
                let view = ui::hot::last_registered_view_id().unwrap();
                let editor = ui::hot::editor_handles_for_test(&view, "campo")
                    .pop()
                    .unwrap();
                fields.borrow_mut().push(Field {
                    route: name,
                    text,
                    editor,
                });
            });
        }
        rules(&nav);
        nav.start("inicio");
        let app = App::new("dev").navigator(nav.clone());
        let app = match registry {
            Some(registry) => app.restoration(registry),
            None => app,
        };
        let mut config = ui::app::config(app);
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let mut started = Self {
            config,
            tree,
            nav,
            built,
            fields,
        };
        started.frame();
        started
    }

    fn frame(&mut self) {
        self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    fn stack(&self) -> Vec<String> {
        self.nav.stack().get()
    }

    fn built(&self) -> Vec<String> {
        self.built
            .borrow()
            .iter()
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn params(&self) -> Vec<String> {
        self.built
            .borrow()
            .iter()
            .map(|(_, params)| params.clone())
            .collect()
    }

    fn open(&mut self, route: &str, params: &str) {
        self.nav.push_with(route, params);
        self.frame();
    }

    /// El usuario escribe en el campo de la última página `route` abierta.
    fn write(&mut self, route: &str, value: &str) {
        let fields = self.fields.borrow();
        let field = fields.iter().rev().find(|f| f.route == route).unwrap();
        let EditorHandle::TextField(editor) = &field.editor else {
            panic!("TextField esperado")
        };
        editor.borrow_mut().set_value(&mut self.tree, value);
        drop(fields);
        self.frame();
    }

    fn field(&self, route: &str) -> String {
        let fields = self.fields.borrow();
        fields
            .iter()
            .rev()
            .find(|f| f.route == route)
            .unwrap()
            .text
            .get()
    }
}

fn registry() -> RestorationRegistry {
    RestorationRegistry::new(Config::new("dev"))
}

fn owner(owner: &str) -> RestorationRegistry {
    RestorationRegistry::new(Config::new("dev").owner(owner))
}

/// Sin reglas: solo vuelven las páginas sin parámetros.
fn none(_: &Navigator) {}

/// `login` privada; `detalle` solo con números, normalizados.
fn rules(nav: &Navigator) {
    nav.no_restore("login");
    nav.restore_with("detalle", |id| {
        id.parse::<u64>().ok().map(|id| id.to_string())
    });
}

fn editar_privada(nav: &Navigator) {
    nav.no_restore("editar");
}

/// Reproducción independiente de P072: `no_restore` en el registro, pero la
/// pila de `nui dev` guardaba la ruta y sus parámetros y la devolvía.
#[test]
fn p072_no_restore_no_vuelve_por_nui_dev() {
    let dev = Dev::new("repro");
    let reg = registry();
    let mut app = Gen::with(editar_privada, Some(reg.clone()));
    app.nav.push_with("editar", "QA_PRIVATE_013E");
    app.frame();
    assert_eq!(app.stack(), ["inicio", "editar"]);
    let bytes = reg.save_bytes().unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("QA_PRIVATE_013E"));
    dev.rebuild(app);
    let file = dev.file();
    assert!(
        !file.contains("QA_PRIVATE_013E"),
        "el archivo de desarrollo"
    );
    assert!(!file.contains("editar"), "ni el nombre de la ruta");
    let next = Gen::with(editar_privada, Some(registry()));
    assert_eq!(next.stack(), ["inicio"]);
    assert_eq!(next.built(), ["inicio"]);
}

/// Comprueba que la generación siguiente empieza de cero: solo la ruta
/// inicial, construida una vez, y nada de `marker` en el archivo.
fn starts_clean(dev: &Dev, next: &Gen, marker: &str) {
    assert_eq!(next.stack(), ["inicio"]);
    assert_eq!(next.built(), ["inicio"], "ningún otro constructor");
    assert!(!dev.file().contains(marker), "{marker} en el archivo");
}

/// 01
#[test]
fn no_restore_sin_parametros() {
    let dev = Dev::new("01");
    let mut app = Gen::with(rules, None);
    app.nav.push("login");
    app.frame();
    dev.rebuild(app);
    assert!(!dev.file().contains("login"));
    starts_clean(&dev, &Gen::with(rules, None), "login");
}

/// 02
#[test]
fn no_restore_con_parametros() {
    let dev = Dev::new("02");
    let mut app = Gen::with(rules, Some(registry()));
    app.open("login", "QA_SECRET_02");
    dev.rebuild(app);
    starts_clean(&dev, &Gen::with(rules, Some(registry())), "QA_SECRET_02");
}

/// 03
#[test]
fn parametro_sin_autorizacion() {
    let dev = Dev::new("03");
    let mut app = Gen::with(rules, None);
    app.open("pedidos", "QA_SECRET_03");
    dev.rebuild(app);
    let next = Gen::with(rules, None);
    starts_clean(&dev, &next, "QA_SECRET_03");
    assert!(!dev.file().contains("pedidos"));
}

/// 04: un número tampoco es público por serlo.
#[test]
fn parametro_numerico_sin_autorizacion() {
    let dev = Dev::new("04");
    let mut app = Gen::with(rules, Some(registry()));
    app.open("pedidos", "4242424242");
    dev.rebuild(app);
    assert!(!dev.decoded().contains("4242424242"));
    starts_clean(&dev, &Gen::with(rules, Some(registry())), "pedidos");
}

/// 05
#[test]
fn parametro_autorizado() {
    let dev = Dev::new("05");
    let mut app = Gen::with(rules, Some(registry()));
    app.open("detalle", "154");
    dev.rebuild(app);
    assert!(dev.decoded().contains("154"));
    let next = Gen::with(rules, Some(registry()));
    assert_eq!(next.stack(), ["inicio", "detalle"]);
    assert_eq!(next.built(), ["inicio", "detalle"]);
    assert_eq!(next.params(), ["", "154"]);
}

/// 06: se guarda lo que devuelve la regla; la pila viva conserva el original.
#[test]
fn parametro_normalizado_por_restore_with() {
    let dev = Dev::new("06");
    let mut app = Gen::with(rules, None);
    app.open("detalle", "000154");
    assert_eq!(
        app.params(),
        ["", "000154"],
        "la página viva recibe el original"
    );
    dev.rebuild(app);
    assert!(!dev.decoded().contains("000154"));
    let next = Gen::with(rules, None);
    assert_eq!(next.params(), ["", "154"]);
}

/// 07: una regla que rechaza corta la pila; lo de encima tampoco vuelve.
#[test]
fn autorizacion_que_devuelve_none() {
    let dev = Dev::new("07");
    let mut app = Gen::with(rules, Some(registry()));
    app.open("detalle", "QA_SECRET_07");
    app.nav.push("configuracion");
    app.frame();
    assert_eq!(app.stack(), ["inicio", "detalle", "configuracion"]);
    dev.rebuild(app);
    let next = Gen::with(rules, Some(registry()));
    starts_clean(&dev, &next, "QA_SECRET_07");
    assert!(!dev.file().contains("configuracion"));
}

/// 08: con la raíz privada no vuelve nada; arranca la ruta inicial.
#[test]
fn ruta_privada_como_primera_pagina() {
    let dev = Dev::new("08");
    let private_root = |nav: &Navigator| {
        nav.no_restore("inicio");
    };
    let mut app = Gen::with(private_root, None);
    app.nav.push("pedidos");
    app.frame();
    dev.rebuild(app);
    assert!(!dev.file().contains("pedidos"));
    starts_clean(&dev, &Gen::with(private_root, None), "pedidos");
}

/// 09: lo que está encima de una página privada no se la salta.
#[test]
fn ruta_privada_como_pagina_intermedia() {
    let dev = Dev::new("09");
    let mut app = Gen::with(rules, Some(registry()));
    app.open("login", "QA_SECRET_09");
    app.nav.push("pedidos");
    app.open("detalle", "9");
    dev.rebuild(app);
    let next = Gen::with(rules, Some(registry()));
    starts_clean(&dev, &next, "QA_SECRET_09");
    assert!(!dev.file().contains("pedidos"));
}

/// 10
#[test]
fn ruta_privada_como_pagina_superior() {
    let dev = Dev::new("10");
    let mut app = Gen::with(rules, None);
    app.nav.push("pedidos");
    app.open("login", "QA_SECRET_10");
    dev.rebuild(app);
    assert!(!dev.file().contains("QA_SECRET_10"));
    let next = Gen::with(rules, None);
    assert_eq!(next.stack(), ["inicio", "pedidos"]);
    assert_eq!(next.built(), ["inicio", "pedidos"]);
}

/// 11
#[test]
fn tres_instancias_de_una_misma_ruta() {
    let dev = Dev::new("11");
    let mut app = Gen::with(rules, Some(registry()));
    for id in ["1", "2", "3"] {
        app.open("detalle", id);
    }
    let instances = app.nav.page_instances();
    dev.rebuild(app);
    let next = Gen::with(rules, Some(registry()));
    assert_eq!(next.stack(), ["inicio", "detalle", "detalle", "detalle"]);
    assert_eq!(next.params(), ["", "1", "2", "3"]);
    assert_eq!(next.nav.page_instances(), instances);
}

/// 12: si el código quitó una ruta, la pila de `nui dev` no vuelve.
#[test]
fn ruta_desaparecida() {
    let dev = Dev::new("12");
    let mut app = Gen::with(rules, None);
    app.nav.push("pedidos");
    app.nav.push("recuperar");
    app.frame();
    dev.rebuild(app);
    let routes: Vec<&str> = ROUTES.into_iter().filter(|r| *r != "recuperar").collect();
    let next = Gen::build(&routes, rules, None);
    assert_eq!(next.stack(), ["inicio"]);
    assert_eq!(next.built(), ["inicio"]);
}

/// 13: las reglas se vuelven a evaluar al cargar lo que dejó la anterior.
#[test]
fn cambio_de_politica_entre_generaciones() {
    let dev = Dev::new("13");
    let mut app = Gen::with(none, None);
    app.nav.push("login");
    app.frame();
    dev.rebuild(app);
    assert!(dev.file().contains("login"), "antes no era privada");
    let next = Gen::with(rules, None);
    starts_clean(&dev, &next, "QA_NADA");
    dev.rebuild(next);
    assert!(!dev.file().contains("login"), "no se vuelve a escribir");

    let anything = |nav: &Navigator| {
        nav.restore_with("detalle", |id| Some(id.to_owned()));
    };
    let mut app = Gen::with(anything, None);
    app.open("detalle", "QA_SECRET_13");
    dev.rebuild(app);
    assert!(
        dev.file().contains("QA_SECRET_13"),
        "la regla anterior lo aceptaba"
    );
    let next = Gen::with(rules, None);
    assert_eq!(next.stack(), ["inicio"]);
    assert_eq!(next.built(), ["inicio"]);
    dev.rebuild(next);
    assert!(!dev.file().contains("QA_SECRET_13"));
}

/// 14: una regla nueva vale para las páginas ya abiertas, en los dos
/// mecanismos, sin cambiar la página viva.
#[test]
fn cambio_de_politica_durante_ejecucion() {
    let dev = Dev::new("14");
    let reg = registry();
    let anything = |nav: &Navigator| {
        nav.restore_with("detalle", |id| Some(id.to_owned()));
    };
    let mut app = Gen::with(anything, Some(reg.clone()));
    app.nav.push("login");
    app.open("detalle", "QA_SECRET_14");
    app.nav.no_restore("login");
    app.nav.restore_with("detalle", |id| {
        id.parse::<u64>().ok().map(|id| id.to_string())
    });
    app.frame();
    assert_eq!(app.stack(), ["inicio", "login", "detalle"]);
    let bytes = reg.save_bytes().unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("login"));
    assert!(!String::from_utf8_lossy(&bytes).contains("QA_SECRET_14"));
    dev.rebuild(app);
    starts_clean(&dev, &Gen::with(rules, Some(registry())), "QA_SECRET_14");
}

/// 15: un archivo de la versión anterior, o escrito sin reglas, no hace
/// volver lo que hoy es privado.
#[test]
fn snapshot_anterior_con_parametros() {
    let dev = Dev::new("15");
    let mut app = Gen::with(rules, None);
    app.nav.push("pedidos");
    app.frame();
    dev.rebuild(app);
    // Formato anterior: sin dueño.
    dev.write_stack(&[
        "inicio",
        "",
        "login",
        "QA_SECRET_15",
        "\u{1}instancias:11,12",
    ]);
    starts_clean(&dev, &Gen::with(rules, None), "QA_NADA");

    // Formato actual, pero con parámetros que nadie autorizó.
    let mut app = Gen::with(rules, None);
    app.nav.push("pedidos");
    app.frame();
    dev.rebuild(app);
    let instances = "\u{1}instancias:21,22,23,24";
    let owner = "\u{1}dueño:-";
    dev.write_stack(&[
        "inicio",
        "",
        "pedidos",
        "QA_SECRET_15B",
        "detalle",
        "QA_SECRET_15C",
        "login",
        "",
        instances,
        owner,
    ]);
    let next = Gen::with(rules, None);
    assert_eq!(next.stack(), ["inicio"]);
    assert_eq!(next.built(), ["inicio"]);
    dev.rebuild(next);
    assert!(!dev.file().contains("QA_SECRET_15"));

    // Con `restore_with`, solo lo que la regla acepta.
    let mut app = Gen::with(rules, None);
    app.nav.push("pedidos");
    app.frame();
    dev.rebuild(app);
    dev.write_stack(&[
        "inicio",
        "",
        "detalle",
        "0031",
        "\u{1}instancias:31,32",
        owner,
    ]);
    let next = Gen::with(rules, None);
    assert_eq!(next.params(), ["", "31"]);
}

/// 16: los valores de una página privada no llegan al archivo; los que dejó
/// una versión en que no lo era se descartan y no se vuelven a escribir.
#[test]
fn snapshot_con_valores_pendientes() {
    let dev = Dev::new("16");
    let mut app = Gen::with(rules, None);
    app.nav.push("configuracion");
    app.frame();
    app.write("configuracion", "valor normal");
    app.nav.push("login");
    app.frame();
    app.write("login", "QA_SECRET_16");
    dev.rebuild(app);
    let file = dev.file();
    assert!(file.contains("valor normal"));
    assert!(!file.contains("QA_SECRET_16"));
    let next = Gen::with(rules, None);
    assert_eq!(next.stack(), ["inicio", "configuracion"]);
    assert_eq!(next.field("configuracion"), "valor normal");
    drop(next);
    drop(dev);

    let dev = Dev::new("16b");
    let mut app = Gen::with(none, None);
    app.nav.push("login");
    app.frame();
    app.write("login", "QA_SECRET_16B");
    dev.rebuild(app);
    assert!(dev.file().contains("QA_SECRET_16B"), "antes no era privada");
    let mut next = Gen::with(rules, None);
    assert_eq!(next.stack(), ["inicio"]);
    assert_eq!(next.built(), ["inicio"]);
    next.nav.push("login");
    next.frame();
    assert_eq!(next.field("login"), "", "una página nueva no lo hereda");
    dev.rebuild(next);
    assert!(!dev.file().contains("QA_SECRET_16B"));
}

/// 17
#[test]
fn recreacion_en_el_mismo_proceso() {
    let _dev = Dev::new("17");
    let mut app = Gen::with(rules, Some(registry()));
    app.nav.push("pedidos");
    app.open("login", "QA_SECRET_17");
    drop(app);
    let next = Gen::with(rules, Some(registry()));
    assert_eq!(next.stack(), ["inicio", "pedidos"]);
    assert_eq!(next.built(), ["inicio", "pedidos"]);
}

/// 18
#[test]
fn diez_recreaciones_consecutivas() {
    let dev = Dev::new("18");
    let mut app = Gen::with(rules, None);
    app.nav.push("pedidos");
    app.open("detalle", "154");
    let instances = app.nav.page_instances();
    app.open("login", "QA_SECRET_18");
    for round in 0..10 {
        if round % 2 == 0 {
            drop(app);
        } else {
            dev.rebuild(app);
        }
        app = Gen::with(rules, None);
        assert_eq!(
            app.stack(),
            ["inicio", "pedidos", "detalle"],
            "vuelta {round}"
        );
        assert_eq!(app.built(), ["inicio", "pedidos", "detalle"]);
        assert_eq!(app.nav.page_instances(), instances);
    }
    dev.rebuild(app);
    assert!(!dev.file().contains("QA_SECRET_18"));
}

/// 19
#[test]
fn cambio_de_propietario() {
    let dev = Dev::new("19");
    let a = owner("cuenta-a");
    let mut app = Gen::with(rules, Some(a.clone()));
    app.open("detalle", "154");
    let bytes = a.save_bytes().unwrap();
    dev.rebuild(app);
    assert!(
        !dev.file().contains("cuenta-a"),
        "el dueño no se escribe tal cual"
    );
    let b = owner("cuenta-b");
    assert_eq!(b.load_bytes(&bytes), Err(LoadError::OtherOwner));
    starts_clean(&dev, &Gen::with(rules, Some(b)), "QA_NADA");
    // La misma cuenta sí la recupera.
    let mut app = Gen::with(rules, Some(owner("cuenta-a")));
    app.open("detalle", "154");
    dev.rebuild(app);
    let next = Gen::with(rules, Some(owner("cuenta-a")));
    assert_eq!(next.stack(), ["inicio", "detalle"]);
    drop(next);
    // Con el dueño todavía desconocido, no vuelve.
    let mut app = Gen::with(rules, Some(owner("cuenta-a")));
    app.open("detalle", "154");
    dev.rebuild(app);
    starts_clean(&dev, &Gen::with(rules, Some(registry())), "QA_NADA");
}

/// 20: lo abierto antes de cerrar sesión ya no se guarda.
#[test]
fn cierre_de_sesion() {
    let dev = Dev::new("20");
    let reg = owner("cuenta-a");
    let mut app = Gen::with(rules, Some(reg.clone()));
    app.nav.push("pedidos");
    app.open("detalle", "154");
    reg.change_owner("");
    app.frame();
    assert_eq!(
        app.stack(),
        ["inicio", "pedidos", "detalle"],
        "siguen a la vista"
    );
    dev.rebuild(app);
    assert!(!dev.file().contains("pedidos"));
    starts_clean(&dev, &Gen::with(rules, Some(registry())), "detalle");
    let mut app = Gen::with(rules, Some(owner("cuenta-a")));
    app.frame();
    assert_eq!(app.built(), ["inicio"], "ni con la cuenta anterior");
}

/// 21: una captura rechazada no se sustituye con la pila de `nui dev`.
#[test]
fn fallback_desde_nrs2_rechazado() {
    let dev = Dev::new("21");
    let a = owner("cuenta-a");
    let mut app = Gen::with(rules, Some(a.clone()));
    app.open("detalle", "154");
    let bytes = a.save_bytes().unwrap();
    dev.rebuild(app);
    let b = owner("cuenta-b");
    assert_eq!(b.load_bytes(&bytes), Err(LoadError::OtherOwner));
    starts_clean(&dev, &Gen::with(rules, Some(b)), "QA_NADA");

    // Aunque la pila de `nui dev` sea de la cuenta actual.
    let b = owner("cuenta-b");
    let mut app = Gen::with(rules, Some(b));
    app.open("detalle", "154");
    dev.rebuild(app);
    let b = owner("cuenta-b");
    assert_eq!(b.load_bytes(&bytes), Err(LoadError::OtherOwner));
    starts_clean(&dev, &Gen::with(rules, Some(b)), "QA_NADA");

    // Ni si la captura está dañada.
    let mut app = Gen::with(rules, Some(registry()));
    app.open("detalle", "154");
    dev.rebuild(app);
    let reg = registry();
    assert!(matches!(
        reg.load_bytes(b"NRS2 roto"),
        Err(LoadError::Invalid(_))
    ));
    starts_clean(&dev, &Gen::with(rules, Some(reg)), "QA_NADA");
}

/// 22: con una captura válida, solo vuelve ella y solo se monta la visible.
#[test]
fn precedencia_de_nrs2_valido() {
    let bytes = {
        let _dev = Dev::new("22a");
        let reg = registry();
        let mut b = Gen::with(rules, Some(reg.clone()));
        b.nav.push("pedidos");
        b.frame();
        reg.save_bytes().unwrap()
    };
    let dev = Dev::new("22");
    let mut app = Gen::with(rules, Some(registry()));
    app.open("detalle", "154");
    dev.rebuild(app);
    let reg = registry();
    reg.load_bytes(&bytes).unwrap();
    let next = Gen::with(rules, Some(reg));
    assert_eq!(next.stack(), ["inicio", "pedidos"]);
    assert_eq!(next.built(), ["pedidos"]);
}

/// 23: la regla puede consultar el navegador, escribir una señal, navegar y
/// cambiar reglas sin pánico; si cambia reglas, la página no se guarda.
#[test]
fn callback_de_autorizacion_reentrante() {
    let dev = Dev::new("23");
    let calls = Signal::new(0_u32);
    let nav_slot: Rc<RefCell<Option<Navigator>>> = Rc::default();
    let reentrant = {
        let (calls, nav_slot) = (calls.clone(), Rc::clone(&nav_slot));
        move |nav: &Navigator| {
            *nav_slot.borrow_mut() = Some(nav.clone());
            let (calls, nav_slot) = (calls.clone(), Rc::clone(&nav_slot));
            nav.restore_with("detalle", move |id| {
                calls.set(calls.get() + 1);
                let nav = nav_slot.borrow().clone()?;
                let _ = (nav.current(), nav.stack().get());
                if id == "navega" {
                    nav.push("configuracion");
                }
                if id == "cambia" {
                    nav.restore_with("detalle", |id| Some(id.to_owned()));
                    nav.no_restore("pedidos");
                }
                Some(id.to_owned())
            });
        }
    };
    let mut app = Gen::with(&reentrant, None);
    app.open("detalle", "navega");
    assert_eq!(app.stack(), ["inicio", "detalle", "configuracion"]);
    for _ in 0..5 {
        app.frame();
        let _ = app.nav.stack().get();
    }
    assert_eq!(calls.get(), 1, "una vez por apertura, no por frame");
    dev.rebuild(app);
    // Al restaurar corre otra vez, sin préstamos: lo que pida no se suma a la
    // pila restaurada.
    let mut next = Gen::with(&reentrant, None);
    assert_eq!(calls.get(), 2);
    assert_eq!(next.stack(), ["inicio", "detalle", "configuracion"]);
    assert_eq!(next.built(), ["inicio", "detalle", "configuracion"]);
    // Una regla que cambia reglas mientras decide no guarda su página, ni las
    // otras de la misma ruta.
    next.open("detalle", "cambia");
    assert_eq!(
        next.stack(),
        ["inicio", "detalle", "configuracion", "detalle"]
    );
    dev.rebuild(next);
    let last = Gen::with(&reentrant, None);
    assert_eq!(last.stack(), ["inicio"]);
    drop(last);
    *nav_slot.borrow_mut() = None;
}

/// 24: cambiar de dueño o cerrar el registro desde la regla deja la página sin
/// guardar. Un pánico de la regla no deja el navegador a medias.
#[test]
fn cierre_durante_autorizacion() {
    let dev = Dev::new("24");
    let reg = registry();
    let closing = {
        let reg = reg.clone();
        move |nav: &Navigator| {
            let reg = reg.clone();
            nav.restore_with("detalle", move |id| {
                match id {
                    "sale" => reg.change_owner("otra"),
                    "cierra" => reg.close(),
                    "QA_PANIC" => panic!("regla sintética"),
                    _ => {}
                }
                Some(id.to_owned())
            });
        }
    };
    let mut app = Gen::with(&closing, Some(reg.clone()));
    app.open("detalle", "sale");
    assert_eq!(app.stack(), ["inicio", "detalle"]);
    dev.rebuild(app);
    starts_clean(&dev, &Gen::with(rules, Some(owner("otra"))), "detalle");

    let mut app = Gen::with(&closing, None);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        app.open("detalle", "QA_PANIC");
    }));
    assert!(panicked.is_err());
    app.open("detalle", "5");
    assert_eq!(app.stack(), ["inicio", "detalle"]);
    dev.rebuild(app);
    let next = Gen::with(rules, None);
    assert_eq!(next.params(), ["", "5"], "la regla sigue funcionando");
    drop(next);

    let reg = registry();
    let closing_reg = {
        let reg = reg.clone();
        move |nav: &Navigator| {
            let reg = reg.clone();
            nav.restore_with("detalle", move |id| {
                reg.close();
                Some(id.to_owned())
            });
        }
    };
    let mut app = Gen::with(rules, Some(registry()));
    app.open("detalle", "7");
    dev.rebuild(app);
    let next = Gen::with(&closing_reg, Some(reg));
    assert_eq!(next.stack(), ["inicio"], "cerrar al restaurar no restaura");
    assert_eq!(next.built(), ["inicio"]);
}

/// 25
#[test]
fn sin_navigator() {
    let dev = Dev::new("25");
    let built = Rc::new(RefCell::new(0));
    let start = |built: Rc<RefCell<i32>>| {
        let app = App::new("dev").root(move |ui| {
            *built.borrow_mut() += 1;
            let _ = ui.text("raíz").mount();
        });
        let mut config = ui::app::config(app);
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        (config, tree)
    };
    let first = start(Rc::clone(&built));
    let _ = ui::hot::save_kept_state();
    drop(first);
    ui::hot::reset_kept_state_for_test();
    assert!(!dev.file().contains(STACK_KEY));
    let second = start(Rc::clone(&built));
    drop(second);
    assert_eq!(*built.borrow(), 2);
}

/// 26
#[test]
fn sin_restoration_registry() {
    let dev = Dev::new("26");
    let mut app = Gen::with(rules, None);
    app.nav.push("pedidos");
    app.open("recuperar", "QA_SECRET_26");
    dev.rebuild(app);
    let next = Gen::with(rules, None);
    assert_eq!(next.stack(), ["inicio", "pedidos"]);
    assert!(!dev.file().contains("QA_SECRET_26"));
}

/// 27: un registro ya cerrado deja la app sin restauración, con las mismas
/// reglas para `nui dev`.
#[test]
fn registro_desactivado() {
    let dev = Dev::new("27");
    let closed = || {
        let reg = registry();
        reg.close();
        reg
    };
    let mut app = Gen::with(rules, Some(closed()));
    app.nav.push("pedidos");
    app.open("login", "QA_SECRET_27");
    dev.rebuild(app);
    let next = Gen::with(rules, Some(closed()));
    assert_eq!(next.stack(), ["inicio", "pedidos"]);
    assert!(!dev.file().contains("QA_SECRET_27"));
}

/// 28
#[test]
fn archivo_de_desarrollo_sin_navegacion() {
    let dev = Dev::new("28");
    let _ = ui::hot::save_kept_state();
    std::fs::write(dev.dir.join("hot-state"), "").unwrap();
    starts_clean(&dev, &Gen::with(rules, None), "QA_NADA");
}

/// 29: cerrar varias veces, y reglas pedidas a un navegador cerrado, no
/// cambian nada.
#[test]
fn cierre_repetido() {
    let _dev = Dev::new("29");
    let mut app = Gen::with(rules, None);
    app.nav.push("pedidos");
    app.frame();
    let nav = app.nav.clone();
    drop(app);
    nav.no_restore("pedidos");
    nav.restore_with("inicio", |_| None);
    nav.push("detalle");
    assert_eq!(nav.stack().get(), ["inicio", "pedidos"]);
    for _ in 0..3 {
        let next = Gen::with(rules, None);
        assert_eq!(next.stack(), ["inicio", "pedidos"]);
        assert_eq!(next.built(), ["inicio", "pedidos"]);
    }
}

/// 30: ni las estadísticas ni los errores muestran parámetros. Los mensajes
/// de diagnóstico se revisan en la QA, sobre la salida de estas pruebas.
#[test]
fn ausencia_de_datos_en_logs_y_debug() {
    let dev = Dev::new("30");
    let reg = owner("QA_SECRET_OWNER");
    let mut app = Gen::with(rules, Some(reg.clone()));
    app.open("login", "QA_SECRET_30");
    app.open("detalle", "QA_SECRET_30B");
    let shown = format!("{:?} {:?}", reg.stats(), reg.capture().map(|c| c.len()));
    assert!(!shown.contains("QA_SECRET"));
    let bytes = reg.save_bytes().unwrap();
    let err = owner("otra").load_bytes(&bytes).unwrap_err();
    assert!(!format!("{err:?} {err}").contains("QA_SECRET"));
    dev.rebuild(app);
    assert!(!dev.file().contains("QA_SECRET"));
}

/// Una generación que restauró la pila del registro también deja la suya a
/// `nui dev`, con las mismas reglas, al recompilar y al recrear la app.
#[test]
fn la_pila_restaurada_del_registro_sigue_en_nui_dev() {
    let bytes = {
        let _dev = Dev::new("31a");
        let reg = registry();
        let mut b = Gen::with(rules, Some(reg.clone()));
        b.nav.push("pedidos");
        b.open("detalle", "8");
        reg.save_bytes().unwrap()
    };
    let dev = Dev::new("31");
    let reg = registry();
    reg.load_bytes(&bytes).unwrap();
    let mut app = Gen::with(rules, Some(reg));
    assert_eq!(app.stack(), ["inicio", "pedidos", "detalle"]);
    app.open("login", "QA_SECRET_31");
    drop(app);
    let app = Gen::with(rules, Some(registry()));
    assert_eq!(app.stack(), ["inicio", "pedidos", "detalle"], "al recrear");
    dev.rebuild(app);
    assert!(!dev.file().contains("QA_SECRET_31"));
    let next = Gen::with(rules, Some(registry()));
    assert_eq!(
        next.stack(),
        ["inicio", "pedidos", "detalle"],
        "al recompilar"
    );
}

/// 013-F: una captura de Android que no se acepta (dañada, que no llegó a
/// pintarse o con la cuenta por confirmar) tampoco deja paso a la pila de
/// `nui dev`, aunque esa pila sea de la misma configuración.
#[test]
fn captura_de_la_plataforma_rechazada_no_habilita_nui_dev() {
    use engine::saved_state::SavedStateHost;
    let dev = Dev::new("f1");
    let a = owner("cuenta-a");
    let mut app = Gen::with(rules, Some(a.clone()));
    app.open("detalle", "154");
    let bytes = a.save_bytes().unwrap();
    dev.rebuild(app);
    // Proceso nuevo con lo que entregue Android; el archivo de `nui dev` no cambia.
    let arrancar = |entrega: Option<Vec<u8>>, registry: RestorationRegistry| {
        ui::hot::reset_kept_state_for_test();
        let host = SavedStateHost::install();
        host.deliver(entrega);
        let started = Gen::with(rules, Some(registry));
        (host, started)
    };

    // Sin captura de la plataforma, la pila de `nui dev` vuelve.
    let (host, app) = arrancar(None, owner("cuenta-a"));
    assert_eq!(app.stack(), ["inicio", "detalle"]);
    drop(app);
    host.close();

    let (host, app) = arrancar(Some(b"NRS2 roto".to_vec()), owner("cuenta-a"));
    starts_clean(&dev, &app, "QA_NADA");
    drop(app);
    host.close();

    // La misma captura ya se intentó y no llegó a pintarse.
    let mut print: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in &bytes {
        print ^= u64::from(byte);
        print = print.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let marker = std::env::temp_dir().join("nui-restore-attempt").join("dev");
    std::fs::create_dir_all(&marker).unwrap();
    let marker = marker.join(".nui-restore-attempt");
    std::fs::write(&marker, format!("nra1 {print:016x}\n")).unwrap();
    let (host, app) = arrancar(Some(bytes.clone()), owner("cuenta-a"));
    starts_clean(&dev, &app, "QA_NADA");
    assert!(!marker.exists());
    drop(app);
    host.close();

    let pendiente = RestorationRegistry::new(Config::new("dev").owner("cuenta-a").await_owner());
    let (host, app) = arrancar(Some(bytes), pendiente);
    starts_clean(&dev, &app, "QA_NADA");
    drop(app);
    host.close();

    // La pila de `nui dev` seguía ahí: sin captura vuelve otra vez.
    let (host, app) = arrancar(None, owner("cuenta-a"));
    assert_eq!(app.stack(), ["inicio", "detalle"]);
    drop(app);
    host.close();
}
