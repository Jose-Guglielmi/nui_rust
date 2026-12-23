//! P064 en desarrollo: ni una reconstrucción en vivo ni un rebuild pasan el
//! estado de una fila a otra lista con la misma clave.
#![cfg(debug_assertions)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::hot::EditorHandle;
use ui::list::KeyedList;
use ui::{Scope, UiContext};

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, PartialEq)]
struct Producto {
    id: i64,
    nombre: String,
}

fn lista(nombre: &str, ids: &str) -> Signal<Vec<Producto>> {
    Signal::new(
        ids.split_whitespace()
            .map(|id| Producto {
                id: id.parse().unwrap(),
                nombre: format!("{nombre}/{id}"),
            })
            .collect(),
    )
}

#[derive(Clone)]
struct Fila {
    /// Sin señal: solo el editor conoce su texto.
    nota: EditorHandle,
    /// Enlazado a una señal local.
    lote: EditorHandle,
    veces: Signal<u32>,
}

thread_local! {
    static FILAS: RefCell<BTreeMap<String, Fila>> = const { RefCell::new(BTreeMap::new()) };
}

fn editor(key: &str) -> EditorHandle {
    let vista = ui::hot::last_registered_view_id().unwrap();
    ui::hot::editor_handles_for_test(&vista, key).pop().unwrap()
}

#[ui::component]
fn Articulo(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    let lote = Signal::new(String::new());
    let veces = Signal::new(0_u32);
    let root = ui::view!(ui => Column {
        key: "articulo",
        TextField { key: "nota", text: "" }
        TextField { key: "lote", text: bind(lote) }
        Text { key: "veces", text: bind(veces) }
    });
    let fila = Fila {
        nota: editor("nota"),
        lote: editor("lote"),
        veces,
    };
    FILAS.with(|filas| filas.borrow_mut().insert(nombre, fila));
    root
}

/// Dos listas hermanas; las props dicen qué contiene cada una.
#[ui::component]
fn Inventario(ui: &mut UiContext<'_>, titulo: String, d: String, r: String) -> WidgetId {
    let (disponibles, reservados) = (lista("d", &d), lista("r", &r));
    ui::view!(ui => Column {
        key: "inventario",
        Text { key: "titulo", text: { titulo.clone() } }
        for p in disponibles, key = p.id { Articulo { key: "fila", nombre: { p.nombre.clone() } } }
        for p in reservados, key = p.id { Articulo { key: "fila", nombre: { p.nombre.clone() } } }
    })
}

/// Los editores son el propio cuerpo de cada `for`.
#[ui::component]
fn Directas(ui: &mut UiContext<'_>, d: String, r: String) -> WidgetId {
    let (disponibles, reservados) = (lista("d", &d), lista("r", &r));
    ui::view!(ui => Column {
        key: "directas",
        for p in disponibles, key = p.id { TextField { key: "nota", text: "" } }
        for p in reservados, key = p.id { TextField { key: "nota", text: "" } }
    })
}

fn tabla(ui: &mut UiContext<'_>, productos: Signal<Vec<Producto>>) -> WidgetId {
    ui::view!(ui => Column {
        key: "tabla",
        for p in productos, key = p.id { Articulo { key: "fila", nombre: { p.nombre.clone() } } }
    })
}

/// La misma función dos veces en un scope, con o sin clave propia.
#[ui::component]
fn Repetida(ui: &mut UiContext<'_>, con_clave: bool, d: String, r: String) -> WidgetId {
    let root = ui::view!(ui => Column { key: "repetida", Text { key: "t", text: "t" } });
    ui.with_parent(root, |ui| {
        for (nombre, ids) in [("d", &d), ("r", &r)] {
            let productos = lista(nombre, ids);
            if con_clave {
                ui.with_key(nombre, |ui| tabla(ui, productos)).unwrap();
            } else {
                tabla(ui, productos);
            }
        }
    })
    .unwrap();
    root
}

/// Dos `KeyedList` a mano, con o sin clave propia.
#[ui::component]
fn Manual(ui: &mut UiContext<'_>, con_clave: bool, d: String, r: String) -> WidgetId {
    fn montar(ui: &mut UiContext<'_>, nombre: &str, ids: &str) {
        let mut filas: KeyedList<i64, ()> = KeyedList::new(ui.scope());
        // Cada `KeyedList` es dueña de los hijos de su contenedor.
        let padre = ui.parent();
        let contenedor = (ui.tree_mut()).create_widget(Some(padre), Style::default(), Paint::None);
        ui.scope().own_in(ui.tree(), contenedor).unwrap();
        filas.set_items(
            ui.tree_mut(),
            contenedor,
            &lista(nombre, ids).get(),
            |p| p.id,
            |tree, scope, parent, _, p| {
                let mut ui = UiContext::new(tree, scope, parent.unwrap()).unwrap();
                let nombre = p.nombre.clone();
                let _ = ui::view!(ui => Column {
                    key: "fila",
                    Articulo { key: "articulo", nombre: { nombre.clone() } }
                });
            },
            |_, _, _| {},
        );
    }
    let root = ui::view!(ui => Column { key: "manual", Text { key: "t", text: "t" } });
    ui.with_parent(root, |ui| {
        for (nombre, ids) in [("d", &d), ("r", &r)] {
            if con_clave {
                ui.with_key(nombre, |ui| montar(ui, nombre, ids)).unwrap();
            } else {
                montar(ui, nombre, ids);
            }
        }
    })
    .unwrap();
    root
}

struct Pantalla {
    tree: WidgetTree,
    scope: Scope,
    vista: String,
}

impl Pantalla {
    fn new(montar: impl FnOnce(&mut UiContext<'_>)) -> Self {
        FILAS.with(|filas| filas.borrow_mut().clear());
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

    /// Reconstruye el componente con otras props, como una edición en vivo.
    fn aplicar(&mut self, dsl: &str) {
        let ir = ui_view::encode(&ui_view::parse_view(dsl.parse().unwrap()).unwrap());
        ui::hot::apply(&mut self.tree, &self.vista, &ir).unwrap();
        self.drenar();
    }

    fn drenar(&mut self) {
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    fn texto(&self, editor: &EditorHandle) -> String {
        let EditorHandle::TextField(campo) = editor else {
            panic!("TextField esperado")
        };
        campo.borrow().value(&self.tree)
    }

    /// El usuario escribe, selecciona y deja el foco en la fila `nombre`.
    fn llenar(&mut self, nombre: &str) {
        let fila = fila(nombre);
        for (editor, texto) in [(&fila.nota, "nota"), (&fila.lote, "lote")] {
            let EditorHandle::TextField(campo) = editor else {
                unreachable!()
            };
            campo
                .borrow_mut()
                .set_value(&mut self.tree, &format!("{texto} {nombre}"));
        }
        let EditorHandle::TextField(nota) = &fila.nota else {
            unreachable!()
        };
        nota.borrow().set_selection(&mut self.tree, 1, 3);
        nota.borrow_mut().focus(&mut self.tree);
        fila.veces.set(9);
        self.drenar();
    }

    fn conserva(&self, nombre: &str) {
        let fila = fila(nombre);
        assert_eq!(self.texto(&fila.nota), format!("nota {nombre}"));
        assert_eq!(self.texto(&fila.lote), format!("lote {nombre}"));
        assert_eq!(fila.veces.get(), 9);
    }

    fn vacia(&self, nombre: &str) {
        let fila = fila(nombre);
        assert_eq!(self.texto(&fila.nota), "", "nota de {nombre}");
        assert_eq!(self.texto(&fila.lote), "", "lote de {nombre}");
        assert_eq!(fila.veces.get(), 0, "señal local de {nombre}");
        assert_ne!(seleccion(&fila.nota), Some((1, 3)), "selección de {nombre}");
        assert_ne!(self.tree.focused(), Some(id(&fila.nota)), "foco");
    }
}

impl Drop for Pantalla {
    fn drop(&mut self) {
        self.scope.dismount(&mut self.tree);
    }
}

fn fila(nombre: &str) -> Fila {
    FILAS.with(|filas| filas.borrow()[nombre].clone())
}

fn id(editor: &EditorHandle) -> WidgetId {
    let EditorHandle::TextField(campo) = editor else {
        panic!("TextField esperado")
    };
    campo.borrow().id()
}

fn seleccion(editor: &EditorHandle) -> Option<(usize, usize)> {
    let EditorHandle::TextField(campo) = editor else {
        panic!("TextField esperado")
    };
    campo.borrow().selection()
}

// ------------------------------------------------------ reconstrucción en vivo

fn inventario(titulo: &str, d: &str, r: &str) -> String {
    format!(
        r#"Column {{ key: "pagina", Inventario {{ key: "i", titulo: "{titulo}", d: "{d}", r: "{r}" }} }}"#
    )
}

#[test]
fn una_fila_no_hereda_texto_seleccion_foco_ni_senales_de_la_lista_hermana() {
    let _lock = lock();
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Inventario { key: "i", titulo: "v0", d: "125", r: "" }
        });
    });
    p.llenar("d/125");
    p.aplicar(&inventario("v0", "", "125"));
    p.vacia("r/125");
    p.llenar("r/125");
    p.aplicar(&inventario("v0", "125", ""));
    p.vacia("d/125");
}

#[test]
fn un_cambio_visual_conserva_cada_lista() {
    let _lock = lock();
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Inventario { key: "i", titulo: "v0", d: "1 2", r: "1 2" }
        });
    });
    let nombres = ["d/1", "d/2", "r/1", "r/2"];
    for nombre in nombres {
        p.llenar(nombre);
    }
    p.aplicar(&inventario("v1", "1 2", "1 2"));
    for nombre in nombres {
        p.conserva(nombre);
    }
    // La última fila en la que escribió conserva además foco y selección.
    assert_eq!(p.tree.focused(), Some(id(&fila("r/2").nota)));
    assert_eq!(seleccion(&fila("r/2").nota), Some((1, 3)));
    // Otro orden, una fila menos y otra nueva.
    p.aplicar(&inventario("v2", "3 2 1", "2"));
    for nombre in ["d/1", "d/2", "r/2"] {
        p.conserva(nombre);
    }
    p.vacia("d/3");
}

#[test]
fn los_editores_escritos_en_el_for_tampoco_se_cruzan() {
    let _lock = lock();
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Directas { key: "i", d: "125", r: "" }
        });
    });
    let unico = |p: &Pantalla| {
        let mut pendientes = vec![p.tree.root().unwrap()];
        let mut editores = Vec::new();
        while let Some(id) = pendientes.pop() {
            editores.extend(ui::hot::live_editor_for_test(p.tree.id(), id));
            pendientes.extend_from_slice(p.tree.children(id));
        }
        assert_eq!(editores.len(), 1);
        editores.remove(0)
    };
    let EditorHandle::TextField(campo) = unico(&p) else {
        panic!("TextField esperado")
    };
    campo.borrow_mut().set_value(&mut p.tree, "de disponibles");
    p.drenar();
    p.aplicar(r#"Column { key: "pagina", Directas { key: "i", d: "", r: "125" } }"#);
    assert_eq!(p.texto(&unico(&p)), "");
}

#[test]
fn la_misma_funcion_dos_veces_no_mezcla_sus_filas() {
    let _lock = lock();
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Repetida { key: "i", con_clave: false, d: "125", r: "" }
        });
    });
    p.llenar("d/125");
    p.aplicar(
        r#"Column { key: "pagina", Repetida { key: "i", con_clave: false, d: "", r: "125" } }"#,
    );
    p.vacia("r/125");
}

#[test]
fn con_una_clave_por_llamada_cada_tabla_conserva_lo_suyo() {
    let _lock = lock();
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Repetida { key: "i", con_clave: true, d: "1", r: "1" }
        });
    });
    p.llenar("d/1");
    p.llenar("r/1");
    p.aplicar(
        r#"Column { key: "pagina", Repetida { key: "i", con_clave: true, d: "2 1", r: "1" } }"#,
    );
    p.conserva("d/1");
    p.conserva("r/1");
    p.vacia("d/2");
}

#[test]
fn las_listas_imperativas_sin_clave_no_se_cruzan() {
    let _lock = lock();
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Manual { key: "i", con_clave: false, d: "125", r: "" }
        });
    });
    p.llenar("d/125");
    p.aplicar(
        r#"Column { key: "pagina", Manual { key: "i", con_clave: false, d: "", r: "125" } }"#,
    );
    p.vacia("r/125");
}

#[test]
fn las_listas_imperativas_con_clave_conservan_lo_suyo() {
    let _lock = lock();
    let mut p = Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Manual { key: "i", con_clave: true, d: "1", r: "1" }
        });
    });
    p.llenar("d/1");
    p.llenar("r/1");
    p.aplicar(
        r#"Column { key: "pagina", Manual { key: "i", con_clave: true, d: "2 1", r: "1" } }"#,
    );
    p.conserva("d/1");
    p.conserva("r/1");
    p.aplicar(r#"Column { key: "pagina", Manual { key: "i", con_clave: true, d: "", r: "2" } }"#);
    p.vacia("r/2");
}

// ------------------------------------------------------------------- rebuild

/// Sesión de `nui dev` con archivo propio.
struct Dev {
    dir: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

impl Dev {
    fn new(name: &str) -> Self {
        let guard = lock();
        let dir = std::env::temp_dir().join(format!("p064-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        ui::hot::reset_kept_state_for_test();
        unsafe {
            std::env::set_var("NUI_HOT_STATE_FILE", dir.join("hot-state"));
            std::env::set_var("NUI_DEV_SESSION", "p064");
        }
        Self { dir, _guard: guard }
    }

    /// Guarda, destruye la app y arranca otro proceso.
    fn rebuild(&self, p: Pantalla) -> String {
        let _ = ui::hot::save_kept_state();
        drop(p);
        ui::hot::reset_kept_state_for_test();
        std::fs::read_to_string(self.dir.join("hot-state")).unwrap_or_default()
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

fn abrir(d: &'static str, r: &'static str) -> Pantalla {
    Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Inventario { key: "i", titulo: "v", d: { d }, r: { r } }
        });
    })
}

#[test]
fn un_rebuild_no_pasa_senales_entre_listas() {
    let dev = Dev::new("rebuild");
    let mut p = abrir("125", "");
    p.llenar("d/125");
    let _ = dev.rebuild(p);
    let p = abrir("", "125");
    p.vacia("r/125");
    let _ = dev.rebuild(p);
    // El valor no se perdió: vuelve con su propia lista.
    let p = abrir("125", "125");
    assert_eq!(p.texto(&fila("d/125").lote), "lote d/125");
    p.vacia("r/125");
}

fn repetida(con_clave: bool, d: &'static str, r: &'static str) -> Pantalla {
    Pantalla::new(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Repetida { key: "i", con_clave: { con_clave }, d: { d }, r: { r } }
        });
    })
}

#[test]
fn un_rebuild_descarta_lo_que_no_sabe_de_que_lista_es() {
    let dev = Dev::new("repetida");
    let mut p = repetida(false, "125", "");
    p.llenar("d/125");
    let _ = dev.rebuild(p);
    let p = repetida(false, "", "125");
    p.vacia("r/125");
    let _ = dev.rebuild(p);
    // Con una clave por llamada, cada una conserva lo suyo.
    let mut p = repetida(true, "125", "");
    p.llenar("d/125");
    let _ = dev.rebuild(p);
    let p = repetida(true, "125", "125");
    assert_eq!(p.texto(&fila("d/125").lote), "lote d/125");
    p.vacia("r/125");
}

/// Como `Repetida`, pero puede montar solo la segunda.
#[test]
fn una_lista_repetida_que_ya_recibio_un_valor_lo_devuelve() {
    let dev = Dev::new("tardia");
    let sola = || {
        Pantalla::new(|ui| {
            tabla(ui, lista("r", "125"));
        })
    };
    let mut p = sola();
    p.llenar("r/125");
    let _ = dev.rebuild(p);
    // El programa nuevo monta antes otra lista igual: se lleva el valor.
    let mut p = Pantalla::new(|ui| {
        tabla(ui, lista("d", "125"));
        tabla(ui, lista("r", ""));
    });
    let _ = ui::hot::save_kept_state();
    p.drenar();
    p.vacia("d/125");
}

const SECRETO: &str = "QA_SECRET_013C1_HOT";

#[ui::component]
fn Credencial(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    let (lote, veces) = (Signal::new(String::new()), Signal::new(0));
    let root = ui::view!(ui => Column {
        key: "credencial",
        TextField { key: "nota", secure: true, text: "" }
        TextField { key: "lote", secure: true, text: bind(lote) }
    });
    let fila = Fila {
        nota: editor("nota"),
        lote: editor("lote"),
        veces,
    };
    FILAS.with(|filas| filas.borrow_mut().insert(nombre, fila));
    root
}

#[test]
fn un_campo_protegido_de_una_fila_no_llega_al_disco_ni_a_otra_lista() {
    let dev = Dev::new("secreto");
    let montar = |d: &'static str, r: &'static str| {
        Pantalla::new(|ui| {
            let (disponibles, reservados) = (lista("d", d), lista("r", r));
            let _ = ui::view!(ui => Column {
                key: "credenciales",
                for p in disponibles, key = p.id { Credencial { key: "f", nombre: { p.nombre.clone() } } }
                for p in reservados, key = p.id { Credencial { key: "f", nombre: { p.nombre.clone() } } }
            });
        })
    };
    let mut p = montar("125", "");
    let EditorHandle::TextField(lote) = fila("d/125").lote else {
        unreachable!()
    };
    lote.borrow_mut().set_value(&mut p.tree, SECRETO);
    p.drenar();
    let archivo = dev.rebuild(p);
    let hex: String = SECRETO.bytes().map(|b| format!("{b:02x}")).collect();
    assert!(!archivo.contains(&hex) && !archivo.contains(SECRETO));
    let p = montar("125", "125");
    assert_eq!(p.texto(&fila("d/125").lote), "");
    assert_eq!(p.texto(&fila("r/125").lote), "");
}
