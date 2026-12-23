//! 014-B3.2, ASYNC-028 — un pánico del código de la app no interrumpe el desmontaje.
//!
//! Cada prueba desmonta una jerarquía de diez scopes (`scope_014b32`) con una falla en un
//! lugar distinto: se libera todo, en el orden de siempre, y sale el primer pánico. Datos
//! sintéticos.

mod scope_014b32;

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, mpsc};

use engine::ListenerId;
use engine::error::PersistError;
use engine::state::persistence::{self, FallibleCodec, persist_fallible, persist_with_options};
use engine::state::{PersistCodec, PersistHandle, PersistOptions, Signal, Store, persist};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use scope_014b32::{
    Compuerta, Falla, Jerarquia, Restos, SCOPES, TOPE, Testigo, orden_esperado, turno,
};
use ui::controls::dialog::{Dialog, DialogProps};
use ui::controls::menu::AnchoredMenu;
use ui::list::KeyedList;
use ui::overlay::OverlayHost;
use ui::scope::{PersistOnDismount, Scope};
use ui::show::Show;
use ui::virtual_list::{VirtualList, VirtualListOptions, VirtualViewport};

fn mensaje(panico: Box<dyn Any + Send>) -> String {
    match panico.downcast::<&str>() {
        Ok(texto) => (*texto).into(),
        Err(otro) => otro.downcast::<String>().map_or("otro tipo".into(), |t| *t),
    }
}

fn salida(correr: impl FnOnce()) -> Option<String> {
    catch_unwind(AssertUnwindSafe(correr)).err().map(mensaje)
}

/// Desmonta con esas fallas. Se libera todo, en orden, y sale un solo pánico.
fn desmonta_entera(fallas: &[Falla], sin_marcar: &[&str]) -> Jerarquia {
    let turno = turno();
    let mut mundo = Jerarquia::nueva(&turno.sesion, fallas);
    let panico = mundo.desmontar();
    assert_eq!(
        panico.map(mensaje).as_deref(),
        (!fallas.is_empty()).then_some("falla pedida")
    );
    let mut esperado = orden_esperado();
    esperado.retain(|nombre| !sin_marcar.contains(&nombre.as_str()));
    assert_eq!(*mundo.orden.borrow(), esperado);
    assert_eq!(
        mundo.restos(),
        Restos {
            limpiezas: sin_marcar.len(),
            ..Restos::default()
        }
    );
    assert_eq!(mundo.publicaron(), 0, "respuestas tardías");
    // Cada persistencia guardó lo último, también las que iban después de la falla.
    let mut guardado = mundo.guardado.lock().unwrap().clone();
    guardado.sort();
    guardado.dedup();
    let ultimo: Vec<_> = (0..SCOPES.len()).map(|n| (n, 100 + n as u32)).collect();
    assert_eq!(guardado, ultimo);
    // Tres nodos por scope, y el gancho sigue instalado.
    assert_eq!(*mundo.retirados.borrow(), 3 * SCOPES.len());
    let raiz = mundo.tree.root().unwrap();
    let nodo = mundo
        .tree
        .create_widget(Some(raiz), Style::default(), Paint::None);
    mundo.tree.remove(nodo);
    assert_eq!(*mundo.retirados.borrow(), 3 * SCOPES.len() + 1);
    // Repetirlo no vuelve a ejecutar nada.
    assert!(mundo.desmontar().is_none());
    assert_eq!(mundo.orden.borrow().len(), esperado.len());
    mundo
}

// ---- La jerarquía, con la falla en cada lugar ----

#[test]
fn p01_sin_fallas() {
    desmonta_entera(&[], &[]);
}

#[test]
fn p02_en_la_primera_limpieza_de_un_hijo() {
    desmonta_entera(&[Falla::Limpieza("A", 2)], &[]);
}

#[test]
fn p03_en_la_ultima_limpieza_de_un_hijo() {
    desmonta_entera(&[Falla::Limpieza("A", 0)], &[]);
}

#[test]
fn p04_en_una_limpieza_intermedia() {
    desmonta_entera(&[Falla::Limpieza("B", 1)], &[]);
}

#[test]
fn p05_en_un_nieto() {
    desmonta_entera(&[Falla::Limpieza("A1", 1)], &[]);
}

#[test]
fn p06_en_el_padre() {
    desmonta_entera(&[Falla::Limpieza("raiz", 2)], &[]);
}

#[test]
fn p07_en_varios_hermanos() {
    let fallas = ["A", "B", "C", "A1", "C2"].map(|scope| Falla::Limpieza(scope, 1));
    desmonta_entera(&fallas, &[]);
}

#[test]
fn p08_en_todas_las_limpiezas() {
    let fallas: Vec<_> = (SCOPES.iter())
        .flat_map(|scope| (0..3).map(|n| Falla::Limpieza(scope, n)))
        .collect();
    desmonta_entera(&fallas, &[]);
}

#[test]
fn p09_en_una_limpieza_que_navega() {
    let mundo = desmonta_entera(&[Falla::Navega("B")], &[]);
    assert!(mundo.nav.stack().get().is_empty(), "solo quedó pedida");
}

#[test]
fn p10_en_una_limpieza_registrada_durante_otra() {
    desmonta_entera(&[Falla::RegistraOtra("B1")], &[]);
}

#[test]
fn p11_en_una_limpieza_que_desmonta_de_nuevo() {
    desmonta_entera(&[Falla::DesmontaOtraVez("C")], &[]);
}

#[test]
fn p12_en_el_destructor_de_un_nodo() {
    desmonta_entera(&[Falla::AlSoltarNodo("A")], &[]);
}

#[test]
fn p13_en_el_destructor_de_un_listener() {
    desmonta_entera(&[Falla::AlSoltarListener("A2")], &[]);
}

#[test]
fn p14_en_el_destructor_de_una_suscripcion() {
    desmonta_entera(&[Falla::AlSoltarSuscripcion("B")], &[]);
}

#[test]
fn p15_en_el_destructor_de_una_limpieza() {
    desmonta_entera(&[Falla::AlSoltarCaptura("C1")], &[]);
}

#[test]
fn p16_en_todos_lados_a_la_vez() {
    let fallas: Vec<_> = (SCOPES.iter())
        .flat_map(|scope| {
            [
                Falla::Limpieza(scope, 2),
                Falla::AlSoltarNodo(scope),
                Falla::AlSoltarListener(scope),
                Falla::AlSoltarSuscripcion(scope),
                Falla::AlSoltarCaptura(scope),
            ]
        })
        .collect();
    desmonta_entera(&fallas, &[]);
}

// ---- Qué pánico sale y cuándo ----

fn scope_en(tree: &WidgetTree) -> Scope {
    let scope = Scope::new();
    scope.bind(tree).unwrap();
    scope
}

#[test]
fn p17_sale_el_primero_con_su_valor_original() {
    #[derive(Debug, PartialEq)]
    struct Codigo(u32);
    let mut tree = WidgetTree::new();
    let mut scope = scope_en(&tree);
    scope.on_cleanup(|| panic!("el del padre va después"));
    scope
        .child()
        .on_cleanup(|| std::panic::panic_any(Codigo(7)));
    let panico = catch_unwind(AssertUnwindSafe(|| scope.dismount(&mut tree))).unwrap_err();
    assert_eq!(panico.downcast_ref::<Codigo>(), Some(&Codigo(7)));
}

#[test]
fn p18_try_dismount_termina_y_lo_propaga() {
    let mut tree = WidgetTree::new();
    let mut scope = scope_en(&tree);
    let corrio = Rc::new(Cell::new(false));
    let marca = Rc::clone(&corrio);
    scope.on_cleanup(move || marca.set(true));
    scope.on_cleanup(|| panic!("falla pedida"));
    let salio = salida(|| {
        let _ = scope.try_dismount(&mut tree);
    });
    assert_eq!(salio.as_deref(), Some("falla pedida"));
    assert!(corrio.get());
    assert_eq!(scope.try_dismount(&mut tree), Ok(()));
}

/// Un segundo pánico durante otro terminaría el proceso: se propaga el original.
#[test]
fn p19_desmontar_mientras_se_propaga_otro_panico() {
    struct AlSalir(Option<(WidgetTree, Scope)>);
    impl Drop for AlSalir {
        fn drop(&mut self) {
            let (mut tree, mut scope) = self.0.take().unwrap();
            scope.dismount(&mut tree);
        }
    }
    let tree = WidgetTree::new();
    let scope = scope_en(&tree);
    let corrieron = Rc::new(Cell::new(0));
    for falla in [false, true, false] {
        let cuenta = Rc::clone(&corrieron);
        scope.on_cleanup(move || {
            cuenta.set(cuenta.get() + 1);
            assert!(!falla, "de la limpieza");
        });
    }
    let salio = salida(|| {
        let _guarda = AlSalir(Some((tree, scope)));
        panic!("original");
    });
    assert_eq!((salio.as_deref(), corrieron.get()), (Some("original"), 3));
}

/// El valor que lleva un pánico también es de la app, y también puede fallar al soltarse.
#[test]
fn p20_un_valor_de_panico_que_falla_al_soltarse() {
    struct Malo;
    impl Drop for Malo {
        fn drop(&mut self) {
            panic!("al soltar el valor");
        }
    }
    let mut tree = WidgetTree::new();
    let mut scope = scope_en(&tree);
    let corrio = Rc::new(Cell::new(false));
    let marca = Rc::clone(&corrio);
    scope.on_cleanup(move || marca.set(true));
    scope.on_cleanup(|| std::panic::panic_any(Malo));
    scope.on_cleanup(|| panic!("primero"));
    assert_eq!(
        salida(|| scope.dismount(&mut tree)).as_deref(),
        Some("primero")
    );
    assert!(corrio.get());
}

#[test]
fn p21_una_limpieza_desmonta_a_un_hermano_y_falla() {
    let mut tree = WidgetTree::new();
    let mut scope = scope_en(&tree);
    let (uno, otro) = (scope.child(), scope.child());
    let veces = Rc::new(Cell::new(0));
    let cuenta = Rc::clone(&veces);
    otro.on_cleanup(move || cuenta.set(cuenta.get() + 1));
    // Una limpieza no recibe el árbol: solo puede pedirlo para otro.
    let pedido: Rc<RefCell<Vec<Scope>>> = Rc::default();
    uno.on_cleanup({
        let (pedido, otro) = (Rc::clone(&pedido), otro.clone());
        move || {
            pedido.borrow_mut().push(otro);
            panic!("falla pedida");
        }
    });
    assert!(salida(|| scope.dismount(&mut tree)).is_some());
    for mut scope in pedido.take() {
        scope.dismount(&mut tree);
    }
    assert_eq!(veces.get(), 1);
    assert!(uno.disposed() && otro.disposed());
}

/// El scope que se desmonta en pleno desmontaje del padre deja de estar registrado.
#[test]
fn p22_la_poda_del_padre_sigue_funcionando() {
    let mut tree = WidgetTree::new();
    let scope = scope_en(&tree);
    for n in 0..100 {
        let mut hijo = scope.child();
        if n % 2 == 0 {
            hijo.on_cleanup(|| panic!("falla pedida"));
        }
        let salio = salida(|| hijo.dismount(&mut tree));
        assert_eq!(salio.is_some(), n % 2 == 0);
        assert!(hijo.disposed());
        assert_eq!(scope.prune_disposed_children(), 1);
    }
    assert_eq!(scope.stats().children, 0);
}

// ---- El árbol ----

fn nodo(tree: &mut WidgetTree, padre: Option<WidgetId>) -> WidgetId {
    tree.create_widget(padre, Style::default(), Paint::None)
}

fn escucha(tree: &mut WidgetTree, en: WidgetId, testigo: Testigo) -> ListenerId {
    tree.add_click_listener(
        en,
        Box::new(move |_, _| {
            let _ = &testigo;
        }),
    )
}

#[test]
fn p23_quitar_un_nodo_cuya_captura_falla_quita_todo_el_subarbol() {
    let mut tree = WidgetTree::new();
    let raiz = nodo(&mut tree, None);
    let rama = nodo(&mut tree, Some(raiz));
    let vivos = Arc::new(AtomicUsize::new(0));
    let avisos = Rc::new(RefCell::new(Vec::new()));
    let anotados = Rc::clone(&avisos);
    tree.set_on_remove(Some(Box::new(move |_, id| anotados.borrow_mut().push(id))));
    let mut ids = vec![rama];
    for n in 0..6 {
        let id = nodo(&mut tree, Some(ids[n / 2]));
        let falla = (n % 2 == 0).then_some("al soltar");
        escucha(&mut tree, id, Testigo::nuevo(&vivos, falla));
        ids.push(id);
    }
    assert_eq!(salida(|| tree.remove(rama)).as_deref(), Some("al soltar"));
    assert_eq!((tree.len(), vivos.load(SeqCst)), (1, 0));
    assert!(tree.children(raiz).is_empty());
    let mut avisados = avisos.take();
    avisados.sort();
    ids.sort();
    assert_eq!(avisados, ids, "un aviso por nodo");
    // El árbol sigue sirviendo, con su gancho.
    let otro = nodo(&mut tree, Some(raiz));
    tree.remove(otro);
    assert_eq!(*avisos.borrow(), [otro]);
}

#[test]
fn p24_un_aviso_de_borrado_que_falla_no_interrumpe_a_los_demas() {
    let mut tree = WidgetTree::new();
    let raiz = nodo(&mut tree, None);
    let rama = nodo(&mut tree, Some(raiz));
    for _ in 0..5 {
        nodo(&mut tree, Some(rama));
    }
    let avisos = Rc::new(Cell::new(0));
    let cuenta = Rc::clone(&avisos);
    tree.set_on_remove(Some(Box::new(move |_, _| {
        cuenta.set(cuenta.get() + 1);
        assert!(cuenta.get() != 2, "falla pedida");
    })));
    assert!(salida(|| tree.remove(rama)).is_some());
    assert_eq!((avisos.get(), tree.len()), (6, 1));
}

#[test]
fn p25_vaciar_el_arbol_con_capturas_que_fallan() {
    let mut tree = WidgetTree::new();
    let raiz = nodo(&mut tree, None);
    let vivos = Arc::new(AtomicUsize::new(0));
    for _ in 0..4 {
        let id = nodo(&mut tree, Some(raiz));
        escucha(&mut tree, id, Testigo::nuevo(&vivos, Some("al soltar")));
    }
    assert_eq!(salida(|| tree.clear()).as_deref(), Some("al soltar"));
    assert_eq!((tree.len(), vivos.load(SeqCst)), (0, 0));
    nodo(&mut tree, None);
    assert_eq!(tree.len(), 1);
}

#[test]
fn p26_quitar_un_listener_cuya_captura_falla() {
    let mut tree = WidgetTree::new();
    let raiz = nodo(&mut tree, None);
    let vivos = Arc::new(AtomicUsize::new(0));
    let malo = escucha(&mut tree, raiz, Testigo::nuevo(&vivos, Some("al soltar")));
    let bueno = escucha(&mut tree, raiz, Testigo::nuevo(&vivos, None));
    let salio = salida(|| {
        tree.remove_listener(malo);
    });
    assert_eq!(salio.as_deref(), Some("al soltar"));
    assert!(!tree.has_listener(malo) && tree.has_listener(bueno));
    assert!(!tree.remove_listener(malo));
    assert!(tree.remove_listener(bueno));
    assert_eq!(vivos.load(SeqCst), 0);
    // También los que el árbol cuenta aparte.
    let testigo = Testigo::nuevo(&vivos, Some("al soltar"));
    let malo = tree.add_post_layout_hook(
        raiz,
        Box::new(move |_, _| {
            let _ = &testigo;
        }),
    );
    assert_eq!(tree.post_layout_listener_count(), 1);
    let salio = salida(|| {
        tree.remove_listener(malo);
    });
    assert_eq!(salio.as_deref(), Some("al soltar"));
    assert_eq!(tree.post_layout_listener_count(), 0);
}

// ---- Cierre de la app y cuarentena ----

/// Cierres registrados que anotan si recibieron el árbol; falla el segundo en correr.
fn con_cierres(tree: &mut WidgetTree) -> Rc<RefCell<Vec<bool>>> {
    let vistos: Rc<RefCell<Vec<bool>>> = Rc::default();
    for _ in 0..4 {
        let vistos = Rc::clone(&vistos);
        tree.on_teardown(move |tree| {
            vistos.borrow_mut().push(tree.is_some());
            assert!(vistos.borrow().len() != 2, "falla pedida");
        });
    }
    vistos
}

#[test]
fn p27_un_cierre_que_falla_no_impide_los_demas() {
    let mut tree = WidgetTree::new();
    let vistos = con_cierres(&mut tree);
    assert_eq!(salida(|| tree.teardown()).as_deref(), Some("falla pedida"));
    assert_eq!(*vistos.borrow(), [true; 4]);
    tree.teardown();
    assert_eq!(vistos.borrow().len(), 4, "no se repiten");
}

#[test]
fn p28_en_cuarentena_ninguno_recibe_el_arbol() {
    let mut tree = WidgetTree::new();
    let vistos = con_cierres(&mut tree);
    tree.abandon();
    assert_eq!(salida(|| tree.teardown()).as_deref(), Some("falla pedida"));
    assert_eq!(*vistos.borrow(), [false; 4]);
}

/// Una app abandonada no ejecuta limpiezas de la app; su ventana se destruye igual.
#[test]
fn p29_una_app_en_cuarentena_no_ejecuta_limpiezas() {
    let limpiezas = Rc::new(Cell::new(0));
    let vivos = Arc::new(AtomicUsize::new(0));
    let montar = |abandonar: bool| {
        let nav = ui::nav::Navigator::new();
        let (cuenta, vivos) = (Rc::clone(&limpiezas), Arc::clone(&vivos));
        nav.route("inicio", move |ui, _| {
            let cuenta = Rc::clone(&cuenta);
            let testigo = Testigo::nuevo(&vivos, None);
            ui.scope().on_cleanup(move || {
                let _ = &testigo;
                cuenta.set(cuenta.get() + 1);
            });
        });
        nav.start("inicio");
        let mut config = ui::app::config(ui::app::App::new("QA").navigator(nav));
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        config.on_frame.as_mut().unwrap()(&mut tree, engine::config::FrameInfo::default());
        if abandonar {
            tree.abandon();
        }
        tree.teardown();
    };
    montar(false);
    assert_eq!((limpiezas.get(), vivos.load(SeqCst)), (1, 0));
    montar(true);
    assert_eq!(limpiezas.get(), 1, "la segunda está abandonada");
    assert_eq!(vivos.load(SeqCst), 0, "pero suelta lo que capturó");
}

// ---- Persistencia ----

#[derive(Clone, Default)]
struct Disco(Arc<Mutex<Vec<(&'static str, u32)>>>);

impl Disco {
    fn abrir(&self, nombre: &'static str) -> (Store<u32>, PersistHandle) {
        let store = Store::new(0);
        let (lee, escribe) = (self.clone(), self.clone());
        let handle = persist(
            &store,
            PersistCodec {
                load: Box::new(move || lee.ultimo(nombre)),
                save: Box::new(move |valor| escribe.0.lock().unwrap().push((nombre, *valor))),
            },
        );
        (store, handle)
    }

    fn ultimo(&self, nombre: &str) -> Option<u32> {
        let escrito = self.0.lock().unwrap();
        escrito
            .iter()
            .rev()
            .find(|(n, _)| *n == nombre)
            .map(|e| e.1)
    }

    fn asentado(&self, nombre: &str) -> Option<u32> {
        let _ = persistence::flush_with_timeout(TOPE);
        self.ultimo(nombre)
    }
}

#[test]
fn p30_una_limpieza_que_falla_antes_de_otros_guardados() {
    let _turno = turno();
    let mut tree = WidgetTree::new();
    let mut scope = scope_en(&tree);
    let disco = Disco::default();
    let nombres = ["carrito", "borrador", "filtros"];
    for (n, nombre) in nombres.into_iter().enumerate() {
        let pagina = scope.child();
        let (store, handle) = disco.abrir(nombre);
        pagina.own_persist(handle);
        store.dispatch(|v| *v = 10 + n as u32);
        pagina.on_cleanup(|| panic!("falla pedida"));
    }
    assert!(salida(|| scope.dismount(&mut tree)).is_some());
    for (n, nombre) in nombres.into_iter().enumerate() {
        assert_eq!(disco.asentado(nombre), Some(10 + n as u32), "{nombre}");
    }
}

/// Las páginas se cierran antes que la app: lo que una limpieza confirma en el estado de
/// la app también se guarda.
#[test]
fn p31_una_limpieza_modifica_un_estado_de_la_app_y_falla() {
    let _turno = turno();
    let mut tree = WidgetTree::new();
    let mut app = scope_en(&tree);
    let disco = Disco::default();
    let (ultima_visita, handle) = disco.abrir("ultima_visita");
    app.own_persist(handle);
    let pagina = app.child();
    pagina.on_cleanup(move || {
        ultima_visita.dispatch(|v| *v = 5);
        panic!("falla pedida");
    });
    assert!(salida(|| app.dismount(&mut tree)).is_some());
    assert_eq!(disco.asentado("ultima_visita"), Some(5));
}

#[test]
fn p32_descartar_sigue_descartando_despues_de_un_panico() {
    let _turno = turno();
    let mut tree = WidgetTree::new();
    let mut scope = scope_en(&tree);
    let disco = Disco::default();
    scope.child().on_cleanup(|| panic!("falla pedida"));
    let (borrador, handle) = disco.abrir("borrador");
    scope.own_persist_with(handle, PersistOnDismount::Discard);
    borrador.dispatch(|v| *v = 9);
    assert!(salida(|| scope.dismount(&mut tree)).is_some());
    borrador.dispatch(|v| *v = 10);
    assert_eq!(disco.asentado("borrador"), None);
}

#[test]
fn p33_no_espera_a_una_escritura_lenta() {
    let _turno = turno();
    let mut tree = WidgetTree::new();
    let mut scope = scope_en(&tree);
    let store = Store::new(0_u32);
    let (compuerta, escrito) = (Arc::new(Compuerta::default()), Arc::new(Mutex::new(0)));
    let (aviso, escribiendo) = mpsc::channel();
    let (paso, destino) = (Arc::clone(&compuerta), Arc::clone(&escrito));
    let handle = persist_with_options(
        &store,
        PersistCodec {
            load: Box::new(|| None),
            save: Box::new(move |valor| {
                let _ = aviso.send(());
                paso.pasar();
                *destino.lock().unwrap() = *valor;
            }),
        },
        PersistOptions {
            debounce: std::time::Duration::ZERO,
        },
    );
    scope.own_persist(handle);
    store.dispatch(|v| *v = 1);
    let runtime = engine::state::StateRuntime::new();
    while runtime.has_pending() {
        runtime.drain();
    }
    escribiendo.recv_timeout(TOPE).expect("empezó a escribir");
    store.dispatch(|v| *v = 2);
    scope.child().on_cleanup(|| panic!("falla pedida"));
    // La compuerta está cerrada: si desmontar esperase al disco, no se llegaría aquí.
    assert!(salida(|| scope.dismount(&mut tree)).is_some());
    assert_eq!(*escrito.lock().unwrap(), 0);
    compuerta.abrir();
    let _ = persistence::flush_with_timeout(TOPE);
    assert_eq!(*escrito.lock().unwrap(), 2);
}

#[test]
fn p34_un_guardado_que_falla_se_informa_y_no_afecta_a_los_demas() {
    let _turno = turno();
    let mut tree = WidgetTree::new();
    let mut scope = scope_en(&tree);
    let disco = Disco::default();
    let store = Store::new(0_u32);
    let errores = Arc::new(AtomicUsize::new(0));
    let cuenta = Arc::clone(&errores);
    let handle = persist_fallible(
        &store,
        FallibleCodec {
            load: Box::new(|| Ok(None)),
            save: Box::new(|_| {
                Err(PersistError::Io {
                    path: None,
                    source: std::io::ErrorKind::StorageFull.into(),
                })
            }),
        },
        Some(Arc::new(move |_| {
            cuenta.fetch_add(1, SeqCst);
        })),
    );
    scope.own_persist(handle);
    let (sano, handle) = disco.abrir("sano");
    scope.own_persist(handle);
    store.dispatch(|v| *v = 3);
    sano.dispatch(|v| *v = 4);
    scope.child().on_cleanup(|| panic!("falla pedida"));
    assert!(salida(|| scope.dismount(&mut tree)).is_some());
    assert_eq!(disco.asentado("sano"), Some(4));
    assert_eq!(errores.load(SeqCst), 1, "el fallo se informa");
    assert_eq!(disco.ultimo("roto"), None);
    let _ = persistence::discard_failed_orphans();
}

/// La página que entra abre el mismo archivo que cerró la que falló.
#[test]
fn p35_reabrir_el_mismo_destino_de_inmediato() {
    let _turno = turno();
    let mut tree = WidgetTree::new();
    let app = scope_en(&tree);
    let disco = Disco::default();
    for n in 1..=50 {
        let mut pagina = app.child();
        let (store, handle) = disco.abrir("pedido");
        assert_eq!(store.get(), n - 1, "ve lo último confirmado");
        pagina.own_persist(handle);
        store.dispatch(|v| *v = n);
        pagina.child().on_cleanup(|| panic!("falla pedida"));
        assert!(salida(|| pagina.dismount(&mut tree)).is_some());
        assert_eq!(app.prune_disposed_children(), 1);
        assert_eq!(disco.asentado("pedido"), Some(n));
    }
}

// ---- Los controles que desmontan por su cuenta ----

#[test]
fn p36_show_queda_oculto_y_puede_volver_a_mostrar() {
    let mut tree = WidgetTree::new();
    let raiz = nodo(&mut tree, None);
    let scope = scope_en(&tree);
    let mut show = Show::new(&scope);
    let montar = |tree: &mut WidgetTree, scope: &Scope, falla: bool| {
        scope.on_cleanup(move || assert!(!falla, "falla pedida"));
        let id = nodo(tree, Some(raiz));
        scope.own_in(tree, id).unwrap()
    };
    show.set_visible(&mut tree, true, |tree, scope, _| montar(tree, scope, true));
    assert!(salida(|| show.set_visible(&mut tree, false, |_, _, _| unreachable!())).is_some());
    assert!(!show.is_visible());
    assert_eq!((tree.len(), scope.stats().children), (1, 0));
    show.set_visible(&mut tree, true, |tree, scope, _| montar(tree, scope, false));
    assert!(show.is_visible());
    show.set_visible(&mut tree, false, |_, _, _| unreachable!());
    assert_eq!(tree.len(), 1);
}

#[test]
fn p37_una_lista_quita_todas_las_filas_aunque_falle_una() {
    let mut tree = WidgetTree::new();
    let raiz = nodo(&mut tree, None);
    let scope = scope_en(&tree);
    let mut lista: KeyedList<u32, WidgetId> = KeyedList::new(&scope);
    let montajes = Cell::new(0);
    let mut poner = |tree: &mut WidgetTree, ids: &[u32]| {
        lista.set_items(
            tree,
            raiz,
            ids,
            |id| *id,
            |tree, scope, padre, id, _| {
                montajes.set(montajes.get() + 1);
                let falla = id % 2 == 0;
                scope.on_cleanup(move || assert!(!falla, "falla pedida"));
                let nodo = nodo(tree, padre);
                scope.own_in(tree, nodo).unwrap()
            },
            |_, _, _| {},
        );
    };
    poner(&mut tree, &[1, 2, 3, 4, 5, 6]);
    assert_eq!(
        salida(|| poner(&mut tree, &[7, 5, 1])).as_deref(),
        Some("falla pedida")
    );
    assert_eq!((montajes.get(), tree.children(raiz).len()), (7, 3));
    // Las que quedaron siguen siendo las mismas: no se montan de nuevo.
    poner(&mut tree, &[1, 5, 7]);
    assert_eq!((montajes.get(), tree.children(raiz).len()), (7, 3));
    assert_eq!((lista.len(), tree.len()), (3, 4));
}

#[test]
fn p38_una_lista_virtual_se_vacia_aunque_falle_una_fila() {
    let mut tree = WidgetTree::new();
    let raiz = nodo(&mut tree, None);
    let scope = scope_en(&tree);
    let opciones = VirtualListOptions::new(20.0, 0.0, 1);
    let mut lista: VirtualList<u32, WidgetId> =
        VirtualList::mount(&mut tree, &scope, raiz, opciones);
    let items: Vec<u32> = (0..100).collect();
    let _ = lista.sync(
        &mut tree,
        &items,
        |id| *id,
        |tree, scope, padre, id, _| {
            let falla = *id == 1;
            scope.on_cleanup(move || assert!(!falla, "falla pedida"));
            let nodo = nodo(tree, padre);
            scope.own_in(tree, nodo).unwrap()
        },
        |_, _, _| {},
        VirtualViewport::new(0.0, 100.0, 100.0),
    );
    assert!(tree.len() > 3);
    let salio = salida(|| lista.dismount(&mut tree));
    assert_eq!(salio.as_deref(), Some("falla pedida"));
    assert_eq!(tree.len(), 1);
    lista.dismount(&mut tree);
}

#[test]
fn p39_un_dialogo_se_cierra_avisa_y_devuelve_el_foco() {
    let mut tree = WidgetTree::new();
    let raiz = nodo(&mut tree, None);
    let boton = nodo(&mut tree, Some(raiz));
    tree.set_focusable(boton, true);
    tree.set_focus(Some(boton));
    let scope = scope_en(&tree);
    let falla = Rc::new(Cell::new(true));
    let decide = Rc::clone(&falla);
    let props = DialogProps {
        title: "Confirmar pedido".into(),
        dismiss_on_escape: true,
        close_on_backdrop: true,
        initial_focus: None,
    };
    let mut dialogo = Dialog::new(&scope, &mut tree, props, move |tree, scope, padre| {
        let falla = decide.get();
        scope.on_cleanup(move || assert!(!falla, "falla pedida"));
        nodo(tree, Some(padre))
    });
    let avisos = Rc::new(Cell::new(0));
    let cuenta = Rc::clone(&avisos);
    dialogo.set_on_dismiss(move || cuenta.set(cuenta.get() + 1));
    let nodos = tree.len();
    dialogo.open(&mut tree);
    assert_ne!(tree.focused(), Some(boton));
    assert!(salida(|| dialogo.close(&mut tree)).is_some());
    assert!(!dialogo.is_open());
    assert_eq!((tree.focused(), avisos.get()), (Some(boton), 1));
    assert_eq!((tree.len(), scope.stats().children), (nodos, 0));
    falla.set(false);
    dialogo.open(&mut tree);
    dialogo.close(&mut tree);
    assert_eq!((tree.len(), avisos.get()), (nodos, 2));
}

#[test]
fn p42_un_menu_se_cierra_y_devuelve_el_foco() {
    let mut tree = WidgetTree::new();
    let raiz = nodo(&mut tree, None);
    let boton = nodo(&mut tree, Some(raiz));
    tree.set_focusable(boton, true);
    let scope = scope_en(&tree);
    let mut host = OverlayHost::new();
    let falla = Rc::new(Cell::new(true));
    let decide = Rc::clone(&falla);
    let mut menu = AnchoredMenu::new(
        &scope,
        &mut tree,
        &mut host,
        boton,
        move |tree, scope, padre, _| {
            let falla = decide.get();
            scope.on_cleanup(move || assert!(!falla, "falla pedida"));
            nodo(tree, padre)
        },
    );
    let nodos = tree.len();
    menu.open(&mut tree, &mut host);
    assert!(menu.is_open() && tree.len() > nodos);
    assert!(salida(|| menu.close(&mut tree, &mut host)).is_some());
    assert!(!menu.is_open());
    assert_eq!(tree.focused(), Some(boton));
    assert_eq!((tree.len(), scope.stats().children), (nodos, 0));
    falla.set(false);
    menu.open(&mut tree, &mut host);
    menu.close(&mut tree, &mut host);
    assert!(!menu.is_open());
    assert_eq!((tree.len(), scope.stats().children), (nodos, 0));
}

/// Una señal con un suscriptor retenido seguiría avisando a una pantalla que ya no está.
#[test]
fn p40_ninguna_suscripcion_sobrevive_al_panico() {
    let _turno = turno();
    let mut tree = WidgetTree::new();
    let mut scope = scope_en(&tree);
    let precio = Signal::new(0);
    let avisos = Arc::new(AtomicUsize::new(0));
    for n in 0..20 {
        let hijo = scope.child();
        let cuenta = Arc::clone(&avisos);
        hijo.own_subscription(precio.subscribe(move |_| {
            cuenta.fetch_add(1, SeqCst);
        }));
        if n % 3 == 0 {
            hijo.on_cleanup(|| panic!("falla pedida"));
        }
    }
    assert!(salida(|| scope.dismount(&mut tree)).is_some());
    assert_eq!(precio.subscriber_count(), 0);
    precio.set(1);
    let runtime = engine::state::StateRuntime::new();
    while runtime.has_pending() {
        runtime.drain();
    }
    assert_eq!(avisos.load(SeqCst), 0);
}

// ---- Generativa ----

/// 600 jerarquías con fallas al azar: siempre se libera todo, una vez y en orden.
#[test]
fn p41_jerarquias_con_fallas_al_azar() {
    struct Azar(u64);
    impl Azar {
        fn hasta(&mut self, n: usize) -> usize {
            self.0 = (self.0)
                .wrapping_mul(0x5851_F42D_4C95_7F2D)
                .wrapping_add(0x1405_7B7E_F767_814F);
            (self.0 >> 33) as usize % n
        }
    }
    let mut operaciones = 0;
    for semilla in 0..600 {
        let mut azar = Azar(semilla);
        let mut tree = WidgetTree::new();
        let raiz = nodo(&mut tree, None);
        let mut scopes = vec![scope_en(&tree)];
        let mut hijos: Vec<Vec<usize>> = vec![Vec::new()];
        let mut limpiezas: Vec<Vec<usize>> = vec![Vec::new()];
        let orden: Rc<RefCell<Vec<usize>>> = Rc::default();
        let vivos = Arc::new(AtomicUsize::new(0));
        let precio = Signal::new(0);
        let mut fallas = 0;
        for paso in 0..60 {
            operaciones += 1;
            let n = azar.hasta(scopes.len());
            let mut falla = || {
                let falla = azar.hasta(6) == 0;
                fallas += usize::from(falla);
                falla.then_some("falla pedida")
            };
            match paso % 5 {
                0 => {
                    let hijo = scopes[n].child();
                    hijos[n].push(scopes.len());
                    scopes.push(hijo);
                    hijos.push(Vec::new());
                    limpiezas.push(Vec::new());
                }
                1 | 2 => {
                    let (falla, orden) = (falla(), Rc::clone(&orden));
                    let testigo = Testigo::nuevo(&vivos, None);
                    limpiezas[n].push(paso);
                    scopes[n].on_cleanup(move || {
                        let _ = &testigo;
                        orden.borrow_mut().push(paso);
                        if let Some(falla) = falla {
                            panic!("{falla}");
                        }
                    });
                }
                3 => {
                    let id = nodo(&mut tree, Some(raiz));
                    escucha(&mut tree, id, Testigo::nuevo(&vivos, falla()));
                    scopes[n].own_in(&tree, id).unwrap();
                }
                _ => {
                    let testigo = Testigo::nuevo(&vivos, falla());
                    scopes[n].own_subscription(precio.subscribe(move |_| {
                        let _ = &testigo;
                    }));
                }
            }
        }
        // El orden que manda el contrato: hijos antes que padres, y cada uno al revés.
        fn recorrer(
            n: usize,
            hijos: &[Vec<usize>],
            limpiezas: &[Vec<usize>],
            out: &mut Vec<usize>,
        ) {
            for hijo in &hijos[n] {
                recorrer(*hijo, hijos, limpiezas, out);
            }
            out.extend(limpiezas[n].iter().rev());
        }
        let mut esperado = Vec::new();
        recorrer(0, &hijos, &limpiezas, &mut esperado);
        let mut primero = scopes[0].clone();
        let salio = salida(|| primero.dismount(&mut tree));
        assert_eq!(salio.is_some(), fallas > 0, "semilla {semilla}");
        assert_eq!(*orden.borrow(), esperado, "semilla {semilla}");
        assert!(scopes.iter().all(Scope::disposed), "semilla {semilla}");
        let restos = (tree.len(), precio.subscriber_count(), vivos.load(SeqCst));
        assert_eq!(restos, (1, 0, 0), "semilla {semilla}");
    }
    assert_eq!(operaciones, 36_000);
}
