//! 2D — Recuperación de `Show` y `Dialog` tras un borrado externo (§3).
//!
//! El contrato 2D (rev. 3, §3) exige que las operaciones que reciben el árbol
//! detecten que la raíz del contenido ya no está en él y, ANTES de montar
//! contenido nuevo, desmonten el scope anterior: listeners retirados,
//! suscripciones canceladas, cleanups ejecutados (LIFO), nodos vivos owned
//! removidos y registro podado del padre. La identidad del árbol se valida
//! antes de cualquier efecto (2D.0): con árbol ajeno no hay cambios.
//!
//! Se cubren las variantes `set_visible(true/false)`, `Dialog::close` y
//! `Dialog::open` con la capa removida, el árbol ajeno (debug: `catch_unwind`;
//! release: no-op) y 100 ciclos sin crecimiento de métricas.

use std::cell::Cell;
use std::panic::AssertUnwindSafe;
#[cfg(debug_assertions)]
use std::panic::catch_unwind;
use std::rc::Rc;

use engine::ListenerId;
use engine::state::signal::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::controls::dialog::{Dialog, DialogProps};
use ui::scope::Scope;
use ui::show::Show;

// ---------------------------------------------------------------------------
// Helpers.
// ---------------------------------------------------------------------------

fn node(tree: &mut WidgetTree, parent: Option<WidgetId>) -> WidgetId {
    tree.create_widget(parent, Style::default(), Paint::None)
}

fn dialog_props() -> DialogProps {
    DialogProps {
        title: String::from("Recuperación"),
        dismiss_on_escape: true,
        close_on_backdrop: true,
        initial_focus: None,
    }
}

/// `Drop` testigo: marca la bandera al liberarse.
struct DropFlag(Rc<Cell<bool>>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

/// Recursos que registra cada montaje de contenido y que la recuperación debe
/// liberar: cleanup (con `DropFlag`), suscripción a una señal y listener.
#[derive(Clone, Default)]
struct Witness {
    mounts: Rc<Cell<usize>>,
    cleanups: Rc<Cell<usize>>,
    dropped: Rc<Cell<bool>>,
    listener: Rc<Cell<Option<ListenerId>>>,
    content: Rc<Cell<Option<WidgetId>>>,
}

impl Witness {
    fn registrar(
        &self,
        tree: &mut WidgetTree,
        scope: &Scope,
        content: WidgetId,
        signal: &Signal<i32>,
    ) -> WidgetId {
        self.mounts.set(self.mounts.get() + 1);
        // Cleanup con contador + DropFlag: ambos prueban que el desmonte del
        // scope anterior ejecutó la limpieza (y no solo la descartó).
        let counter = Rc::clone(&self.cleanups);
        let flag = DropFlag(Rc::clone(&self.dropped));
        scope.on_cleanup(move || {
            counter.set(counter.get() + 1);
            drop(flag);
        });

        let owned = scope
            .own_in(tree, content)
            .expect("scope de contenido vinculado");
        self.content.set(Some(owned));

        let listener = tree.add_click_listener(owned, Box::new(|_tree, _id| {}));
        self.listener.set(Some(scope.own_listener(listener)));

        scope.own_subscription(signal.subscribe(|_value| {}));
        owned
    }
}

/// Montaje de contenido del `Show`: un nodo bajo `parent`, registrado en el
/// scope con listener, suscripción y cleanup.
fn mount_show(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    witness: &Witness,
    signal: &Signal<i32>,
) -> WidgetId {
    let content = node(tree, Some(parent));
    witness.registrar(tree, scope, content, signal)
}

/// Montaje del body del `Dialog` con los mismos recursos administrados.
fn mount_dialog(
    tree: &mut WidgetTree,
    scope: &Scope,
    panel: WidgetId,
    witness: &Witness,
    signal: &Signal<i32>,
) -> WidgetId {
    let body = node(tree, Some(panel));
    witness.registrar(tree, scope, body, signal)
}

// ---------------------------------------------------------------------------
// Show — set_visible(true) con la raíz del contenido borrada.
// ---------------------------------------------------------------------------

#[test]
fn show_recupera_remove_externo_en_set_visible_true() {
    let mut tree = WidgetTree::new();
    let root = node(&mut tree, None);
    let owner = Scope::new();
    owner.bind(&tree).expect("owner del Show vinculado");
    let mut show = Show::new(&owner);
    let signal = Signal::new(0_i32);
    let witness = Witness::default();

    {
        let witness = witness.clone();
        let signal = signal.clone();
        show.set_visible(&mut tree, true, move |tree, scope, _| {
            mount_show(tree, scope, root, &witness, &signal)
        });
    }
    let primero = show.content().expect("primer montaje");
    assert!(tree.contains(primero));
    assert_eq!(signal.subscriber_count(), 1, "suscripción del primer scope");
    let anterior = show.scope().clone();

    // Borrado EXTERNO de la raíz del contenido, sin dismount del scope.
    tree.remove(primero);
    assert!(!tree.contains(primero));
    // Consultas lógicas: aún reportan el contenido ausente del árbol.
    assert!(
        show.is_visible(),
        "consulta lógica hasta la próxima operación"
    );
    assert_eq!(show.content(), Some(primero));

    let listener = witness.listener.get().expect("listener del primer scope");
    let anterior_probe = anterior.clone();
    let signal_probe = signal.clone();
    let witness_probe = witness.clone();
    let dentro = Rc::new(Cell::new(false));
    let dentro_probe = Rc::clone(&dentro);
    {
        let witness_mount = witness.clone();
        let signal_mount = signal.clone();
        show.set_visible(&mut tree, true, move |tree, scope, _| {
            // DENTRO de la nueva closure: el scope anterior ya está desmontado
            // y sus recursos liberados antes de montar el contenido nuevo.
            assert!(anterior_probe.disposed(), "scope anterior desmontado");
            assert_eq!(witness_probe.cleanups.get(), 1, "cleanup corrido 1 vez");
            assert!(witness_probe.dropped.get(), "DropFlag liberado");
            assert_eq!(
                signal_probe.subscriber_count(),
                0,
                "suscripción del scope anterior cancelada"
            );
            assert!(
                !tree.has_listener(listener),
                "listener del scope anterior retirado"
            );
            dentro_probe.set(true);
            mount_show(tree, scope, root, &witness_mount, &signal_mount)
        });
    }

    assert!(dentro.get(), "la closure de recuperación/remontaje corrió");
    assert!(show.is_visible());
    let segundo = show.content().expect("segundo montaje");
    assert_ne!(primero, segundo, "contenido fresco tras recuperar");
    assert!(tree.contains(segundo));
    assert_eq!(signal.subscriber_count(), 1, "suscripción del scope nuevo");
    assert_eq!(
        (owner.stats().children, owner.stats().live_children),
        (1, 1),
        "solo el scope vigente queda registrado tras la poda"
    );
}

#[test]
fn show_recupera_remove_externo_en_set_visible_false() {
    let mut tree = WidgetTree::new();
    let root = node(&mut tree, None);
    let baseline = tree.len();
    let owner = Scope::new();
    owner.bind(&tree).expect("owner del Show vinculado");
    let mut show = Show::new(&owner);
    let signal = Signal::new(0_i32);
    let witness = Witness::default();

    {
        let witness = witness.clone();
        let signal = signal.clone();
        show.set_visible(&mut tree, true, move |tree, scope, _| {
            mount_show(tree, scope, root, &witness, &signal)
        });
    }
    let content = show.content().expect("contenido montado");
    let anterior = show.scope().clone();
    let listener = witness.listener.get().expect("listener del primer scope");

    tree.remove(content);
    assert!(!tree.contains(content));
    assert!(show.is_visible(), "consulta lógica antes de la operación");

    show.set_visible(&mut tree, false, |_, _, _| {
        panic!("mount no debe correr al ocultar")
    });

    assert!(!show.is_visible());
    assert!(show.content().is_none());
    assert!(anterior.disposed(), "scope anterior desmontado");
    assert_eq!(witness.cleanups.get(), 1, "cleanup corrido una vez");
    assert!(witness.dropped.get(), "DropFlag liberado");
    assert_eq!(signal.subscriber_count(), 0, "suscripción cancelada");
    assert!(!tree.has_listener(listener), "listener retirado");
    assert_eq!(tree.len(), baseline, "el árbol vuelve al baseline");
    assert_eq!(
        (owner.stats().children, owner.stats().live_children),
        (0, 0),
        "registro del scope anterior podado"
    );
}

// ---------------------------------------------------------------------------
// Dialog — close/open con la capa borrada.
// ---------------------------------------------------------------------------

#[test]
fn dialog_close_recupera_capa_ausente_y_restaura_foco_vivo() {
    let mut tree = WidgetTree::new();
    let root = node(&mut tree, None);
    let baseline = tree.len();
    let external = node(&mut tree, Some(root));
    tree.set_focusable(external, true);
    tree.set_focus(Some(external));

    let owner = Scope::new();
    owner.bind(&tree).expect("owner del diálogo vinculado");
    let signal = Signal::new(0_i32);
    let witness = Witness::default();
    let mut dialog = {
        let witness = witness.clone();
        let signal = signal.clone();
        Dialog::new(
            &owner,
            &mut tree,
            dialog_props(),
            move |tree, scope, panel| mount_dialog(tree, scope, panel, &witness, &signal),
        )
    };

    dialog.open(&mut tree);
    let layer = dialog.layer().expect("capa montada");
    let body = dialog.body().expect("body montado");
    let listener = witness.listener.get().expect("listener del body");
    assert_eq!(signal.subscriber_count(), 1);

    // Borrado EXTERNO de la capa (arrastra panel/título/body).
    tree.remove(layer);
    assert!(!tree.contains(layer) && !tree.contains(body));
    assert!(dialog.is_open(), "consulta lógica antes de la operación");

    dialog.close(&mut tree);

    assert!(!dialog.is_open(), "el cierre deja el estado lógico cerrado");
    assert_eq!(
        tree.focused(),
        Some(external),
        "foco previo restaurado por seguir vivo"
    );
    assert_eq!(witness.cleanups.get(), 1, "cleanup del scope de contenido");
    assert!(witness.dropped.get(), "DropFlag liberado");
    assert_eq!(signal.subscriber_count(), 0, "suscripción cancelada");
    assert!(!tree.has_listener(listener), "listener retirado");
    assert_eq!(tree.len(), baseline + 1, "solo raíz y foco externo");
    assert_eq!(
        (owner.stats().children, owner.stats().live_children),
        (0, 0),
        "registro del subscope podado"
    );
}

#[test]
fn dialog_close_no_restaura_foco_previo_muerto() {
    let mut tree = WidgetTree::new();
    let root = node(&mut tree, None);
    let external = node(&mut tree, Some(root));
    tree.set_focusable(external, true);
    tree.set_focus(Some(external));

    let owner = Scope::new();
    owner.bind(&tree).expect("owner del diálogo vinculado");
    let signal = Signal::new(0_i32);
    let witness = Witness::default();
    let mut dialog = {
        let witness = witness.clone();
        let signal = signal.clone();
        Dialog::new(
            &owner,
            &mut tree,
            dialog_props(),
            move |tree, scope, panel| mount_dialog(tree, scope, panel, &witness, &signal),
        )
    };

    dialog.open(&mut tree);
    let layer = dialog.layer().expect("capa montada");

    // El foco previo muere antes de cerrar: no se restaura un id obsoleto.
    tree.remove(external);
    tree.remove(layer);
    dialog.close(&mut tree);

    assert!(!dialog.is_open());
    assert_eq!(tree.focused(), None, "no se restaura un foco muerto");
    assert_eq!(witness.cleanups.get(), 1);
    assert_eq!(signal.subscriber_count(), 0);
    assert_eq!(owner.stats().children, 0);
}

#[test]
fn dialog_open_recupera_capa_ausente_y_remonta() {
    let mut tree = WidgetTree::new();
    let root = node(&mut tree, None);
    let external = node(&mut tree, Some(root));
    tree.set_focusable(external, true);
    tree.set_focus(Some(external));

    let owner = Scope::new();
    owner.bind(&tree).expect("owner del diálogo vinculado");
    let signal = Signal::new(0_i32);
    let witness = Witness::default();
    let mut dialog = {
        let witness = witness.clone();
        let signal = signal.clone();
        Dialog::new(
            &owner,
            &mut tree,
            dialog_props(),
            move |tree, scope, panel| {
                let witness = witness.clone();
                let signal = signal.clone();
                // En la reapertura comprobamos que el cierre de recuperación ya
                // liberó los recursos del scope anterior.
                if witness.mounts.get() == 1 {
                    let listener = witness.listener.get();
                    assert!(
                        !listener.is_some_and(|id| tree.has_listener(id)),
                        "listener del scope anterior retirado antes de remontar"
                    );
                    assert_eq!(
                        signal.subscriber_count(),
                        0,
                        "suscripción anterior cancelada antes de remontar"
                    );
                    assert_eq!(witness.cleanups.get(), 1);
                    assert!(witness.dropped.get());
                }
                mount_dialog(tree, scope, panel, &witness, &signal)
            },
        )
    };

    dialog.open(&mut tree);
    let primera_capa = dialog.layer().expect("capa montada");
    let primer_body = dialog.body().expect("body montado");

    tree.remove(primera_capa);
    assert!(!tree.contains(primera_capa) && !tree.contains(primer_body));
    assert!(dialog.is_open(), "consulta lógica antes de reabrir");

    dialog.open(&mut tree);

    assert!(dialog.is_open(), "la reapertura deja el diálogo abierto");
    let segunda_capa = dialog.layer().expect("capa nueva");
    let segundo_body = dialog.body().expect("body nuevo");
    assert_ne!(primera_capa, segunda_capa);
    assert_ne!(primer_body, segundo_body);
    assert!(tree.contains(segunda_capa) && tree.contains(segundo_body));
    assert_eq!(
        tree.focused(),
        dialog.panel(),
        "la apertura normal enfoca el panel"
    );
    assert_eq!(
        witness.mounts.get(),
        2,
        "dos montajes: original y reapertura"
    );
    assert_eq!(witness.cleanups.get(), 1, "el scope anterior se desmontó");
    assert_eq!(
        signal.subscriber_count(),
        1,
        "solo vive la nueva suscripción"
    );
    assert_eq!(
        owner.stats().children,
        1,
        "el registro del scope anterior fue podado"
    );
}

// ---------------------------------------------------------------------------
// Árbol ajeno — la recuperación no debe tener efectos (2D.0).
// ---------------------------------------------------------------------------

#[test]
fn show_recuperacion_con_arbol_ajeno_no_tiene_efectos() {
    let mut a = WidgetTree::new();
    let root_a = node(&mut a, None);
    let owner = Scope::new();
    owner.bind(&a).expect("Show de A");
    let mut show = Show::new(&owner);
    let signal = Signal::new(0_i32);
    let witness = Witness::default();
    {
        let witness = witness.clone();
        let signal = signal.clone();
        show.set_visible(&mut a, true, move |tree, scope, _| {
            mount_show(tree, scope, root_a, &witness, &signal)
        });
    }
    let content = show.content().expect("contenido en A");
    a.remove(content);

    let mut b = WidgetTree::new();
    let root_b = node(&mut b, None);
    let len_b = b.len();

    let montado = Cell::new(false);
    let intento = {
        let montado = &montado;
        AssertUnwindSafe(|| {
            show.set_visible(&mut b, true, |tree, scope, _| {
                montado.set(true);
                node(tree, Some(root_b));
                scope.own_in(tree, root_b).expect("no debe llegar aquí")
            });
        })
    };
    #[cfg(debug_assertions)]
    {
        let resultado = catch_unwind(intento);
        assert!(resultado.is_err(), "debug: la identidad ajena diagnostica");
    }
    #[cfg(not(debug_assertions))]
    {
        // `FnMut`: el callable exige préstamo mutable; el binding exterior no
        // necesita `mut` en debug (ahí se mueve a `catch_unwind`).
        let mut intento = intento;
        intento.0();
    }

    assert!(!montado.get(), "la closure no corre con árbol ajeno");
    assert_eq!(b.len(), len_b, "B intacto");
    assert!(b.contains(root_b));
    assert!(show.is_visible(), "estado lógico de A intacto");
    assert_eq!(show.content(), Some(content));
    assert!(show.scope().is_mounted(), "el scope de A sigue montado");
    assert_eq!(signal.subscriber_count(), 1, "recursos de A intactos");
    assert_eq!(witness.cleanups.get(), 0, "no se desmontó el scope de A");
    assert!(!a.contains(content));

    // Con el árbol correcto, la recuperación sí ocurre (el componente sigue
    // operativo tras el rechazo).
    let witness = witness.clone();
    let signal = signal.clone();
    show.set_visible(&mut a, true, move |tree, scope, _| {
        mount_show(tree, scope, root_a, &witness, &signal)
    });
    assert!(show.is_visible());
    assert!(a.contains(show.content().expect("contenido recuperado en A")));
}

#[test]
fn dialog_recuperacion_con_arbol_ajeno_no_tiene_efectos() {
    let mut a = WidgetTree::new();
    let root_a = node(&mut a, None);
    let external = node(&mut a, Some(root_a));
    a.set_focusable(external, true);
    a.set_focus(Some(external));

    let owner = Scope::new();
    owner.bind(&a).expect("owner del diálogo de A");
    let signal = Signal::new(0_i32);
    let witness = Witness::default();
    let mut dialog = {
        let witness = witness.clone();
        let signal = signal.clone();
        Dialog::new(&owner, &mut a, dialog_props(), move |tree, scope, panel| {
            mount_dialog(tree, scope, panel, &witness, &signal)
        })
    };
    dialog.open(&mut a);
    let layer = dialog.layer().expect("capa en A");
    a.remove(layer);

    let mut b = WidgetTree::new();
    let root_b = node(&mut b, None);
    let len_b = b.len();

    let montado = Cell::new(false);
    let intento = {
        let montado = &montado;
        AssertUnwindSafe(|| {
            dialog.open(&mut b);
            montado.set(true);
        })
    };
    #[cfg(debug_assertions)]
    {
        let resultado = catch_unwind(intento);
        assert!(resultado.is_err(), "debug: la identidad ajena diagnostica");
    }
    #[cfg(not(debug_assertions))]
    {
        let mut intento = intento;
        intento.0();
        assert!(montado.get(), "release: la llamada retorna sin efectos");
    }

    assert_eq!(b.len(), len_b, "B intacto");
    assert!(b.contains(root_b));
    assert!(dialog.is_open(), "estado lógico de A intacto");
    assert_eq!(dialog.layer(), Some(layer), "capa lógica de A intacta");
    assert_eq!(signal.subscriber_count(), 1, "recursos de A intactos");
    assert_eq!(witness.cleanups.get(), 0, "no se desmontó el scope de A");
    assert_eq!(witness.mounts.get(), 1, "no hubo montaje nuevo");

    // Con el árbol correcto, open recupera y remonta.
    dialog.open(&mut a);
    assert!(dialog.is_open());
    assert!(a.contains(dialog.layer().expect("capa nueva")));
}

// ---------------------------------------------------------------------------
// 100 ciclos sin crecimiento de métricas.
// ---------------------------------------------------------------------------

#[test]
fn show_100_ciclos_remove_externo_y_recuperacion_sin_crecimiento() {
    let mut tree = WidgetTree::new();
    let root = node(&mut tree, None);
    let baseline = tree.len();
    let owner = Scope::new();
    owner.bind(&tree).expect("owner del Show vinculado");
    let mut show = Show::new(&owner);
    let signal = Signal::new(0_i32);
    let witness = Witness::default();
    let mut reposo = None;

    for ciclo in 0..100 {
        {
            let witness = witness.clone();
            let signal = signal.clone();
            show.set_visible(&mut tree, true, move |tree, scope, _| {
                mount_show(tree, scope, root, &witness, &signal)
            });
        }
        let content = show.content().expect("contenido del ciclo");
        tree.remove(content);
        {
            let witness = witness.clone();
            let signal = signal.clone();
            show.set_visible(&mut tree, true, move |tree, scope, _| {
                mount_show(tree, scope, root, &witness, &signal)
            });
        }

        assert!(show.is_visible(), "ciclo {ciclo}: contenido recuperado");
        assert_eq!(tree.len(), baseline + 1, "ciclo {ciclo}: sin nodos extra");
        assert_eq!(
            (owner.stats().children, owner.stats().live_children),
            (1, 1),
            "ciclo {ciclo}: solo el scope vigente"
        );
        assert_eq!(
            signal.subscriber_count(),
            1,
            "ciclo {ciclo}: solo la suscripción vigente"
        );
        let actual = tree.stats();
        match reposo {
            Some(ref primero) => assert_eq!(&actual, primero, "ciclo {ciclo}: stats"),
            None => reposo = Some(actual),
        }
    }

    show.set_visible(&mut tree, false, |_, _, _| unreachable!());
    assert_eq!(tree.len(), baseline);
    assert_eq!(
        (owner.stats().children, owner.stats().live_children),
        (0, 0)
    );
    assert_eq!(signal.subscriber_count(), 0);
    assert_eq!(witness.cleanups.get(), 101, "un cleanup por montaje");
}

#[test]
fn dialog_100_ciclos_capa_removida_cierre_sin_crecimiento() {
    let mut tree = WidgetTree::new();
    let root = node(&mut tree, None);
    let baseline = tree.len();
    let external = node(&mut tree, Some(root));
    tree.set_focusable(external, true);
    tree.set_focus(Some(external));

    let owner = Scope::new();
    owner.bind(&tree).expect("owner del diálogo vinculado");
    let signal = Signal::new(0_i32);
    let witness = Witness::default();
    let mut dialog = {
        let witness = witness.clone();
        let signal = signal.clone();
        Dialog::new(
            &owner,
            &mut tree,
            dialog_props(),
            move |tree, scope, panel| mount_dialog(tree, scope, panel, &witness, &signal),
        )
    };
    let mut reposo = None;

    for ciclo in 0..100 {
        dialog.open(&mut tree);
        let layer = dialog.layer().expect("capa del ciclo");
        tree.remove(layer);

        dialog.close(&mut tree);

        assert!(!dialog.is_open(), "ciclo {ciclo}: cerrado");
        assert_eq!(tree.len(), baseline + 1, "ciclo {ciclo}: sin nodos extra");
        assert_eq!(
            tree.focused(),
            Some(external),
            "ciclo {ciclo}: foco previo restaurado"
        );
        assert_eq!(
            (owner.stats().children, owner.stats().live_children),
            (0, 0),
            "ciclo {ciclo}: sin historial de subscopes"
        );
        assert_eq!(
            signal.subscriber_count(),
            0,
            "ciclo {ciclo}: sin suscripción"
        );
        let actual = tree.stats();
        match reposo {
            Some(ref primero) => assert_eq!(&actual, primero, "ciclo {ciclo}: stats"),
            None => reposo = Some(actual),
        }
    }

    assert_eq!(witness.cleanups.get(), 100, "un cleanup por apertura");
}
