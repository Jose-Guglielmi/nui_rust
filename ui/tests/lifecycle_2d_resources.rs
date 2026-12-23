//! 2D.2 — Caracterización de los recursos de un componente: editor de texto,
//! wakes, texturas/canvas y nodos retenidos por el `Scope`.
//!
//! Cada escenario repite `CICLOS` ciclos creando un componente propiedad de un
//! `Scope`, lo desmonta y compara las métricas observables por API pública con
//! el baseline previo al montaje.
//!
//! # Limitaciones de observabilidad
//!
//! * `attach_text_input` está bajo `cfg(android | test)` en el engine: en un
//!   test de integración (crate separada) `text_input_session()` es siempre
//!   `None`. No se puede caracterizar la sesión IME real.
//! * El blink del caret de `TextField` lo dirige el llamador (engine
//!   `text_field.rs:3232-3244`): la integración no programa esos wakes.
//! * No se puede entregar un wake ya vencido desde integración: el event loop
//!   es quien llama a la entrega (`deliver_due_wakes` es `pub(crate)`). Solo se
//!   observa el contador `pending_wakes` y su purga al desmontar.
//! * `Scope` no expone los ids que retiene, solo el contador `stats().widgets`.

use std::time::{Duration, Instant};

use engine::WakeSignal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree, WidgetTreeStats};
use ui::context::ContextStore;
use ui::controls::text_field::{TextFieldProps, mount_text_field};
use ui::scope::{Scope, ScopeStats};

/// Ciclos de cada escenario normal.
const CICLOS: usize = 100;

// ---------------------------------------------------------------------------
// Métricas.
// ---------------------------------------------------------------------------

/// Instantánea de las métricas observables del árbol y del owner.
#[derive(Clone, Debug, PartialEq)]
struct Metrics {
    stats: WidgetTreeStats,
    len: usize,
    pending_wakes: usize,
    focused: Option<WidgetId>,
    ime_active: Option<WidgetId>,
    session_present: bool,
    owner: ScopeStats,
}

fn snapshot(tree: &WidgetTree, owner: &Scope) -> Metrics {
    Metrics {
        stats: tree.stats(),
        len: tree.len(),
        pending_wakes: tree.pending_wakes(),
        focused: tree.focused(),
        ime_active: tree.ime_active(),
        session_present: tree.text_input_session().is_some(),
        owner: owner.stats(),
    }
}

/// Tras el dismount del owner el estado vuelve al baseline salvo la bandera
/// terminal `disposed` del owner.
fn assert_baseline(final_m: &Metrics, inicial: &Metrics, etiqueta: &str) {
    assert_eq!(
        final_m.stats, inicial.stats,
        "{etiqueta}: WidgetTreeStats final"
    );
    assert_eq!(final_m.len, inicial.len, "{etiqueta}: tree.len() final");
    assert_eq!(
        final_m.pending_wakes, inicial.pending_wakes,
        "{etiqueta}: pending_wakes final"
    );
    assert_eq!(final_m.focused, inicial.focused, "{etiqueta}: foco final");
    assert_eq!(
        final_m.ime_active, inicial.ime_active,
        "{etiqueta}: ime_active final"
    );
    assert_eq!(
        final_m.session_present, inicial.session_present,
        "{etiqueta}: text_input_session final"
    );
    assert!(
        final_m.owner.disposed,
        "{etiqueta}: el owner debe quedar desmontado"
    );
    let mut owner = final_m.owner;
    owner.disposed = inicial.owner.disposed;
    assert_eq!(owner, inicial.owner, "{etiqueta}: ScopeStats del owner");
}

fn imprime_metric(
    escenario: &str,
    ciclos: usize,
    dur: Duration,
    inicial: &Metrics,
    final_m: &Metrics,
) {
    println!(
        "METRIC escenario={escenario} ciclos={ciclos} dur_ms={} inicial={inicial:?} final={final_m:?}",
        dur.as_millis()
    );
}

// ---------------------------------------------------------------------------
// R1 — Editor enfocado: foco, IME, wake y retención del handle.
// ---------------------------------------------------------------------------

fn r1_editor_once(tree: &mut WidgetTree) -> (Metrics, Metrics, String, Option<(usize, usize)>) {
    let root = tree.root().expect("R1: raíz del árbol");
    let mut owner = Scope::new();
    owner.bind(tree).expect("R1: scope vinculado al árbol");
    let inicial = snapshot(tree, &owner);

    let ctx = ContextStore::new();
    let mut handle = mount_text_field(
        tree,
        &owner,
        &ctx,
        Some(root),
        TextFieldProps {
            initial_value: "hola".to_owned(),
            ..TextFieldProps::default()
        },
    );

    let id = handle.id();
    handle.focus(tree);
    assert_eq!(tree.focused(), Some(id), "R1: el campo queda enfocado");

    // El árbol activa el IME al enfocar; se reafirma de forma explícita.
    tree.set_ime_active(id, true);
    assert_eq!(
        tree.ime_active(),
        Some(id),
        "R1: el IME queda activo sobre el campo"
    );

    handle.set_selection(tree, 0, 4);
    assert_eq!(
        handle.selection(),
        Some((0, 4)),
        "R1: la selección programática se aplica"
    );
    assert_eq!(
        handle.value(tree),
        "hola",
        "R1: el editor arranca con el valor inicial"
    );

    // LIMITACIÓN: attach_text_input es cfg(android | test) en el engine; en
    // integración no hay sesión IME real.
    assert!(
        tree.text_input_session().is_none(),
        "R1: LIMITACIÓN — sin sesión IME en integración"
    );

    owner.dismount(tree);
    let final_m = snapshot(tree, &owner);
    assert_baseline(&final_m, &inicial, "R1 editor");
    assert_eq!(
        final_m.focused, None,
        "R1: el foco no sobrevive al dismount"
    );
    assert_eq!(final_m.ime_active, None, "R1: el IME se apaga al dismount");

    // El handle conserva el último estado conocido tras el dismount.
    let valor = handle.value(tree);
    let seleccion = handle.selection();
    assert_eq!(valor, "hola", "R1: el handle retiene el valor");
    assert_eq!(
        seleccion,
        Some((0, 4)),
        "R1: el handle retiene la selección"
    );
    (inicial, final_m, valor, seleccion)
}

#[test]
fn caracterizacion_editor_foco_ciclos() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let _root = tree.create_widget(None, Style::default(), Paint::None);
    let mut reposo: Option<Metrics> = None;
    let mut inicial: Option<Metrics> = None;
    let mut final_m: Option<Metrics> = None;

    for ciclo in 0..CICLOS {
        let (i, f, valor, seleccion) = r1_editor_once(&mut tree);
        assert_eq!(valor, "hola", "R1: ciclo {ciclo} retiene el valor");
        assert_eq!(
            seleccion,
            Some((0, 4)),
            "R1: ciclo {ciclo} retiene la selección"
        );
        match &reposo {
            Some(primero) => assert_eq!(&f, primero, "R1: ciclo {ciclo} en régimen"),
            None => reposo = Some(f.clone()),
        }
        inicial = Some(i);
        final_m = Some(f);
    }

    let inicial = inicial.expect("al menos un ciclo");
    let final_m = final_m.expect("al menos un ciclo");
    imprime_metric("R1_editor", CICLOS, inicio.elapsed(), &inicial, &final_m);
}

// ---------------------------------------------------------------------------
// R3 — Wake pendiente propiedad de un scope.
// ---------------------------------------------------------------------------

fn r3_wake_once(tree: &mut WidgetTree) -> (Metrics, Metrics) {
    let root = tree.root().expect("R3: raíz del árbol");
    let mut owner = Scope::new();
    owner.bind(tree).expect("R3: scope vinculado al árbol");
    let inicial = snapshot(tree, &owner);

    let nodo = tree.create_widget(Some(root), Style::default(), Paint::None);
    let nodo = owner
        .own_in(tree, nodo)
        .expect("R3: nodo propiedad del scope");

    tree.set_on_wake(
        nodo,
        Some(Box::new(
            |_: &mut WidgetTree, _: WidgetId, _: WakeSignal| {},
        )),
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    tree.schedule_wake(nodo, deadline)
        .expect("R3: wake programado a futuro");
    assert_eq!(
        tree.pending_wakes(),
        inicial.pending_wakes + 1,
        "R3: el wake queda pendiente en la cola"
    );

    owner.dismount(tree);
    let final_m = snapshot(tree, &owner);
    assert_eq!(
        final_m.pending_wakes, inicial.pending_wakes,
        "R3: el dismount del dueño purga el wake pendiente"
    );
    assert_baseline(&final_m, &inicial, "R3 wake");
    (inicial, final_m)
}

#[test]
fn caracterizacion_wake_pendiente_ciclos() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let _root = tree.create_widget(None, Style::default(), Paint::None);
    let mut reposo: Option<Metrics> = None;
    let mut inicial: Option<Metrics> = None;
    let mut final_m: Option<Metrics> = None;

    for ciclo in 0..CICLOS {
        let (i, f) = r3_wake_once(&mut tree);
        match &reposo {
            Some(primero) => assert_eq!(&f, primero, "R3: ciclo {ciclo} en régimen"),
            None => reposo = Some(f.clone()),
        }
        inicial = Some(i);
        final_m = Some(f);
    }

    let inicial = inicial.expect("al menos un ciclo");
    let final_m = final_m.expect("al menos un ciclo");
    imprime_metric("R3_wake", CICLOS, inicio.elapsed(), &inicial, &final_m);
}

// ---------------------------------------------------------------------------
// R6 — Textura propiedad de un scope y textura compartida entre dos scopes.
// ---------------------------------------------------------------------------

fn r6_textura_once(tree: &mut WidgetTree) -> (Metrics, Metrics) {
    let root = tree.root().expect("R6: raíz del árbol");
    let mut owner = Scope::new();
    owner.bind(tree).expect("R6: scope vinculado al árbol");
    let inicial = snapshot(tree, &owner);

    let handle = tree.textures_mut().create();
    let rgba: Vec<u8> = (0..16u8).map(|byte| byte * 10).collect();
    tree.textures_mut().upload(handle, 2, 2, rgba);
    assert!(
        tree.textures().get(handle).is_some(),
        "R6: la textura vive antes del montaje"
    );
    let nodo = tree.create_widget(Some(root), Style::default(), Paint::Texture { handle });
    owner
        .own_in(tree, nodo)
        .expect("R6: nodo propiedad del scope");

    owner.dismount(tree);
    let final_m = snapshot(tree, &owner);
    assert!(
        tree.textures().get(handle).is_none(),
        "R6: la textura se libera con su único usuario"
    );
    assert_eq!(
        final_m.stats.textures, inicial.stats.textures,
        "R6: stats().textures vuelve al baseline"
    );
    assert_baseline(&final_m, &inicial, "R6 textura");
    (inicial, final_m)
}

#[test]
fn caracterizacion_textura_ciclos() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let _root = tree.create_widget(None, Style::default(), Paint::None);
    let mut reposo: Option<Metrics> = None;
    let mut inicial: Option<Metrics> = None;
    let mut final_m: Option<Metrics> = None;

    for ciclo in 0..CICLOS {
        let (i, f) = r6_textura_once(&mut tree);
        match &reposo {
            Some(primero) => assert_eq!(&f, primero, "R6: ciclo {ciclo} en régimen (textura)"),
            None => reposo = Some(f.clone()),
        }
        inicial = Some(i);
        final_m = Some(f);
    }

    let inicial = inicial.expect("al menos un ciclo");
    let final_m = final_m.expect("al menos un ciclo");
    imprime_metric("R6_textura", CICLOS, inicio.elapsed(), &inicial, &final_m);
}

fn r6_textura_compartida_once(tree: &mut WidgetTree) -> (Metrics, Metrics) {
    let root = tree.root().expect("R6: raíz del árbol");
    let mut owner_a = Scope::new();
    let mut owner_b = Scope::new();
    owner_a.bind(tree).expect("R6: scope A vinculado");
    owner_b.bind(tree).expect("R6: scope B vinculado");
    let inicial = snapshot(tree, &owner_a);

    let handle = tree.textures_mut().create();
    let rgba: Vec<u8> = (0..16u8).map(|byte| byte * 10).collect();
    tree.textures_mut().upload(handle, 2, 2, rgba);
    let nodo_a = tree.create_widget(Some(root), Style::default(), Paint::Texture { handle });
    let nodo_b = tree.create_widget(Some(root), Style::default(), Paint::Texture { handle });
    owner_a
        .own_in(tree, nodo_a)
        .expect("R6: nodo A propiedad del scope A");
    owner_b
        .own_in(tree, nodo_b)
        .expect("R6: nodo B propiedad del scope B");

    owner_a.dismount(tree);
    assert!(
        tree.textures().get(handle).is_some(),
        "R6: el segundo usuario mantiene viva la textura compartida"
    );
    assert_eq!(
        tree.textures().len(),
        1,
        "R6: sigue habiendo una textura tras el primer dismount"
    );

    owner_b.dismount(tree);
    assert!(
        tree.textures().get(handle).is_none(),
        "R6: la textura compartida se libera con el último usuario"
    );
    assert_eq!(tree.textures().len(), 0, "R6: almacén vacío");

    let final_m = snapshot(tree, &owner_a);
    assert_eq!(
        final_m.stats.textures, inicial.stats.textures,
        "R6: stats().textures vuelve al baseline (compartida)"
    );
    assert_baseline(&final_m, &inicial, "R6 textura compartida");
    assert_eq!(
        owner_b.stats().widgets,
        0,
        "R6: el segundo scope tampoco retiene widgets"
    );
    (inicial, final_m)
}

#[test]
fn caracterizacion_textura_compartida_ciclos() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let _root = tree.create_widget(None, Style::default(), Paint::None);
    let mut reposo: Option<Metrics> = None;
    let mut inicial: Option<Metrics> = None;
    let mut final_m: Option<Metrics> = None;
    for ciclo in 0..CICLOS {
        let (i, f) = r6_textura_compartida_once(&mut tree);
        match &reposo {
            Some(primero) => assert_eq!(&f, primero, "R6: ciclo {ciclo} en régimen (compartida)"),
            None => reposo = Some(f.clone()),
        }
        inicial = Some(i);
        final_m = Some(f);
    }
    let inicial = inicial.expect("al menos un ciclo");
    let final_m = final_m.expect("al menos un ciclo");
    imprime_metric(
        "R6_textura_compartida",
        CICLOS,
        inicio.elapsed(),
        &inicial,
        &final_m,
    );
}

// ---------------------------------------------------------------------------
// R7 — `remove` manual sin dismount: el scope retiene los ids, el dismount
// posterior es tolerante a ids muertos.
// ---------------------------------------------------------------------------

fn r7_remove_sin_dismount_once(tree: &mut WidgetTree) -> (Metrics, Metrics) {
    let root = tree.root().expect("R7: raíz del árbol");
    let mut owner = Scope::new();
    owner.bind(tree).expect("R7: scope vinculado al árbol");
    let inicial = snapshot(tree, &owner);

    let componente = tree.create_widget(Some(root), Style::default(), Paint::None);
    let hijo = tree.create_widget(Some(componente), Style::default(), Paint::None);
    owner
        .own_in(tree, componente)
        .expect("R7: raíz del componente propiedad del scope");
    owner
        .own_in(tree, hijo)
        .expect("R7: hijo del componente propiedad del scope");
    let registrados = owner.stats().widgets;
    assert_eq!(registrados, 2, "R7: el scope registra ambos nodos");

    // Se elimina el subárbol por fuera del owner: el scope NO se entera.
    tree.remove(componente);
    assert!(!tree.contains(componente) && !tree.contains(hijo));
    let retenido = snapshot(tree, &owner);
    assert_eq!(
        retenido.owner.widgets, registrados,
        "R7: el scope retiene los ids aunque los nodos ya no vivan"
    );
    assert_eq!(
        retenido.len, inicial.len,
        "R7: el árbol ya no contiene el componente"
    );

    // El dismount comprueba `contains` antes de `remove`: no paniquea con ids
    // muertos y deja el baseline.
    owner.dismount(tree);
    let final_m = snapshot(tree, &owner);
    assert_baseline(&final_m, &inicial, "R7 remove sin dismount");
    (inicial, final_m)
}

#[test]
fn caracterizacion_remove_sin_dismount_ciclos() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let _root = tree.create_widget(None, Style::default(), Paint::None);
    let mut reposo: Option<Metrics> = None;
    let mut inicial: Option<Metrics> = None;
    let mut final_m: Option<Metrics> = None;
    for ciclo in 0..CICLOS {
        let (i, f) = r7_remove_sin_dismount_once(&mut tree);
        match &reposo {
            Some(primero) => assert_eq!(&f, primero, "R7: ciclo {ciclo} en régimen"),
            None => reposo = Some(f.clone()),
        }
        inicial = Some(i);
        final_m = Some(f);
    }
    let inicial = inicial.expect("al menos un ciclo");
    let final_m = final_m.expect("al menos un ciclo");
    imprime_metric(
        "R7_remove_sin_dismount",
        CICLOS,
        inicio.elapsed(),
        &inicial,
        &final_m,
    );
}

// ---------------------------------------------------------------------------
// Ejecución prolongada (opt-in con `--ignored`).
// ---------------------------------------------------------------------------

#[test]
#[ignore = "prolongada: LIFECYCLE_2D_SECS (default 30) segundos"]
fn prolongada_lifecycle_2d_resources() {
    let secs = std::env::var("LIFECYCLE_2D_SECS")
        .ok()
        .and_then(|valor| valor.parse::<u64>().ok())
        .unwrap_or(30);
    let limite = Duration::from_secs(secs);
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let _root = tree.create_widget(None, Style::default(), Paint::None);
    let mut ciclos = 0usize;
    let mut ultimo_inicial: Option<Metrics> = None;
    let mut ultimo_final: Option<Metrics> = None;

    while inicio.elapsed() < limite {
        let (i1, f1, _, _) = r1_editor_once(&mut tree);
        let _ = r3_wake_once(&mut tree);
        let _ = r6_textura_once(&mut tree);
        let _ = r6_textura_compartida_once(&mut tree);
        let _ = r7_remove_sin_dismount_once(&mut tree);
        ultimo_inicial = Some(i1);
        ultimo_final = Some(f1);
        ciclos += 5;
    }

    let inicial = ultimo_inicial.expect("al menos una iteración");
    let final_m = ultimo_final.expect("al menos una iteración");
    imprime_metric(
        "prolongada_lifecycle_2d_resources",
        ciclos,
        inicio.elapsed(),
        &inicial,
        &final_m,
    );
}
