//! P080: sin superficie el event loop no gira, y con ella vuelve al reposo.
//!
//! `Movil` ejecuta `App::run_turn`, `App::run_frame_handler` y el árbol reales
//! dentro de un modelo del loop Android de winit: `RedrawRequested` solo llega
//! con la Activity reanudada, una petición pendiente hace que el siguiente
//! sondeo no espere, y `WaitUntil` despierta en su instante. Los tiempos entre
//! eventos son los medidos en el emulador. Reloj simulado: sin hilos ni esperas.

use super::*;
use crate::animation::{Animation, Easing, Iterations, Transition};
use crate::state::Signal;
use crate::state::runtime::ReactiveHub;
use crate::taffy::prelude::{Size, Style, length};
use crate::text_field::{TextField, TextFieldOpts};
use crate::tree::{Paint, ScrollBehavior};
use std::cell::Cell;
use std::rc::Rc;
use winit::dpi::PhysicalPosition;
use winit::event::{DeviceId, Touch, TouchPhase};

const VISTA: Size<f32> = Size {
    width: 400.0,
    height: 600.0,
};
/// Lo que tarda una vuelta que no pinta (medido: unos 4 µs).
const VUELTA: Duration = Duration::from_micros(4);
/// Un frame presentado espera al siguiente refresco.
const REFRESCO: Duration = Duration::from_micros(16_667);
/// Vueltas que ya prueban un giro: no hace falta seguir contando.
const TOPE: u32 = 20_000;

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Evento {
    Nada,
    Pausa,
    Reanuda,
    Foco(bool),
    /// `TerminateWindow` → `suspended`.
    SinVentana,
    /// `InitWindow` → `resumed`.
    Ventana,
    /// Aviso del hub reactivo desde otro hilo.
    Aviso,
}
use Evento::*;

struct Movil {
    app: App,
    raiz: WidgetId,
    campo: TextField,
    ahora: Instant,
    /// `running`, `pending_redraw` y `ControlFlow` de winit.
    activa: bool,
    pendiente: bool,
    hasta: Option<Instant>,
    superficie: bool,
    vueltas: u32,
    frames: u32,
    presentados: u32,
    layouts: u32,
    escenas: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Trabajo {
    vueltas: u32,
    frames: u32,
    presentados: u32,
    layouts: u32,
    escenas: u32,
}

impl Movil {
    fn nuevo() -> Self {
        Self::con(EngineConfig::default())
    }

    fn con(config: EngineConfig) -> Self {
        let mut app = App::new(config);
        let ahora = Instant::now();
        app.tree.set_clock_now(ahora);
        let estilo = Style {
            size: Size {
                width: length(VISTA.width),
                height: length(VISTA.height),
            },
            flex_direction: crate::taffy::prelude::FlexDirection::Column,
            ..Style::default()
        };
        let raiz = app.tree.create_widget(None, estilo, Paint::None);
        let opts = TextFieldOpts {
            width: 300.0,
            clipboard: None,
            ..TextFieldOpts::default()
        };
        let campo = TextField::new(&mut app.tree, raiz, opts);
        let mut movil = Self {
            app,
            raiz,
            campo,
            ahora,
            activa: false,
            pendiente: false,
            hasta: None,
            superficie: false,
            vueltas: 0,
            frames: 0,
            presentados: 0,
            layouts: 0,
            escenas: 0,
        };
        movil.evento(Reanuda);
        movil.evento(Ventana);
        movil.evento(Foco(true));
        movil.pasa(ms(200));
        movil
    }

    /// Con el editor enfocado y el cursor parpadeando.
    fn editando() -> Self {
        let mut movil = Self::nuevo();
        movil.campo.focus(&mut movil.app.tree);
        movil.app.mark_dirty();
        movil.evento(Nada);
        movil.pasa(ms(100));
        movil
    }

    /// Avanza hasta la mitad oculta del parpadeo.
    fn apaga_cursor(&mut self) {
        let visto = self.escenas;
        while self.escenas == visto {
            self.pasa(ms(50));
        }
        self.pasa(ms(50));
    }

    fn tree(&mut self) -> &mut WidgetTree {
        &mut self.app.tree
    }

    fn trabajo(&self) -> Trabajo {
        Trabajo {
            vueltas: self.vueltas,
            frames: self.frames,
            presentados: self.presentados,
            layouts: self.layouts,
            escenas: self.escenas,
        }
    }

    /// `single_iteration` de winit.
    fn evento(&mut self, evento: Evento) {
        self.vueltas += 1;
        self.ahora += VUELTA;
        self.app.tree.set_clock_now(self.ahora);
        match evento {
            Nada => {}
            Pausa => self.activa = false,
            Reanuda => self.activa = true,
            Foco(activa) => {
                self.app.tree.set_window_active(activa, self.ahora);
                if activa {
                    self.app.mark_dirty();
                }
            }
            SinVentana => {
                self.app.tree.set_window_active(false, self.ahora);
                self.app.tree.hold_wakes();
                let _ = self.app.input.cancel_touch_gestures(&mut self.app.tree);
                self.app.tree.stop_autoscroll_all();
                self.con_superficie(false);
                self.app.dirty = false;
                self.app.frame_last = None;
            }
            Ventana => {
                self.app.tree.release_wakes();
                if !self.superficie {
                    self.con_superficie(true);
                    self.app.mark_dirty();
                }
            }
            Aviso => {
                if crate::state::binding::drain_ui(&self.app.state, &mut self.app.tree) {
                    self.app.mark_dirty();
                }
            }
        }
        if self.activa && std::mem::take(&mut self.pendiente) {
            self.frame();
        }
        let turno = self.app.run_turn(self.ahora);
        self.hasta = turno.deadline;
        self.pendiente |= turno.redraw;
    }

    fn con_superficie(&mut self, hay: bool) {
        self.superficie = hay;
        self.app.surface_for_test = hay;
    }

    /// `RedrawRequested`: `render_frame` sin renderer sale antes del layout.
    fn frame(&mut self) {
        self.frames += 1;
        if self.app.state.has_pending() {
            let _ = crate::state::binding::drain_ui(&self.app.state, &mut self.app.tree);
        }
        if self.superficie {
            let tree = &mut self.app.tree;
            if tree.needs_layout(VISTA) {
                self.layouts += 1;
                tree.compute_layout(self.raiz, VISTA);
            }
            if tree.needs_scene() {
                self.escenas += 1;
                tree.build_scene(&mut self.app.scene);
            }
            self.presentados += 1;
            self.ahora += REFRESCO;
        }
        self.pendiente |= self.app.run_frame_handler();
        if self.app.state.has_pending() {
            self.app.mark_dirty();
        }
    }

    /// Deja correr el loop `d`. Devuelve el trabajo hecho.
    fn pasa(&mut self, d: Duration) -> Trabajo {
        let antes = self.trabajo();
        let fin = self.ahora + d;
        while self.ahora < fin && self.vueltas - antes.vueltas < TOPE {
            if self.activa && self.pendiente {
                self.evento(Nada);
            } else if let Some(hasta) = self.hasta.filter(|h| *h < fin) {
                self.ahora = self.ahora.max(hasta);
                self.evento(Nada);
            } else {
                self.ahora = fin;
            }
        }
        let ahora = self.trabajo();
        Trabajo {
            vueltas: ahora.vueltas - antes.vueltas,
            frames: ahora.frames - antes.frames,
            presentados: ahora.presentados - antes.presentados,
            layouts: ahora.layouts - antes.layouts,
            escenas: ahora.escenas - antes.escenas,
        }
    }

    /// Home, con el orden medido: `onPause` llega antes que la pérdida de foco.
    fn sale(&mut self) {
        self.evento(Pausa);
        self.pasa(ms(13));
        self.evento(Foco(false));
        self.pasa(ms(520));
        self.evento(SinVentana);
    }

    /// `onResume` y, `hueco` después, la ventana nativa. Devuelve el trabajo
    /// hecho sin superficie.
    fn vuelve(&mut self, hueco: Duration) -> Trabajo {
        self.evento(Reanuda);
        let sin_superficie = self.pasa(hueco);
        self.evento(Ventana);
        self.pasa(ms(110));
        self.evento(Foco(true));
        sin_superficie
    }

    fn viaje(&mut self) -> Trabajo {
        self.sale();
        self.pasa(ms(900));
        self.vuelve(ms(30))
    }

    fn quieto(&mut self) {
        let trabajo = self.pasa(ms(60_000));
        assert_eq!(trabajo, Trabajo::default(), "la app no está en reposo");
    }

    fn animada(ms: f32, veces: Iterations) -> (Self, WidgetId) {
        let mut movil = Self::nuevo();
        let id = movil.caja();
        let animacion = Animation::to(ms)
            .width(300.0)
            .easing(Easing::Linear)
            .iterations(veces);
        let _ = movil.tree().animate(id, &animacion);
        movil.evento(Nada);
        (movil, id)
    }

    fn caja(&mut self) -> WidgetId {
        let raiz = self.raiz;
        let estilo = Style {
            size: Size {
                width: length(100.0),
                height: length(50.0),
            },
            ..Style::default()
        };
        let id = self.tree().create_widget(
            Some(raiz),
            estilo,
            Paint::Solid {
                color: [0.0, 0.0, 0.0, 1.0],
            },
        );
        self.app.mark_dirty();
        self.evento(Nada);
        self.pasa(ms(50));
        id
    }

    /// Contenedor de 300 px con 2000 px de contenido.
    fn desplazable(&mut self) -> (WidgetId, WidgetId) {
        let raiz = self.raiz;
        let caja = |alto: f32| Style {
            size: Size {
                width: length(300.0),
                height: length(alto),
            },
            flex_shrink: 0.0,
            ..Style::default()
        };
        let tree = self.tree();
        let scroll = tree.create_widget(Some(raiz), caja(300.0), Paint::None);
        let dentro = tree.create_widget(Some(scroll), caja(2_000.0), Paint::None);
        tree.set_scrollable(scroll, true);
        self.app.mark_dirty();
        self.evento(Nada);
        self.pasa(ms(50));
        (scroll, dentro)
    }

    /// Arrastre táctil rápido hacia arriba sobre `scroll`.
    fn lanza(&mut self, scroll: WidgetId) {
        let y0 = f64::from(self.app.tree.absolute_rect(scroll).unwrap()[1]) + 250.0;
        for (n, fase) in [
            TouchPhase::Started,
            TouchPhase::Moved,
            TouchPhase::Moved,
            TouchPhase::Moved,
            TouchPhase::Moved,
            TouchPhase::Ended,
        ]
        .into_iter()
        .enumerate()
        {
            self.ahora += ms(8);
            self.app.tree.set_clock_now(self.ahora);
            let toque = Touch {
                device_id: DeviceId::dummy(),
                phase: fase,
                location: PhysicalPosition::new(100.0, y0 - 30.0 * n as f64),
                force: None,
                id: 1,
            };
            let _ = self.app.input.handle_window_event_at(
                &mut self.app.tree,
                [VISTA.width, VISTA.height],
                &WindowEvent::Touch(toque),
                1.0,
                self.ahora,
            );
        }
        self.app.mark_dirty();
        self.evento(Nada);
    }

    fn ancho(&mut self, id: WidgetId) -> f32 {
        self.app.tree.compute_layout(self.raiz, VISTA);
        self.app.tree.layout(id).unwrap().size.width
    }

    /// Texto enlazado a una señal del hub propio de la app.
    fn con_senal() -> (Self, WidgetId, Signal<String>) {
        let mut movil = Self::nuevo();
        let hub = Arc::new(ReactiveHub::new());
        movil.app.state = StateRuntime::with_hub(Arc::clone(&hub));
        let id = movil.caja();
        movil.tree().set_paint(id, texto("inicial"));
        let senal = Signal::new_in(String::from("inicial"), hub);
        let enlace = crate::state::binding::bind_text(movil.tree(), id, &senal);
        std::mem::forget(enlace);
        movil.evento(Aviso);
        movil.pasa(ms(100));
        (movil, id, senal)
    }

    fn texto(&mut self, id: WidgetId) -> String {
        match self.app.tree.paint(id) {
            Paint::Text { content, .. } => content.to_string(),
            _ => panic!("no es texto"),
        }
    }
}

fn texto(contenido: &str) -> Paint {
    Paint::Text {
        content: contenido.into(),
        font_size: 14.0,
        color: [0.0, 0.0, 0.0, 1.0],
        family: None,
        weight: None,
    }
}

fn manejador(pide: bool) -> (EngineConfig, Rc<Cell<u32>>) {
    let veces = Rc::new(Cell::new(0));
    let cuenta = Rc::clone(&veces);
    let config = EngineConfig {
        on_frame: Some(Box::new(move |_, _| {
            cuenta.set(cuenta.get() + 1);
            pide
        })),
        ..EngineConfig::default()
    };
    (config, veces)
}

/// Tope de frames sanos en una ida y vuelta (medido: 4 a 7 según la app).
const FRAMES_VIAJE: u32 = 8;

// --- Sin superficie no se gira ---

#[test]
fn r01_cursor_apagado_al_salir_no_gira_al_volver() {
    // El caso de P080: sin foco de ventana el cursor se vuelve a dibujar
    // encendido, pero ya en pausa, así que esa escena no se pinta.
    let mut movil = Movil::editando();
    movil.apaga_cursor();
    movil.sale();
    assert!(
        movil.app.tree.needs_scene(),
        "preparación: escena pendiente"
    );
    movil.pasa(ms(900));
    let hueco = movil.vuelve(ms(30));
    assert!(hueco.vueltas <= 2, "{hueco:?}");
    assert!(hueco.frames <= 2, "{hueco:?}");
}

#[test]
fn r02_cursor_encendido_al_salir_tampoco() {
    let mut movil = Movil::editando();
    movil.sale();
    assert!(!movil.app.tree.needs_scene(), "preparación: escena limpia");
    movil.pasa(ms(900));
    assert!(movil.vuelve(ms(30)).vueltas <= 2);
}

#[test]
fn r03_ninguna_fase_del_parpadeo_gira() {
    for fase in 0..40 {
        let mut movil = Movil::editando();
        movil.pasa(ms(fase * 50));
        let antes = movil.frames;
        let hueco = movil.viaje();
        assert!(hueco.vueltas <= 2, "fase {fase}: {hueco:?}");
        movil.pasa(ms(100));
        assert!(movil.frames - antes <= FRAMES_VIAJE, "fase {fase}");
    }
}

#[test]
fn r04_una_superficie_que_tarda_no_cuesta_mas() {
    for hueco in [0, 1, 30, 1_000, 60_000] {
        let mut movil = Movil::editando();
        movil.apaga_cursor();
        movil.sale();
        movil.pasa(ms(900));
        let trabajo = movil.vuelve(ms(hueco));
        assert!(trabajo.vueltas <= 2, "{hueco} ms: {trabajo:?}");
    }
}

#[test]
fn r05_lo_pendiente_se_pinta_al_volver_la_superficie() {
    let mut movil = Movil::editando();
    movil.apaga_cursor();
    movil.sale();
    movil.pasa(ms(900));
    let hueco = movil.vuelve(ms(30));
    assert_eq!(hueco.escenas, 0);
    let antes = movil.trabajo();
    movil.pasa(ms(100));
    assert!(movil.presentados > antes.presentados);
    assert!(!movil.app.tree.needs_scene());
}

#[test]
fn r06_layout_cambiado_sin_superficie_espera_y_corre_una_vez() {
    let mut movil = Movil::nuevo();
    let id = movil.caja();
    movil.sale();
    let mut estilo = movil.app.tree.style(id).clone();
    estilo.size.width = length(222.0);
    movil.tree().set_style(id, estilo);
    movil.app.mark_dirty();
    movil.evento(Nada);
    let antes = movil.layouts;
    let hueco = movil.vuelve(ms(30));
    assert!(hueco.vueltas <= 2 && hueco.layouts == 0, "{hueco:?}");
    movil.pasa(ms(200));
    assert_eq!(movil.layouts - antes, 1);
    assert_eq!(movil.app.tree.layout(id).unwrap().size.width, 222.0);
}

#[test]
fn r07_pedir_frame_sin_superficie_conserva_la_peticion() {
    let mut movil = Movil::nuevo();
    movil.con_superficie(false);
    movil.app.mark_dirty();
    let turno = movil.app.run_turn(movil.ahora);
    assert_eq!((turno.redraw, turno.deadline), (false, None));
    assert!(movil.app.dirty, "la petición no se pierde");
    movil.con_superficie(true);
    assert!(movil.app.run_turn(movil.ahora).redraw);
    assert!(!movil.app.dirty);
}

#[test]
fn r08_superficie_perdida_con_la_activity_activa() {
    let mut movil = Movil::editando();
    movil.apaga_cursor();
    movil.evento(SinVentana);
    movil.app.tree.set_window_active(true, movil.ahora);
    let hueco = movil.pasa(ms(5_000));
    assert!(hueco.vueltas <= 2, "{hueco:?}");
    movil.evento(Ventana);
    assert!(movil.pasa(ms(100)).presentados >= 1);
}

#[test]
fn r09_el_foco_puede_llegar_antes_que_la_superficie() {
    let mut movil = Movil::editando();
    movil.apaga_cursor();
    movil.sale();
    movil.evento(Reanuda);
    movil.evento(Foco(true));
    let hueco = movil.pasa(ms(500));
    assert!(hueco.vueltas <= 3, "{hueco:?}");
    movil.evento(Ventana);
    assert!(movil.pasa(ms(100)).presentados >= 1);
}

#[test]
fn r10_eventos_repetidos_no_acumulan_trabajo() {
    let mut movil = Movil::editando();
    movil.apaga_cursor();
    for evento in [
        Pausa,
        Pausa,
        Foco(false),
        Foco(false),
        SinVentana,
        SinVentana,
    ] {
        movil.evento(evento);
    }
    movil.evento(Reanuda);
    movil.evento(Reanuda);
    let hueco = movil.pasa(ms(30));
    assert!(hueco.vueltas <= 2, "{hueco:?}");
    movil.evento(Ventana);
    movil.evento(Ventana);
    movil.evento(Foco(true));
    movil.evento(Foco(true));
    assert!(movil.pasa(ms(100)).frames <= FRAMES_VIAJE);
}

#[test]
fn r11_cincuenta_suspensiones_seguidas() {
    let mut movil = Movil::editando();
    for i in 0..50 {
        let antes = movil.frames;
        let hueco = movil.viaje();
        movil.pasa(ms(37 * i % 1_000));
        assert!(hueco.vueltas <= 2, "ida {i}: {hueco:?}");
        assert!(movil.frames - antes <= FRAMES_VIAJE + 2, "ida {i}");
    }
}

// --- `on_frame` ---

#[test]
fn f01_animacion_propia_no_gira_sin_superficie() {
    let (config, veces) = manejador(true);
    let mut movil = Movil::con(config);
    movil.app.mark_dirty();
    movil.evento(Nada);
    movil.pasa(ms(200));
    let hueco = movil.viaje();
    assert!(hueco.frames <= 2, "{hueco:?}");
    let antes = veces.get();
    movil.pasa(ms(1_000));
    let por_segundo = veces.get() - antes;
    assert!(
        (55..=62).contains(&por_segundo),
        "no se reanudó: {por_segundo}"
    );
}

#[test]
fn f02_on_frame_que_devuelve_false_no_encadena() {
    let (config, veces) = manejador(false);
    let mut movil = Movil::con(config);
    movil.pasa(ms(100));
    let antes = veces.get();
    movil.quieto();
    assert_eq!(veces.get(), antes);
    assert!(movil.viaje().frames <= 2);
}

#[test]
fn f03_sin_on_frame_no_se_pide_nada() {
    let mut movil = Movil::nuevo();
    assert!(!movil.app.run_frame_handler());
    movil.quieto();
}

#[test]
fn f04_la_decision_de_encadenar_exige_superficie() {
    let (config, veces) = manejador(true);
    let mut movil = Movil::con(config);
    assert!(movil.app.run_frame_handler());
    movil.con_superficie(false);
    let antes = veces.get();
    assert!(!movil.app.run_frame_handler());
    assert_eq!(veces.get(), antes + 1, "el handler se sigue llamando");
}

#[test]
fn f05_mutar_el_arbol_desde_on_frame_sin_superficie_no_gira() {
    let config = EngineConfig {
        on_frame: Some(Box::new(|tree, _| {
            if let Some(raiz) = tree.root() {
                let color = [tree.revision() as f32 % 2.0, 0.0, 0.0, 1.0];
                tree.set_paint(raiz, Paint::Solid { color });
            }
            false
        })),
        ..EngineConfig::default()
    };
    let mut movil = Movil::con(config);
    let hueco = movil.viaje();
    assert!(hueco.vueltas <= 2, "{hueco:?}");
}

// --- Animaciones ---

#[test]
fn a01_animacion_infinita_no_despierta_en_segundo_plano() {
    let (mut movil, _) = Movil::animada(1_000.0, Iterations::Infinite);
    movil.sale();
    assert_eq!(movil.hasta, None);
    let fuera = movil.pasa(ms(600_000));
    assert_eq!(fuera, Trabajo::default());
    let hueco = movil.vuelve(ms(30));
    assert!(hueco.vueltas <= 2, "{hueco:?}");
}

#[test]
fn a02_animacion_visible_mantiene_su_ritmo() {
    let (mut movil, _) = Movil::animada(1_000.0, Iterations::Infinite);
    let visible = movil.pasa(ms(2_000));
    assert!((100..=126).contains(&visible.presentados), "{visible:?}");
    movil.viaje();
    let visible = movil.pasa(ms(2_000));
    assert!((100..=126).contains(&visible.presentados), "{visible:?}");
}

#[test]
fn a03_animacion_interrumpida_sigue_donde_marca_el_reloj() {
    let (mut movil, id) = Movil::animada(10_000.0, Iterations::Count(1.0));
    movil.pasa(ms(1_000));
    movil.sale();
    movil.pasa(ms(4_000));
    movil.vuelve(ms(30));
    movil.pasa(ms(50));
    // 5,7 s de 10 s: de 100 a 300 px.
    let ancho = movil.ancho(id);
    assert!((210.0..=218.0).contains(&ancho), "{ancho}");
}

#[test]
fn a04_animacion_que_vence_fuera_termina_una_vez_al_volver() {
    let (mut movil, id) = Movil::animada(1_000.0, Iterations::Count(1.0));
    let finales = Rc::new(Cell::new(0));
    let cuenta = Rc::clone(&finales);
    movil.tree().set_on_animation_event(
        id,
        Box::new(move |_, evento| {
            if matches!(evento.kind, crate::animation::AnimationEventKind::End) {
                cuenta.set(cuenta.get() + 1);
            }
        }),
    );
    movil.sale();
    movil.pasa(ms(5_000));
    movil.vuelve(ms(30));
    movil.pasa(ms(300));
    assert_eq!(finales.get(), 1);
    movil.quieto();
}

#[test]
fn a05_animacion_terminada_vuelve_al_reposo() {
    let (mut movil, _) = Movil::animada(300.0, Iterations::Count(1.0));
    let activa = movil.pasa(ms(500));
    assert!(activa.presentados >= 15, "{activa:?}");
    assert_eq!(movil.hasta, None);
    movil.quieto();
}

#[test]
fn a06_retardo_pendiente_no_despierta_en_segundo_plano() {
    let mut movil = Movil::nuevo();
    let id = movil.caja();
    let animacion = Animation::to(500.0).width(300.0).delay(3_000.0);
    let _ = movil.tree().animate(id, &animacion);
    movil.evento(Nada);
    assert!(movil.hasta.is_some(), "visible: despierta al empezar");
    movil.sale();
    assert_eq!(movil.pasa(ms(60_000)), Trabajo::default());
}

#[test]
fn a07_transicion_interrumpida() {
    let mut movil = Movil::nuevo();
    let id = movil.caja();
    movil
        .tree()
        .set_transition(id, Transition::all(2_000.0).easing(Easing::Linear));
    movil.tree().set_paint(
        id,
        Paint::Solid {
            color: [1.0, 1.0, 1.0, 1.0],
        },
    );
    movil.evento(Nada);
    assert!(movil.hasta.is_some(), "preparación: transición activa");
    movil.sale();
    assert_eq!(movil.pasa(ms(60_000)), Trabajo::default());
    movil.vuelve(ms(30));
    movil.pasa(ms(300));
    movil.quieto();
}

// --- Scroll ---

#[test]
fn s01_scroll_suave_interrumpido_llega_a_su_destino() {
    let mut movil = Movil::nuevo();
    let (scroll, _) = movil.desplazable();
    let _ = movil
        .tree()
        .scroll_to_with_behavior(scroll, [0.0, 800.0], ScrollBehavior::Smooth);
    movil.evento(Nada);
    movil.pasa(ms(100));
    let a_medias = movil.app.tree.scroll_offset(scroll)[1];
    assert!(a_medias > 0.0 && a_medias < 800.0, "{a_medias}");
    movil.sale();
    assert_eq!(movil.pasa(ms(60_000)), Trabajo::default());
    assert!(movil.vuelve(ms(30)).vueltas <= 2);
    movil.pasa(ms(300));
    assert_eq!(movil.app.tree.scroll_offset(scroll)[1], 800.0);
    movil.quieto();
}

#[test]
fn s02_inercia_visible_termina_en_reposo() {
    let mut movil = Movil::nuevo();
    let (scroll, _) = movil.desplazable();
    movil.lanza(scroll);
    let activa = movil.pasa(ms(6_000));
    assert!(activa.presentados > 20, "{activa:?}");
    assert_eq!(movil.app.input.next_scroll_fling_deadline(), None);
    movil.quieto();
}

#[test]
fn s03_inercia_interrumpida_por_home() {
    let mut movil = Movil::nuevo();
    let (scroll, _) = movil.desplazable();
    movil.lanza(scroll);
    movil.pasa(ms(60));
    assert!(movil.app.input.next_scroll_fling_deadline().is_some());
    movil.sale();
    let quieto = movil.app.tree.scroll_offset(scroll);
    assert_eq!(movil.pasa(ms(60_000)), Trabajo::default());
    assert!(movil.vuelve(ms(30)).vueltas <= 2);
    movil.pasa(ms(300));
    assert_eq!(movil.app.tree.scroll_offset(scroll), quieto);
    movil.quieto();
}

// --- Reposo y trabajo legítimo ---

#[test]
fn q01_app_estatica_en_reposo_y_tras_home() {
    let mut movil = Movil::nuevo();
    movil.quieto();
    movil.viaje();
    movil.pasa(ms(200));
    movil.quieto();
}

#[test]
fn q02_el_cursor_solo_cuesta_su_parpadeo() {
    let mut movil = Movil::editando();
    let minuto = movil.pasa(ms(60_000));
    assert!((110..=125).contains(&minuto.presentados), "{minuto:?}");
    assert_eq!(minuto.layouts, 0);
    assert!(minuto.vueltas <= minuto.presentados * 2 + 2, "{minuto:?}");
}

#[test]
fn q03_sin_foco_de_ventana_el_cursor_no_parpadea() {
    let mut movil = Movil::editando();
    movil.evento(Foco(false));
    movil.app.mark_dirty();
    movil.evento(Nada);
    movil.pasa(ms(100));
    movil.quieto();
}

#[test]
fn q04_el_cursor_vuelve_a_parpadear_tras_home() {
    let mut movil = Movil::editando();
    movil.viaje();
    movil.pasa(ms(200));
    let segundo = movil.pasa(ms(10_000));
    assert!((17..=22).contains(&segundo.presentados), "{segundo:?}");
}

#[test]
fn q05_varias_peticiones_son_un_frame() {
    let mut movil = Movil::nuevo();
    for _ in 0..100 {
        movil.app.mark_dirty();
    }
    movil.evento(Nada);
    assert_eq!(movil.pasa(ms(500)).frames, 1);
}

#[test]
fn q06_suspendida_no_hace_nada() {
    let mut movil = Movil::editando();
    movil.sale();
    assert_eq!(movil.pasa(ms(3_600_000)), Trabajo::default());
}

// --- El motor sigue despertando ---

#[test]
fn d01_una_tarea_despierta_la_app_en_reposo() {
    let (mut movil, id, senal) = Movil::con_senal();
    movil.quieto();
    let desde_el_hilo = senal.clone();
    std::thread::spawn(move || desde_el_hilo.set("respuesta".into()))
        .join()
        .unwrap();
    movil.evento(Aviso);
    assert!(movil.pasa(ms(100)).presentados >= 1);
    assert_eq!(movil.texto(id), "respuesta");
    movil.quieto();
}

#[test]
fn d02_el_mismo_valor_no_repinta() {
    let (mut movil, _, senal) = Movil::con_senal();
    senal.set("inicial".into());
    movil.evento(Aviso);
    assert_eq!(movil.pasa(ms(500)).escenas, 0);
}

#[test]
fn d03_respuesta_sin_superficie_se_ve_al_volver() {
    let (mut movil, id, senal) = Movil::con_senal();
    movil.sale();
    movil.pasa(ms(500));
    movil.evento(Reanuda);
    senal.set("tarde".into());
    movil.evento(Aviso);
    let hueco = movil.pasa(ms(1_000));
    assert!(hueco.vueltas <= 3, "{hueco:?}");
    assert_eq!(movil.texto(id), "tarde", "el árbol ya la tiene");
    movil.evento(Ventana);
    assert!(movil.pasa(ms(100)).escenas >= 1);
    assert!(!movil.app.tree.needs_scene());
}

#[test]
fn d04_respuesta_en_pausa_se_atiende_al_volver() {
    let (mut movil, id, senal) = Movil::con_senal();
    movil.sale();
    senal.set("en pausa".into());
    movil.evento(Aviso);
    assert_eq!(movil.pasa(ms(5_000)), Trabajo::default());
    movil.vuelve(ms(30));
    movil.pasa(ms(100));
    assert_eq!(movil.texto(id), "en pausa");
    movil.quieto();
}

#[test]
fn d05_muchas_senales_tras_home_no_dejan_trabajo() {
    let (mut movil, id, senal) = Movil::con_senal();
    movil.viaje();
    for n in 0..500 {
        senal.set(format!("v{n}"));
    }
    movil.evento(Aviso);
    movil.pasa(ms(1_000));
    assert_eq!(movil.texto(id), "v499");
    assert!(!movil.app.state.has_pending());
    movil.quieto();
}

#[test]
fn d06_escribir_tras_home_repinta() {
    let mut movil = Movil::editando();
    movil.viaje();
    movil.pasa(ms(200));
    let campo = movil.campo.widget();
    let tecla = crate::keyboard::KeyInfo {
        key: crate::keyboard::EngineKey::Character('a'),
        text: Some('a'),
        modifiers: crate::keyboard::KeyModifiers::default(),
    };
    assert!(movil.tree().invoke_on_key(campo, &tecla));
    movil.app.mark_dirty();
    movil.evento(Nada);
    assert!(movil.pasa(ms(50)).presentados >= 1);
}

#[test]
fn d07_otra_app_no_hereda_peticiones() {
    let mut vieja = Movil::editando();
    vieja.apaga_cursor();
    vieja.sale();
    assert!(vieja.app.dirty);
    let mut nueva = Movil::nuevo();
    drop(vieja);
    nueva.quieto();
}
