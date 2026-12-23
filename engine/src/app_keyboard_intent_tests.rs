//! P077: el teclado que cerró el usuario no vuelve a abrirse solo.
//!
//! `Telefono` ejecuta las decisiones reales de `App` (`should_allow_ime`,
//! `ime_sync_plan`, `ime_bridge_action`, `publish_keyboard_reading`) en su orden
//! y con editores y toques reales. Android se modela con lo que se midió en el
//! emulador: al salir, la ventana pierde el foco antes de ocultar el teclado; al
//! volver, la primera lectura con foco todavía lo ve oculto. Sin hilos ni esperas.

use super::*;
use crate::taffy::prelude::{Size, Style, length};
use crate::text_area::{TextArea, TextAreaOpts};
use crate::text_field::{TextField, TextFieldOpts};
use crate::text_input::EndReason;
use crate::tree::Paint;
use winit::dpi::PhysicalPosition;
use winit::event::{DeviceId, Touch, TouchPhase};

const VISTA: [f32; 2] = [400.0, 600.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pedido {
    Mostrar,
    Ocultar,
}
use Pedido::{Mostrar, Ocultar};

struct Telefono {
    tree: WidgetTree,
    entrada: InputState,
    nombre: TextField,
    apellido: TextField,
    notas: TextArea,
    ahora: Instant,
    /// `App::ime_allowed_state` y `App::ime_request_seen`.
    aplicado: bool,
    visto: u64,
    ventana: bool,
    /// Teclado que Android muestra de verdad.
    android: bool,
    pedidos: Vec<Pedido>,
    lecturas: u32,
    frames: u32,
}

impl Telefono {
    fn nuevo() -> Self {
        let mut tree = WidgetTree::new();
        let mut estilo = Style {
            flex_direction: crate::taffy::prelude::FlexDirection::Column,
            ..Style::default()
        };
        estilo.size = Size {
            width: length(VISTA[0]),
            height: length(VISTA[1]),
        };
        let raiz = tree.create_widget(None, estilo, Paint::None);
        let campo = |tree: &mut WidgetTree| {
            let opts = TextFieldOpts {
                width: 300.0,
                clipboard: None,
                ..TextFieldOpts::default()
            };
            let campo = TextField::new(tree, raiz, opts);
            // En Android lo hace `new`; en host, cada prueba.
            campo.attach_text_input(tree);
            campo
        };
        let nombre = campo(&mut tree);
        let apellido = campo(&mut tree);
        let notas = TextArea::new(
            &mut tree,
            raiz,
            TextAreaOpts {
                width: 300.0,
                height: 120.0,
                clipboard: None,
                ..TextAreaOpts::default()
            },
        );
        notas.install_text_input_registration(&mut tree);
        let mut t = Self {
            tree,
            entrada: InputState::new(),
            nombre,
            apellido,
            notas,
            ahora: Instant::now(),
            aplicado: false,
            visto: 0,
            ventana: true,
            android: false,
            pedidos: Vec::new(),
            lecturas: 0,
            frames: 0,
        };
        t.frame();
        t
    }

    /// `render_frame`: sincroniza el IME y hace el layout pendiente.
    fn frame(&mut self) {
        self.frames += 1;
        self.tree.release_hidden_focus();
        let quiere = should_allow_ime(self.tree.ime_active(), self.tree.focused());
        let pedido = self.tree.ime_request_serial();
        let repite = quiere && pedido != self.visto;
        let plan = ime_sync_plan(quiere, self.aplicado, pedido, self.visto, self.ventana);
        let sesion = self.tree.text_input_session().is_some();
        if let ImeBridgeAction::SetVisible { visible, .. } =
            ime_bridge_action(plan, quiere, repite, sesion)
        {
            self.pedidos.push(if visible { Mostrar } else { Ocultar });
        }
        if plan.apply {
            self.aplicado = quiere;
        }
        self.visto = plan.seen;
        let raiz = self.tree.root().expect("raíz");
        let vista = Size {
            width: VISTA[0],
            height: VISTA[1],
        };
        if self.tree.needs_layout(vista) {
            assert!(self.tree.compute_layout(raiz, vista));
            let _ = self.tree.run_post_layout_hooks();
        }
    }

    /// Lectura de insets con lo que Android muestra ahora.
    fn lee(&mut self) {
        self.lee_valor(Some(self.android));
    }

    fn lee_valor(&mut self, visible: Option<bool>) {
        self.lecturas += 1;
        publish_keyboard_reading(&mut self.tree, &mut self.aplicado, visible, self.ventana);
    }

    /// Android cumple el último pedido (o el usuario actúa) y avisa.
    fn muestra(&mut self, visible: bool) {
        self.android = visible;
        self.lee();
        self.frame();
    }

    /// Un toque real en el centro de `id`, sin que Android responda todavía.
    fn toca_sin_respuesta(&mut self, id: WidgetId) {
        let [x, y, w, h] = self.tree.absolute_rect(id).expect("editor con layout");
        let (x, y) = (f64::from(x + w / 2.0), f64::from(y + h / 2.0));
        self.ahora += std::time::Duration::from_secs(1);
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            let toque = WindowEvent::Touch(Touch {
                device_id: DeviceId::dummy(),
                phase,
                location: PhysicalPosition::new(x, y),
                force: None,
                id: 7,
            });
            let _ =
                self.entrada
                    .handle_window_event_at(&mut self.tree, VISTA, &toque, 1.0, self.ahora);
        }
        self.frame();
    }

    fn toca(&mut self, id: WidgetId) {
        self.toca_sin_respuesta(id);
        if self.pedidos.last() == Some(&Mostrar) {
            self.muestra(true);
        }
    }

    /// BACK con el teclado abierto: lo cierra Android; el motor no recibe la tecla.
    fn back(&mut self) {
        assert!(self.android, "BACK cierra un teclado abierto");
        self.muestra(false);
    }

    fn pierde_ventana(&mut self) {
        self.ventana = false;
        self.tree.set_window_active(false, self.ahora);
        self.visto = self.tree.ime_request_serial();
    }

    fn gana_ventana(&mut self) {
        self.ventana = true;
        self.tree.set_window_active(true, self.ahora);
        self.lee();
        self.frame();
    }

    /// Android retira el teclado sin foco de ventana y para la Activity.
    fn sale(&mut self) {
        self.pierde_ventana();
        if self.android {
            self.android = false;
            self.lee();
        }
        self.tree.end_text_input(EndReason::Suspended);
    }

    /// `resumed` (superficie nueva) y, después, el foco de ventana.
    fn vuelve(&mut self) {
        self.aplicado = false;
        self.visto = self.tree.ime_request_serial();
        self.lee();
        self.frame();
        self.gana_ventana();
        if self.pedidos.last() == Some(&Mostrar) {
            self.muestra(true);
        }
    }

    fn home(&mut self) {
        self.sale();
        self.vuelve();
    }

    /// Un toque abre el teclado en `nombre` y BACK lo cierra.
    fn cerrado_a_mano() -> Self {
        let mut t = Self::nuevo();
        t.toca(t.nombre.widget());
        assert!(t.android && t.tree.is_focused(t.nombre.widget()));
        assert_eq!(t.pedidos, [Mostrar]);
        t.back();
        t.pedidos.clear();
        t
    }

    #[track_caller]
    fn sigue_cerrado(&self, foco: Option<WidgetId>) {
        assert_eq!(self.pedidos, [], "ningún pedido al teclado");
        assert!(!self.android, "teclado cerrado");
        assert_eq!(self.tree.focused(), foco, "foco lógico");
    }

    #[track_caller]
    fn abierto_en(&self, id: WidgetId) {
        assert!(self.android && self.aplicado, "teclado abierto");
        assert_eq!(self.tree.focused(), Some(id));
        assert_eq!(self.tree.ime_active(), Some(id));
    }
}

#[test]
fn k01_editor_enfocado_con_teclado_abierto() {
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    t.abierto_en(nombre);
    t.frame();
    assert_eq!(t.pedidos, [Mostrar], "un frame quieto no pide nada");
}

#[test]
fn k02_back_cierra_y_conserva_el_foco() {
    let t = Telefono::cerrado_a_mano();
    t.sigue_cerrado(Some(t.nombre.widget()));
    assert_eq!(t.tree.ime_active(), None, "ya no quiere teclado");
    assert!(
        t.tree.text_input_session().is_some(),
        "la edición sigue: un teclado físico puede escribir"
    );
}

#[test]
fn k03_home_despues_del_cierre_manual() {
    let mut t = Telefono::cerrado_a_mano();
    t.home();
    t.sigue_cerrado(Some(t.nombre.widget()));
}

#[test]
fn k04_los_frames_tras_reanudar_no_lo_abren() {
    let mut t = Telefono::cerrado_a_mano();
    t.home();
    for _ in 0..5 {
        t.lee();
        t.frame();
    }
    t.sigue_cerrado(Some(t.nombre.widget()));
}

#[test]
fn k05_home_con_el_teclado_abierto_lo_recupera() {
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    t.home();
    t.abierto_en(nombre);
    assert_eq!(
        t.pedidos,
        [Mostrar, Mostrar],
        "uno al tocar y otro al volver"
    );
}

#[test]
fn k06_perder_el_foco_de_ventana_no_es_un_cierre_del_usuario() {
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    t.pierde_ventana();
    t.android = false;
    t.lee();
    assert_eq!(t.tree.ime_active(), Some(nombre), "la intención sigue");
    t.gana_ventana();
    assert_eq!(
        t.tree.ime_active(),
        Some(nombre),
        "la primera lectura lo ve oculto"
    );
}

#[test]
fn k07_recuperar_el_foco_de_ventana_tras_el_cierre_manual() {
    let mut t = Telefono::cerrado_a_mano();
    t.pierde_ventana();
    t.lee();
    t.frame();
    t.gana_ventana();
    t.sigue_cerrado(Some(t.nombre.widget()));
}

#[test]
fn k08_varias_suspensiones_seguidas() {
    let mut t = Telefono::cerrado_a_mano();
    for _ in 0..6 {
        t.home();
    }
    t.sigue_cerrado(Some(t.nombre.widget()));

    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    for _ in 0..6 {
        t.home();
    }
    t.abierto_en(nombre);
}

#[test]
fn k09_avisos_duplicados() {
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    for _ in 0..3 {
        t.lee();
    }
    t.abierto_en(nombre);
    t.pedidos.clear();
    for _ in 0..3 {
        t.muestra(false);
    }
    t.home();
    t.sigue_cerrado(Some(nombre));
}

#[test]
fn k10_aviso_del_cierre_que_llega_ya_sin_foco_de_ventana() {
    // El aviso anterior a la salida se atiende después: es el valor que quedó,
    // no una decisión del usuario, y la intención se conserva.
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    t.pierde_ventana();
    t.muestra(false);
    t.muestra(true);
    t.muestra(false);
    t.vuelve();
    t.abierto_en(nombre);
}

#[test]
fn k11_un_toque_en_el_mismo_editor_lo_abre() {
    let mut t = Telefono::cerrado_a_mano();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    t.abierto_en(nombre);
    assert_eq!(t.pedidos, [Mostrar], "un solo pedido");
}

#[test]
fn k12_un_toque_tras_volver_de_home_lo_abre_y_otro_home_lo_recupera() {
    let mut t = Telefono::cerrado_a_mano();
    let nombre = t.nombre.widget();
    t.home();
    t.sigue_cerrado(Some(nombre));
    t.toca(nombre);
    t.abierto_en(nombre);
    t.home();
    t.abierto_en(nombre);
}

#[test]
fn k13_tocar_otro_editor_abre_el_teclado() {
    let mut t = Telefono::cerrado_a_mano();
    t.home();
    t.sigue_cerrado(Some(t.nombre.widget()));
    t.toca(t.apellido.widget());
    t.abierto_en(t.apellido.widget());
    t.back();
    t.pedidos.clear();
    t.toca(t.notas.widget());
    t.abierto_en(t.notas.widget());
}

#[test]
fn k14_siguiente_con_un_hueco_del_teclado_no_pierde_la_intencion() {
    // P075: el foco pasa de un editor a otro y Android oculta y vuelve a mostrar.
    let mut t = Telefono::nuevo();
    let apellido = t.apellido.widget();
    t.toca(t.nombre.widget());
    t.tree.set_focus(Some(apellido));
    t.frame();
    t.pedidos.clear();
    t.muestra(false);
    t.muestra(true);
    t.abierto_en(apellido);
    assert_eq!(t.pedidos, [], "Android ya lo mostró: no se pide de nuevo");
    t.home();
    t.abierto_en(apellido);
}

#[test]
fn k15_editor_desmontado() {
    let mut t = Telefono::cerrado_a_mano();
    t.tree.remove(t.nombre.widget());
    t.home();
    t.sigue_cerrado(None);
    t.toca(t.apellido.widget());
    t.abierto_en(t.apellido.widget());
}

#[test]
fn k16_editor_oculto_y_vuelto_a_mostrar() {
    let mut t = Telefono::cerrado_a_mano();
    let nombre = t.nombre.widget();
    let visible = t.tree.style(nombre).clone();
    let oculto = Style {
        display: crate::taffy::prelude::Display::None,
        ..visible.clone()
    };
    t.tree.set_style(nombre, oculto);
    t.home();
    assert!(!t.pedidos.contains(&Mostrar));
    t.tree.set_style(nombre, visible);
    t.home();
    assert!(!t.pedidos.contains(&Mostrar) && !t.android);
}

#[test]
fn k17_deshabilitar_y_habilitar_el_editor_no_lo_abre() {
    // Un formulario que se bloquea mientras guarda y se desbloquea al terminar.
    let mut t = Telefono::cerrado_a_mano();
    let nombre = t.nombre.widget();
    t.tree.set_text_input_enabled(nombre, false);
    t.frame();
    t.tree.set_text_input_enabled(nombre, true);
    t.frame();
    t.sigue_cerrado(Some(nombre));

    // Con el teclado abierto, en cambio, vuelve a pedirse.
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    t.tree.set_text_input_enabled(nombre, false);
    t.frame();
    t.tree.set_text_input_enabled(nombre, true);
    t.frame();
    assert_eq!(t.tree.ime_active(), Some(nombre));
    assert_eq!(t.pedidos, [Mostrar, Ocultar, Mostrar]);
}

#[test]
fn k18_area_de_texto() {
    let mut t = Telefono::nuevo();
    let notas = t.notas.widget();
    t.toca(notas);
    t.back();
    t.pedidos.clear();
    t.home();
    t.sigue_cerrado(Some(notas));
    t.toca(notas);
    t.abierto_en(notas);
}

#[test]
fn k19_apertura_interrumpida_por_home() {
    // Se tocó el editor y se salió antes de ver el teclado: la intención vale.
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca_sin_respuesta(nombre);
    assert_eq!(t.pedidos, [Mostrar]);
    t.home();
    t.abierto_en(nombre);
}

#[test]
fn k20_cierre_interrumpido_por_home() {
    // Android publica «oculto» al empezar la animación de cierre: basta eso.
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    t.pedidos.clear();
    t.android = false;
    t.lee();
    t.home();
    t.sigue_cerrado(Some(nombre));
}

#[test]
fn k21_peticion_pendiente_de_antes_de_salir_no_revive() {
    let mut t = Telefono::cerrado_a_mano();
    let nombre = t.nombre.widget();
    // Una repetición sin que el editor quiera teclado no cuenta.
    t.tree.request_ime(nombre);
    t.home();
    t.sigue_cerrado(Some(nombre));
}

#[test]
fn k22_pedido_de_la_app_vuelve_a_abrirlo() {
    let mut t = Telefono::cerrado_a_mano();
    let nombre = t.nombre.widget();
    t.tree.set_ime_active(nombre, true);
    t.frame();
    assert_eq!(t.pedidos, [Mostrar]);
    t.muestra(true);
    t.abierto_en(nombre);
    // Y ocultarlo por código tampoco se deshace al volver.
    t.tree.set_ime_active(nombre, false);
    t.frame();
    t.muestra(false);
    t.pedidos.clear();
    t.home();
    t.sigue_cerrado(Some(nombre));
}

#[test]
fn k23_android_lo_reabre_por_su_cuenta() {
    // Con el teclado otra vez a la vista, la intención es la que se ve.
    let mut t = Telefono::cerrado_a_mano();
    let nombre = t.nombre.widget();
    t.muestra(true);
    t.abierto_en(nombre);
    assert_eq!(t.pedidos, [], "no se pide lo que ya está");
    t.back();
    t.home();
    t.sigue_cerrado(Some(nombre));
}

#[test]
fn k24_cambiar_el_texto_por_codigo_no_lo_abre() {
    let mut t = Telefono::cerrado_a_mano();
    let nombre = t.nombre.widget();
    t.nombre.set_value(&mut t.tree, "respuesta del servidor");
    let _ = t.tree.refresh_text_input_session();
    t.frame();
    t.sigue_cerrado(Some(nombre));
    t.home();
    t.sigue_cerrado(Some(nombre));
    assert_eq!(t.nombre.text(), "respuesta del servidor");
}

#[test]
fn k25_la_seleccion_y_el_texto_sobreviven() {
    let mut t = Telefono::nuevo();
    t.nombre.set_value(&mut t.tree, "María Pérez");
    t.toca(t.nombre.widget());
    t.nombre.set_selection(&mut t.tree, 2, 7);
    t.back();
    t.home();
    assert_eq!(t.nombre.text(), "María Pérez");
    assert_eq!(t.nombre.selection_range(), Some(2..7));
    assert!(t.tree.is_focused(t.nombre.widget()));
}

#[test]
fn k26_sin_dato_de_visibilidad_no_se_supone_un_cierre() {
    // Antes de API 30, o si falla la lectura.
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    t.lee_valor(None);
    t.lee_valor(None);
    assert_eq!(t.tree.ime_active(), Some(nombre));
    // Nunca se supo que estuviera abierto: tampoco hay cierre que respetar.
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca_sin_respuesta(nombre);
    t.lee_valor(Some(false));
    assert_eq!(
        t.tree.ime_active(),
        Some(nombre),
        "todavía se está abriendo"
    );
}

#[test]
fn k27_sin_trabajo_por_frame() {
    let mut t = Telefono::cerrado_a_mano();
    t.home();
    t.frame();
    let revision = t.tree.revision();
    for _ in 0..100 {
        t.lee();
        t.frame();
    }
    assert_eq!(t.tree.revision(), revision, "nada cambia en reposo");
    t.sigue_cerrado(Some(t.nombre.widget()));
}

#[test]
fn k28_quitar_el_foco_y_ponerlo_de_nuevo_por_codigo_lo_abre() {
    let mut t = Telefono::cerrado_a_mano();
    let nombre = t.nombre.widget();
    // Volver a enfocar el mismo editor no es un cambio: sigue cerrado.
    t.tree.set_focus(Some(nombre));
    t.frame();
    t.sigue_cerrado(Some(nombre));
    // Un foco nuevo sí lo abre, como siempre.
    t.tree.set_focus(None);
    t.tree.set_focus(Some(nombre));
    t.frame();
    assert_eq!(t.pedidos, [Mostrar]);
}

#[test]
fn k29_arbol_vaciado_no_arrastra_el_cierre() {
    let mut t = Telefono::cerrado_a_mano();
    t.tree.clear();
    assert_eq!((t.tree.focused(), t.tree.ime_active()), (None, None));
    let raiz = t.tree.create_widget(None, Style::default(), Paint::None);
    let otro = TextField::new(&mut t.tree, raiz, TextFieldOpts::default());
    t.tree.set_focus(Some(otro.widget()));
    assert_eq!(t.tree.ime_active(), Some(otro.widget()));
}

/// La app oculta el teclado y lo vuelve a pedir antes de que llegue el aviso
/// «oculto»: ese cierre lo ordenó el motor.
#[test]
fn k30_ocultar_y_mostrar_desde_la_app_antes_del_aviso() {
    for por_foco in [false, true] {
        let mut t = Telefono::nuevo();
        let nombre = t.nombre.widget();
        t.toca(nombre);
        t.pedidos.clear();
        if por_foco {
            t.tree.set_focus(None);
        } else {
            t.tree.set_ime_active(nombre, false);
        }
        t.frame();
        assert_eq!(t.pedidos, [Ocultar]);
        if por_foco {
            t.tree.set_focus(Some(nombre));
        }
        t.tree.set_ime_active(nombre, true);
        t.muestra(false);
        assert_eq!(t.pedidos, [Ocultar, Mostrar], "por foco: {por_foco}");
        t.muestra(true);
        t.abierto_en(nombre);
        t.pedidos.clear();
        t.back();
        t.home();
        t.sigue_cerrado(Some(nombre));
    }
}

/// Lo mismo hacia otro editor.
#[test]
fn k31_ocultar_y_pasar_a_otro_editor_antes_del_aviso() {
    let mut t = Telefono::nuevo();
    let apellido = t.apellido.widget();
    t.toca(t.nombre.widget());
    t.tree.set_focus(None);
    t.frame();
    t.pedidos.clear();
    t.toca_sin_respuesta(apellido);
    t.muestra(false);
    t.muestra(true);
    t.abierto_en(apellido);
    assert_eq!(t.pedidos, [Mostrar]);
}

/// El aviso «oculto» llega con el `show` ya pedido: termina abierto, sin otro.
#[test]
fn k32_aviso_atrasado_despues_de_pedirlo() {
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    t.tree.set_ime_active(nombre, false);
    t.frame();
    t.tree.set_ime_active(nombre, true);
    t.frame();
    t.pedidos.clear();
    t.muestra(false);
    t.muestra(true);
    t.abierto_en(nombre);
    assert_eq!(t.pedidos, []);
}

/// Android funde las dos órdenes y el teclado nunca se oculta: BACK sigue
/// siendo un cierre del usuario.
#[test]
fn k33_back_despues_de_dos_ordenes_fundidas() {
    let mut t = Telefono::nuevo();
    let nombre = t.nombre.widget();
    t.toca(nombre);
    t.tree.set_ime_active(nombre, false);
    t.frame();
    t.lee();
    t.tree.set_ime_active(nombre, true);
    t.muestra(true);
    t.pedidos.clear();
    t.back();
    t.home();
    t.sigue_cerrado(Some(nombre));
}
