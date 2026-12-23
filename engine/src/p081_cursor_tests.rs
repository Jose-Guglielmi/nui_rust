//! P081: texto, cursor, selección y composición tienen una sola interpretación
//! aunque se mezclen teclado físico, IME y ediciones de Rust.
//!
//! [`Java`] reproduce las reglas de `ImeNativeActivity`/`EngineInputConnection`
//! (revisión aplicada, `ack`, snapshot aparcado) y [`Banco`] decide CUÁNDO llega
//! cada mensaje en cada sentido: no hay esperas ni relojes. El modelo de
//! referencia de las pruebas generativas no comparte código con el editor.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use crate::keyboard::{EngineKey, KeyInfo, KeyModifiers, route_key};
use crate::long_press::{LongPressInfo, LongPressPhase};
use crate::taffy::prelude::{FlexDirection, Size, Style, length};
use crate::text_area::{TextArea, TextAreaOpts};
use crate::text_edit::{EditAction, TextEditState};
use crate::text_field::{TextField, TextFieldOpts};
use crate::text_input::{
    Disposition, EndReason, InputFilter, Revision, SessionId, TextInputAction, TextInputEvent,
    TextInputOp, TextInputShadow, TextInputUpdate, Utf16Range, Utf16Selection,
};
use crate::tree::{Paint, WidgetId, WidgetTree};

const VIEW: Size<f32> = Size {
    width: 4000.0,
    height: 800.0,
};
const NADA: KeyModifiers = KeyModifiers {
    ctrl: false,
    shift: false,
    alt: false,
    cmd: false,
};
const SHIFT: KeyModifiers = KeyModifiers {
    shift: true,
    ..NADA
};
const CTRL: KeyModifiers = KeyModifiers { ctrl: true, ..NADA };

fn u16s(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn n16(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

// ------------------------------------------------------------------ Java

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Editable {
    texto: Vec<u16>,
    sel: (u32, u32),
    comp: Option<(u32, u32)>,
}

impl Editable {
    fn cadena(&self) -> String {
        String::from_utf16(&self.texto).expect("UTF-16 válido")
    }

    fn orden(&self) -> (u32, u32) {
        (self.sel.0.min(self.sel.1), self.sel.0.max(self.sel.1))
    }

    /// `BaseInputConnection.replaceText`: sustituye la composición o la
    /// selección y deja el cursor detrás.
    fn reemplazar(&mut self, s: &str) -> (u32, u32) {
        let (i, f) = self.comp.unwrap_or_else(|| self.orden());
        self.texto.splice(i as usize..f as usize, s.encode_utf16());
        let fin = i + n16(s);
        self.sel = (fin, fin);
        self.comp = None;
        (i, fin)
    }
}

/// Lado Java de una sesión.
#[derive(Default)]
struct Java {
    sesion: Option<SessionId>,
    ed: Editable,
    revision: u64,
    enviado: u64,
    ack: u64,
    aplicado: bool,
    aparcado: Option<(u64, u64, Editable)>,
    /// Comandos emitidos que Rust todavía no recibió, con su revisión base.
    vuelo: VecDeque<(TextInputEvent, u64)>,
    completos: usize,
    parciales: usize,
}

impl Java {
    fn recibir(&mut self, u: TextInputUpdate) {
        match u {
            TextInputUpdate::Begin { session, .. } => {
                let vuelo = std::mem::take(&mut self.vuelo);
                *self = Self {
                    sesion: Some(session),
                    vuelo,
                    ..Self::default()
                };
            }
            TextInputUpdate::End { session, .. } => {
                if self.sesion == Some(session) {
                    self.sesion = None;
                }
            }
            TextInputUpdate::Snapshot(s) => {
                self.completos += 1;
                let nuevo = Editable {
                    texto: u16s(&s.editor.text),
                    sel: (s.editor.selection.anchor, s.editor.selection.caret),
                    comp: s.editor.composing.map(|r| (r.start, r.end)),
                };
                if self.rechaza(s.session, s.revision.get(), s.ack_seq) {
                    return;
                }
                if s.ack_seq < self.enviado {
                    self.aparcado = Some((s.revision.get(), s.ack_seq, nuevo));
                    return;
                }
                self.aplicar(s.revision.get(), s.ack_seq, nuevo);
            }
            TextInputUpdate::SelectionOnly {
                session,
                revision,
                ack_seq,
                selection,
                composing,
            } => {
                self.parciales += 1;
                if self.rechaza(session, revision.get(), ack_seq) || ack_seq < self.enviado {
                    return;
                }
                // El texto es el del último completo publicado: el aparcado, si
                // lo hay, o el que ya tiene el Editable.
                let texto = match self.aparcado.take() {
                    Some((_, _, e)) => e.texto,
                    None => self.ed.texto.clone(),
                };
                let nuevo = Editable {
                    texto,
                    sel: (selection.anchor, selection.caret),
                    comp: composing.map(|r| (r.start, r.end)),
                };
                self.aplicar(revision.get(), ack_seq, nuevo);
            }
        }
    }

    fn rechaza(&self, s: SessionId, rev: u64, ack: u64) -> bool {
        self.sesion != Some(s)
            || ack > self.enviado
            || ack < self.ack
            || (self.aplicado && (rev < self.revision || (rev == self.revision && ack <= self.ack)))
            || self
                .aparcado
                .as_ref()
                .is_some_and(|(r, a, _)| rev < *r || (rev == *r && ack < *a))
    }

    fn aplicar(&mut self, rev: u64, ack: u64, e: Editable) {
        self.aparcado = None;
        self.revision = rev;
        self.ack = ack;
        self.aplicado = true;
        self.ed = Editable {
            comp: e.comp.filter(|(i, f)| i != f),
            ..e
        };
    }

    fn enviar(&mut self, op: TextInputOp) {
        let Some(session) = self.sesion else { return };
        self.enviado += 1;
        let evento = TextInputEvent::Command {
            session,
            seq: self.enviado,
            op,
            shadow: TextInputShadow {
                text: self.ed.cadena(),
                selection: Utf16Selection::new(self.ed.sel.0, self.ed.sel.1),
                composing: self.ed.comp.map(|(i, f)| Utf16Range::new(i, f)),
            },
        };
        self.vuelo.push_back((evento, self.revision));
    }

    fn componer(&mut self, s: &str) {
        let (i, f) = self.ed.reemplazar(s);
        self.ed.comp = (i != f).then_some((i, f));
        self.enviar(TextInputOp::SetComposingText { text: s.into() });
    }

    fn confirmar(&mut self, s: &str) {
        self.ed.reemplazar(s);
        self.enviar(TextInputOp::CommitText { text: s.into() });
    }

    fn region(&mut self, i: u32, f: u32) {
        self.ed.comp = (i != f).then_some((i, f));
        self.enviar(TextInputOp::SetComposingRegion {
            range: Utf16Range::new(i, f),
        });
    }

    fn terminar(&mut self) {
        self.ed.comp = None;
        self.enviar(TextInputOp::FinishComposing);
    }

    fn seleccionar(&mut self, a: u32, c: u32) {
        self.ed.sel = (a, c);
        self.enviar(TextInputOp::SetSelection {
            selection: Utf16Selection::new(a, c),
        });
    }

    fn borrar_antes(&mut self, n: u32) {
        let (i, _) = self.ed.orden();
        let desde = i.saturating_sub(n);
        self.ed.texto.drain(desde as usize..i as usize);
        let q = i - desde;
        self.ed.sel = (self.ed.sel.0 - q, self.ed.sel.1 - q);
        self.enviar(TextInputOp::DeleteSurrounding {
            before: n,
            after: 0,
            code_points: false,
        });
    }

    fn accion(&mut self, action: TextInputAction) {
        self.enviar(TextInputOp::PerformEditorAction { action });
    }

    /// Lo que hace LatinIME al enterarse de la selección: marca como
    /// composición la palabra que toca el cursor.
    fn marca_palabra(&mut self) {
        if self.ed.sel.0 != self.ed.sel.1 {
            return;
        }
        let blanco = |u: &u16| *u == u16::from(b' ') || *u == u16::from(b'\n');
        let c = self.ed.sel.1 as usize;
        let i = self.ed.texto[..c]
            .iter()
            .rposition(blanco)
            .map_or(0, |p| p + 1);
        let f = self.ed.texto[c..]
            .iter()
            .position(blanco)
            .map_or(self.ed.texto.len(), |p| c + p);
        if i != f {
            self.region(i as u32, f as u32);
        }
    }
}

// ----------------------------------------------------------------- banco

enum Campo {
    Linea(TextField),
    Area(TextArea),
}

impl Campo {
    fn id(&self) -> WidgetId {
        match self {
            Self::Linea(c) => c.widget(),
            Self::Area(c) => c.widget(),
        }
    }

    fn estado(&self) -> Rc<RefCell<TextEditState>> {
        match self {
            Self::Linea(c) => c.state(),
            Self::Area(c) => c.state(),
        }
    }
}

struct Banco {
    tree: WidgetTree,
    raiz: WidgetId,
    campo: Campo,
    java: Java,
    cambios: Rc<RefCell<Vec<String>>>,
    resyncs: usize,
}

fn raiz(tree: &mut WidgetTree) -> WidgetId {
    let estilo = Style {
        flex_direction: FlexDirection::Column,
        size: Size {
            width: length(VIEW.width),
            height: length(VIEW.height),
        },
        ..Style::default()
    };
    tree.create_widget(None, estilo, Paint::None)
}

fn linea(tree: &mut WidgetTree, padre: WidgetId, filtro: InputFilter) -> TextField {
    let opts = TextFieldOpts {
        width: 3000.0,
        clipboard: None,
        ..TextFieldOpts::default()
    };
    let c = TextField::new(tree, padre, opts);
    c.set_input_filter(tree, filtro);
    // En escritorio el registro del protocolo no se instala solo.
    c.attach_text_input(tree);
    c
}

impl Banco {
    fn nuevo(area: bool, texto: &str) -> Self {
        Self::con(area, texto, InputFilter::None)
    }

    fn con(area: bool, texto: &str, filtro: InputFilter) -> Self {
        let mut tree = WidgetTree::new();
        let raiz = raiz(&mut tree);
        let cambios = Rc::new(RefCell::new(Vec::new()));
        let anota = Rc::clone(&cambios);
        let al_cambiar = Some(Box::new(move |s: &str| anota.borrow_mut().push(s.to_owned())) as _);
        let campo = if area {
            let opts = TextAreaOpts {
                width: 3000.0,
                height: 300.0,
                clipboard: None,
                ..TextAreaOpts::default()
            };
            let c = TextArea::new(&mut tree, raiz, opts);
            c.install_text_input_registration(&mut tree);
            c.set_value(&mut tree, texto);
            c.set_on_change(al_cambiar);
            Campo::Area(c)
        } else {
            let c = linea(&mut tree, raiz, filtro);
            c.set_value(&mut tree, texto);
            c.set_on_change(al_cambiar);
            Campo::Linea(c)
        };
        let mut b = Self {
            tree,
            raiz,
            campo,
            java: Java::default(),
            cambios,
            resyncs: 0,
        };
        b.maqueta();
        b.tree.set_focus(Some(b.campo.id()));
        b.a_java();
        b
    }

    fn maqueta(&mut self) {
        if self.tree.needs_layout(VIEW) {
            assert!(self.tree.compute_layout(self.raiz, VIEW));
            let _ = self.tree.run_post_layout_hooks();
        }
    }

    /// Entrega a Java todo lo publicado por Rust.
    fn a_java(&mut self) {
        while let Some(u) = self.tree.take_text_input_update() {
            self.java.recibir(u);
        }
    }

    /// Entrega a Rust el comando más antiguo en vuelo.
    fn un_comando(&mut self) -> Option<Disposition> {
        let (evento, base) = self.java.vuelo.pop_front()?;
        let d = self
            .tree
            .apply_text_input_from(&evento, Revision::new(base));
        if d == Disposition::ResyncRequired {
            self.resyncs += 1;
            self.tree.end_text_input(EndReason::Cancelled);
            let _ = self.tree.refresh_text_input_session();
        }
        Some(d)
    }

    fn a_rust(&mut self) {
        while self.un_comando().is_some() {}
    }

    /// Entrega todo en ambos sentidos hasta que no quede nada en vuelo.
    fn reposo(&mut self) {
        for _ in 0..16 {
            self.a_rust();
            self.a_java();
            if self.java.vuelo.is_empty() {
                return;
            }
        }
        panic!("los mensajes no se agotan");
    }

    /// El IME hace `f` y todo se entrega.
    fn ime(&mut self, f: impl FnOnce(&mut Java)) {
        f(&mut self.java);
        self.reposo();
    }

    /// Tecla física. Rust la aplica; Java todavía no se entera.
    fn tecla(&mut self, key: EngineKey, modifiers: KeyModifiers) -> bool {
        let text = match key {
            EngineKey::Character(c) => Some(c),
            _ => None,
        };
        let info = KeyInfo {
            key,
            text,
            modifiers,
        };
        let consumida = route_key(&mut self.tree, &info);
        self.maqueta();
        consumida
    }

    fn tocar(&mut self, en: [f32; 2]) {
        self.tree.invoke_on_click_at(self.campo.id(), en);
        self.maqueta();
    }

    fn mantener(&mut self, en: [f32; 2]) {
        let target = self.campo.id();
        for phase in [LongPressPhase::Started, LongPressPhase::Ended] {
            let info = LongPressInfo {
                phase,
                position: en,
                target,
            };
            self.tree.invoke_on_long_press(target, &info);
        }
        self.maqueta();
    }

    fn letra(&mut self, c: char) {
        assert!(self.tecla(EngineKey::Character(c), NADA));
    }

    fn texto(&self) -> String {
        self.campo.estado().borrow().text().to_owned()
    }

    /// Lo que se ve: texto con la composición, ancla y cursor en `char`.
    fn visto(&self) -> (String, usize, usize) {
        let estado = self.campo.estado();
        let estado = estado.borrow();
        let v = crate::text_composition::EditorView::from_state(&estado);
        let (a, c) = v.selection.unwrap_or((v.caret_char, v.caret_char));
        (v.text, a, c)
    }

    /// En reposo, Java y Rust ven lo mismo, con la misma dirección.
    #[track_caller]
    fn coherente(&mut self) {
        self.reposo();
        let (texto, a, c) = self.visto();
        let corte = |n: usize| n16(&texto.chars().take(n).collect::<String>());
        assert_eq!(self.java.ed.cadena(), texto, "texto de Java y de Rust");
        assert_eq!(
            self.java.ed.sel,
            (corte(a), corte(c)),
            "selección de Java y de Rust sobre {texto:?}"
        );
        assert_eq!(
            self.java.ed.comp.is_some(),
            self.campo
                .estado()
                .borrow()
                .preedit()
                .is_some_and(|p| !p.text.is_empty()),
            "composición de Java y de Rust"
        );
    }

    #[track_caller]
    fn queda(&mut self, texto: &str, cursor: usize) {
        assert_eq!(self.visto(), (texto.to_owned(), cursor, cursor));
        self.coherente();
        assert_eq!(self.resyncs, 0, "sin reiniciar la sesión");
    }
}

/// Punto de la ventana donde un toque deja el cursor en `indice`. Se busca con
/// toques reales en otro editor igual, sin composición.
fn punto(area: bool, texto: &str, indice: usize) -> [f32; 2] {
    let mut b = Banco::nuevo(area, texto);
    (0..2000)
        .map(|x| [x as f32, 14.0])
        .find(|&en| {
            b.tocar(en);
            b.visto().2 == indice
        })
        .expect("hay un punto para cada índice")
}

// ------------------------------------- a: teclado físico y región del IME

/// Cuándo marca la palabra el IME respecto del movimiento.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Marca {
    Nunca,
    Antes,
    Despues,
    AntesYDespues,
}
const MARCAS: [Marca; 4] = [
    Marca::Nunca,
    Marca::Antes,
    Marca::Despues,
    Marca::AntesYDespues,
];

type Paso = (EngineKey, KeyModifiers);

/// Escribe `texto`, aplica `pasos` y después `ultima`, con la región del IME en
/// los cuatro momentos posibles y en los dos editores.
#[track_caller]
fn matriz(texto: &str, pasos: &[Paso], ultima: Paso, esperado: &str, cursor: usize) {
    for area in [false, true] {
        for marca in MARCAS {
            let mut b = Banco::nuevo(area, texto);
            if matches!(marca, Marca::Antes | Marca::AntesYDespues) {
                b.ime(Java::marca_palabra);
            }
            for &(k, m) in pasos {
                assert!(b.tecla(k, m), "{k:?} se consume");
                b.reposo();
                if matches!(marca, Marca::Despues | Marca::AntesYDespues) {
                    b.ime(Java::marca_palabra);
                }
                b.coherente();
            }
            assert!(b.tecla(ultima.0, ultima.1));
            let v = b.visto();
            assert_eq!(
                v,
                (esperado.to_owned(), cursor, cursor),
                "área={area} marca={marca:?}"
            );
            b.queda(esperado, cursor);
            assert!(b.cambios.borrow().len() <= 1, "un cambio, un aviso");
        }
    }
}

use EngineKey::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Backspace, Delete, End, Home};
const X: Paso = (EngineKey::Character('x'), NADA);
const TODO: Paso = (EngineKey::Character('a'), CTRL);

#[test]
fn a01_home_y_escribir() {
    matriz("abcdefgh", &[(Home, NADA)], X, "xabcdefgh", 1);
}

#[test]
fn a02_end_y_escribir() {
    matriz("abcdefgh", &[(Home, NADA), (End, NADA)], X, "abcdefghx", 9);
}

#[test]
fn a03_home_derecha_y_escribir() {
    matriz(
        "abcdefgh",
        &[(Home, NADA), (ArrowRight, NADA)],
        X,
        "axbcdefgh",
        2,
    );
}

#[test]
fn a04_tres_izquierdas_y_escribir() {
    matriz("abcdefgh", &[(ArrowLeft, NADA); 3], X, "abcdexfgh", 6);
}

#[test]
fn a05_shift_izquierda_y_reemplazar() {
    matriz("abcdefgh", &[(ArrowLeft, SHIFT); 2], X, "abcdefx", 7);
}

#[test]
fn a06_shift_derecha_y_reemplazar() {
    let p = [(Home, NADA), (ArrowRight, SHIFT), (ArrowRight, SHIFT)];
    matriz("abcdefgh", &p, X, "xcdefgh", 1);
}

#[test]
fn a07_shift_home_y_reemplazar() {
    matriz("abcdefgh", &[(ArrowLeft, NADA), (Home, SHIFT)], X, "xh", 1);
}

#[test]
fn a08_shift_end_y_reemplazar() {
    let p = [(Home, NADA), (ArrowRight, NADA), (End, SHIFT)];
    matriz("abcdefgh", &p, X, "ax", 2);
}

#[test]
fn a09_ctrl_a_y_reemplazar() {
    matriz("abcdefgh", &[TODO], X, "x", 1);
}

#[test]
fn a10_ctrl_a_y_backspace() {
    matriz("abcdefgh", &[TODO], (Backspace, NADA), "", 0);
}

#[test]
fn a11_ctrl_a_y_delete() {
    matriz("abcdefgh", &[TODO], (Delete, NADA), "", 0);
}

#[test]
fn a12_backspace_despues_de_mover() {
    matriz(
        "abcdefgh",
        &[(ArrowLeft, NADA); 3],
        (Backspace, NADA),
        "abcdfgh",
        4,
    );
}

#[test]
fn a13_delete_despues_de_mover() {
    matriz(
        "abcdefgh",
        &[(ArrowLeft, NADA); 3],
        (Delete, NADA),
        "abcdegh",
        5,
    );
}

#[test]
fn a14_cursor_en_medio_de_la_segunda_palabra() {
    matriz("hola mundo", &[(ArrowLeft, NADA); 2], X, "hola munxdo", 9);
}

#[test]
fn a15_seleccion_que_cruza_la_palabra_marcada() {
    // Selección invertida: medio en la palabra marcada, medio fuera.
    matriz("hola mundo", &[(ArrowLeft, SHIFT); 7], X, "holx", 4);
}

#[test]
fn a16_movimiento_repetido_y_mantenido() {
    let texto = "a".repeat(40);
    matriz(&texto, &[(ArrowLeft, NADA); 60], X, &format!("x{texto}"), 1);
}

#[test]
fn a17_colapsar_una_seleccion_con_las_flechas() {
    let p = [
        (Home, NADA),
        (ArrowRight, SHIFT),
        (ArrowRight, SHIFT),
        (ArrowLeft, NADA),
    ];
    matriz("abcdefgh", &p, X, "xabcdefgh", 1);
    let p = [
        (Home, NADA),
        (ArrowRight, SHIFT),
        (ArrowRight, SHIFT),
        (ArrowRight, NADA),
    ];
    matriz("abcdefgh", &p, X, "abxcdefgh", 3);
}

#[test]
fn a18_el_movimiento_llega_a_java_sin_el_texto() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abcdefgh");
        b.ime(Java::marca_palabra);
        let completos = b.java.completos;
        for k in [Home, ArrowRight, End, ArrowLeft] {
            b.tecla(k, NADA);
            b.reposo();
        }
        assert_eq!(b.java.ed.sel, (7, 7));
        assert_eq!(
            b.java.completos, completos,
            "mover el cursor no manda el texto"
        );
        assert!(
            b.cambios.borrow().is_empty(),
            "mover el cursor no es un cambio"
        );
    }
}

#[test]
fn a19_la_seleccion_invertida_conserva_su_direccion_en_java() {
    for area in [false, true] {
        for marca in [false, true] {
            let mut b = Banco::nuevo(area, "abcdefgh");
            if marca {
                b.ime(Java::marca_palabra);
            }
            b.tecla(ArrowLeft, SHIFT);
            b.tecla(ArrowLeft, SHIFT);
            b.coherente();
            assert_eq!(b.java.ed.sel, (8, 6), "ancla 8, cursor 6");
            // El IME reafirma la región con la selección invertida.
            b.ime(|j| j.region(0, 8));
            b.coherente();
            assert_eq!(b.java.ed.sel, (8, 6));
            assert_eq!(b.resyncs, 0);
            b.letra('x');
            b.queda("abcdefx", 7);
        }
    }
}

#[test]
fn a20_arriba_y_abajo_con_la_palabra_marcada() {
    for marca in MARCAS {
        let mut b = Banco::nuevo(true, "abcd\nabcd\nabcd");
        for (k, c) in [
            (ArrowUp, 9),
            (ArrowUp, 4),
            (ArrowDown, 9),
            (Home, 5),
            (ArrowUp, 0),
        ] {
            if marca != Marca::Nunca {
                b.ime(Java::marca_palabra);
            }
            b.tecla(k, NADA);
            assert_eq!(b.visto().2, c, "{k:?} {marca:?}");
            b.coherente();
        }
        b.letra('x');
        b.queda("xabcd\nabcd\nabcd", 1);
    }
}

#[test]
fn a21_shift_arriba_selecciona_y_se_reemplaza() {
    let mut b = Banco::nuevo(true, "abcd\nabcd");
    b.ime(Java::marca_palabra);
    b.tecla(ArrowUp, SHIFT);
    b.coherente();
    assert_eq!(b.java.ed.sel, (9, 4));
    b.letra('x');
    b.queda("abcdx", 5);
}

#[test]
fn a22_copiar_y_cortar_usan_la_seleccion_que_se_ve() {
    let info = |c| KeyInfo {
        key: EngineKey::Character(c),
        text: Some(c),
        modifiers: CTRL,
    };
    let mut s = TextEditState::with_text("hola mundo");
    s.set_composition((5, 10), "mundo".into(), Some((1, 4)));
    assert_eq!(s.apply_key(&info('c')), EditAction::Copy("und".into()));
    assert!(s.preedit().is_some(), "copiar no toca la composición");
    assert_eq!(s.apply_key(&info('x')), EditAction::Cut("und".into()));
    assert_eq!((s.text(), s.cursor()), ("hola mo", 6));
    // Sin selección visible no se copia ni se corta una vieja.
    let mut s = TextEditState::with_text("hola mundo");
    s.set_selection(0, 4);
    s.set_composition((5, 10), "mundo".into(), Some((2, 2)));
    assert_eq!(s.apply_key(&info('c')), EditAction::None);
    assert_eq!(s.apply_key(&info('x')), EditAction::None);
    assert_eq!(s.text(), "hola mundo");
}

#[test]
fn a23_ctrl_a_ctrl_c_y_ctrl_v_en_java() {
    // Sin portapapeles: la tecla se consume y no cambia nada ni desincroniza.
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abcd");
        b.ime(Java::marca_palabra);
        assert!(b.tecla(TODO.0, CTRL));
        b.coherente();
        assert_eq!(b.java.ed.sel, (0, 4));
        assert!(b.tecla(EngineKey::Character('c'), CTRL));
        assert!(b.tecla(EngineKey::Character('v'), CTRL));
        b.coherente();
        assert_eq!(b.texto(), "abcd");
    }
}

#[test]
fn a24_ctrl_flechas_sin_implementar_no_desincronizan() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "hola mundo");
        b.ime(Java::marca_palabra);
        for k in [ArrowLeft, ArrowRight] {
            assert!(!b.tecla(k, CTRL), "Ctrl+flecha no está implementado");
        }
        b.coherente();
        b.letra('x');
        b.queda("hola mundox", 11);
    }
}

#[test]
fn a25_undo_y_redo_sin_implementar_no_escriben() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "hola");
        b.ime(Java::marca_palabra);
        assert!(!b.tecla(EngineKey::Character('z'), CTRL));
        assert!(!b.tecla(EngineKey::Character('y'), CTRL));
        b.queda("hola", 4);
    }
}

#[test]
fn a26_tocar_con_la_palabra_marcada_mueve_el_cursor() {
    for area in [false, true] {
        for indice in [0, 2, 5, 7, 10] {
            let en = punto(area, "hola mundo", indice);
            let mut b = Banco::nuevo(area, "hola mundo");
            b.ime(Java::marca_palabra);
            b.tocar(en);
            b.reposo();
            b.queda("hola mundo", indice);
            b.ime(Java::marca_palabra);
            b.letra('x');
            let (i, f) = "hola mundo".split_at(indice);
            b.queda(&format!("{i}x{f}"), indice + 1);
        }
    }
}

/// Texto escrito con el IME y todavía sin confirmar: tocarlo tampoco lo pierde.
#[test]
fn a29_tocar_lo_que_se_esta_componiendo() {
    for area in [false, true] {
        for indice in [0, 2, 4] {
            let en = punto(area, "hola", indice);
            let mut b = Banco::nuevo(area, "");
            b.ime(|j| j.componer("hola"));
            b.tocar(en);
            b.reposo();
            assert_eq!(b.visto(), ("hola".to_owned(), indice, indice));
            b.coherente();
            b.ime(Java::marca_palabra);
            b.letra('x');
            let (i, f) = "hola".split_at(indice);
            b.queda(&format!("{i}x{f}"), indice + 1);
        }
    }
}

/// En Android, tocar el editor ya enfocado reabre la conexión del IME. Lo que
/// se estaba componiendo queda escrito, con una sola notificación.
#[test]
fn a30_reabrir_la_conexion_confirma_lo_compuesto() {
    for area in [false, true] {
        for indice in [0, 2, 4] {
            let en = punto(area, "hola", indice);
            let mut b = Banco::nuevo(area, "");
            b.ime(|j| j.componer("hola"));
            b.tocar(en);
            let _ = b.tree.refresh_text_input_session();
            b.a_java();
            assert_eq!(*b.cambios.borrow(), ["hola"]);
            assert_eq!(b.texto(), "hola");
            b.queda("hola", indice);
            b.ime(|j| j.confirmar("s"));
            let (i, f) = "hola".split_at(indice);
            b.queda(&format!("{i}s{f}"), indice + 1);
        }
        // Cancelar sigue descartando.
        let mut b = Banco::nuevo(area, "ab");
        b.ime(|j| j.componer("hola"));
        b.tree.end_text_input(EndReason::Cancelled);
        assert_eq!(b.texto(), "ab");
        assert!(b.cambios.borrow().is_empty());
    }
}

/// `setComposingRegion` sobre otra región la reemplaza, sin sesión nueva,
/// también si cae dentro de la anterior o la pisa en parte.
#[test]
fn b19_marcar_de_nuevo_reemplaza_la_marca() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "hola mundo");
        let regiones = [(5, 10), (5, 10), (0, 4), (6, 8), (0, 10), (0, 4), (2, 8)];
        for (i, f) in regiones {
            b.ime(|j| j.region(i, f));
            assert_eq!(b.java.ed.comp, Some((i, f)));
            b.coherente();
            assert_eq!(b.resyncs, 0, "región {i}..{f}");
        }
        b.letra('x');
        b.queda("hola mundox", 11);
    }
}

#[test]
fn a27_seleccionar_con_teclado_y_seguir_con_el_dedo() {
    for area in [false, true] {
        for indice in [2, 7] {
            let en = punto(area, "hola mundo", indice);
            let mut b = Banco::nuevo(area, "hola mundo");
            b.ime(Java::marca_palabra);
            b.tecla(EngineKey::Home, SHIFT);
            assert_eq!(b.visto(), ("hola mundo".to_owned(), 10, 0));
            b.reposo();
            b.tocar(en);
            b.queda("hola mundo", indice);
            b.ime(Java::marca_palabra);
            b.tecla(ArrowRight, SHIFT);
            assert_eq!(b.visto(), ("hola mundo".to_owned(), indice, indice + 1));
            b.coherente();
        }
    }
}

#[test]
fn a28_seleccionar_con_el_dedo_y_seguir_con_teclado() {
    for area in [false, true] {
        for marcada in [false, true] {
            let en = punto(area, "hola mundo", 7);
            let mut b = Banco::nuevo(area, "hola mundo");
            if marcada {
                b.ime(Java::marca_palabra);
            }
            b.mantener(en);
            b.reposo();
            assert_eq!(b.visto(), ("hola mundo".to_owned(), 5, 10));
            b.coherente();
            b.tecla(ArrowLeft, SHIFT);
            assert_eq!(b.visto(), ("hola mundo".to_owned(), 5, 9));
            b.coherente();
            b.letra('x');
            b.queda("hola xo", 6);
        }
    }
}

// ------------------------------------------------- b: composición activa

#[test]
fn b01_mover_con_texto_compuesto_lo_confirma_donde_esta() {
    for area in [false, true] {
        for (k, c) in [(Home, 0), (ArrowLeft, 7), (End, 8), (ArrowRight, 8)] {
            let mut b = Banco::nuevo(area, "hola ");
            b.ime(|j| j.componer("mun"));
            assert_eq!(b.texto(), "hola ", "lo compuesto no está confirmado");
            b.tecla(k, NADA);
            assert_eq!(b.cambios.borrow().as_slice(), ["hola mun"], "un aviso");
            b.queda("hola mun", c);
        }
    }
}

#[test]
fn b02_escribir_en_medio_de_lo_compuesto() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "hola ");
        b.ime(|j| j.componer("mundo"));
        b.ime(|j| j.seleccionar(7, 7));
        b.letra('x');
        assert_eq!(b.cambios.borrow().as_slice(), ["hola muxndo"], "un aviso");
        b.queda("hola muxndo", 8);
    }
}

#[test]
fn b03_backspace_y_delete_con_texto_compuesto() {
    for area in [false, true] {
        for (k, esperado, c) in [(Backspace, "hola mndo", 6), (Delete, "hola mudo", 7)] {
            let mut b = Banco::nuevo(area, "hola ");
            b.ime(|j| j.componer("mundo"));
            b.ime(|j| j.seleccionar(7, 7));
            b.tecla(k, NADA);
            assert_eq!(b.cambios.borrow().as_slice(), [esperado]);
            b.queda(esperado, c);
        }
    }
}

#[test]
fn b04_reemplazar_una_parte_de_lo_compuesto() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "");
        b.ime(|j| j.componer("mundo"));
        b.ime(|j| j.seleccionar(1, 4));
        b.letra('x');
        b.queda("mxo", 2);
    }
}

#[test]
fn b05_ctrl_a_con_texto_compuesto() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "hola ");
        b.ime(|j| j.componer("mundo"));
        b.tecla(TODO.0, CTRL);
        b.coherente();
        assert_eq!(b.java.ed.sel, (0, 10));
        b.letra('x');
        b.queda("x", 1);
    }
}

#[test]
fn b06_enter_en_un_area_parte_la_linea_en_el_cursor() {
    let mut b = Banco::nuevo(true, "hola mundo");
    b.tecla(ArrowLeft, NADA);
    b.tecla(ArrowLeft, NADA);
    b.reposo();
    b.ime(Java::marca_palabra);
    b.tecla(EngineKey::Enter, NADA);
    b.queda("hola mun\ndo", 9);
}

#[test]
fn b07_enter_interceptado_recibe_el_cursor_que_se_ve() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "hola mundo");
        let visto = Rc::new(RefCell::new(None));
        let anota = Rc::clone(&visto);
        let intercepta: crate::text_field::EnterInterceptor = Box::new(move |_, s| {
            *anota.borrow_mut() = Some((s.text.clone(), s.caret));
            true
        });
        match &b.campo {
            Campo::Linea(c) => c.set_on_enter_intercept(Some(intercepta)),
            Campo::Area(c) => c.set_on_enter_intercept(Some(intercepta)),
        }
        b.tecla(ArrowLeft, NADA);
        b.tecla(ArrowLeft, NADA);
        b.reposo();
        b.ime(Java::marca_palabra);
        // En Android el Enter del IME llega como acción.
        if area {
            b.tecla(EngineKey::Enter, NADA);
        } else {
            b.ime(|j| j.accion(TextInputAction::Done));
        }
        assert_eq!(*visto.borrow(), Some(("hola mundo".to_owned(), 8)));
        b.coherente();
    }
}

#[test]
fn b08_la_autocorreccion_sigue_funcionando() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "");
        for s in ["h", "hl", "hla"] {
            b.ime(|j| j.componer(s));
        }
        b.ime(|j| j.confirmar("hola"));
        b.ime(|j| j.confirmar(" "));
        b.queda("hola ", 5);
        // Y al volver sobre la palabra con el teclado físico, también.
        b.tecla(Home, NADA);
        b.reposo();
        b.ime(Java::marca_palabra);
        b.ime(|j| j.confirmar("Hola"));
        b.queda("Hola ", 4);
    }
}

#[test]
fn b09_sustituir_y_cancelar_la_composicion() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "ab");
        b.ime(|j| j.componer("xyz"));
        b.ime(|j| j.componer("w"));
        b.coherente();
        assert_eq!(b.visto().0, "abw");
        b.ime(|j| j.componer(""));
        b.queda("ab", 2);
        assert!(b.cambios.borrow().is_empty(), "cancelar no deja cambios");
    }
}

#[test]
fn b10_terminar_la_composicion_conserva_el_cursor() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abcdefgh");
        b.tecla(Home, NADA);
        b.reposo();
        b.ime(Java::marca_palabra);
        b.ime(Java::terminar);
        b.queda("abcdefgh", 0);
        b.letra('x');
        b.queda("xabcdefgh", 1);
    }
}

#[test]
fn b11_escribir_con_el_ime_despues_de_mover_con_teclado() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abcd efgh");
        b.tecla(Home, NADA);
        b.reposo();
        b.ime(|j| j.componer("Z"));
        b.ime(|j| j.componer("Zy"));
        b.ime(|j| j.confirmar("Zy"));
        b.queda("Zyabcd efgh", 2);
    }
}

#[test]
fn b12_intercalar_teclado_fisico_e_ime() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "");
        b.ime(|j| j.componer("ho"));
        b.letra('l');
        b.reposo();
        b.ime(|j| j.confirmar("a"));
        b.tecla(Home, NADA);
        b.reposo();
        b.ime(Java::marca_palabra);
        b.letra('¡');
        b.reposo();
        b.ime(|j| j.confirmar("¡"));
        b.queda("¡¡hola", 2);
    }
}

#[test]
fn b13_perder_el_foco_confirma_sin_mover_el_cursor() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abcdefgh");
        b.tecla(Home, NADA);
        b.tecla(ArrowRight, NADA);
        b.reposo();
        b.ime(Java::marca_palabra);
        b.tree.set_focus(None);
        assert_eq!(b.texto(), "abcdefgh");
        assert_eq!(b.campo.estado().borrow().cursor(), 1);
        b.tree.set_focus(Some(b.campo.id()));
        b.a_java();
        b.letra('x');
        b.queda("axbcdefgh", 2);
    }
}

#[test]
fn b14_perder_el_foco_con_texto_compuesto_no_lo_pierde() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "hola ");
        b.ime(|j| j.componer("mundo"));
        b.tree.set_focus(None);
        assert_eq!(b.texto(), "hola mundo");
        assert_eq!(b.cambios.borrow().as_slice(), ["hola mundo"]);
    }
}

#[test]
fn b15_backspace_al_principio_con_la_palabra_marcada() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "hola");
        let veces = Rc::new(RefCell::new(0));
        let anota = Rc::clone(&veces);
        let une: crate::text_field::BackspaceAtStartHandler =
            Box::new(move |_, s| *anota.borrow_mut() += 1 + s.caret);
        match &b.campo {
            Campo::Linea(c) => c.set_on_backspace_at_start(Some(une)),
            Campo::Area(c) => c.set_on_backspace_at_start(Some(une)),
        }
        b.tecla(Home, NADA);
        b.reposo();
        b.ime(Java::marca_palabra);
        assert!(b.tecla(Backspace, NADA));
        assert_eq!(*veces.borrow(), 1, "el bloque se une con el anterior");
        b.queda("hola", 0);
    }
}

#[test]
fn b16_la_composicion_de_escritorio_no_cambia() {
    // Sin rango explícito (winit en escritorio) la tecla confirma al final.
    let mut s = TextEditState::with_text("ab");
    s.set_preedit("nihao".into(), Some((0, 0)));
    let x = KeyInfo {
        key: EngineKey::Character('x'),
        text: Some('x'),
        modifiers: NADA,
    };
    s.apply_key(&x);
    assert_eq!((s.text(), s.cursor()), ("abnihaox", 8));
}

#[test]
fn b17_terminar_en_el_lugar_respeta_el_filtro() {
    let mut s = TextEditState::with_text("1");
    s.set_input_filter(InputFilter::Digits);
    s.set_composition((1, 1), "2a3b4".into(), Some((3, 3)));
    let izquierda = KeyInfo {
        key: ArrowLeft,
        text: None,
        modifiers: NADA,
    };
    s.apply_key(&izquierda);
    // Visible: 1|2a3|b4. Confirmado: 1234 con el cursor detrás del 3, y ←.
    assert_eq!((s.text(), s.cursor()), ("1234", 2));
}

#[test]
fn b18_campos_con_filtro_no_se_desincronizan() {
    let mut b = Banco::con(false, "12", InputFilter::Digits);
    b.ime(|j| j.confirmar("a"));
    b.coherente();
    b.ime(|j| j.confirmar("3"));
    b.tecla(Home, NADA);
    b.reposo();
    b.ime(|j| j.confirmar("9"));
    b.queda("9123", 1);
}

// ----------------------------------------- c: mensajes atrasados y carreras

#[test]
fn c01_un_comando_viejo_no_pisa_el_movimiento() {
    for area in [false, true] {
        for n in 0..4 {
            let mut b = Banco::nuevo(area, "abcdefgh");
            // El IME emite con el cursor viejo; Rust ya movió el cursor.
            match n {
                0 => b.java.marca_palabra(),
                1 => b.java.seleccionar(8, 8),
                2 => b.java.terminar(),
                _ => {
                    b.java.marca_palabra();
                    b.java.terminar();
                    b.java.seleccionar(8, 8);
                }
            }
            b.tecla(Home, NADA);
            b.reposo();
            assert_eq!(b.visto().2, 0, "Home sobrevive al comando {n}");
            b.coherente();
            b.letra('x');
            b.queda("xabcdefgh", 1);
        }
    }
}

#[test]
fn c02_una_letra_del_ime_en_vuelo_no_se_pierde() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abc");
        b.java.confirmar("d");
        b.tecla(Home, NADA);
        b.reposo();
        // Se escribió antes de Home: va donde estaba el cursor.
        b.queda("abcd", 0);
        b.letra('x');
        b.queda("xabcd", 1);
    }
}

#[test]
fn c03_texto_compuesto_en_vuelo_al_mover_el_cursor() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "");
        b.ime(|j| j.componer("ho"));
        b.java.componer("hol");
        b.java.componer("hola");
        b.tecla(Home, NADA);
        b.reposo();
        assert_eq!(b.visto(), ("hola".to_owned(), 0, 0));
        b.coherente();
        assert_eq!(b.resyncs, 0);
        b.letra('x');
        b.queda("xhola", 1);
    }
}

#[test]
fn c04_letra_fisica_y_letra_del_ime_a_la_vez() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abc");
        b.java.confirmar("d");
        b.letra('x');
        b.reposo();
        let (texto, a, c) = b.visto();
        assert_eq!((texto.as_str(), a, c), ("abcdx", 5, 5), "ninguna se pierde");
        b.queda("abcdx", 5);
    }
}

#[test]
fn c05_composicion_en_vuelo_y_letra_fisica() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "");
        b.ime(|j| j.componer("ho"));
        b.java.componer("hol");
        b.letra('x');
        b.reposo();
        b.coherente();
        assert_eq!(b.visto().0, "holx");
        assert_eq!(b.resyncs, 0);
        // Sigue siendo la composición del IME: lo próximo la reemplaza.
        b.ime(|j| j.componer("hola"));
        assert_eq!(b.visto().0, "holax");
        b.ime(Java::terminar);
        assert_eq!(b.texto(), "holax");
        b.coherente();
    }
}

#[test]
fn c06_dos_y_cinco_movimientos_antes_de_la_confirmacion() {
    for area in [false, true] {
        for n in [2, 5] {
            let mut b = Banco::nuevo(area, "abcdefgh");
            b.java.marca_palabra();
            for _ in 0..n {
                b.tecla(ArrowLeft, NADA);
            }
            b.reposo();
            assert_eq!(b.visto().2, 8 - n);
            b.coherente();
            assert_eq!(b.resyncs, 0);
        }
    }
}

#[test]
fn c07_comandos_intercalados_con_cinco_movimientos() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abcdefgh");
        for i in 0..5 {
            b.java.marca_palabra();
            b.tecla(ArrowLeft, NADA);
            if i % 2 == 0 {
                b.un_comando();
            } else {
                b.a_java();
            }
        }
        b.reposo();
        b.queda("abcdefgh", 3);
    }
}

#[test]
fn c08_un_snapshot_rust_viejo_no_pisa_la_edicion_de_java() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abc");
        b.tecla(ArrowLeft, NADA);
        // Rust publicó el movimiento; antes de recibirlo, Java escribe.
        b.java.confirmar("d");
        b.a_java();
        assert_eq!(b.java.ed.cadena(), "abcd", "Java no retrocede");
        b.reposo();
        b.queda("abcd", 2);
    }
}

#[test]
fn c09_texto_aparcado_en_java_y_movimiento_posterior() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "");
        // Dos comandos seguidos: el eco del primero queda aparcado en Java.
        b.java.confirmar("ab");
        b.java.marca_palabra();
        b.un_comando();
        b.a_java();
        assert!(b.java.aparcado.is_some());
        b.a_rust();
        b.a_java();
        // Home llega sin texto: Java no lo puede ignorar.
        b.tecla(Home, NADA);
        b.a_java();
        assert_eq!(b.java.ed.sel, (0, 0));
        b.ime(|j| {
            j.terminar();
            j.confirmar("x");
        });
        b.queda("xab", 1);
    }
}

#[test]
fn c10_borrar_en_vuelo_y_escribir_en_otro_sitio() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abcd");
        b.java.borrar_antes(1);
        b.tecla(Home, NADA);
        b.letra('x');
        b.reposo();
        b.queda("xabc", 1);
    }
}

#[test]
fn c11_seleccion_tactil_con_una_letra_en_vuelo() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "hola mundo");
        b.java.confirmar("s");
        match &b.campo {
            Campo::Linea(c) => c.set_selection(&mut b.tree, 5, 10),
            Campo::Area(c) => c.set_selection(&mut b.tree, 5, 10),
        };
        b.reposo();
        assert_eq!(b.visto(), ("hola mundos".to_owned(), 5, 10));
        b.coherente();
        assert_eq!(b.resyncs, 0);
    }
}

#[test]
fn c12_texto_puesto_por_la_app_con_comandos_en_vuelo() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abc");
        b.java.marca_palabra();
        b.java.confirmar("abcd");
        match &b.campo {
            Campo::Linea(c) => c.set_value(&mut b.tree, "nuevo"),
            Campo::Area(c) => c.set_value(&mut b.tree, "nuevo"),
        }
        b.reposo();
        b.coherente();
        assert!(b.texto().starts_with("nuevo"), "{:?}", b.texto());
        assert_eq!(b.resyncs, 0);
    }
}

#[test]
fn c13_comandos_duplicados_y_de_otra_sesion() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abc");
        b.java.confirmar("d");
        let repetido = b.java.vuelo[0].clone();
        b.reposo();
        b.java.vuelo.push_back(repetido.clone());
        assert_eq!(b.un_comando(), Some(Disposition::StaleSession));
        b.queda("abcd", 4);
        // Cambia la sesión: lo que quedó en vuelo es de la anterior.
        b.java.confirmar("e");
        let _ = b.tree.refresh_text_input_session();
        assert_eq!(b.un_comando(), Some(Disposition::StaleSession));
        b.a_java();
        b.queda("abcd", 4);
    }
}

#[test]
fn c14_un_comando_no_llega_al_editor_equivocado() {
    let mut b = Banco::nuevo(false, "uno");
    let otro = linea(&mut b.tree, b.raiz, InputFilter::None);
    otro.set_value(&mut b.tree, "dos");
    otro.set_on_change(None);
    b.maqueta();
    b.java.confirmar("X");
    b.java.marca_palabra();
    b.tree.set_focus(Some(otro.widget()));
    b.a_rust();
    assert_eq!((b.texto().as_str(), otro.text().as_str()), ("uno", "dos"));
    b.a_java();
    b.java.confirmar("Y");
    b.a_rust();
    assert_eq!((b.texto().as_str(), otro.text().as_str()), ("uno", "dosY"));
}

#[test]
fn c15_desmontar_con_comandos_pendientes() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abc");
        b.java.confirmar("d");
        b.java.marca_palabra();
        let id = b.campo.id();
        b.tree.remove(id);
        assert_eq!(b.un_comando(), Some(Disposition::StaleSession));
        assert_eq!(b.un_comando(), Some(Disposition::StaleSession));
        b.a_java();
        assert_eq!(b.java.sesion, None);
    }
}

/// Lo que Rust recuerda para Java muere con la sesión: puede ser una clave.
#[test]
fn c22_el_texto_no_sobrevive_a_la_sesion() {
    for area in [false, true] {
        for desmontar in [false, true] {
            let mut b = Banco::nuevo(area, "secreta");
            assert!(b.tree.text_input_mirror_has("secreta"));
            if desmontar {
                let id = b.campo.id();
                b.tree.remove(id);
            } else {
                b.tree.set_focus(None);
            }
            assert!(b.tree.text_input_mirror_has(""));
        }
    }
}

#[test]
fn c16_reabrir_la_conexion_con_mensajes_pendientes() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abc");
        b.tecla(Home, NADA);
        b.java.marca_palabra();
        // Suspender y volver: sesión nueva, misma edición.
        let _ = b.tree.refresh_text_input_session();
        b.a_rust();
        b.a_java();
        assert_eq!(b.java.ed.sel, (0, 0));
        b.letra('x');
        b.queda("xabc", 1);
    }
}

#[test]
fn c17_un_lote_del_ime_entre_dos_movimientos() {
    // beginBatchEdit … endBatchEdit: varios comandos seguidos.
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "hola mundo");
        b.tecla(ArrowLeft, NADA);
        b.reposo();
        b.java.region(5, 10);
        b.java.confirmar("Mundo");
        b.java.confirmar("!");
        b.tecla(Home, NADA);
        b.reposo();
        b.queda("hola Mundo!", 0);
    }
}

#[test]
fn c18_enter_del_ime_en_vuelo_en_un_area() {
    let mut b = Banco::nuevo(true, "ab");
    b.java.confirmar("\n");
    b.tecla(Home, NADA);
    b.reposo();
    b.queda("ab\n", 0);
}

#[test]
fn c19_mascara_en_vuelo() {
    // La app reescribe lo que llega: Java debe terminar con el texto final.
    let mut b = Banco::con(false, "", InputFilter::Digits);
    for s in ["1", "x", "2", "y", "3"] {
        b.java.confirmar(s);
    }
    b.reposo();
    b.queda("123", 3);
}

/// Lo que el filtro quita de un texto atrasado no corre el cursor de detrás.
#[test]
fn c23_texto_filtrado_en_vuelo_y_cursor_detras() {
    let mut b = Banco::con(false, "56789", InputFilter::Digits);
    b.tecla(Home, NADA);
    b.reposo();
    b.java.confirmar("1a2b");
    for _ in 0..3 {
        b.tecla(ArrowRight, NADA);
    }
    b.reposo();
    b.queda("1256789", 5);
    b.letra('0');
    b.queda("12567089", 6);
}

#[test]
fn c20_sin_base_conocida_no_hay_corrupcion() {
    // Un comando con una base que Rust ya olvidó no se aplica a ciegas.
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "a");
        b.java.confirmar("Z");
        for _ in 0..200 {
            b.letra('b');
        }
        b.reposo();
        b.coherente();
        let t = b.texto();
        assert_eq!(t.matches('b').count(), 200);
        assert!(t.starts_with('a'));
    }
}

#[test]
fn c21_conexion_cerrada_y_teclado_oculto() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "abcd");
        b.ime(Java::marca_palabra);
        // Teclado oculto con la conexión viva: el IME termina la composición.
        b.ime(Java::terminar);
        b.tecla(Home, NADA);
        b.letra('x');
        b.queda("xabcd", 1);
        // Conexión cerrada: los mensajes ya no llegan y el editor sigue.
        b.java.sesion = None;
        b.tecla(End, NADA);
        b.letra('y');
        b.a_java();
        assert_eq!(b.texto(), "xabcdy");
    }
}

// ------------------------------------------------------------ d: Unicode

/// Muestras formadas por grafemas que no se unen con sus vecinos.
const MUESTRAS: [&[&str]; 9] = [
    &["a", "b", "c", "d"],
    &["á", "é", "í", "ó", "ú"],
    &["ñ", "Ñ", "ü"],
    &["e\u{301}", "n\u{303}", "o\u{308}"],
    &["🙂", "🎉", "❤\u{fe0f}"],
    &["👍🏽", "👋🏿"],
    &["👨‍👩‍👧", "🏳\u{fe0f}‍🌈"],
    &["🇦🇷", "🇪🇸"],
    &["𝄞", "𐐷", "م", "ر"],
];

#[test]
fn d01_mover_y_borrar_respeta_los_grafemas() {
    for area in [false, true] {
        for grafemas in MUESTRAS {
            for marca in [false, true] {
                let texto = grafemas.concat();
                let mut b = Banco::nuevo(area, &texto);
                let marcar = |b: &mut Banco| {
                    if marca {
                        b.ime(Java::marca_palabra);
                    }
                };
                marcar(&mut b);
                b.tecla(ArrowLeft, NADA);
                b.coherente();
                marcar(&mut b);
                b.letra('x');
                let ultimo = grafemas.len() - 1;
                let esperado = format!("{}x{}", grafemas[..ultimo].concat(), grafemas[ultimo]);
                assert_eq!(b.texto(), esperado, "marca={marca}");
                b.coherente();
                marcar(&mut b);
                b.tecla(Delete, NADA);
                b.coherente();
                marcar(&mut b);
                b.tecla(Backspace, NADA);
                b.tecla(Backspace, NADA);
                assert_eq!(b.texto(), grafemas[..ultimo - 1].concat());
                b.coherente();
                assert_eq!(b.resyncs, 0);
            }
        }
    }
}

#[test]
fn d02_seleccion_invertida_sobre_cada_alfabeto() {
    for area in [false, true] {
        for grafemas in MUESTRAS {
            let texto = grafemas.concat();
            let mut b = Banco::nuevo(area, &texto);
            b.ime(Java::marca_palabra);
            b.tecla(ArrowLeft, SHIFT);
            b.coherente();
            let (a, c) = b.java.ed.sel;
            assert_eq!((a, a - c), (n16(&texto), n16(grafemas.last().unwrap())));
        }
    }
}

#[test]
fn d03_texto_mixto_izquierda_derecha() {
    for area in [false, true] {
        let mut b = Banco::nuevo(area, "hola مرحبا fin");
        b.ime(Java::marca_palabra);
        for _ in 0..6 {
            b.tecla(ArrowLeft, NADA);
            b.reposo();
            b.ime(Java::marca_palabra);
            b.coherente();
        }
        b.letra('x');
        // Orden lógico: seis grafemas antes del final.
        b.queda("hola مرحxبا fin", 9);
    }
}

#[test]
fn d04_lineas_vacias() {
    let mut b = Banco::nuevo(true, "ab\n\n\ncd");
    for (k, c) in [
        (Home, 5),
        (ArrowUp, 4),
        (Home, 4),
        (End, 4),
        (ArrowUp, 3),
        (ArrowUp, 0),
    ] {
        b.ime(Java::marca_palabra);
        b.tecla(k, NADA);
        assert_eq!(b.visto().2, c, "{k:?}");
        b.coherente();
    }
}

#[test]
fn d05_textos_largos() {
    for (area, n) in [(false, 10_000), (true, 10_000), (true, 100_000)] {
        let linea = "ñandú 🙂 abc";
        let mut texto = String::new();
        while texto.chars().count() < n {
            texto.push_str(linea);
            texto.push(if area { '\n' } else { ' ' });
        }
        texto.push_str("fin");
        let largo = texto.chars().count();
        let mut b = Banco::nuevo(area, &texto);
        b.ime(Java::marca_palabra);
        b.tecla(Home, NADA);
        b.reposo();
        b.ime(Java::marca_palabra);
        b.letra('x');
        let c = if area { largo - 3 } else { 0 };
        b.coherente();
        assert_eq!(b.visto().2, c + 1);
        assert_eq!(b.texto().chars().nth(c), Some('x'));
        assert_eq!(b.resyncs, 0);
    }
}

// ------------------------------------------------------ e: generativas

/// Generador congruencial: misma semilla, misma secuencia.
struct Azar(u64);

impl Azar {
    fn n(&mut self, max: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % max
    }
}

/// Modelo de referencia: grafemas, ancla, cursor y región compuesta.
#[derive(Default, Clone, Debug)]
struct Modelo {
    t: Vec<&'static str>,
    a: usize,
    c: usize,
    comp: Option<(usize, usize)>,
}

const ALFABETO: [&str; 18] = [
    "a",
    "b",
    "c",
    " ",
    "z",
    "1",
    "á",
    "ñ",
    "Ñ",
    "e\u{301}",
    "🙂",
    "👍🏽",
    "👨‍👩‍👧",
    "🇪🇸",
    "𝄞",
    "م",
    ".",
    " ",
];

impl Modelo {
    fn orden(&self) -> (usize, usize) {
        (self.a.min(self.c), self.a.max(self.c))
    }

    fn ir(&mut self, c: usize, extiende: bool) {
        self.c = c;
        if !extiende {
            self.a = c;
        }
    }

    fn meter(&mut self, (i, f): (usize, usize), g: &[&'static str]) {
        self.t.splice(i..f, g.iter().copied());
        self.ir(i + g.len(), false);
    }

    fn corte(&self, n: usize) -> usize {
        self.t[..n].iter().map(|g| g.chars().count()).sum()
    }

    fn corte16(&self, n: usize) -> u32 {
        self.t[..n].iter().map(|g| n16(g)).sum()
    }

    fn renglon(&self) -> (usize, usize) {
        let i = self.t[..self.c]
            .iter()
            .rposition(|g| *g == "\n")
            .map_or(0, |p| p + 1);
        let f = self.t[self.c..]
            .iter()
            .position(|g| *g == "\n")
            .map_or(self.t.len(), |p| self.c + p);
        (i, f)
    }
}

/// Grafema al azar. El árabe queda fuera del área: Home en la línea vacía que
/// sigue a un párrafo de derecha a izquierda salta a la anterior, un defecto del
/// layout ajeno al cursor del IME.
fn grafema(z: &mut Azar, area: bool) -> &'static str {
    match ALFABETO[z.n(18)] {
        "م" if area => "e",
        g => g,
    }
}

/// Una operación al azar en el editor y en el modelo.
fn operacion(z: &mut Azar, b: &mut Banco, m: &mut Modelo, area: bool) -> String {
    let (i, f) = m.orden();
    let ext = z.n(3) == 0;
    let mods = if ext { SHIFT } else { NADA };
    let n = z.n(24);
    let nombre = format!("{n}{}", if ext { "s" } else { "" });
    match n {
        0..=3 => {
            m.comp = None;
            let c = if i != f && !ext {
                i
            } else {
                m.c.saturating_sub(1)
            };
            m.ir(c, ext);
            b.tecla(ArrowLeft, mods);
        }
        4..=6 => {
            m.comp = None;
            let c = if i != f && !ext {
                f
            } else {
                (m.c + 1).min(m.t.len())
            };
            m.ir(c, ext);
            b.tecla(ArrowRight, mods);
        }
        7 => {
            m.comp = None;
            m.ir(m.renglon().0, ext);
            b.tecla(Home, mods);
        }
        8 => {
            m.comp = None;
            m.ir(m.renglon().1, ext);
            b.tecla(End, mods);
        }
        9 if z.n(4) == 0 => {
            m.comp = None;
            m.a = 0;
            m.c = m.t.len();
            b.tecla(TODO.0, CTRL);
        }
        10 => {
            m.comp = None;
            m.meter(
                if i == f {
                    (i.saturating_sub(1), f)
                } else {
                    (i, f)
                },
                &[],
            );
            b.tecla(Backspace, NADA);
        }
        11 => {
            m.comp = None;
            m.meter(
                if i == f {
                    (i, (f + 1).min(m.t.len()))
                } else {
                    (i, f)
                },
                &[],
            );
            b.tecla(Delete, NADA);
        }
        12 if area => {
            m.comp = None;
            m.meter((i, f), &["\n"]);
            b.tecla(EngineKey::Enter, NADA);
        }
        12..=15 => {
            // Solo letras de un `char`: es lo que entrega una tecla.
            let g = ALFABETO[z.n(9)];
            m.comp = None;
            m.meter((i, f), &[g]);
            b.tecla(EngineKey::Character(g.chars().next().unwrap()), NADA);
        }
        16 | 17 => {
            let g: Vec<_> = (0..1 + z.n(3)).map(|_| grafema(z, area)).collect();
            let donde = m.comp.unwrap_or((i, f));
            m.meter(donde, &g);
            m.comp = Some((donde.0, donde.0 + g.len()));
            b.ime(|j| j.componer(&g.concat()));
        }
        18 | 19 => {
            let g = grafema(z, area);
            let donde = m.comp.take().unwrap_or((i, f));
            m.meter(donde, &[g]);
            b.ime(|j| j.confirmar(g));
        }
        20 => {
            m.comp = None;
            b.ime(Java::terminar);
        }
        21 if m.comp.is_none() && !m.t.is_empty() => {
            let p = z.n(m.t.len());
            let q = p + 1 + z.n(m.t.len() - p);
            m.comp = Some((p, q));
            let (p, q) = (m.corte16(p), m.corte16(q));
            b.ime(|j| j.region(p, q));
        }
        22 if m.comp.is_none() => {
            m.a = z.n(m.t.len() + 1);
            m.c = z.n(m.t.len() + 1);
            let (p, q) = (m.corte16(m.a), m.corte16(m.c));
            b.ime(|j| j.seleccionar(p, q));
        }
        23 if m.comp.is_none() && i == f && i > 0 => {
            let largo = n16(m.t[i - 1]);
            m.meter((i - 1, i), &[]);
            b.ime(|j| j.borrar_antes(largo));
        }
        _ => {}
    }
    nombre
}

fn ops(por_defecto: usize) -> usize {
    std::env::var("P081_OPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(por_defecto)
}

fn semillas() -> std::ops::Range<u64> {
    let desde = std::env::var("P081_SEMILLA")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    desde..desde + 4
}

fn contra_el_modelo(area: bool) {
    for semilla in semillas() {
        let mut z = Azar(semilla);
        let mut hechas = Vec::new();
        let total = ops(1_000) / 8;
        while hechas.len() < total {
            let mut b = Banco::nuevo(area, "");
            let mut m = Modelo::default();
            hechas.push("nuevo".to_owned());
            for _ in 0..250 {
                hechas.push(operacion(&mut z, &mut b, &mut m, area));
                b.reposo();
                let esperado = (m.t.concat(), m.corte(m.a), m.corte(m.c));
                let visto = b.visto();
                if visto != esperado || b.resyncs > 0 || m.t.len() > 60 {
                    let desde = hechas.iter().rposition(|h| h == "nuevo").unwrap();
                    assert!(
                        visto == esperado && b.resyncs == 0,
                        "semilla {semilla} área {area}: {visto:?} y no {esperado:?} tras {:?}",
                        &hechas[desde..]
                    );
                    break;
                }
                b.coherente();
            }
        }
    }
}

#[test]
fn e01_un_renglon_contra_el_modelo() {
    contra_el_modelo(false);
}

#[test]
fn e02_un_area_contra_el_modelo() {
    contra_el_modelo(true);
}

/// Entregas en cualquier orden: al llegar al reposo Java y Rust coinciden, la
/// sesión no se reinicia y cada letra escrita está exactamente una vez.
fn carreras(area: bool) {
    for semilla in semillas() {
        let mut z = Azar(semilla.wrapping_mul(7_919));
        for ronda in 0..(ops(1_000) / 320).max(1) {
            let mut b = Banco::nuevo(area, "");
            let mut hechas = Vec::new();
            let (mut escritas, mut compuesto) = (Vec::new(), String::new());
            let mut nueva = 0x4e00_u32;
            for _ in 0..40 {
                let n = z.n(11);
                hechas.push(n);
                let mut c = || {
                    nueva += 1;
                    char::from_u32(nueva).unwrap()
                };
                match n {
                    0 => drop(b.tecla(ArrowLeft, NADA)),
                    1 => drop(b.tecla(ArrowRight, NADA)),
                    2 => drop(b.tecla(if z.n(2) == 0 { Home } else { End }, NADA)),
                    3 => {
                        let c = c();
                        escritas.push(c);
                        b.letra(c);
                    }
                    4 => {
                        let c = c();
                        escritas.push(c);
                        if b.java.ed.comp.is_none() {
                            compuesto.clear();
                        }
                        compuesto.push(c);
                        // Sin composición viva, el IME empieza otra.
                        b.java.componer(&compuesto.clone());
                    }
                    5 => {
                        let c = c();
                        escritas.push(c);
                        b.java.terminar();
                        b.java.confirmar(&c.to_string());
                    }
                    6 => b.java.terminar(),
                    7 if b.java.ed.comp.is_none() => b.java.seleccionar(0, 0),
                    8 => b.a_java(),
                    9 => drop(b.un_comando()),
                    _ => b.reposo(),
                }
            }
            b.reposo();
            let caso = format!("semilla {semilla} ronda {ronda} área {area}: {hechas:?}");
            assert_eq!(b.resyncs, 0, "{caso}");
            let (texto, a, c) = b.visto();
            assert_eq!(a, c, "{caso}");
            let mut letras: Vec<char> = texto.chars().collect();
            letras.sort_unstable();
            assert_eq!(
                letras, escritas,
                "ninguna letra se pierde ni se repite. {caso}"
            );
            assert_eq!(b.java.ed.cadena(), texto, "{caso}");
            b.coherente();
        }
    }
}

#[test]
fn e03_un_renglon_con_entregas_en_cualquier_orden() {
    carreras(false);
}

#[test]
fn e04_un_area_con_entregas_en_cualquier_orden() {
    carreras(true);
}
