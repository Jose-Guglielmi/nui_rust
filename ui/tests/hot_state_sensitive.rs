//! P053: los datos sensibles no salen de la memoria viva del proceso.
//!
//! Todos los valores son sintéticos. Cada prueba simula procesos sucesivos de
//! `nui dev` con `reset_kept_state_for_test` y lee el archivo real.
#![cfg(debug_assertions)]

use engine::semantics::SemanticsHandle;
use engine::state::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use ui::compose::TreeHandle;
use ui::hot::EditorHandle;
use ui::{ContextStore, Scope, UiContext};

const SECRET: &str = "QA_SECRET_013B2_7F92_XYZ";
const SECRET_2: &str = "QA_SECRET_013B2_OTRO_ÑÁ🔑";

static LOCK: Mutex<()> = Mutex::new(());

fn hex(value: &str) -> String {
    value.bytes().map(|byte| format!("{byte:02x}")).collect()
}

/// Directorio y sesión propios; al soltarlo no deja rastro.
struct Dev {
    dir: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

impl Dev {
    fn new(name: &str) -> Self {
        let guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("p053-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        ui::hot::reset_kept_state_for_test();
        unsafe {
            std::env::set_var("NUI_HOT_STATE_FILE", dir.join("hot-state"));
            std::env::set_var("NUI_DEV_SESSION", "p053");
        }
        Self { dir, _guard: guard }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("hot-state")
    }

    fn save(&self) -> usize {
        ui::hot::save_kept_state()
    }

    /// El proceso muere y arranca otro con el mismo snapshot.
    fn restart(&self) {
        ui::hot::reset_kept_state_for_test();
    }

    fn contents(&self) -> String {
        std::fs::read_to_string(self.file()).unwrap_or_default()
    }

    /// Busca en TODOS los archivos del directorio, temporales incluidos, en
    /// claro y con las codificaciones del motor.
    fn leaks(&self, value: &str) -> bool {
        let once = hex(value);
        let needles = [value.to_string(), once.to_uppercase(), hex(&once), once];
        std::fs::read_dir(&self.dir).unwrap().any(|entry| {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            needles.iter().any(|needle| text.contains(needle))
        })
    }

    fn assert_clean(&self) {
        assert!(!self.leaks(SECRET), "secreto en disco");
        assert!(!self.leaks(SECRET_2), "segundo secreto en disco");
    }

    fn keeps(&self, value: &str) -> bool {
        self.contents().contains(&hex(value))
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

struct Page {
    tree: WidgetTree,
    scope: Scope,
    view: String,
    semantics: SemanticsHandle,
}

impl Page {
    fn mount(build: impl FnOnce(&mut UiContext<'_>)) -> Self {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let store = ContextStore::new();
        let semantics = SemanticsHandle::new();
        store.provide(semantics.clone());
        {
            let mut ui = UiContext::new(&mut tree, &scope, root)
                .unwrap()
                .with_context_store(&store);
            build(&mut ui);
        }
        Self {
            tree,
            scope,
            view: ui::hot::last_registered_view_id().unwrap(),
            semantics,
        }
    }

    fn editor_in(&self, view: &str, key: &str) -> EditorHandle {
        ui::hot::editor_handles_for_test(view, key)
            .into_iter()
            .find(|editor| match editor {
                EditorHandle::TextField(handle) => handle.borrow().tree_id() == self.tree.id(),
                EditorHandle::TextArea(handle) => handle.borrow().tree_id() == self.tree.id(),
            })
            .unwrap_or_else(|| panic!("editor {key} no registrado"))
    }

    fn editor(&self, key: &str) -> EditorHandle {
        self.editor_in(&self.view.clone(), key)
    }

    fn write(&mut self, key: &str, value: &str) {
        match self.editor(key) {
            EditorHandle::TextField(handle) => handle.borrow_mut().set_value(&mut self.tree, value),
            EditorHandle::TextArea(handle) => handle.borrow().set_value(&mut self.tree, value),
        }
    }

    fn read(&self, key: &str) -> String {
        match self.editor(key) {
            EditorHandle::TextField(handle) => handle.borrow().value(&self.tree),
            EditorHandle::TextArea(handle) => handle.borrow().value(&self.tree),
        }
    }

    fn close(mut self) {
        self.scope.dismount(&mut self.tree);
    }
}

struct Login {
    usuario: Signal<String>,
    clave: Signal<String>,
    codigo: Signal<String>,
    notas: Signal<String>,
}

impl Login {
    fn new() -> Self {
        let text = || Signal::new(String::new());
        Self {
            usuario: text(),
            clave: text(),
            codigo: text(),
            notas: text(),
        }
    }
}

fn login(m: &Login) -> Page {
    Page::mount(|ui| {
        let _ = ui::view!(ui => Column {
            key: "login",
            TextField { key: "usuario", text: bind(m.usuario) }
            TextField { key: "clave", text: bind(m.clave), secure: true }
            TextField { key: "codigo", text: bind(m.codigo), sensitive: true }
            TextArea { key: "notas", text: bind(m.notas) }
        });
    })
}

/// Misma señal `clave`, en un campo que nadie marcó.
fn plain(m: &Login) -> Page {
    Page::mount(|ui| {
        let _ = ui::view!(ui => Column {
            key: "plain",
            TextField { key: "clave", text: bind(m.clave) }
        });
    })
}

/// Versión futura de `plain`: otro proceso compila el mismo `bind` marcado.
/// Reproduce la clave y la identidad que dejó la versión sin marcar.
fn pending_row(dev: &Dev, value: &str) {
    let m = Login::new();
    let mut page = plain(&m);
    page.write("clave", value);
    assert!(dev.save() >= 1);
    assert!(dev.keeps(value), "un campo normal sí se conserva");
    page.close();
    dev.restart();
}

// 01, 02, 03, 04, 05, 07, 29, 32, 33
#[test]
fn formulario_mixto_conserva_lo_normal_y_excluye_lo_sensible() {
    let dev = Dev::new("mixto");
    let m = Login::new();
    let mut page = login(&m);
    page.write("usuario", "usuario-visible");
    page.write("clave", SECRET);
    page.write("codigo", SECRET_2);
    page.write("notas", "línea 1\nlínea 2");
    assert_eq!(dev.save(), 2);
    dev.assert_clean();
    assert!(dev.keeps("usuario-visible") && dev.keeps("línea 1\nlínea 2"));
    assert_eq!(m.clave.get(), SECRET, "excluir no toca el valor vivo");
    assert_eq!(page.read("codigo"), SECRET_2);

    dev.restart();
    let m = Login::new();
    let page = login(&m);
    assert_eq!(m.usuario.get(), "usuario-visible");
    assert_eq!(page.read("notas"), "línea 1\nlínea 2");
    assert_eq!(m.clave.get(), "");
    assert_eq!(page.read("codigo"), "");
}

// 06, 08, 27
#[test]
fn vacio_largo_y_guardado_repetido() {
    let dev = Dev::new("largo");
    let m = Login::new();
    let mut page = login(&m);
    dev.save();
    let largo = SECRET.repeat(5_000);
    page.write("clave", &largo);
    for _ in 0..10 {
        page.write("usuario", "x");
        dev.save();
        dev.assert_clean();
    }
    assert!(
        dev.contents().len() < 4_096,
        "el tamaño tampoco delata el texto"
    );
    assert_eq!(m.clave.get(), largo);
}

// 09, 10
#[test]
fn senal_compartida_prevalece_la_exclusion_en_cualquier_orden() {
    let dev = Dev::new("compartida");
    for normal_primero in [true, false] {
        dev.restart();
        let m = Login::new();
        let pages = if normal_primero {
            [plain(&m), login(&m)]
        } else {
            [login(&m), plain(&m)]
        };
        m.clave.set(SECRET.into());
        dev.save();
        dev.assert_clean();
        assert_eq!(m.clave.get(), SECRET);
        pages.into_iter().for_each(Page::close);
    }
}

#[test]
fn dos_editores_de_la_misma_vista_con_la_misma_senal() {
    let dev = Dev::new("misma-vista");
    let m = Login::new();
    let _page = Page::mount(|ui| {
        let _ = ui::view!(ui => Column {
            key: "raiz",
            TextField { key: "normal", text: bind(m.clave) }
            TextField { key: "marcado", text: bind(m.clave), sensitive: true }
        });
    });
    m.clave.set(SECRET.into());
    dev.save();
    dev.assert_clean();
}

// 11, 12, 13
#[test]
fn el_registro_manual_no_elude_la_exclusion() {
    let dev = Dev::new("manual");
    let m = Login::new();
    let lista = Signal::new(vec![Some(SECRET.to_string())]);
    ui::hot::keep("app.antes", &m.clave);
    let _page = login(&m);
    ui::hot::keep("app.despues", &m.clave);
    ui::hot::keep_with("app.codec", &m.clave, String::clone, |v| Some(v.into()));
    lista.mark_sensitive();
    ui::hot::keep("app.lista", &lista);
    m.clave.set(SECRET.into());
    dev.save();
    dev.assert_clean();
    assert!(!dev.keeps("app.antes") && !dev.keeps("app.codec"));
}

#[test]
fn marcar_la_senal_directamente_despues_de_registrarla() {
    let dev = Dev::new("directa");
    let clave = Signal::new(SECRET.to_string());
    ui::hot::keep("app.clave", &clave);
    dev.save();
    assert!(dev.leaks(SECRET), "todavía era un dato normal");
    clave.mark_sensitive();
    dev.save();
    dev.assert_clean();
    assert_eq!(clave.get(), SECRET);
}

// 14, 15, 30
#[ui::component]
fn Pin(ui: &mut UiContext<'_>, titulo: String) -> WidgetId {
    let pin = Signal::new(String::new());
    let nota = Signal::new(String::new());
    let m = PinModel { pin, nota };
    let root = ui::view!(ui => Column {
        key: "pin-raiz",
        Text { key: "titulo", text: { titulo.clone() } }
        TextField { key: "pin", text: bind(m.pin), sensitive: true }
        TextField { key: "suelto", secure: true }
        TextField { key: "nota", text: bind(m.nota) }
        TextField { key: "suelto-normal" }
    });
    *PIN_VIEW.lock().unwrap() = ui::hot::last_registered_view_id();
    root
}

struct PinModel {
    pin: Signal<String>,
    nota: Signal<String>,
}

static PIN_VIEW: Mutex<Option<String>> = Mutex::new(None);

#[test]
fn componentes_anidados_del_mismo_tipo() {
    let dev = Dev::new("anidado");
    let mut page = Page::mount(|ui| {
        let _ = ui::view!(ui => Column {
            key: "raiz",
            Row { key: "fila", Pin { key: "a", titulo: "A" } }
            Pin { key: "b", titulo: "B" }
        });
    });
    let view = PIN_VIEW.lock().unwrap().clone().unwrap();
    for (editor, value) in ui::hot::editor_handles_for_test(&view, "pin")
        .into_iter()
        .zip([SECRET, SECRET_2])
    {
        let EditorHandle::TextField(field) = editor else {
            panic!()
        };
        field.borrow_mut().set_value(&mut page.tree, value);
    }
    dev.save();
    dev.assert_clean();
    let before = ui::hot::live_editor_count_for_test(page.tree.id());
    assert!(before >= 8);
    page.scope.dismount(&mut page.tree);
    assert_eq!(ui::hot::live_editor_count_for_test(page.tree.id()), 0);
    dev.save();
    dev.assert_clean();
}

// 25
#[test]
fn reconstruir_un_componente_no_traslada_el_secreto() {
    let dev = Dev::new("reconstruir");
    let mut page = Page::mount(|ui| {
        let _ = ui::view!(ui => Column { key: "raiz", Pin { key: "a", titulo: "A" } });
    });
    let pin = PIN_VIEW.lock().unwrap().clone().unwrap();
    for (key, value) in [
        ("pin", SECRET),
        ("suelto", SECRET_2),
        ("nota", "nota"),
        ("suelto-normal", "libre"),
    ] {
        let EditorHandle::TextField(field) = page.editor_in(&pin, key) else {
            panic!()
        };
        field.borrow_mut().set_value(&mut page.tree, value);
    }
    ui::hot::apply(
        &mut page.tree,
        &page.view,
        r#"Column { key="raiz" Pin { key="a" titulo="Otro título" } }"#,
    )
    .unwrap();
    let read = |key: &str| {
        let EditorHandle::TextField(field) = page.editor_in(&pin, key) else {
            panic!()
        };
        field.borrow().value(&page.tree)
    };
    assert_eq!(read("pin"), "", "la señal local sensible nace de nuevo");
    assert_eq!(read("suelto"), "", "tampoco se copia un editor sin señal");
    assert_eq!(read("nota"), "nota");
    assert_eq!(read("suelto-normal"), "libre");
    dev.save();
    dev.assert_clean();
}

/// Una señal que posee la app sigue siendo suya al rehacer la página.
// 16, 17
#[test]
fn desmontar_y_volver_a_montar() {
    let dev = Dev::new("remontar");
    let m = Login::new();
    let mut page = login(&m);
    page.write("clave", SECRET);
    page.close();
    dev.save();
    let page = login(&m);
    assert_eq!(
        page.read("clave"),
        SECRET,
        "señal viva de la app: se respeta"
    );
    page.close();

    // Otra instancia de la ruta, con modelo propio, no hereda nada.
    let otra = Login::new();
    let segunda = login(&otra);
    assert_eq!(segunda.read("clave"), "");
    let tercera = login(&Login::new());
    assert_eq!(tercera.read("clave"), "");
    dev.save();
    dev.assert_clean();
}

// 18, 19
#[test]
fn snapshot_de_una_version_anterior_se_descarta_y_se_borra() {
    for version in ["1", "2"] {
        let dev = Dev::new("v2");
        let string = std::any::type_name::<String>();
        let fila = |key: &str| format!("{}\t{}\t{}\n", hex(key), hex(string), hex(SECRET));
        std::fs::write(
            dev.file(),
            format!(
                "NUI-HOT-STATE\t{version}\t{}\n{}{}",
                hex("p053"),
                fila("app.clave"),
                fila("ui/tests/x.rs:1:1:m.clave"),
            ),
        )
        .unwrap();
        let clave = Signal::new("inicial".to_string());
        ui::hot::keep("app.clave", &clave);
        assert_eq!(clave.get(), "inicial");
        dev.assert_clean();
        dev.save();
        dev.assert_clean();
        assert!(dev.contents().starts_with("NUI-HOT-STATE\t3\t"));
    }
}

#[test]
fn clave_legacy_pendiente_de_un_campo_ahora_sensible() {
    let dev = Dev::new("legacy");
    let string = std::any::type_name::<String>();
    std::fs::write(
        dev.file(),
        format!(
            "NUI-HOT-STATE\t3\t{}\n{}\t{}\t{}\t\n",
            hex("p053"),
            hex("vista:legacy"),
            hex(string),
            hex(SECRET)
        ),
    )
    .unwrap();
    let clave = Signal::new("inicial".to_string());
    ui::hot::protect_auto("vista/estable", "vista:legacy", &clave);
    ui::hot::keep_auto_with_legacy_key("vista/estable", "vista:legacy", &clave);
    assert_eq!(clave.get(), "inicial");
    dev.assert_clean();
}

// 20, 21: la fila quedó en disco cuando el campo era normal.
#[test]
fn valor_pendiente_de_una_ruta_sin_montar() {
    let dev = Dev::new("pendiente");
    pending_row(&dev, SECRET);
    // Nadie montó la ruta ni cambió los fuentes: sigue siendo un dato normal.
    dev.save();
    assert!(dev.leaks(SECRET));

    // `nui dev` avisa con la identidad de los fuentes vigentes.
    dev.restart();
    let m = Login::new();
    let page = plain(&m);
    let identity = format!("{}:m.clave", page.view);
    page.close();
    dev.restart();
    pending_row(&dev, SECRET);
    ui::hot::protect_identities([identity]);
    dev.assert_clean();
    dev.save();
    dev.assert_clean();

    // Al montarla después, no hay nada que restaurar y ya nace protegida.
    let m = Login::new();
    let mut page = plain(&m);
    assert_eq!(m.clave.get(), "");
    assert!(m.clave.is_sensitive());
    page.write("clave", SECRET);
    dev.save();
    dev.assert_clean();
}

/// Un registro manual de la misma señal hereda las identidades de la vista.
#[test]
fn la_fila_manual_pendiente_tambien_se_purga_por_identidad() {
    let dev = Dev::new("manual-pendiente");
    let m = Login::new();
    ui::hot::keep("app.clave", &m.clave);
    let mut page = plain(&m);
    let identity = format!("{}:m.clave", page.view);
    page.write("clave", SECRET);
    dev.save();
    assert_eq!(dev.contents().matches(&hex(SECRET)).count(), 2);
    page.close();
    dev.restart();
    ui::hot::protect_identities([identity]);
    dev.assert_clean();
}

// 21: la app restauró la señal antes de montar el editor sensible.
#[test]
fn una_restauracion_previa_al_montaje_se_revierte() {
    let dev = Dev::new("revertir");
    let previa = Signal::new(SECRET.to_string());
    ui::hot::keep("app.clave", &previa);
    dev.save();
    dev.restart();

    let m = Login::new();
    ui::hot::keep("app.clave", &m.clave);
    assert_eq!(m.clave.get(), SECRET, "todavía es una señal normal");
    let page = login(&m);
    assert_eq!(m.clave.get(), "", "vuelve al valor de construcción");
    assert_eq!(page.read("clave"), "");
    dev.assert_clean();
}

#[test]
fn lo_que_el_usuario_tecleo_tras_restaurar_no_se_revierte() {
    let dev = Dev::new("no-revertir");
    let previa = Signal::new("anterior".to_string());
    ui::hot::keep("app.clave", &previa);
    dev.save();
    dev.restart();

    let m = Login::new();
    ui::hot::keep("app.clave", &m.clave);
    m.clave.set(SECRET.into());
    let page = login(&m);
    assert_eq!(page.read("clave"), SECRET);
    dev.save();
    dev.assert_clean();
}

// 22: hot reload de la prop, con el campo ya capturado en disco y vivo.
fn pasar_en_caliente(prop: &str) {
    let dev = Dev::new("a-sensible");
    let m = Login::new();
    let mut page = plain(&m);
    page.write("clave", SECRET);
    dev.save();
    assert!(dev.leaks(SECRET));
    let view = page.view.clone();
    ui::hot::apply(
        &mut page.tree,
        &view,
        &format!(
            r#"Column {{ key="plain" TextField {{ key="clave" text=bind(m.clave) {prop}=true }} }}"#
        ),
    )
    .unwrap();
    dev.assert_clean();
    assert_eq!(m.clave.get(), SECRET, "el contenido vivo se conserva");
    assert_eq!(page.read("clave"), SECRET);
    assert!(page.editor("clave").is_sensitive());
    dev.save();
    dev.assert_clean();
}

#[test]
fn pasar_de_normal_a_sensible_en_caliente() {
    pasar_en_caliente("sensitive");
}

#[test]
fn pasar_de_normal_a_secure_en_caliente() {
    pasar_en_caliente("secure");
}

// 23
#[test]
fn pasar_de_sensible_a_normal_no_regenera_el_secreto() {
    let dev = Dev::new("a-normal");
    let m = Login::new();
    let mut page = login(&m);
    page.write("clave", SECRET);
    let view = page.view.clone();
    ui::hot::apply(
        &mut page.tree,
        &view,
        r#"Column { key="login" TextField { key="usuario" text=bind(m.usuario) } TextField { key="clave" text=bind(m.clave) } TextField { key="codigo" text=bind(m.codigo) } TextArea { key="notas" text=bind(m.notas) } }"#,
    )
    .unwrap();
    assert!(page.editor("clave").is_sensitive(), "sticky mientras viva");
    dev.save();
    dev.assert_clean();

    // Proceso nuevo, ya compilado sin la marca: empieza vacío y conserva solo
    // lo que se escriba desde ahora.
    dev.restart();
    let m = Login::new();
    let mut page = plain(&m);
    assert_eq!(m.clave.get(), "");
    page.write("clave", "ya no es secreto");
    dev.save();
    assert!(dev.keeps("ya no es secreto"));
}

// 24
#[test]
fn hot_reload_visual_conserva_la_instancia_y_el_texto() {
    let dev = Dev::new("visual");
    let m = Login::new();
    let mut page = login(&m);
    page.write("clave", SECRET);
    let EditorHandle::TextField(antes) = page.editor("clave") else {
        panic!()
    };
    let view = page.view.clone();
    ui::hot::apply(
        &mut page.tree,
        &view,
        r##"Column { key="login" padding=12 TextField { key="usuario" text=bind(m.usuario) } TextField { key="clave" text=bind(m.clave) secure=true width=200 color=#ff0000 } TextField { key="codigo" text=bind(m.codigo) sensitive=true } TextArea { key="notas" text=bind(m.notas) } }"##,
    )
    .unwrap();
    let EditorHandle::TextField(despues) = page.editor("clave") else {
        panic!()
    };
    assert!(std::rc::Rc::ptr_eq(&antes, &despues));
    assert_eq!(page.read("clave"), SECRET);
    let id = despues.borrow().id();
    let info = page
        .semantics
        .with_store(|s| s.semantic(id).cloned().unwrap());
    assert!(info.secure && info.value.is_none());
    dev.save();
    dev.assert_clean();
}

#[test]
fn editor_agregado_en_caliente_ya_nace_protegido() {
    let dev = Dev::new("agregado");
    let m = Login::new();
    let mut page = plain(&m);
    let view = page.view.clone();
    ui::hot::apply(
        &mut page.tree,
        &view,
        r#"Column { key="plain" TextField { key="clave" text=bind(m.clave) } TextField { key="nuevo" text=bind(m.clave) secure=true } }"#,
    )
    .unwrap();
    assert!(page.editor("nuevo").is_sensitive());
    page.write("nuevo", SECRET);
    assert_eq!(m.clave.get(), SECRET, "el editor nuevo quedó enlazado");
    dev.save();
    dev.assert_clean();
}

// 28
#[test]
fn claves_ambiguas_con_una_senal_sensible() {
    let dev = Dev::new("ambigua");
    let a = Signal::new("valor A".to_string());
    let b = Signal::new(SECRET.to_string());
    ui::hot::keep_auto("k", &a);
    b.mark_sensitive();
    ui::hot::keep_auto("k", &b);
    dev.save();
    dev.assert_clean();
    assert!(!dev.keeps("valor A"), "la clave dejó de ser unívoca");
    assert_eq!((a.get().as_str(), b.get().as_str()), ("valor A", SECRET));
}

// 02 con la API que ya existía: `secure` puesto por la app en el store.
#[test]
fn secure_semantico_protege_la_senal_antes_de_recibir_el_texto() {
    let dev = Dev::new("semantico");
    let m = Login::new();
    let mut page = plain(&m);
    let EditorHandle::TextField(field) = page.editor("clave") else {
        panic!()
    };
    let id = field.borrow().id();
    page.semantics.with_store_mut(|store| {
        let info = store.semantic(id).cloned().unwrap().with_secure(true);
        store.set_semantic(id, info);
    });
    page.write("clave", SECRET);
    assert!(m.clave.is_sensitive());
    dev.save();
    dev.assert_clean();
}

// API imperativa.
#[test]
fn builder_imperativo_protege_campo_y_senal_enlazada() {
    let dev = Dev::new("builder");
    let clave = Signal::new(String::new());
    let codigo = Signal::new(String::new());
    let nota = Signal::new(String::new());
    for (key, signal) in [
        ("i.clave", &clave),
        ("i.codigo", &codigo),
        ("i.nota", &nota),
    ] {
        ui::hot::keep(key, signal);
    }
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let (scope, store) = (Scope::new(), ContextStore::new());
    let semantics = SemanticsHandle::new();
    store.provide(semantics.clone());
    let mut ui = UiContext::new(&mut tree, &scope, root)
        .unwrap()
        .with_context_store(&store);
    let sink = |signal: &Signal<String>| {
        let signal = signal.clone();
        move |text: &str| {
            signal.set(text.to_owned());
        }
    };
    let mut a = ui
        .text_field()
        .secure(true)
        .link_signal(&clave)
        .on_change(sink(&clave))
        .mount()
        .unwrap();
    let b = ui
        .text_area()
        .sensitive(true)
        .link_signal(&codigo)
        .on_change(sink(&codigo))
        .mount()
        .unwrap();
    let mut c = ui.text_field().on_change(sink(&nota)).mount().unwrap();
    a.set_value(&mut tree, SECRET);
    b.set_value(&mut tree, SECRET_2);
    c.set_value(&mut tree, "nota normal");
    assert!(a.is_sensitive() && b.is_sensitive() && !c.is_sensitive());
    let info = semantics.with_store(|s| s.semantic(a.id()).cloned().unwrap());
    assert!(info.secure && info.value.is_none());
    let info = semantics.with_store(|s| s.semantic(b.id()).cloned().unwrap());
    assert!(
        !info.secure && info.value.is_some(),
        "sensible no oculta el texto"
    );
    dev.save();
    dev.assert_clean();
    assert!(dev.keeps("nota normal"));

    // Marca posterior al montaje.
    c.link_signal(&nota);
    c.mark_sensitive();
    assert!(nota.is_sensitive());
    dev.save();
    assert!(!dev.keeps("nota normal"));
}

// 31
#[test]
fn debug_de_una_senal_sensible_no_imprime_el_valor() {
    let _dev = Dev::new("debug");
    let m = Login::new();
    let mut page = login(&m);
    page.write("clave", SECRET);
    assert!(!format!("{:?}", m.clave).contains(SECRET));
}

// 34
#[test]
fn aplicacion_sin_campos_sensibles_funciona_igual() {
    let dev = Dev::new("sin-sensibles");
    pending_row(&dev, "valor normal");
    let m = Login::new();
    let page = plain(&m);
    assert_eq!(page.read("clave"), "valor normal");
    assert!(!m.clave.is_sensitive());
}

// 35
#[test]
fn la_marca_no_sobrevive_a_otra_ejecucion_ni_a_otra_sesion() {
    let dev = Dev::new("aislada");
    let m = Login::new();
    let page = login(&m);
    page.close();
    dev.save();
    dev.restart();
    let m = Login::new();
    assert!(!m.clave.is_sensitive());
    pending_row(&dev, "de la sesión 1");
    unsafe { std::env::set_var("NUI_DEV_SESSION", "p053-otra") };
    let page = plain(&m);
    assert_eq!(page.read("clave"), "");
}

// 30: ni el registro ni el editor retienen señales sensibles.
#[test]
fn las_senales_sensibles_mueren_con_su_dueno() {
    let dev = Dev::new("fugas");
    let m = Login::new();
    let weak = (m.clave.downgrade(), m.codigo.downgrade());
    ui::hot::keep("app.clave", &m.clave);
    let page = login(&m);
    page.close();
    drop(m);
    assert!(weak.0.upgrade().is_none() && weak.1.upgrade().is_none());
    dev.save();
}
