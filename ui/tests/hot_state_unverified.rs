//! P058: un análisis de fuentes incompleto no equivale a «no hay campos sensibles».
//!
//! `nui dev` envía en el SAVE, junto a las identidades confirmadas, los
//! alcances que no pudo verificar (`*prefijo`). Todos los valores son
//! sintéticos y se busca en claro, hexadecimal, mayúsculas y doble hex.
#![cfg(debug_assertions)]

use engine::semantics::SemanticsHandle;
use engine::state::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetTree};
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
    #[allow(dead_code)]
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

    #[allow(dead_code)]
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

const NOTA: &str = "QA_NOTA_013B21_NORMAL";
const USUARIO: &str = "QA_USUARIO_013B21_NORMAL";
const EXTRA: &str = "QA_EXTRA_013B21_OTRA_VISTA";

struct Modelo {
    usuario: Signal<String>,
    clave: Signal<String>,
    notas: Signal<String>,
    extra: Signal<String>,
}

impl Modelo {
    fn new() -> Self {
        let text = || Signal::new(String::new());
        Self {
            usuario: text(),
            clave: text(),
            notas: text(),
            extra: text(),
        }
    }
}

/// Vista A: usuario y clave, aún sin marcar en el proceso vivo.
fn vista_a(m: &Modelo) -> Page {
    Page::mount(|ui| {
        let _ = ui::view!(ui => Column {
            key: "a",
            TextField { key: "usuario", text: bind(m.usuario) }
            TextField { key: "clave", text: bind(m.clave) }
        });
    })
}

/// Vista B: otra función, otra identidad.
fn vista_b(m: &Modelo) -> Page {
    Page::mount(|ui| {
        let _ = ui::view!(ui => Column {
            key: "b",
            TextField { key: "notas", text: bind(m.notas) }
            TextField { key: "extra", text: bind(m.extra) }
        });
    })
}

fn escribir(m: &Modelo, a: &mut Page, b: &mut Page) {
    a.write("usuario", USUARIO);
    a.write("clave", SECRET);
    b.write("notas", NOTA);
    b.write("extra", EXTRA);
    let _ = m;
}

fn scope(view: &str) -> String {
    format!("*{view}:")
}

fn lines(items: &[String]) -> impl Iterator<Item = String> + '_ {
    items.iter().cloned()
}

/// Un fallo de análisis en la vista A excluye A y conserva B.
#[test]
fn alcance_de_una_vista_excluye_esa_vista_y_conserva_las_demas() {
    let dev = Dev::new("alcance-vista");
    let m = Modelo::new();
    let (mut a, mut b) = (vista_a(&m), vista_b(&m));
    escribir(&m, &mut a, &mut b);

    ui::hot::protect_save(lines(&[scope(&a.view)]));
    assert!(dev.save() >= 2);
    dev.assert_clean();
    assert!(!dev.keeps(USUARIO), "A completa queda fuera del snapshot");
    assert!(dev.keeps(NOTA) && dev.keeps(EXTRA), "B se conserva");
    // El valor vivo no se toca y la señal no queda marcada: el fallo es pasajero.
    assert_eq!(m.clave.get(), SECRET);
    assert!(!m.clave.is_sensitive());
    a.close();
    b.close();
}

/// Corregido el error, un SAVE completo vuelve a guardar el estado normal.
#[test]
fn un_save_completo_posterior_recupera_el_estado_normal() {
    let dev = Dev::new("save-completo");
    let m = Modelo::new();
    let (mut a, mut b) = (vista_a(&m), vista_b(&m));
    escribir(&m, &mut a, &mut b);

    ui::hot::protect_save(lines(&[scope(&a.view)]));
    dev.save();
    assert!(!dev.keeps(USUARIO));
    ui::hot::protect_save(std::iter::empty());
    dev.save();
    assert!(
        dev.keeps(USUARIO) && dev.keeps(SECRET),
        "estado normal intacto"
    );
    a.close();
    b.close();
}

/// El alcance total excluye todo lo enlazado a vistas y no toca lo manual.
#[test]
fn alcance_total_excluye_todas_las_vistas() {
    let dev = Dev::new("alcance-total");
    let m = Modelo::new();
    let manual = Signal::new(String::from("manual"));
    ui::hot::keep("manual", &manual);
    let (mut a, mut b) = (vista_a(&m), vista_b(&m));
    escribir(&m, &mut a, &mut b);

    ui::hot::protect_save(lines(&["*".to_owned()]));
    dev.save();
    dev.assert_clean();
    assert!(!dev.keeps(USUARIO) && !dev.keeps(NOTA) && !dev.keeps(EXTRA));
    assert!(dev.keeps("manual"), "una señal sin vista no se ve afectada");
    a.close();
    b.close();
}

/// Un valor que ya estaba en el snapshot anterior se retira al instante, sin
/// esperar a otro SAVE ni a que la vista se monte.
#[test]
fn el_snapshot_anterior_se_limpia_aunque_la_ruta_no_este_montada() {
    let dev = Dev::new("pendiente");
    let m = Modelo::new();
    let (mut a, mut b) = (vista_a(&m), vista_b(&m));
    escribir(&m, &mut a, &mut b);
    let view_a = a.view.clone();
    dev.save();
    assert!(dev.keeps(SECRET), "precondición: el snapshot lo tiene");
    a.close();
    b.close();

    // Proceso nuevo: nada montado todavía; el valor espera en el registro.
    dev.restart();
    ui::hot::protect_save(lines(&[scope(&view_a)]));
    dev.assert_clean();
    assert!(!dev.keeps(USUARIO));
    assert!(dev.keeps(NOTA), "la vista B sigue pendiente de montarse");

    // Al montar A más tarde no hay nada que restaurar.
    let m2 = Modelo::new();
    let a2 = vista_a(&m2);
    assert_eq!(m2.clave.get(), "");
    assert_eq!(m2.usuario.get(), "");
    a2.close();
}

/// Tras un SAVE excluyente y un reinicio con la misma vista, el secreto
/// descartado no reaparece por ningún camino.
#[test]
fn el_secreto_descartado_no_reaparece_tras_reiniciar() {
    let dev = Dev::new("no-reaparece");
    let m = Modelo::new();
    let (mut a, mut b) = (vista_a(&m), vista_b(&m));
    escribir(&m, &mut a, &mut b);
    ui::hot::protect_save(lines(&[scope(&a.view)]));
    dev.save();
    dev.save();
    a.close();
    b.close();
    dev.restart();

    let m2 = Modelo::new();
    let a2 = vista_a(&m2);
    let b2 = vista_b(&m2);
    assert_eq!(m2.clave.get(), "");
    assert_eq!(m2.notas.get(), NOTA, "lo que se pudo conservar se restaura");
    dev.save();
    dev.assert_clean();
    a2.close();
    b2.close();
}

/// Varios SAVE seguidos: cada uno reemplaza el alcance del anterior.
#[test]
fn varios_save_consecutivos_reemplazan_el_alcance() {
    let dev = Dev::new("consecutivos");
    let m = Modelo::new();
    let (mut a, mut b) = (vista_a(&m), vista_b(&m));
    escribir(&m, &mut a, &mut b);

    ui::hot::protect_save(lines(&[scope(&a.view)]));
    dev.save();
    ui::hot::protect_save(lines(&[scope(&a.view)]));
    dev.save();
    dev.assert_clean();
    ui::hot::protect_save(lines(&[scope(&b.view)]));
    dev.save();
    assert!(dev.keeps(USUARIO), "A vuelve cuando el alcance pasa a B");
    assert!(!dev.keeps(NOTA) && !dev.keeps(EXTRA));
    ui::hot::protect_save(lines(&["*".to_owned()]));
    dev.save();
    assert!(!dev.keeps(USUARIO));
    ui::hot::protect_save(std::iter::empty());
    dev.save();
    assert!(dev.keeps(USUARIO) && dev.keeps(NOTA));
    // Un guardado directo, sin pasar por el protocolo, respeta el último alcance.
    ui::hot::protect_save(lines(&[scope(&a.view)]));
    dev.save();
    dev.save();
    dev.assert_clean();
    a.close();
    b.close();
}

/// Identidades confirmadas y alcance sin verificar en el mismo SAVE.
#[test]
fn identidades_confirmadas_y_alcance_conviven() {
    let dev = Dev::new("mixto");
    let m = Modelo::new();
    let (mut a, mut b) = (vista_a(&m), vista_b(&m));
    escribir(&m, &mut a, &mut b);

    ui::hot::protect_save(lines(&[
        format!("{}:m.clave", a.view),
        scope(&b.view),
        String::new(),
    ]));
    dev.save();
    dev.assert_clean();
    assert!(
        m.clave.is_sensitive(),
        "lo confirmado se marca para siempre"
    );
    assert!(!m.notas.is_sensitive(), "lo no verificado solo se excluye");
    assert!(dev.keeps(USUARIO));
    assert!(!dev.keeps(NOTA));
    a.close();
    b.close();
}

/// Un prefijo que solo coincide por un tramo del identificador no excluye otras vistas.
#[test]
fn el_prefijo_incluye_el_separador_y_no_alcanza_a_vistas_vecinas() {
    let dev = Dev::new("separador");
    let m = Modelo::new();
    let (mut a, mut b) = (vista_a(&m), vista_b(&m));
    escribir(&m, &mut a, &mut b);
    let truncated = a
        .view
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .to_owned();
    ui::hot::protect_save(lines(&[format!("*{truncated}9:")]));
    dev.save();
    assert!(dev.keeps(USUARIO) && dev.keeps(NOTA));
    a.close();
    b.close();
}

/// Lo mismo por el socket real: SAVE con alcance no verificable.
#[test]
fn save_por_socket_con_alcance_no_verificado() {
    use engine::EngineConfig;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    let dev = Dev::new("socket");
    unsafe {
        std::env::set_var("NUI_DEV_GENERATION", "1");
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = EngineConfig::default();
    ui::hot::install_at(&mut config, listener.local_addr().unwrap().to_string());
    let (mut server, _) = listener.accept().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut save = |payload: &str| {
        let frame = if payload.is_empty() {
            "SAVE\n".to_owned()
        } else {
            format!("SAVE {}\n{payload}", payload.len())
        };
        write!(server, "NUI 2 p053 1 0\n{frame}").unwrap();
        server.flush().unwrap();
        let mut reply = String::new();
        BufReader::new(server.try_clone().unwrap())
            .read_line(&mut reply)
            .unwrap();
        reply
    };

    let m = Modelo::new();
    let (mut a, mut b) = (vista_a(&m), vista_b(&m));
    escribir(&m, &mut a, &mut b);
    assert!(save("").contains("SAVED"));
    assert!(dev.keeps(SECRET), "un SAVE normal guarda el estado");
    let payload = scope(&a.view);
    let reply = save(&payload);
    assert!(reply.contains("SAVED"), "{reply}");
    dev.assert_clean();
    assert!(dev.keeps(NOTA));
    // Un SAVE completo posterior vuelve a conservar lo normal.
    assert!(save("").contains("SAVED"));
    assert!(dev.keeps(SECRET));
    a.close();
    b.close();
}
