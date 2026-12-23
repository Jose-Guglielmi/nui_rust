//! Tests de integración CPU-side de la animación (F11).
//!
//! No requieren GPU ni ventana: ejercitan el contrato público de
//! [`engine::config`] — [`FrameInfo`], [`FrameHandler`] y el campo
//! `EngineConfig::on_frame` — y el patrón con el que el loop de animación
//! encadena frames: se invoca el handler con el `FrameInfo` del frame y se
//! sigue pidiendo frame mientras devuelva `true`, pudiendo mutar el
//! `WidgetTree` en cada tick (playhead de demo4).
//!
//! La matemática del `dt`/`elapsed` que vive dentro del event loop (`app.rs`)
//! NO se cubre aquí: ver `TODO(F11)` al final del archivo.

use std::cell::Cell;
use std::rc::Rc;

use engine::config::{EngineConfig, FrameHandler, FrameInfo};
use engine::taffy::Style;
use engine::taffy::prelude::{Position, Rect, Size, auto, length};
use engine::{Paint, WidgetId, WidgetTree};

/// Viewport lógica compartida por los escenarios (px lógicos).
const VIEWPORT: Size<f32> = Size {
    width: 640.0,
    height: 480.0,
};

/// Prueba en tiempo de compilación de que `T: Copy`, sin exigir otros traits
/// (`Debug`/`PartialEq`) que el contrato de `FrameInfo` no garantiza.
fn assert_copy<T: Copy>() {}

/// Coordenada X del layout redondeado de `id` (`NaN` si aún no hay layout).
fn layout_x(tree: &WidgetTree, id: WidgetId) -> f32 {
    tree.layout(id).map_or(f32::NAN, |layout| layout.location.x)
}

/// 1. `FrameInfo::default()` arranca a cero, es `Copy` (la copia conserva los
///    valores y el original sigue utilizable) y compara por valor.
#[test]
fn frameinfo_defaults_and_copy() {
    assert_copy::<FrameInfo>();

    let default = FrameInfo::default();
    assert!(
        default.dt == 0.0,
        "dt por defecto debe ser 0.0, fue {}",
        default.dt
    );
    assert!(
        default.elapsed == 0.0,
        "elapsed por defecto debe ser 0.0, fue {}",
        default.elapsed
    );
    assert!(
        default.frame == 0,
        "frame por defecto debe ser 0, fue {}",
        default.frame
    );

    // Copy: `copia` duplica y `original` sigue siendo utilizable después.
    let original = FrameInfo {
        dt: 0.016,
        elapsed: 1.5,
        frame: 42,
        // viewport/insets simulados a cero: el test no ejercita insets.
        viewport: [0.0, 0.0],
        safe_area: [0.0; 4],
        keyboard_inset: 0.0,
    };
    let copia = original;
    assert!(
        original == copia,
        "Copy debe conservar los valores del frame"
    );
    assert!(copia.frame == 42, "la copia debe llevar el frame original");

    let otro_dt = FrameInfo {
        dt: 0.033,
        ..original
    };
    assert!(
        original != otro_dt,
        "dos FrameInfo con dt distinto deben comparar distintos"
    );

    let otro_frame = FrameInfo {
        frame: 43,
        ..original
    };
    assert!(
        original != otro_frame,
        "dos FrameInfo con frame distinto deben comparar distintos"
    );
    assert!(
        copia == original,
        "comparar contra el original no debe consumirlo (Copy)"
    );
}

/// 2. El `Default` de `EngineConfig` no trae callbacks: ni builder de UI ni
///    handler de frame. El fondo por defecto es oscuro y opaco.
#[test]
fn engine_config_default_has_no_frame_callback() {
    let config = EngineConfig::default();

    assert!(
        config.on_frame.is_none(),
        "por defecto no debe haber callback de frame (animación opt-in)"
    );
    assert!(
        config.build_ui.is_none(),
        "por defecto no debe haber builder de UI (ventana vacía)"
    );

    // `clear_color`: el Default real de `config.rs` usa #1a1a2e (oscuro). No
    // fijamos el hex exacto para no acoplarnos a un futuro cambio de tema;
    // sí exigimos "oscuro y opaco".
    let [r, g, b, a] = config.clear_color;
    assert!(
        r < 0.5 && g < 0.5 && b < 0.5,
        "el clear_color por defecto debe ser oscuro, fue {:?}",
        config.clear_color
    );
    assert!(
        a == 1.0,
        "el clear_color por defecto debe ser opaco, alpha {a}"
    );
    assert!(
        config.is_valid(),
        "el Default de EngineConfig debe ser válido para arrancar"
    );

    // `title`: el Default real de `config.rs` es "UI Engine" (no vacío); el
    // contrato de F11 barajaba un título vacío. No nos acoplamos al literal:
    // solo exigimos que sea texto limpio.
    assert!(
        config.title.chars().all(|c| !c.is_control()),
        "el título por defecto no debe tener caracteres de control: {:?}",
        config.title
    );
}

/// 3. `EngineConfig` acepta un [`FrameHandler`] en `on_frame` y el loop lo
///    ejecuta encadenando frames mientras devuelva `true`: 4 frames
///    entregados, 3 de continuación y el cuarto pidiendo parar.
#[test]
fn engine_config_accepts_frame_handler_and_runs_it() {
    let mut tree = WidgetTree::new();
    let _root = tree.create_widget(None, Style::default(), Paint::None);

    let frames = Rc::new(Cell::new(0u32));
    let counter = Rc::clone(&frames);
    let handler: FrameHandler = Box::new(move |_tree: &mut WidgetTree, info: FrameInfo| -> bool {
        let previous = counter.get();
        // El loop real entrega frames 0, 1, 2, … monotónicos.
        assert_eq!(
            info.frame,
            u64::from(previous),
            "FrameInfo.frame debe seguir la secuencia del loop"
        );
        counter.set(previous + 1);
        // Contrato del loop: seguir pidiendo frames mientras devuelva true.
        previous < 3
    });

    let mut config = EngineConfig {
        on_frame: Some(handler),
        ..EngineConfig::default()
    };
    let Some(on_frame) = config.on_frame.as_mut() else {
        panic!("EngineConfig debe aceptar un FrameHandler en on_frame")
    };

    let mut outcomes = Vec::with_capacity(4);
    for frame in 0..4u64 {
        let info = FrameInfo {
            dt: 0.016,
            elapsed: 0.016 * frame as f32,
            frame,
            // viewport/insets simulados a cero: el test no ejercita insets.
            viewport: [0.0, 0.0],
            safe_area: [0.0; 4],
            keyboard_inset: 0.0,
        };
        outcomes.push(on_frame(&mut tree, info));
    }

    assert_eq!(frames.get(), 4, "el handler debe haber visto los 4 frames");
    assert_eq!(
        outcomes,
        vec![true, true, true, false],
        "el loop encadena 3 frames y para en el cuarto"
    );

    // Fase 2: el patrón exacto del loop — `while handler(...)` pide frame.
    // Con un handler nuevo debe pintar exactamente 3 frames.
    let chained = Rc::new(Cell::new(0u32));
    let tick = Rc::clone(&chained);
    let mut animate: FrameHandler =
        Box::new(move |_tree: &mut WidgetTree, _info: FrameInfo| -> bool {
            let previous = tick.get();
            tick.set(previous + 1);
            previous < 3
        });

    let mut painted = 0u32;
    let mut frame = 0u64;
    while animate(
        &mut tree,
        FrameInfo {
            dt: 0.016,
            elapsed: 0.016 * frame as f32,
            frame,
            // viewport/insets simulados a cero: el test no ejercita insets.
            viewport: [0.0, 0.0],
            safe_area: [0.0; 4],
            keyboard_inset: 0.0,
        },
    ) {
        painted += 1;
        frame += 1;
        assert!(painted < 10, "el loop debe terminar (guardia anti-bucle)");
    }

    assert_eq!(painted, 3, "el loop encadena exactamente 3 frames");
    assert_eq!(chained.get(), 4, "el cuarto tick pide parar");
}

/// 4. El handler puede MUTAR el árbol en cada frame: un playhead posicionado
///    en absoluto avanza `inset.left += 1.0` por tick y el layout recomputado
///    lo refleja — el patrón que usará demo4 para mover el playhead.
#[test]
fn handler_may_mutate_tree_each_frame() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    // Playhead: hijo ABSOLUTO (mismo patrón que el thumb del ScrollBar, donde
    // `inset` ya está verificado contra el layout).
    let playhead = tree.create_widget(
        Some(root),
        Style {
            position: Position::Absolute,
            inset: Rect {
                left: length(0.0),
                right: auto(),
                top: length(0.0),
                bottom: auto(),
            },
            size: Size {
                width: length(2.0),
                height: length(40.0),
            },
            ..Style::default()
        },
        Paint::Solid {
            color: [0.9, 0.3, 0.3, 1.0],
        },
    );

    let position = Rc::new(Cell::new(0.0f32));
    let cursor = Rc::clone(&position);
    let handler: FrameHandler = Box::new(move |tree: &mut WidgetTree, _info: FrameInfo| -> bool {
        let next = cursor.get() + 1.0;
        cursor.set(next);
        // Se relee el estilo y se reescribe con la nueva posición (el árbol
        // es retained: el handler muta, no reconstruye).
        let mut style = tree.style(playhead).clone();
        style.inset.left = length(next);
        tree.set_style(playhead, style);
        true
    });

    let mut config = EngineConfig {
        on_frame: Some(handler),
        ..EngineConfig::default()
    };
    let Some(on_frame) = config.on_frame.as_mut() else {
        panic!("EngineConfig debe aceptar un FrameHandler en on_frame")
    };

    for frame in 0..3u64 {
        assert!(
            on_frame(
                &mut tree,
                FrameInfo {
                    dt: 0.016,
                    elapsed: 0.016 * frame as f32,
                    frame,
                    // viewport real del escenario; insets cero simulados: el test no ejercita insets.
                    viewport: [VIEWPORT.width, VIEWPORT.height],
                    safe_area: [0.0; 4],
                    keyboard_inset: 0.0,
                },
            ),
            "el handler de animación debe pedir más frames"
        );
        // El estilo mutado exige re-layout antes de leer posiciones.
        assert!(
            tree.compute_layout(root, VIEWPORT),
            "el layout debe recomputarse tras mutar el estilo del playhead"
        );

        let x = layout_x(&tree, playhead);
        let expected = (frame + 1) as f32;
        assert!(
            (x - expected).abs() <= 0.5,
            "frame {frame}: el playhead debe estar a {expected} px, fue {x}"
        );
    }

    assert!(
        tree.style(playhead).inset.left == length(3.0),
        "tras 3 frames el estilo debe llevar inset.left = 3.0"
    );
    assert!(
        (position.get() - 3.0).abs() <= 1e-6,
        "el estado de animación debe acumular 3 px, fue {}",
        position.get()
    );
}

// TODO(F11): exponer `frame_info` pura (dt desde el frame anterior, elapsed
// desde el arranque, contador de frames) para cubrir la matemática del loop
// en CPU. Hoy vive en `app.rs` (módulo privado) y no se re-exporta, así que
// `frame_info_math_dt_and_elapsed` (last None → dt 0; last + 16 ms →
// dt ≈ 0.016; elapsed desde `start`; `count` transportado) queda pendiente.
