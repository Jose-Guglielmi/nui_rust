//! Banco de pruebas: monta una vista, simula al usuario y aplica una IR nueva.

use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::{Size, Style};
use engine::tree::{Paint, WidgetId, WidgetTree};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use ui::hot::{EditorHandle, HotError};
use ui::{Scope, UiContext};

#[derive(Clone, PartialEq)]
pub(crate) struct Item {
    pub(crate) id: u32,
    pub(crate) nombre: String,
}

pub(crate) fn items(ids: &[u32], prefijo: &str) -> Vec<Item> {
    ids.iter()
        .map(|id| Item {
            id: *id,
            nombre: format!("{prefijo}{id}"),
        })
        .collect()
}

pub(crate) struct Modelo {
    pub(crate) ver: Signal<bool>,
    pub(crate) otro: Signal<bool>,
    pub(crate) a: Signal<Vec<Item>>,
    pub(crate) b: Signal<Vec<Item>>,
    pub(crate) texto: Signal<String>,
    pub(crate) texto_b: Signal<String>,
    pub(crate) cambios: AtomicUsize,
}

impl Modelo {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            ver: Signal::new(true),
            otro: Signal::new(true),
            a: Signal::new(items(&[1, 2], "a")),
            b: Signal::new(items(&[1, 2], "b")),
            texto: Signal::new(String::new()),
            texto_b: Signal::new(String::new()),
            cambios: AtomicUsize::new(0),
        })
    }

    pub(crate) fn cambio(&self) {
        self.cambios.fetch_add(1, Ordering::SeqCst);
    }
}

thread_local! {
    static MODELO: std::cell::RefCell<Option<Arc<Modelo>>> = const { std::cell::RefCell::new(None) };
    pub(crate) static CONSTRUCCIONES: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn modelo() -> Arc<Modelo> {
    MODELO.with(|m| m.borrow().clone().expect("modelo instalado"))
}

static TURNO: std::sync::Mutex<()> = std::sync::Mutex::new(());
thread_local! {
    static MIO: std::cell::RefCell<(usize, Option<std::sync::MutexGuard<'static, ()>>)> =
        const { std::cell::RefCell::new((0, None)) };
}

/// El núcleo reactivo es uno por proceso: con dos pruebas a la vez, una puede
/// encontrarlo drenando para la otra. Cada prueba espera su turno.
pub(crate) struct Turno;

impl Turno {
    pub(crate) fn tomar() -> Self {
        MIO.with(|mio| {
            let mut mio = mio.borrow_mut();
            if mio.0 == 0 {
                mio.1 = Some(TURNO.lock().unwrap_or_else(|error| error.into_inner()));
            }
            mio.0 += 1;
        });
        Self
    }
}

impl Drop for Turno {
    fn drop(&mut self) {
        let suelta = MIO.with(|mio| {
            let mut mio = mio.borrow_mut();
            mio.0 -= 1;
            if mio.0 == 0 { mio.1.take() } else { None }
        });
        drop(suelta);
    }
}

pub(crate) struct Banco {
    pub(crate) tree: WidgetTree,
    pub(crate) scope: Scope,
    pub(crate) raiz: WidgetId,
    pub(crate) vista: String,
    pub(crate) m: Arc<Modelo>,
    _turno: Turno,
}

impl Banco {
    pub(crate) fn new(montar: impl FnOnce(&mut UiContext<'_>, Arc<Modelo>)) -> Self {
        let turno = Turno::tomar();
        let m = Modelo::new();
        MODELO.with(|actual| *actual.borrow_mut() = Some(Arc::clone(&m)));
        let mut tree = WidgetTree::new();
        let raiz = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let mut ui = UiContext::new(&mut tree, &scope, raiz).unwrap();
        montar(&mut ui, Arc::clone(&m));
        let vista = ui::hot::last_registered_view_id().unwrap();
        let mut banco = Self {
            tree,
            scope,
            raiz,
            vista,
            m,
            _turno: turno,
        };
        banco.frame();
        banco
    }

    pub(crate) fn drenar(&mut self) {
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    pub(crate) fn frame(&mut self) {
        self.drenar();
        let size = Size {
            width: 400.0,
            height: 600.0,
        };
        if self.tree.needs_layout(size) {
            let _ = self.tree.compute_layout(self.raiz, size);
            let _ = self.tree.run_post_layout_hooks();
        }
        self.drenar();
    }

    pub(crate) fn intentar(&mut self, dsl: &str) -> Result<(), HotError> {
        let ir = ui_view::encode(&ui_view::parse_view(dsl.parse().unwrap()).unwrap());
        let resultado = ui::hot::apply(&mut self.tree, &self.vista, &ir).map(|_| ());
        self.frame();
        resultado
    }

    pub(crate) fn aplicar(&mut self, dsl: &str) {
        self.intentar(dsl).expect("cambio hot");
    }

    /// Lo que se ve, en orden: textos y editores (`[valor]`).
    pub(crate) fn pantalla(&self) -> Vec<String> {
        fn recorrer(tree: &WidgetTree, id: WidgetId, salida: &mut Vec<String>) {
            if let Some(editor) = ui::hot::live_editor_for_test(tree.id(), id) {
                salida.push(format!("[{}]", valor(tree, &editor)));
                return;
            }
            if let Paint::Text { content, .. } = tree.paint(id) {
                salida.push(content.to_string());
            }
            for hijo in tree.children(id) {
                recorrer(tree, *hijo, salida);
            }
        }
        let mut salida = Vec::new();
        recorrer(&self.tree, self.raiz, &mut salida);
        salida
    }

    pub(crate) fn ver(&self, esperado: &str) {
        assert_eq!(self.pantalla().join(" "), esperado);
    }

    /// Aplica y exige que la pantalla sea la del código nuevo, o que el cambio
    /// se rechace sin alterar nada.
    pub(crate) fn aplica_o_rechaza(&mut self, dsl: &str, esperado: &str) -> bool {
        let antes = self.pantalla();
        match self.intentar(dsl) {
            Ok(()) => {
                assert_eq!(
                    self.pantalla().join(" "),
                    esperado,
                    "anunció éxito con otra pantalla"
                );
                true
            }
            Err(HotError::NeedsRebuild(motivo)) => {
                println!("rechazado: {motivo}");
                assert!(!motivo.is_empty());
                assert_eq!(self.pantalla(), antes, "rechazó y dejó cambios a medias");
                false
            }
            Err(error) => panic!("{error}"),
        }
    }

    pub(crate) fn editor(&self, key: &str) -> EditorHandle {
        ui::hot::editor_handles_for_test(&self.vista, key)
            .pop()
            .or_else(|| editor_en(&self.tree, self.raiz, key))
            .unwrap_or_else(|| panic!("editor {key}"))
    }
}

impl Drop for Banco {
    fn drop(&mut self) {
        self.scope.dismount(&mut self.tree);
    }
}

/// Primer editor vivo cuyo marcador es `key`.
pub(crate) fn editor_en(tree: &WidgetTree, raiz: WidgetId, key: &str) -> Option<EditorHandle> {
    let mut pila = vec![raiz];
    while let Some(id) = pila.pop() {
        if let Some(editor) = ui::hot::live_editor_for_test(tree.id(), id) {
            let marcador = match &editor {
                EditorHandle::TextField(h) => h.borrow().placeholder(),
                EditorHandle::TextArea(h) => h.borrow().placeholder(),
            };
            if marcador == key {
                return Some(editor);
            }
        }
        pila.extend(tree.children(id).iter().rev());
    }
    None
}

pub(crate) fn id(editor: &EditorHandle) -> WidgetId {
    match editor {
        EditorHandle::TextField(h) => h.borrow().id(),
        EditorHandle::TextArea(h) => h.borrow().id(),
    }
}

pub(crate) fn valor(tree: &WidgetTree, editor: &EditorHandle) -> String {
    match editor {
        EditorHandle::TextField(h) => h.borrow().value(tree),
        EditorHandle::TextArea(h) => h.borrow().value(tree),
    }
}

pub(crate) fn escribir(tree: &mut WidgetTree, editor: &EditorHandle, texto: &str) {
    match editor {
        EditorHandle::TextField(h) => h.borrow().insert_text(tree, texto),
        EditorHandle::TextArea(h) => h.borrow().insert_text(tree, texto),
    }
}

pub(crate) fn seleccionar(
    tree: &mut WidgetTree,
    editor: &EditorHandle,
    ancla: usize,
    cursor: usize,
) {
    match editor {
        EditorHandle::TextField(h) => h.borrow().set_selection(tree, ancla, cursor),
        EditorHandle::TextArea(h) => h.borrow().set_selection(tree, ancla, cursor),
    }
}

pub(crate) fn cursor(editor: &EditorHandle) -> (Option<(usize, usize)>, usize) {
    match editor {
        EditorHandle::TextField(h) => (h.borrow().selection(), h.borrow().caret()),
        EditorHandle::TextArea(h) => (h.borrow().selection(), h.borrow().caret()),
    }
}

/// Componente con editores de los tres tipos de enlace. Cambiar `tono`
/// obliga a reconstruirlo.
#[ui::component]
pub(crate) fn Ficha(
    ui: &mut UiContext<'_>,
    tono: String,
    #[default(String::new())] inicial: String,
) -> WidgetId {
    CONSTRUCCIONES.with(|n| n.set(n.get() + 1));
    let m = modelo();
    ui::view!(ui => Column {
        key: "ficha",
        Text { key: "tono", text: { tono.clone() } }
        TextField { key: "libre", placeholder: "libre", text: { inicial.clone() }, on_change: action(m.cambio) }
        TextField { key: "enlazado", placeholder: "enlazado", text: bind(m.texto), on_change: action(m.cambio) }
        TextArea { key: "nota", placeholder: "nota", text: "" }
    })
}

/// Componente con un scroll interior más alto que su ventana.
#[ui::component]
pub(crate) fn Largo(ui: &mut UiContext<'_>, tono: String) -> WidgetId {
    ui::view!(ui => Column {
        key: "largo",
        Text { key: "tono", text: { tono.clone() } }
        Scroll { key: "desplaza", height: 100, width: 200,
            Text { key: "l1", text: "l1", height: 400, min_height: 400 }
            Text { key: "l2", text: "l2", height: 400, min_height: 400 }
        }
    })
}

/// Casilla, interruptor y deslizador sin señal del modelo.
#[ui::component]
pub(crate) fn Controles(ui: &mut UiContext<'_>, tono: String) -> WidgetId {
    let casilla = Signal::new(false);
    let nivel = Signal::new(1.0_f32);
    SENALES.with(|s| s.borrow_mut().push((casilla.clone(), nivel.clone())));
    ui::view!(ui => Column {
        key: "controles",
        Text { key: "tono", text: { tono.clone() } }
        Checkbox { key: "casilla", label: "c", checked: bind(casilla) }
        Slider { key: "nivel", label: "n", value: bind(nivel), min: 0, max: 10, step: 1 }
    })
}

#[ui::component]
pub(crate) fn Etiqueta(ui: &mut UiContext<'_>, dice: String) -> WidgetId {
    ui::view!(ui => Text { key: "e", text: { dice.clone() } })
}

/// Un editor enlazado a la señal del registro que elige la prop.
#[ui::component]
pub(crate) fn PorRegistro(ui: &mut UiContext<'_>, cual: String) -> WidgetId {
    let m = modelo();
    let texto = if cual == "a" {
        m.texto.clone()
    } else {
        m.texto_b.clone()
    };
    ui::view!(ui => Column { key: "r", TextField { key: "campo", placeholder: "campo", text: bind(texto) } })
}

pub(crate) struct Formulario {
    pub(crate) nombre: Signal<String>,
}

impl Formulario {
    pub(crate) fn nuevo() -> Self {
        Self {
            nombre: Signal::new(String::new()),
        }
    }
}

/// Las señales nacen en una función auxiliar: el componente no las reconoce
/// como propias al reconstruirse.
#[ui::component]
pub(crate) fn ConFormulario(ui: &mut UiContext<'_>, tono: String) -> WidgetId {
    let form = Formulario::nuevo();
    ui::view!(ui => Column { key: "cf",
        Text { key: "tono", text: { tono.clone() } }
        TextField { key: "campo", placeholder: "campo", text: bind(form.nombre) }
    })
}

/// Pide el foco al montarse.
#[ui::component]
pub(crate) fn ConFoco(ui: &mut UiContext<'_>, tono: String) -> WidgetId {
    let raiz = ui::view!(ui => Column { key: "cfo",
        Text { key: "tono", text: { tono.clone() } }
        TextField { key: "uno", placeholder: "uno", text: "" }
        TextField { key: "dos", placeholder: "dos", text: "" }
    });
    if tono == "pide" {
        let dos = editor_en(ui.tree(), raiz, "dos").expect("dos");
        ui.tree_mut().set_focus(Some(id(&dos)));
    }
    raiz
}

/// Monta un hijo a mano debajo de la raíz de su `view!`.
pub(crate) fn con_hijo_a_mano() -> Banco {
    Banco::new(|ui, _| {
        let raiz = ui::view!(ui => Column { key: "p",
            Text { key: "x", text: "x" }
            Text { key: "y", text: "y" }
        });
        ui.with_parent(raiz, |ui| {
            let _ = ui.text("mano").mount();
        })
        .unwrap();
    })
}

/// Cuenta montajes y desmontajes, y tiene una señal local.
#[ui::component]
pub(crate) fn Contador(ui: &mut UiContext<'_>, tono: String) -> WidgetId {
    let veces = Signal::new(0_i32);
    MONTADOS.with(|n| n.set(n.get() + 1));
    ui.scope()
        .on_cleanup(|| DESMONTADOS.with(|n| n.set(n.get() + 1)));
    CONTADORES.with(|c| c.borrow_mut().push(veces.clone()));
    POR_TONO.with(|c| c.borrow_mut().insert(tono.clone(), veces.clone()));
    let raiz = ui::view!(ui => Column { key: "contador",
        Text { key: "tono", text: { tono.clone() } }
        Text { key: "veces", text: bind(veces) }
    });
    VISTA_CONTADOR.with(|v| *v.borrow_mut() = ui::hot::last_registered_view_id());
    raiz
}

/// Un formulario dentro de otro componente.
#[ui::component]
pub(crate) fn Exterior(ui: &mut UiContext<'_>, tono: String) -> WidgetId {
    ui::view!(ui => Column { key: "exterior",
        Text { key: "fuera", text: { tono.clone() } }
        Ficha { key: "dentro", tono: "fijo" }
    })
}

/// Editor protegido y otro normal.
#[ui::component]
pub(crate) fn Acceso(ui: &mut UiContext<'_>, tono: String) -> WidgetId {
    ui::view!(ui => Column { key: "acceso",
        Text { key: "tono", text: { tono.clone() } }
        TextField { key: "usuario", placeholder: "usuario", text: "" }
        TextField { key: "clave", placeholder: "clave", text: "", secure: true }
    })
}

/// El campo se vuelve sensible según la prop.
#[ui::component]
pub(crate) fn Protegible(ui: &mut UiContext<'_>, protege: bool) -> WidgetId {
    let raiz = ui::view!(ui => Column { key: "protegible",
        TextField { key: "dato", placeholder: "dato", text: "" }
    });
    if protege {
        let campo = editor_en(ui.tree(), raiz, "dato").expect("dato");
        campo.protect(false);
    }
    raiz
}

thread_local! {
    pub(crate) static SENALES: std::cell::RefCell<Vec<(Signal<bool>, Signal<f32>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(crate) static VISTAS: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(crate) static MONTADOS: Cell<usize> = const { Cell::new(0) };
    pub(crate) static DESMONTADOS: Cell<usize> = const { Cell::new(0) };
    /// Señal del último `Contador` montado con cada tono.
    pub(crate) static POR_TONO: std::cell::RefCell<std::collections::HashMap<String, Signal<i32>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    pub(crate) static VISTA_CONTADOR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    pub(crate) static CONTADORES: std::cell::RefCell<Vec<Signal<i32>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn enfocar(b: &mut Banco, key: &str) -> WidgetId {
    let widget = id(&b.editor(key));
    b.tree.set_focus(Some(widget));
    widget
}

/// Aplicación completa: páginas, restauración y frames como en producción.
pub(crate) struct Aplicacion {
    pub(crate) tree: WidgetTree,
    config: engine::EngineConfig,
    pub(crate) registro: ui::restore::RestorationRegistry,
    _turno: Turno,
}

impl Aplicacion {
    pub(crate) fn new(
        nav: Option<ui::nav::Navigator>,
        carga: Option<Vec<u8>>,
        raiz: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
    ) -> Self {
        let turno = Turno::tomar();
        MODELO.with(|actual| *actual.borrow_mut() = Some(Modelo::new()));
        let registro = ui::restore::RestorationRegistry::new(ui::restore::Config::new("qa013j"));
        if let Some(bytes) = carga {
            registro.load_bytes(&bytes).unwrap();
        }
        let app = ui::app::App::new("QA").restoration(registro.clone());
        let app = match nav {
            Some(nav) => app.navigator(nav),
            None => app.root(raiz),
        };
        let mut config = ui::app::config(app);
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let mut app = Self {
            tree,
            config,
            registro,
            _turno: turno,
        };
        app.frame();
        app
    }

    pub(crate) fn frame(&mut self) {
        for _ in 0..3 {
            self.config.on_frame.as_mut().unwrap()(
                &mut self.tree,
                engine::config::FrameInfo::default(),
            );
            if let Some(transition) = self.tree.active_view_transition() {
                self.tree.skip_view_transition(transition);
            }
            let raiz = self.tree.root().unwrap();
            let size = Size {
                width: 400.0,
                height: 600.0,
            };
            if self.tree.needs_layout(size) {
                let _ = self.tree.compute_layout(raiz, size);
                let _ = self.tree.run_post_layout_hooks();
            }
        }
    }

    pub(crate) fn aplicar(&mut self, vista: &str, dsl: &str) -> Result<(), HotError> {
        let ir = ui_view::encode(&ui_view::parse_view(dsl.parse().unwrap()).unwrap());
        let resultado = ui::hot::apply(&mut self.tree, vista, &ir).map(|_| ());
        self.frame();
        resultado
    }

    pub(crate) fn editor(&self, key: &str) -> EditorHandle {
        editor_en(&self.tree, self.tree.root().unwrap(), key)
            .unwrap_or_else(|| panic!("editor {key}"))
    }
}

pub(crate) fn scroll_en(tree: &WidgetTree, raiz: WidgetId) -> WidgetId {
    let mut pila = vec![raiz];
    while let Some(id) = pila.pop() {
        if tree.scroll_policy(id).is_some()
            && (tree.scroll_metrics(id)).is_some_and(|m| m.max_offset.iter().any(|m| *m > 0.0))
        {
            return id;
        }
        pila.extend(tree.children(id));
    }
    panic!("scroll")
}

pub(crate) fn escribir_al_final(tree: &mut WidgetTree, editor: &EditorHandle, texto: &str) {
    let fin = valor(tree, editor).chars().count();
    match editor {
        EditorHandle::TextField(h) => h.borrow().set_caret(tree, fin),
        EditorHandle::TextArea(h) => h.borrow().set_caret(tree, fin),
    }
    escribir(tree, editor, texto);
}
