//! El teclado según Android y según el motor: deben converger (P075).
//!
//! `Motor` ejecuta las piezas reales (avisos fusionados, lectura, almacén,
//! fases acotadas y publicación en el árbol) en el orden de `App`, con un reloj
//! simulado: sin esperas ni hilos. `android` es lo que devolvería
//! `getRootWindowInsets()` en ese instante.

use super::*;
use crate::android_insets::InsetsReading;
use crate::android_insets_events::InsetsSignal;
use crate::android_platform_back::{BackReceiver, deliver};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const ALTO: u32 = 901;
const OCULTO: (u32, bool) = (0, false);
const VISIBLE: (u32, bool) = (ALTO, true);

struct Motor {
    inicio: Instant,
    ahora: Instant,
    android: (u32, bool),
    /// La lectura JNI falla entera, o solo el canal del teclado.
    falla: bool,
    sin_canal: bool,
    sdk30: bool,
    receptor: Option<BackReceiver>,
    señal: Arc<InsetsSignal>,
    cola: Arc<AtomicU32>,
    almacen: SafeAreaStore,
    tree: WidgetTree,
    fases: ImeProbeState,
    env: ImeProbeEnv,
    escala: f32,
    lecturas: u32,
    frames: u32,
}

impl Motor {
    fn nuevo(avisos: bool) -> Self {
        let señal = Arc::new(InsetsSignal::default());
        let cola = Arc::new(AtomicU32::new(0));
        let receptor = avisos.then(|| {
            let (señal, cola) = (Arc::clone(&señal), Arc::clone(&cola));
            BackReceiver::register(Box::new(move || {
                if señal.raise() {
                    cola.fetch_add(1, Ordering::Relaxed);
                }
                true
            }))
        });
        let inicio = Instant::now();
        Self {
            inicio,
            ahora: inicio,
            android: OCULTO,
            falla: false,
            sin_canal: false,
            sdk30: true,
            receptor,
            señal,
            cola,
            almacen: SafeAreaStore::new(),
            tree: WidgetTree::new(),
            fases: ImeProbeState::default(),
            env: ImeProbeEnv {
                allow: true,
                window_focused: true,
                renderer_alive: true,
            },
            escala: 1.0,
            lecturas: 0,
            frames: 0,
        }
    }

    /// Android cambia sus insets y los despacha; el hilo UI aún no los atiende.
    fn despacha(&mut self, estado: (u32, bool)) {
        self.android = estado;
        if let Some(receptor) = &self.receptor {
            deliver(receptor.id());
        }
    }

    /// `App::poll_and_watch_ime` / `poll_ime_insets`.
    fn lee(&mut self) -> ImeChannel {
        self.lecturas += 1;
        if self.falla {
            return ImeChannel::Unavailable;
        }
        let ime_bottom = (!self.sin_canal).then_some(if self.sdk30 { self.android.0 } else { 0 });
        let lectura = InsetsReading {
            safe_area: [0, 128, 0, 126],
            ime_bottom,
        };
        let visible = (self.sdk30 && !self.sin_canal).then_some(self.android.1);
        let cambio = ingest_insets_reading(&self.almacen, lectura, self.escala);
        let publicado = publish_keyboard_visible(&mut self.tree, visible, self.env.window_focused);
        if cambio || publicado {
            self.frames += 1;
            self.tree
                .set_ime_keyboard_inset(self.almacen.keyboard_inset());
        }
        ime_channel(ime_bottom)
    }

    /// Lectura por evento (`Resized`, `Focused(true)`, aviso de insets).
    fn evento(&mut self) {
        let ime = self.lee();
        if ime.known_px().is_some_and(|px| px > 0) {
            self.fases
                .ensure(self.env, self.almacen.keyboard_inset(), self.ahora);
        }
    }

    /// El hilo UI atiende la cola (`App::on_android_insets_changed`).
    fn atiende(&mut self) {
        for _ in 0..self.cola.swap(0, Ordering::Relaxed) {
            self.señal.begin_read();
            self.fases.set_events(true);
            self.evento();
        }
    }

    /// Avanza hasta `ms` desde el inicio ejecutando los plazos que venzan.
    fn hasta(&mut self, ms: u64) {
        let fin = self.inicio + Duration::from_millis(ms);
        self.atiende();
        while let Some(plazo) = self.fases.next_deadline().filter(|plazo| *plazo <= fin) {
            self.ahora = plazo;
            let vence = self.fases.take_due(plazo);
            let ime = self.lee();
            self.fases.observe(vence, ime, self.env, plazo);
        }
        self.ahora = fin;
    }

    fn pide(&mut self, tipo: ImeProbeKind) {
        self.env.allow = tipo == ImeProbeKind::Opening;
        self.fases.arm_request(tipo, self.ahora);
    }

    fn abierto(avisos: bool) -> Self {
        let mut m = Self::nuevo(avisos);
        m.pide(ImeProbeKind::Opening);
        m.despacha(VISIBLE);
        m.hasta(1_000);
        assert!(m.visto(), "teclado abierto");
        m
    }

    fn visto(&self) -> bool {
        self.tree.keyboard_visible()
    }

    fn converge(&self) {
        assert_eq!(self.visto(), self.android.1, "visibilidad");
        assert_eq!(
            self.almacen.keyboard_inset(),
            self.android.0 as f32 / self.escala,
            "altura"
        );
    }

    fn quieto(&self) {
        assert_eq!(self.fases.loop_wake(), ImeLoopWake::Wait, "sin plazos");
    }
}

/// Ocultar→mostrar de 140 ms, el que mide el emulador al pulsar «Siguiente».
fn parpadeo(m: &mut Motor, desde: u64) {
    m.hasta(desde);
    m.despacha(OCULTO);
    m.hasta(desde + 140);
    m.despacha(VISIBLE);
    m.hasta(desde + 5_000);
}

#[test]
fn v00_reproduccion_sin_avisos_el_cero_transitorio_deja_el_motor_a_ciegas() {
    // Motor anterior: según dónde caiga el tic de 250 ms, el vigilante lee el
    // cero, se detiene y nunca ve el teclado que vuelve.
    let ciegos = (0..250)
        .step_by(10)
        .filter(|fase| {
            let mut m = Motor::abierto(false);
            parpadeo(&mut m, 1_500 + fase);
            m.quieto_o_vigilando();
            !m.visto()
        })
        .count();
    assert_eq!(ciegos, 14, "140 de cada 250 ms: 14 de 25 fases");
}

impl Motor {
    fn quieto_o_vigilando(&self) {
        assert_eq!(self.fases.request_kind(), None, "nadie pidió otra lectura");
    }
}

#[test]
fn v01_visible_a_oculto() {
    let mut m = Motor::abierto(true);
    m.despacha(OCULTO);
    m.hasta(1_001);
    m.converge();
    m.quieto();
}

#[test]
fn v02_oculto_a_visible_sin_esperar_a_la_muestra() {
    let mut m = Motor::nuevo(true);
    m.pide(ImeProbeKind::Opening);
    m.despacha(VISIBLE);
    m.hasta(1);
    m.converge();
}

#[test]
fn v03_cero_transitorio_en_cualquier_fase() {
    for fase in (0..250).step_by(5) {
        let mut m = Motor::abierto(true);
        parpadeo(&mut m, 1_500 + fase);
        m.converge();
        m.quieto();
    }
}

#[test]
fn v04_ocultar_y_mostrar_en_el_mismo_ciclo_es_una_lectura_sin_frame() {
    let mut m = Motor::abierto(true);
    let (lecturas, frames) = (m.lecturas, m.frames);
    m.despacha(OCULTO);
    m.despacha(VISIBLE);
    m.hasta(1_001);
    m.converge();
    assert_eq!(m.lecturas, lecturas + 1, "dos avisos fusionados");
    assert_eq!(m.frames, frames, "nada cambió para el usuario");
}

#[test]
fn v05_solicitudes_consecutivas_no_pisan_la_ultima() {
    let mut m = Motor::abierto(true);
    for vuelta in 0..10 {
        m.pide(ImeProbeKind::Closing);
        m.despacha(OCULTO);
        m.hasta(1_010 + vuelta * 20);
        m.pide(ImeProbeKind::Opening);
        m.despacha(VISIBLE);
        m.hasta(1_020 + vuelta * 20);
    }
    m.hasta(5_000);
    m.converge();
    m.quieto();
}

#[test]
fn v06_lectura_fallida_no_oculta() {
    let mut m = Motor::abierto(true);
    m.falla = true;
    m.despacha(VISIBLE);
    m.hasta(2_000);
    assert!(m.visto());
    assert_eq!(m.almacen.keyboard_inset(), ALTO as f32);
    m.falla = false;
    m.despacha(OCULTO);
    m.hasta(2_001);
    m.converge();
}

#[test]
fn v07_visibilidad_desconocida_conserva_la_ultima() {
    let mut m = Motor::abierto(true);
    m.sin_canal = true;
    m.despacha(OCULTO);
    m.hasta(2_000);
    assert!(m.visto(), "desconocido no es oculto");
    assert_eq!(m.almacen.keyboard_inset(), ALTO as f32);
}

#[test]
fn v08_cero_valido_confirma_el_cierre_y_no_deja_plazos() {
    let mut m = Motor::abierto(true);
    m.pide(ImeProbeKind::Closing);
    m.despacha(OCULTO);
    m.hasta(3_000);
    m.converge();
    m.quieto();
}

#[test]
fn v09_perder_el_foco_de_ventana_no_cuenta_como_cierre() {
    let mut m = Motor::abierto(true);
    m.env.window_focused = false;
    m.fases.cancel_all();
    m.despacha(OCULTO);
    m.hasta(2_000);
    assert!(m.visto(), "el usuario no lo cerró");
    assert_eq!(m.almacen.keyboard_inset(), 0.0, "el layout sí lo sabe");
    m.quieto();
}

#[test]
fn v10_recuperar_el_foco_lee_el_estado_vigente() {
    let mut m = Motor::abierto(true);
    m.env.window_focused = false;
    m.despacha(OCULTO);
    m.hasta(2_000);
    m.env.window_focused = true;
    m.evento();
    m.converge();
    m.despacha(VISIBLE);
    m.hasta(2_100);
    m.converge();
}

#[test]
fn v11_generacion_anterior_no_avisa_a_la_siguiente() {
    let mut vieja = Motor::abierto(true);
    let id = vieja.receptor.as_ref().expect("receptor").id();
    vieja.receptor = None;
    let mut nueva = Motor::nuevo(true);
    assert!(!deliver(id), "receptor retirado");
    assert_ne!(nueva.receptor.as_ref().expect("receptor").id(), id);
    nueva.hasta(1_000);
    assert_eq!(nueva.lecturas, 0);
    assert!(!nueva.visto(), "nada de la anterior");
}

#[test]
fn v12_recreacion_parte_de_cero_y_converge_con_su_primer_aviso() {
    drop(Motor::abierto(true));
    let mut m = Motor::nuevo(true);
    assert!(!m.visto());
    m.despacha(VISIBLE);
    m.hasta(1);
    m.converge();
}

#[test]
fn v13_suspension_sin_plazos_y_reanudacion_converge() {
    let mut m = Motor::abierto(true);
    m.pide(ImeProbeKind::Opening);
    m.env.renderer_alive = false;
    m.env.window_focused = false;
    m.fases.cancel_all();
    m.despacha(OCULTO);
    let lecturas = m.lecturas;
    m.hasta(60_000);
    m.quieto();
    assert_eq!(m.lecturas, lecturas + 1, "solo el aviso");
    m.env.renderer_alive = true;
    m.env.window_focused = true;
    m.evento();
    m.converge();
}

#[test]
fn v14_cierre_manual_no_pide_reabrir() {
    let mut m = Motor::abierto(true);
    // El sistema lo oculta sin que el motor lo pida (`allow` sigue en true).
    m.despacha(OCULTO);
    m.hasta(10_000);
    m.converge();
    m.quieto();
    assert!(
        !ime_sync_plan(true, true, 5, 5, true).apply,
        "observar el cierre no vuelve a mostrar"
    );
}

#[test]
fn v15_avisos_duplicados_no_piden_frames() {
    let mut m = Motor::abierto(true);
    let frames = m.frames;
    for vuelta in 0..100 {
        m.despacha(VISIBLE);
        m.hasta(1_001 + vuelta);
    }
    assert_eq!(m.frames, frames);
    m.converge();
}

#[test]
fn v16_aviso_atrasado_aplica_el_estado_vigente() {
    let mut m = Motor::abierto(true);
    m.despacha(OCULTO);
    // El aviso del cierre se atiende cuando Android ya volvió a mostrarlo.
    m.android = VISIBLE;
    m.hasta(1_100);
    m.converge();
}

#[test]
fn v17_aviso_durante_la_lectura_no_se_pierde() {
    let mut m = Motor::abierto(true);
    m.despacha(OCULTO);
    m.cola.store(0, Ordering::Relaxed);
    m.señal.begin_read();
    m.evento();
    // Llega otro mientras el hilo UI procesa el anterior.
    m.despacha(VISIBLE);
    assert_eq!(m.cola.load(Ordering::Relaxed), 1, "vuelve a despertar");
    m.hasta(1_100);
    m.converge();
}

#[test]
fn v18_cambio_de_densidad_reescala_la_altura() {
    let mut m = Motor::abierto(true);
    m.escala = 2.0;
    m.evento();
    m.converge();
    assert_eq!(m.almacen.keyboard_inset(), ALTO as f32 / 2.0);
}

#[test]
fn v19_cambio_de_altura_con_el_teclado_visible() {
    let mut m = Motor::abierto(true);
    m.despacha((640, true));
    m.hasta(1_001);
    m.converge();
    m.quieto();
}

#[test]
fn v20_presupuesto_agotado_y_teclado_tardio() {
    let mut m = Motor::nuevo(true);
    m.pide(ImeProbeKind::Opening);
    m.hasta(5_000);
    m.quieto();
    assert_eq!(m.lecturas, u32::from(IME_PROBE_SAMPLES));
    m.despacha(VISIBLE);
    m.hasta(5_001);
    m.converge();
}

#[test]
fn v21_solicitud_nueva_tras_agotar_el_presupuesto() {
    let mut m = Motor::nuevo(false);
    m.pide(ImeProbeKind::Opening);
    m.hasta(5_000);
    m.quieto();
    m.pide(ImeProbeKind::Opening);
    m.despacha(VISIBLE);
    m.hasta(5_200);
    m.converge();
}

#[test]
fn v22_teclado_abierto_en_reposo_no_se_consulta() {
    let mut m = Motor::abierto(true);
    let (lecturas, frames) = (m.lecturas, m.frames);
    m.hasta(61_000);
    assert_eq!((m.lecturas, m.frames), (lecturas, frames));
    m.quieto();
}

#[test]
fn v23_teclado_cerrado_en_reposo_no_se_consulta() {
    let mut m = Motor::nuevo(true);
    m.despacha(OCULTO);
    m.hasta(1);
    let lecturas = m.lecturas;
    m.hasta(60_000);
    assert_eq!(m.lecturas, lecturas);
    m.quieto();
}

#[test]
fn v24_soltar_el_receptor_libera_el_canal() {
    let mut m = Motor::nuevo(true);
    assert_eq!(Arc::strong_count(&m.señal), 2);
    m.receptor = None;
    assert_eq!(Arc::strong_count(&m.señal), 1, "nada retiene la generación");
}

#[test]
fn v25_teclado_flotante_visible_sin_altura() {
    let mut m = Motor::nuevo(true);
    m.despacha((0, true));
    m.hasta(1);
    assert!(m.visto());
    assert_eq!(m.almacen.keyboard_inset(), 0.0, "no reserva espacio");
    assert!(!m.tree.ime_keyboard_visible(), "ni mueve el scroll");
    m.quieto();
}

#[test]
fn v26_de_acoplado_a_flotante_y_vuelta() {
    let mut m = Motor::abierto(true);
    m.despacha((0, true));
    m.hasta(1_100);
    assert!(m.visto(), "cero de altura no es oculto");
    m.despacha(VISIBLE);
    m.hasta(1_200);
    m.converge();
}

#[test]
fn v27_sin_canal_de_teclado_antes_de_api_30() {
    let mut m = Motor::nuevo(true);
    m.sdk30 = false;
    m.despacha(VISIBLE);
    m.hasta(1_000);
    assert!(!m.visto(), "contrato previo: siempre false");
}

#[test]
fn v28_sin_puente_se_conserva_el_vigilante() {
    let mut m = Motor::abierto(false);
    assert!(m.fases.watchdog_deadline().is_some());
    m.android = OCULTO;
    m.hasta(1_300);
    m.converge();
    m.quieto();
}

#[test]
fn v29_el_primer_aviso_retira_el_vigilante_sin_tocar_la_peticion() {
    let ahora = Instant::now();
    let mut fases = ImeProbeState::default();
    fases.arm_watchdog(ahora);
    fases.arm_request(ImeProbeKind::Opening, ahora);
    fases.set_events(true);
    assert_eq!(fases.watchdog_deadline(), None);
    assert_eq!(fases.request_kind(), Some(ImeProbeKind::Opening));
}

#[test]
fn v30_aviso_perdido_la_peticion_acotada_lo_recupera() {
    let mut m = Motor::abierto(true);
    m.despacha(OCULTO);
    m.hasta(1_100);
    m.pide(ImeProbeKind::Opening);
    // Android muestra el teclado sin que llegue el aviso.
    m.android = VISIBLE;
    m.hasta(1_300);
    m.converge();
    m.quieto();
}

#[test]
fn v31_avisos_desde_otro_hilo_se_fusionan_sin_perder_el_ultimo() {
    let señal = Arc::new(InsetsSignal::default());
    let estado = Arc::new(AtomicU32::new(0));
    let (tx, rx) = std::sync::mpsc::channel();
    let hilo = {
        let (señal, estado) = (Arc::clone(&señal), Arc::clone(&estado));
        std::thread::spawn(move || {
            for valor in 1..=10_000 {
                estado.store(valor, Ordering::Release);
                if señal.raise() {
                    tx.send(()).expect("receptor vivo");
                }
            }
        })
    };
    let mut visto = 0;
    while rx.recv().is_ok() {
        señal.begin_read();
        visto = estado.load(Ordering::Acquire);
    }
    hilo.join().expect("hilo");
    assert_eq!(visto, 10_000);
}
