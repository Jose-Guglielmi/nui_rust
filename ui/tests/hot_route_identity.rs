//! P054: dos instancias de una misma ruta no comparten identidad de estado.
//!
//! Ejecuta la app real (`ui::app::config`) sin ventana y procesos sucesivos de
//! `nui dev` con `reset_kept_state_for_test` sobre el archivo real. Todos los
//! valores son sintéticos.
#![cfg(debug_assertions)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::{Style, prelude::Size};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::hot::EditorHandle;
use ui::nav::Navigator;
use ui::{Scope, UiContext};

static LOCK: Mutex<()> = Mutex::new(());

fn hex(value: &str) -> String {
    value.bytes().map(|byte| format!("{byte:02x}")).collect()
}

/// Sesión de `nui dev` con archivo propio.
struct Dev {
    dir: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

impl Dev {
    fn new(name: &str) -> Self {
        let guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("p054-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        ui::hot::reset_kept_state_for_test();
        unsafe {
            std::env::set_var("NUI_HOT_STATE_FILE", dir.join("hot-state"));
            std::env::set_var("NUI_DEV_SESSION", "p054");
        }
        Self { dir, _guard: guard }
    }

    fn save(&self) -> String {
        let _ = ui::hot::save_kept_state();
        std::fs::read_to_string(self.dir.join("hot-state")).unwrap_or_default()
    }

    fn guarda(&self, valor: &str) -> bool {
        self.save().contains(&hex(valor))
    }

    fn restart(&self) {
        ui::hot::reset_kept_state_for_test();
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

/// Una página `editar` montada, en orden de montaje.
#[derive(Clone)]
struct Pagina {
    pedido: String,
    texto: Signal<String>,
    editor: EditorHandle,
}

#[derive(Clone, Default)]
struct Paginas(Rc<RefCell<Vec<Pagina>>>);

impl Paginas {
    fn ultima(&self) -> Pagina {
        self.0.borrow().last().expect("página montada").clone()
    }
    fn n(&self, index: usize) -> Pagina {
        self.0.borrow()[index].clone()
    }
    fn todas(&self) -> Vec<Pagina> {
        self.0.borrow().clone()
    }
}

struct App {
    tree: WidgetTree,
    config: EngineConfig,
    nav: Navigator,
    paginas: Paginas,
}

/// Rutas `inicio` y `editar`; `configurar` agrega otras.
fn app(configurar: impl FnOnce(&Navigator)) -> App {
    let nav = Navigator::new();
    let paginas = Paginas::default();
    nav.route("inicio", |ui, _| {
        let _ = ui.text("inicio").mount();
    });
    let montadas = paginas.clone();
    nav.route("editar", move |ui, pedido| {
        let texto = Signal::new(format!("inicial {pedido}"));
        let _ = ui::view!(ui => Column {
            key: "editar",
            TextField { key: "texto", text: bind(texto) }
        });
        let vista = ui::hot::last_registered_view_id().unwrap();
        let editor = ui::hot::editor_handles_for_test(&vista, "texto")
            .pop()
            .unwrap();
        montadas.0.borrow_mut().push(Pagina {
            pedido,
            texto,
            editor,
        });
    });
    // P072: la pila de `nui dev` solo guarda parámetros autorizados.
    nav.restore_with("editar", |pedido| Some(pedido.to_owned()));
    configurar(&nav);
    nav.start("inicio");
    let mut config = ui::app::config(ui::app::App::new("hot-route").navigator(nav.clone()));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let mut app = App {
        tree,
        config,
        nav,
        paginas,
    };
    app.frame();
    app
}

impl App {
    fn frame(&mut self) {
        let _ = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
        let root = self.tree.root().unwrap();
        self.tree.compute_layout(
            root,
            Size {
                width: 360.0,
                height: 640.0,
            },
        );
    }

    fn abrir(&mut self, pedido: &str) -> Pagina {
        self.nav.push_with("editar", pedido);
        self.frame();
        self.paginas.ultima()
    }

    /// El usuario escribe en el editor de la página.
    fn escribir(&mut self, pagina: &Pagina, valor: &str) {
        let EditorHandle::TextField(campo) = &pagina.editor else {
            panic!("TextField esperado")
        };
        campo.borrow_mut().set_value(&mut self.tree, valor);
        self.frame();
        assert_eq!(pagina.texto.get(), valor);
    }

    fn comprobar(&self, pagina: &Pagina, valor: &str) {
        let EditorHandle::TextField(campo) = &pagina.editor else {
            panic!("TextField esperado")
        };
        assert_eq!(pagina.texto.get(), valor, "señal de {:?}", pagina.pedido);
        assert_eq!(
            campo.borrow().value(&self.tree),
            valor,
            "editor de {:?}",
            pagina.pedido
        );
    }

    fn volver(&mut self) {
        assert!(self.nav.pop());
        self.frame();
    }

    fn cerrar(mut self) {
        self.nav = Navigator::new();
    }
}

#[test]
fn abrir_otro_pedido_no_borra_el_primero() {
    let _dev = Dev::new("basico");
    let mut app = app(|_| {});
    let cien = app.abrir("100");
    app.escribir(&cien, "texto del 100");
    let doscientos = app.abrir("200");
    app.comprobar(&cien, "texto del 100");
    app.comprobar(&doscientos, "inicial 200");
    app.escribir(&doscientos, "texto del 200");
    app.comprobar(&cien, "texto del 100");
    app.volver();
    app.comprobar(&cien, "texto del 100");
    app.cerrar();
}

#[test]
fn sin_sesion_de_desarrollo_tampoco_se_toca_el_estado_vivo() {
    let dev = Dev::new("sin-sesion");
    unsafe { std::env::remove_var("NUI_DEV_SESSION") };
    dev.restart();
    let mut app = app(|_| {});
    let a = app.abrir("100");
    app.escribir(&a, "texto del 100");
    let _ = app.abrir("200");
    app.comprobar(&a, "texto del 100");
    app.cerrar();
}

#[test]
fn diez_instancias_con_parametros_distintos_iguales_y_vacios() {
    let _dev = Dev::new("diez");
    for parametros in [
        (0..10).map(|n| n.to_string()).collect::<Vec<_>>(),
        vec!["7".to_string(); 10],
        vec![String::new(); 10],
    ] {
        let mut app = app(|_| {});
        let mut abiertas = Vec::new();
        for (n, pedido) in parametros.iter().enumerate() {
            let pagina = app.abrir(pedido);
            app.escribir(&pagina, &format!("propio {n}"));
            abiertas.push(pagina);
            for (m, anterior) in abiertas.iter().enumerate() {
                app.comprobar(anterior, &format!("propio {m}"));
            }
        }
        while abiertas.len() > 1 {
            app.volver();
            abiertas.pop();
            for (m, anterior) in abiertas.iter().enumerate() {
                app.comprobar(anterior, &format!("propio {m}"));
            }
        }
        app.cerrar();
    }
}

#[test]
fn replace_y_navegacion_durante_una_transicion() {
    let _dev = Dev::new("replace");
    let mut app = app(|nav| {
        nav.transition(200.0);
    });
    let a = app.abrir("100");
    app.escribir(&a, "uno");
    // La transición de la segunda página sigue en curso al abrir la tercera.
    let b = app.abrir("200");
    app.escribir(&b, "dos");
    let c = app.abrir("300");
    app.escribir(&c, "tres");
    app.comprobar(&a, "uno");
    app.comprobar(&b, "dos");
    app.nav.replace("editar");
    app.frame();
    let d = app.paginas.ultima();
    app.comprobar(&d, "inicial ");
    app.comprobar(&b, "dos");
    app.comprobar(&a, "uno");
    app.cerrar();
}

#[test]
fn navegar_desde_un_callback_no_altera_la_pagina_de_origen() {
    let _dev = Dev::new("callback");
    let mut app = app(|_| {});
    let a = app.abrir("100");
    app.escribir(&a, "antes de navegar");
    let EditorHandle::TextField(campo) = &a.editor else {
        unreachable!()
    };
    let id = campo.borrow().id();
    let nav = app.nav.clone();
    let _ = app.tree.add_blur_listener(
        id,
        Box::new(move |_, _| nav.push_with("editar", "desde-blur")),
    );
    app.tree.set_focus(Some(id));
    app.tree.set_focus(None);
    app.frame();
    assert_eq!(app.paginas.ultima().pedido, "desde-blur");
    app.comprobar(&a, "antes de navegar");
    app.cerrar();
}

#[test]
fn un_valor_restaurado_y_editado_sobrevive_a_otra_instancia() {
    let dev = Dev::new("restaurado-editado");
    let mut primera = app(|_| {});
    let a = primera.abrir("100");
    primera.escribir(&a, "guardado");
    let _ = dev.save();
    primera.cerrar();
    dev.restart();
    let mut app = app(|_| {});
    let a = app.paginas.n(0);
    app.comprobar(&a, "guardado");
    app.escribir(&a, "editado después");
    let b = app.abrir("200");
    app.comprobar(&a, "editado después");
    app.comprobar(&b, "inicial 200");
    app.cerrar();
}

#[test]
fn cada_pagina_recupera_lo_suyo_tras_recompilar() {
    let dev = Dev::new("recompilar");
    let pedidos = ["100", "200", "200", ""];
    let mut viva = app(|_| {});
    for (n, pedido) in pedidos.iter().enumerate() {
        let pagina = viva.abrir(pedido);
        viva.escribir(&pagina, &format!("texto {n}"));
    }
    // Diez procesos sucesivos, cada uno con una edición nueva.
    for vuelta in 0..10 {
        let _ = dev.save();
        viva.cerrar();
        dev.restart();
        viva = app(|_| {});
        let paginas = viva.paginas.todas();
        assert_eq!(paginas.len(), pedidos.len(), "pila restaurada");
        for (n, pagina) in paginas.iter().enumerate() {
            assert_eq!(pagina.pedido, pedidos[n]);
            let esperado = if n == 1 && vuelta > 0 {
                format!("vuelta {}", vuelta - 1)
            } else {
                format!("texto {n}")
            };
            viva.comprobar(pagina, &esperado);
        }
        viva.escribir(&paginas[1], &format!("vuelta {vuelta}"));
    }
    viva.cerrar();
}

#[test]
fn una_pagina_nueva_no_hereda_de_una_que_ya_no_esta() {
    let dev = Dev::new("pila-perdida");
    let mut primera = app(|nav| {
        nav.route("temporal", |ui, _| {
            let _ = ui.text("temporal").mount();
        });
    });
    let a = primera.abrir("100");
    primera.escribir(&a, "solo del 100");
    primera.nav.push("temporal");
    primera.frame();
    assert!(dev.guarda("solo del 100"));
    primera.cerrar();
    dev.restart();
    // La ruta `temporal` desapareció del código: la pila se descarta.
    let mut app = app(|_| {});
    assert!(app.paginas.todas().is_empty());
    for pedido in ["200", "100"] {
        let nueva = app.abrir(pedido);
        app.comprobar(&nueva, &format!("inicial {pedido}"));
    }
    assert!(!dev.guarda("solo del 100"), "nadie puede reclamarlo ya");
    app.cerrar();
}

#[test]
fn cerrar_una_pagina_libera_su_registro() {
    let dev = Dev::new("liberar");
    let mut app = app(|_| {});
    let antes = ui::hot::registered_for_test();
    for vuelta in 0..100 {
        let pagina = app.abrir("100");
        app.escribir(&pagina, &format!("vuelta {vuelta}"));
        if vuelta % 10 == 0 {
            assert!(dev.guarda(&format!("vuelta {vuelta}")), "clave unívoca");
        }
        app.volver();
        assert_eq!(ui::hot::registered_for_test(), antes);
    }
    assert!(
        !dev.guarda("vuelta 90"),
        "las páginas cerradas no se guardan"
    );
    let pagina = app.abrir("100");
    app.comprobar(&pagina, "inicial 100");
    app.cerrar();
}

/// Vista sin página ni componente: dos montajes simultáneos son ambiguos.
fn suelta(tree: &mut WidgetTree, root: WidgetId, texto: &Signal<String>) -> Scope {
    let scope = Scope::new();
    let mut ui = UiContext::new(tree, &scope, root).unwrap();
    let texto = texto.clone();
    let _ = ui::view!(ui => Column {
        key: "suelta",
        TextField { key: "a", text: bind(texto) }
        TextField { key: "b", text: bind(texto) }
    });
    scope
}

fn arbol() -> (WidgetTree, WidgetId) {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    (tree, root)
}

#[test]
fn una_clave_ambigua_no_toca_lo_vivo_y_se_recupera_al_desmontar() {
    let dev = Dev::new("ambigua");
    let (mut tree, root) = arbol();
    let (a, b) = (
        Signal::new("a inicial".to_string()),
        Signal::new("b inicial".to_string()),
    );
    let mut vista_a = suelta(&mut tree, root, &a);
    a.set("a editada".to_string());
    assert!(dev.guarda("a editada"));
    let mut vista_b = suelta(&mut tree, root, &b);
    assert_eq!(a.get(), "a editada");
    assert_eq!(b.get(), "b inicial");
    let contenido = dev.save();
    assert!(
        !contenido.contains(&hex("a editada")),
        "ambigua: no se guarda"
    );
    vista_b.dismount(&mut tree);
    assert!(dev.guarda("a editada"), "vuelve a ser unívoca");
    vista_a.dismount(&mut tree);
    // La señal sobrevive a su vista: se sigue guardando.
    assert!(dev.guarda("a editada"));
    // Otra instancia toma la clave sin heredar nada.
    let mut vista_b = suelta(&mut tree, root, &b);
    assert_eq!(b.get(), "b inicial");
    assert_eq!(a.get(), "a editada");
    vista_b.dismount(&mut tree);
}

#[test]
fn solo_se_deshace_una_restauracion_que_nadie_edito() {
    for editar in ["no", "si", "ida-y-vuelta"] {
        let dev = Dev::new(&format!("deshacer-{editar}"));
        let (mut tree, root) = arbol();
        let original = Signal::new(String::new());
        let mut vista = suelta(&mut tree, root, &original);
        original.set("guardado".to_string());
        assert!(dev.guarda("guardado"));
        vista.dismount(&mut tree);
        dev.restart();
        let a = Signal::new("inicial".to_string());
        let mut vista_a = suelta(&mut tree, root, &a);
        assert_eq!(a.get(), "guardado");
        let esperado = match editar {
            "no" => "inicial",
            "si" => {
                a.set("editado".to_string());
                "editado"
            }
            _ => {
                a.set("otro".to_string());
                a.set("guardado".to_string());
                "guardado"
            }
        };
        let mut vista_b = suelta(&mut tree, root, &Signal::new("b".to_string()));
        assert_eq!(a.get(), esperado, "edición: {editar}");
        vista_a.dismount(&mut tree);
        vista_b.dismount(&mut tree);
    }
}

#[test]
fn registrar_dos_veces_la_misma_senal_es_inocuo() {
    let dev = Dev::new("misma-senal");
    let (mut tree, root) = arbol();
    let texto = Signal::new("inicial".to_string());
    ui::hot::keep("app.texto", &texto);
    let mut vistas = vec![suelta(&mut tree, root, &texto)];
    texto.set("primera".to_string());
    assert!(dev.guarda("primera"));
    texto.set("segunda".to_string());
    // Volver a registrarla no puede traer la copia del SAVE anterior.
    ui::hot::keep("app.texto", &texto);
    vistas.push(suelta(&mut tree, root, &texto));
    assert_eq!(texto.get(), "segunda");
    assert!(dev.guarda("segunda"));
    dev.restart();
    let nueva = Signal::new("inicial".to_string());
    vistas.push(suelta(&mut tree, root, &nueva));
    ui::hot::keep("app.texto", &nueva);
    assert_eq!(nueva.get(), "segunda");
    for mut vista in vistas {
        vista.dismount(&mut tree);
    }
}

/// Su códec vuelve a entrar en el registro, como haría cualquier callback de
/// la app: con el candado tomado sería un interbloqueo.
#[derive(Clone, PartialEq)]
struct Reentrante(u32);

impl ui::hot::HotCodec for Reentrante {
    fn encode_hot(&self) -> String {
        self.0.to_string()
    }
    fn decode_hot(value: &str) -> Option<Self> {
        ui::hot::keep("reentrante.otra", &Signal::new(1_u32));
        Some(Self(value.parse().ok()?))
    }
}

#[test]
fn restaurar_no_ejecuta_codigo_de_la_app_con_el_candado() {
    let dev = Dev::new("candado");
    let original = Signal::new(Reentrante(1));
    ui::hot::keep_auto("reentrante", &original);
    original.set(Reentrante(7));
    let _ = dev.save();
    dev.restart();
    let nueva = Signal::new(Reentrante(1));
    ui::hot::keep_auto("reentrante", &nueva);
    assert_eq!(nueva.get().0, 7);
}

const SECRETO: &str = "QA_SECRET_013B3_RUTA";

/// Dos pedidos guardados como texto normal; el campo pasa a ser sensible.
#[test]
fn las_claves_por_pagina_no_eluden_la_proteccion() {
    let dev = Dev::new("proteccion");
    let mut viva = app(|_| {});
    for pedido in ["100", "200"] {
        let pagina = viva.abrir(pedido);
        viva.escribir(&pagina, &format!("{SECRETO}_{pedido}"));
    }
    let contenido = dev.save();
    assert!(
        contenido.contains(&hex(SECRETO)),
        "control: todavía es normal"
    );
    let vista = ui::hot::last_registered_view_id().unwrap();

    // Alcance sin verificar (013-B2.1): por prefijo de vista, vivas y diferidas.
    let alcance = || [format!("*{}:", vista.split(':').next().unwrap())];
    ui::hot::protect_save(alcance());
    assert!(!dev.save().contains(&hex(SECRETO)));
    ui::hot::protect_save([]);
    assert!(dev.guarda(SECRETO), "el alcance no marca la señal");
    viva.cerrar();
    dev.restart();
    ui::hot::protect_save(alcance());
    assert!(!dev.save().contains(&hex(SECRETO)), "filas diferidas");

    // Identidad confirmada: marca todas las páginas a la vez.
    dev.restart();
    let mut viva = app(|_| {});
    for pedido in ["100", "200"] {
        let pagina = viva.abrir(pedido);
        viva.escribir(&pagina, &format!("{SECRETO}_{pedido}"));
    }
    assert!(dev.guarda(SECRETO));
    ui::hot::protect_identities([format!("{vista}:texto")]);
    // Las dos primeras las restauró la pila, ya sin texto; las otras dos se
    // abrieron y escribieron en este proceso.
    for (n, pagina) in viva.paginas.todas().iter().enumerate() {
        assert!(pagina.texto.is_sensitive(), "{:?}", pagina.pedido);
        assert_eq!(pagina.texto.get().contains(SECRETO), n >= 2, "página {n}");
    }
    assert!(!dev.save().contains(&hex(SECRETO)));
    // Una apertura nueva nace protegida.
    assert!(viva.abrir("300").texto.is_sensitive());
    viva.cerrar();
}

/// El código nuevo declara el campo `secure` y solo monta una de las páginas.
#[test]
fn declarar_sensible_un_campo_limpia_las_filas_de_todas_las_paginas() {
    let dev = Dev::new("declarado");
    let identidad = "src/ui.rs:editar#view0:texto";
    let (mut tree, root) = arbol();
    let montar = |tree: &mut WidgetTree, clave: &str, segura: bool, texto: &Signal<String>| {
        let scope = Scope::new();
        let mut ui = UiContext::new(tree, &scope, root).unwrap();
        ui.with_key(clave, |ui| {
            let registrar = if segura {
                ui::hot::protect_auto_in::<String>
            } else {
                ui::hot::keep_auto_with_legacy_key_in::<String>
            };
            registrar(ui.scope(), "editar/texto", identidad, texto);
        })
        .unwrap();
        scope
    };
    let (a, b) = (
        Signal::new(format!("{SECRETO}_A")),
        Signal::new(format!("{SECRETO}_B")),
    );
    let mut scopes = vec![
        montar(&mut tree, "a", false, &a),
        montar(&mut tree, "b", false, &b),
    ];
    let contenido = dev.save();
    assert!(contenido.contains(&hex(&format!("{SECRETO}_A"))));
    assert!(contenido.contains(&hex(&format!("{SECRETO}_B"))));
    dev.restart();
    let nueva = Signal::new(String::new());
    scopes.push(montar(&mut tree, "a", true, &nueva));
    assert_eq!(nueva.get(), "");
    let archivo = std::fs::read_to_string(dev.dir.join("hot-state")).unwrap();
    assert!(
        !archivo.contains(&hex(SECRETO)),
        "sin esperar al próximo SAVE"
    );
    for mut scope in scopes {
        scope.dismount(&mut tree);
    }
}

struct Cliente {
    correo: String,
    nota: Signal<String>,
}
impl PartialEq for Cliente {
    fn eq(&self, other: &Self) -> bool {
        self.correo == other.correo
    }
}
struct Modelo {
    clientes: Signal<Vec<std::sync::Arc<Cliente>>>,
}
#[ui::component]
fn Nota(ui: &mut UiContext<'_>, nota: engine::state::Signal<String>, clave: String) -> WidgetId {
    let montar = |ui: &mut UiContext<'_>| ui::view!(ui => Column { key: "n", TextField { key: "t", text: bind(nota) } });
    if clave.is_empty() {
        montar(ui)
    } else {
        ui.with_key(&clave, montar).unwrap()
    }
}

/// Una clave de fila que no es un entero puede ser un dato del usuario.
#[test]
fn las_claves_de_fila_textuales_no_llegan_al_disco() {
    let dev = Dev::new("claves-texto");
    for (clave, se_guarda) in [("", false), ("cliente-1", true)] {
        dev.restart();
        let (mut tree, root) = arbol();
        let cliente = std::sync::Arc::new(Cliente {
            correo: "persona@ejemplo.test".into(),
            nota: Signal::new("nota del cliente".into()),
        });
        let modelo = Rc::new(Modelo {
            clientes: Signal::new(vec![std::sync::Arc::clone(&cliente)]),
        });
        let mut scope = Scope::new();
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let clave = clave.to_string();
        let _ = ui::view!(ui => Column {
            key: "clientes",
            for cliente in modelo.clientes, key = cliente.correo.clone() {
                Nota { key: "nota", nota: { cliente.nota.clone() }, clave: { clave.clone() } }
            }
        });
        let contenido = dev.save();
        assert!(!contenido.contains(&hex("persona@ejemplo.test")));
        assert_eq!(contenido.contains(&hex("nota del cliente")), se_guarda);
        scope.dismount(&mut tree);
    }
}

/// SAVE corre en el hilo de conexión mientras la interfaz navega.
#[test]
fn guardar_en_paralelo_con_la_navegacion() {
    let dev = Dev::new("paralelo");
    let mut app = app(|_| {});
    let base = app.abrir("base");
    app.escribir(&base, "base viva");
    let (pedir, pedidos) = std::sync::mpsc::channel::<()>();
    let guardados = std::thread::spawn(move || {
        pedidos
            .iter()
            .map(|()| ui::hot::save_kept_state())
            .filter(|claves| *claves > 0)
            .count()
    });
    for n in 0..60 {
        pedir.send(()).unwrap();
        let pagina = app.abrir("base");
        app.escribir(&pagina, &format!("pagina {n}"));
        app.comprobar(&base, "base viva");
        app.volver();
    }
    drop(pedir);
    assert_eq!(guardados.join().unwrap(), 60);
    assert!(dev.guarda("base viva"));
    app.cerrar();
}
