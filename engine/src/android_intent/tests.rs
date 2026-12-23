//! Pruebas del puente de intents (TAREA 012-B). Deterministas: sin hilos ni
//! `sleep`. El router, los contadores y el último id son globales del
//! proceso, así que cada prueba toma [`test_lock`] y mide diferencias.

use super::*;
use crate::android_close::BusyOutcome;
use std::sync::MutexGuard;
use std::sync::atomic::AtomicUsize;

static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Serializa las pruebas que tocan el estado global del puente. También lo
/// usan las pruebas de `App`.
pub(crate) fn test_lock() -> MutexGuard<'static, ()> {
    let guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // Una prueba anterior que falló pudo dejar el router ocupado.
    if let Ok(mut router) = ROUTER.lock() {
        *router = None;
    }
    guard
}

/// Id nuevo en el proceso de pruebas.
pub(crate) fn fresh_seq() -> i64 {
    static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Codificador equivalente a `EngineIntentBridge.encode` (Java).
#[derive(Default)]
pub(crate) struct Enc(Vec<u16>);

impl Enc {
    pub(crate) fn new() -> Self {
        Self(vec![WIRE_VERSION])
    }
    fn unit(mut self, unit: u16) -> Self {
        self.0.push(unit);
        self
    }
    fn u32(self, value: u32) -> Self {
        self.unit((value >> 16) as u16).unit(value as u16)
    }
    fn u64(self, value: u64) -> Self {
        self.u32((value >> 32) as u32).u32(value as u32)
    }
    fn raw(mut self, units: &[u16]) -> Self {
        self = self.u32(units.len() as u32);
        self.0.extend_from_slice(units);
        self
    }
    fn text(self, text: &str) -> Self {
        let units: Vec<u16> = text.encode_utf16().collect();
        self.raw(&units)
    }
    pub(crate) fn action(self, action: &str) -> Self {
        self.unit(u16::from(b'A')).text(action)
    }
    pub(crate) fn data(self, data: &str) -> Self {
        self.unit(u16::from(b'D')).text(data)
    }
    fn mime(self, mime: &str) -> Self {
        self.unit(u16::from(b'T')).text(mime)
    }
    fn category(self, category: &str) -> Self {
        self.unit(u16::from(b'C')).text(category)
    }
    fn flags(self, flags: i32) -> Self {
        self.unit(u16::from(b'F')).u32(flags as u32)
    }
    fn extra(self, key: &str, kind: u8) -> Self {
        self.unit(u16::from(b'E')).text(key).unit(u16::from(kind))
    }
    fn extra_text(self, key: &str, value: &str) -> Self {
        self.extra(key, b'S').text(value)
    }
    pub(crate) fn units(&self) -> &[u16] {
        &self.0
    }
}

fn noop_wake() -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(|| {})
}

fn counting_wake() -> (Arc<dyn Fn() + Send + Sync>, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let inner = Arc::clone(&count);
    (
        Arc::new(move || {
            inner.fetch_add(1, Ordering::SeqCst);
        }),
        count,
    )
}

fn view(data: &str) -> Enc {
    Enc::new().action("android.intent.action.VIEW").data(data)
}

fn send(generation: u64, origin: i32, enc: &Enc) -> (i64, Receipt) {
    let seq = fresh_seq();
    (
        seq,
        receive_from_java(generation, seq, origin, Ok(enc.units()), 0),
    )
}

/// Despachador montado con un handler que registra los eventos.
fn mounted_dispatcher(generation: u64) -> (IntentDispatcher, Rc<RefCell<Vec<AndroidIntentEvent>>>) {
    let mut dispatcher = IntentDispatcher::new();
    dispatcher.attach(BridgeHandle::install(generation, noop_wake()));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&seen);
    set_android_intent_handler(move |_tree, event| sink.borrow_mut().push(event.clone()))
        .expect("hay despachador en el hilo");
    dispatcher.mark_mounted();
    (dispatcher, seen)
}

fn diff(before: AndroidIntentDiagnostics) -> AndroidIntentDiagnostics {
    let now = android_intent_diagnostics();
    AndroidIntentDiagnostics {
        received: now.received - before.received,
        accepted: now.accepted - before.accepted,
        delivered: now.delivered - before.delivered,
        dropped_stale_generation: now.dropped_stale_generation - before.dropped_stale_generation,
        dropped_duplicate: now.dropped_duplicate - before.dropped_duplicate,
        dropped_queue_full: now.dropped_queue_full - before.dropped_queue_full,
        dropped_too_large: now.dropped_too_large - before.dropped_too_large,
        dropped_malformed: now.dropped_malformed - before.dropped_malformed,
        dropped_invalid_text: now.dropped_invalid_text - before.dropped_invalid_text,
        dropped_no_handler: now.dropped_no_handler - before.dropped_no_handler,
        dropped_closed: now.dropped_closed - before.dropped_closed,
        dropped_java_buffer: now.dropped_java_buffer - before.dropped_java_buffer,
        secondary_received: now.secondary_received - before.secondary_received,
        secondary_forwarded: now.secondary_forwarded - before.secondary_forwarded,
        secondary_direct: now.secondary_direct - before.secondary_direct,
        secondary_takeovers: now.secondary_takeovers - before.secondary_takeovers,
        dropped_secondary_incompatible: now.dropped_secondary_incompatible
            - before.dropped_secondary_incompatible,
        dropped_secondary_failed: now.dropped_secondary_failed - before.dropped_secondary_failed,
        dropped_java_destroyed: now.dropped_java_destroyed - before.dropped_java_destroyed,
    }
}

// --- 1, 2: intent inicial y posterior ------------------------------------

#[test]
fn intent_inicial_y_posterior_llegan_con_su_origen() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let (mut dispatcher, seen) = mounted_dispatcher(101);
    let (first, receipt) = send(101, 1, &view("qa012b://inicio"));
    assert_eq!(receipt, Receipt::Accepted);
    let (second, _) = send(101, 2, &view("qa012b://despues"));
    let report = dispatcher.drain(&mut tree);
    assert_eq!(report.delivered, 2);
    let seen = seen.borrow();
    assert_eq!(seen[0].origin(), AndroidIntentOrigin::Initial);
    assert_eq!(seen[0].id(), first as u64);
    assert_eq!(seen[0].generation(), 101);
    assert_eq!(seen[0].intent().data(), Some("qa012b://inicio"));
    assert_eq!(seen[1].origin(), AndroidIntentOrigin::New);
    assert_eq!(seen[1].id(), second as u64);
}

#[test]
fn origen_restaurado_y_origen_desconocido() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let (mut dispatcher, seen) = mounted_dispatcher(102);
    send(102, 3, &view("qa012b://r"));
    let before = android_intent_diagnostics();
    let (_, receipt) = send(102, 9, &view("qa012b://x"));
    assert_eq!(receipt, Receipt::Dropped(Discard::Malformed));
    assert_eq!(diff(before).dropped_malformed, 1);
    dispatcher.drain(&mut tree);
    assert_eq!(seen.borrow().len(), 1);
    assert_eq!(seen.borrow()[0].origin(), AndroidIntentOrigin::Restored);
}

// --- 3..13: contenido ----------------------------------------------------

#[test]
fn sin_action_ni_data() {
    let intent = decode(Enc::new().units()).unwrap();
    assert_eq!(intent.action(), None);
    assert_eq!(intent.data(), None);
    assert_eq!(intent.mime_type(), None);
    assert!(intent.categories().is_empty());
    assert_eq!(intent.flags(), 0);
    assert_eq!(intent.extras().count(), 0);

    let only_data = decode(Enc::new().data("qa012b://solo-data").units()).unwrap();
    assert_eq!(only_data.action(), None);
    assert_eq!(only_data.data(), Some("qa012b://solo-data"));

    let only_action = decode(Enc::new().action("qa.ACCION").units()).unwrap();
    assert_eq!(only_action.action(), Some("qa.ACCION"));
    assert_eq!(only_action.data(), None);
}

#[test]
fn ausente_y_vacio_son_distintos() {
    let intent = decode(Enc::new().action("").data("").mime("").units()).unwrap();
    assert_eq!(intent.action(), Some(""));
    assert_eq!(intent.data(), Some(""));
    assert_eq!(intent.mime_type(), Some(""));
    let extras = decode(Enc::new().extra_text("vacio", "").units()).unwrap();
    assert_eq!(extras.extra_text("vacio"), Some(""));
    assert_eq!(extras.extra_text("ausente"), None);
    assert!(extras.extra("ausente").is_none());
}

#[test]
fn uri_unicode_query_y_fragment_se_conservan_tal_cual() {
    let uri = "qa012b://pantalla/ñandú/日本?q=caf%C3%A9&emoji=🦀&x=a+b#sección-2";
    let intent = decode(view(uri).units()).unwrap();
    assert_eq!(intent.data(), Some(uri));
    let raw = "qa012b://h/p?a=1&a=2&b=%ZZ#";
    assert_eq!(decode(view(raw).units()).unwrap().data(), Some(raw));
}

#[test]
fn mime_categorias_y_flags() {
    let intent = decode(
        Enc::new()
            .action("android.intent.action.SEND")
            .mime("text/plain")
            .category("android.intent.category.BROWSABLE")
            .category("android.intent.category.DEFAULT")
            .flags(0x1000_0000 | 0x0400_0000)
            .units(),
    )
    .unwrap();
    assert_eq!(intent.mime_type(), Some("text/plain"));
    assert_eq!(intent.categories().len(), 2);
    assert!(intent.has_category("android.intent.category.DEFAULT"));
    assert!(!intent.has_category("android.intent.category.LAUNCHER"));
    assert_eq!(intent.flags(), 0x1400_0000);
    let negative = decode(Enc::new().flags(i32::MIN).units()).unwrap();
    assert_eq!(negative.flags(), i32::MIN);
}

#[test]
fn extras_de_texto_numericos_y_booleanos() {
    let intent = decode(
        Enc::new()
            .extra("b_false", b'Z')
            .unit(0)
            .extra("b_true", b'Z')
            .unit(1)
            .extra("d", b'D')
            .u64((-2.5f64).to_bits())
            .extra("f", b'F')
            .u32(1.25f32.to_bits())
            .extra("i", b'I')
            .u32((-7i32) as u32)
            .extra("l", b'J')
            .u64(i64::MAX as u64)
            .extra("nulo", b'N')
            .extra_text("texto", "hola ñ 🦀")
            .units(),
    )
    .unwrap();
    assert_eq!(intent.extra_text("texto"), Some("hola ñ 🦀"));
    assert_eq!(intent.extra_bool("b_true"), Some(true));
    assert_eq!(intent.extra_bool("b_false"), Some(false));
    assert_eq!(intent.extra_i32("i"), Some(-7));
    assert_eq!(intent.extra_i64("l"), Some(i64::MAX));
    assert_eq!(intent.extra_f32("f"), Some(1.25));
    assert_eq!(intent.extra_f64("d"), Some(-2.5));
    assert_eq!(intent.extra("nulo"), Some(&AndroidIntentExtra::Null));
    // Tipo distinto: el getter tipado devuelve None, no convierte.
    assert_eq!(intent.extra_i64("i"), None);
    assert_eq!(intent.extra_text("i"), None);
    assert_eq!(intent.extras().count(), 8);
}

#[test]
fn tipo_no_admitido_y_bundle_ilegible() {
    let intent = decode(
        Enc::new()
            .extra("largo", b'L')
            .extra("parcelable", b'U')
            .unit(u16::from(b'X'))
            .unit(u16::from(b'K'))
            .u32(3)
            .units(),
    )
    .unwrap();
    assert_eq!(
        intent.extra("parcelable"),
        Some(&AndroidIntentExtra::Unsupported)
    );
    assert_eq!(intent.extra("largo"), Some(&AndroidIntentExtra::TooLarge));
    assert!(intent.extras_unreadable());
    assert_eq!(intent.omitted_extras(), 3);
}

// --- 14, 15: malformado y tamaño -------------------------------------------

#[test]
fn entradas_malformadas_no_entran_en_panico() {
    let full = Enc::new()
        .action("android.intent.action.VIEW")
        .data("qa012b://x?y=1")
        .mime("text/plain")
        .category("c")
        .flags(5)
        .extra_text("k", "v")
        .extra("n", b'J')
        .u64(9);
    let units = full.units().to_vec();
    assert!(decode(&units).is_ok());
    // Todos los prefijos: ninguno entra en pánico; los cortados a mitad de
    // registro son errores.
    for end in 0..units.len() {
        let _ = decode(&units[..end]);
    }
    assert_eq!(decode(&[]), Err(Discard::Malformed));
    assert_eq!(decode(&[2]), Err(Discard::Malformed));
    assert_eq!(
        decode(&[WIRE_VERSION, u16::from(b'?')]),
        Err(Discard::Malformed)
    );
    assert_eq!(decode(&[WIRE_VERSION, 0x4141]), Err(Discard::Malformed));
    // Longitud que se sale del buffer.
    assert_eq!(
        decode(&[WIRE_VERSION, u16::from(b'A'), 0xFFFF, 0xFFFF]),
        Err(Discard::Malformed)
    );
    // Booleano fuera de rango, campo repetido, categorías desordenadas.
    assert_eq!(
        decode(Enc::new().extra("b", b'Z').unit(2).units()),
        Err(Discard::Malformed)
    );
    assert_eq!(
        decode(Enc::new().action("a").action("b").units()),
        Err(Discard::Malformed)
    );
    assert_eq!(
        decode(Enc::new().category("z").category("a").units()),
        Err(Discard::Malformed)
    );
    assert_eq!(
        decode(Enc::new().extra_text("k", "1").extra_text("k", "2").units()),
        Err(Discard::Malformed)
    );
    // Pseudoaleatorio determinista.
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..2_000 {
        let len = (state % 64) as usize;
        let mut buf = vec![WIRE_VERSION];
        for _ in 0..len {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            buf.push(state as u16 % 0x60);
        }
        let _ = decode(&buf);
    }
}

#[test]
fn unicode_invalido() {
    let lone = [0xD800u16];
    let bad_data = Enc::new().unit(u16::from(b'D')).raw(&lone);
    assert_eq!(decode(bad_data.units()), Err(Discard::InvalidText));
    let bad_extra = Enc::new().extra("k", b'S').raw(&lone);
    let intent = decode(bad_extra.units()).unwrap();
    assert_eq!(intent.extra("k"), Some(&AndroidIntentExtra::InvalidText));
}

#[test]
fn limites_de_tamano() {
    let at_limit = "u".repeat(MAX_URI_UNITS);
    assert!(decode(Enc::new().data(&at_limit).units()).is_ok());
    let over = "u".repeat(MAX_URI_UNITS + 1);
    assert_eq!(
        decode(Enc::new().data(&over).units()),
        Err(Discard::TooLarge)
    );
    let long_action = "a".repeat(MAX_SHORT_TEXT_UNITS + 1);
    assert_eq!(
        decode(Enc::new().action(&long_action).units()),
        Err(Discard::TooLarge)
    );
    let long_text = "t".repeat(MAX_EXTRA_TEXT_UNITS + 1);
    let intent = decode(Enc::new().extra_text("k", &long_text).units()).unwrap();
    assert_eq!(intent.extra("k"), Some(&AndroidIntentExtra::TooLarge));
    let mut many = Enc::new();
    for index in 0..=MAX_EXTRAS {
        many = many.extra(&format!("k{index:03}"), b'N');
    }
    assert_eq!(decode(many.units()), Err(Discard::TooLarge));
    let huge = vec![WIRE_VERSION; MAX_PAYLOAD_UNITS + 1];
    assert_eq!(decode(&huge), Err(Discard::TooLarge));
    // Rechazo explícito de Java.
    assert_eq!(
        decode(Enc::new().unit(u16::from(b'R')).u32(1).units()),
        Err(Discard::TooLarge)
    );
    assert_eq!(
        decode(Enc::new().unit(u16::from(b'R')).u32(2).units()),
        Err(Discard::Malformed)
    );
}

#[test]
fn exceso_de_tamano_se_cuenta_y_no_se_entrega() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let (mut dispatcher, seen) = mounted_dispatcher(103);
    let before = android_intent_diagnostics();
    let over = "u".repeat(MAX_URI_UNITS + 1);
    let (_, receipt) = send(103, 2, &view(&over));
    assert_eq!(receipt, Receipt::Dropped(Discard::TooLarge));
    let seq = fresh_seq();
    let receipt = receive_from_java(103, seq, 2, Err(Discard::TooLarge), 0);
    assert_eq!(receipt, Receipt::Dropped(Discard::TooLarge));
    dispatcher.drain(&mut tree);
    assert!(seen.borrow().is_empty());
    let delta = diff(before);
    assert_eq!(delta.received, 2);
    assert_eq!(delta.dropped_too_large, 2);
    assert_eq!(delta.accepted, 0);
}

// --- 16, 17, 18: cola, orden, idénticos ------------------------------------

#[test]
fn cola_saturada_descarta_el_nuevo_y_conserva_el_orden() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let (mut dispatcher, seen) = mounted_dispatcher(104);
    let before = android_intent_diagnostics();
    for index in 0..MAX_PENDING_EVENTS + 5 {
        send(104, 2, &view(&format!("qa012b://n/{index}")));
    }
    let delta = diff(before);
    assert_eq!(delta.accepted, MAX_PENDING_EVENTS as u64);
    assert_eq!(delta.dropped_queue_full, 5);
    // Cinco drenajes de 16 vacían 64.
    let mut total = 0;
    for _ in 0..10 {
        total += dispatcher.drain(&mut tree).delivered;
    }
    assert_eq!(total, MAX_PENDING_EVENTS);
    let seen = seen.borrow();
    for (index, event) in seen.iter().enumerate() {
        assert_eq!(
            event.intent().data(),
            Some(format!("qa012b://n/{index}").as_str())
        );
    }
    assert!(seen.windows(2).all(|pair| pair[0].id() < pair[1].id()));
}

#[test]
fn drenaje_acotado_vuelve_a_despertar() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let (wake, wakes) = counting_wake();
    let mut dispatcher = IntentDispatcher::new();
    dispatcher.attach(BridgeHandle::install(105, wake));
    set_android_intent_handler(|_, _| {}).unwrap();
    dispatcher.mark_mounted();
    for index in 0..(MAX_EVENTS_PER_DRAIN + 3) {
        send(105, 2, &view(&format!("qa012b://{index}")));
    }
    // Coalescido: muchas llegadas, un solo aviso pendiente.
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(dispatcher.drain(&mut tree).delivered, MAX_EVENTS_PER_DRAIN);
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        2,
        "quedan eventos: re-despierta"
    );
    assert_eq!(dispatcher.drain(&mut tree).delivered, 3);
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        2,
        "cola vacía: no re-despierta"
    );
}

#[test]
fn dos_intents_identicos_son_dos_eventos_y_un_id_repetido_es_duplicado() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let (mut dispatcher, seen) = mounted_dispatcher(106);
    let link = view("qa012b://igual?x=1");
    let (first, _) = send(106, 2, &link);
    let (second, _) = send(106, 2, &link);
    let before = android_intent_diagnostics();
    // El transporte repite el segundo id: se descarta.
    let receipt = receive_from_java(106, second, 2, Ok(link.units()), 0);
    assert_eq!(receipt, Receipt::Dropped(Discard::Duplicate));
    let receipt = receive_from_java(106, first, 2, Ok(link.units()), 0);
    assert_eq!(receipt, Receipt::Dropped(Discard::Duplicate));
    assert_eq!(diff(before).dropped_duplicate, 2);
    dispatcher.drain(&mut tree);
    let seen = seen.borrow();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].intent(), seen[1].intent());
    assert_ne!(seen[0].id(), seen[1].id());
}

/// TAREA 012-D: el intent de una Activity secundaria recibe su id antes que
/// otro que A entrega primero. Llegar después no lo convierte en duplicado.
#[test]
fn un_id_menor_que_llega_tarde_no_es_un_duplicado() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let (mut dispatcher, seen) = mounted_dispatcher(120);
    let pending_in_b = fresh_seq();
    let newer_in_a = fresh_seq();
    let before = android_intent_diagnostics();
    for (seq, uri) in [(newer_in_a, "qa012d://a"), (pending_in_b, "qa012d://b")] {
        assert_eq!(
            receive_from_java(120, seq, 2, Ok(view(uri).units()), 0),
            Receipt::Accepted
        );
    }
    // Repetir cualquiera de los dos sí lo es.
    for seq in [pending_in_b, newer_in_a] {
        assert_eq!(
            receive_from_java(120, seq, 2, Ok(view("qa012d://x").units()), 0),
            Receipt::Dropped(Discard::Duplicate)
        );
    }
    dispatcher.drain(&mut tree);
    let uris: Vec<_> = seen
        .borrow()
        .iter()
        .map(|event| event.intent().data().unwrap().to_owned())
        .collect();
    assert_eq!(uris, ["qa012d://a", "qa012d://b"], "orden de llegada");
    assert_eq!(diff(before).dropped_duplicate, 2);
}

#[test]
fn los_ids_vistos_usan_memoria_fija() {
    let mut seen = SeenIds::new();
    let capacity = SeenIds::CAPACITY as i64;
    for id in (1..=capacity).rev() {
        assert!(seen.insert(id));
    }
    assert!((1..=capacity).all(|id| !seen.insert(id)));
    assert!(seen.insert(capacity + 1), "desplaza al más antiguo");
    assert!(!seen.insert(1));
    assert!(seen.insert(capacity));
}

/// Los contadores que informa Java no se mezclan con los de entrega.
#[test]
fn contadores_de_la_activity_secundaria() {
    let _lock = test_lock();
    let before = android_intent_diagnostics();
    for (counter, amount) in [
        (Handover::Received, 7),
        (Handover::Forwarded, 1),
        (Handover::Direct, 2),
        (Handover::TakeOver, 3),
        (Handover::Incompatible, 4),
        (Handover::Failed, 5),
        (Handover::Destroyed, 6),
    ] {
        add_handover_count(counter as i32, amount);
    }
    // Valores imposibles: se ignoran.
    add_handover_count(-1, 1);
    add_handover_count(Handover::COUNT as i32, 1);
    add_handover_count(0, -1);
    assert_eq!(
        diff(before),
        AndroidIntentDiagnostics {
            secondary_received: 7,
            secondary_forwarded: 1,
            secondary_direct: 2,
            secondary_takeovers: 3,
            dropped_secondary_incompatible: 4,
            dropped_secondary_failed: 5,
            dropped_java_destroyed: 6,
            ..AndroidIntentDiagnostics::default()
        }
    );
}

// --- 19, 25: montaje y receptor ------------------------------------------

#[test]
fn no_entrega_antes_del_montaje() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let (wake, wakes) = counting_wake();
    let mut dispatcher = IntentDispatcher::new();
    dispatcher.attach(BridgeHandle::install(107, wake));
    let calls = Rc::new(RefCell::new(0));
    let counter = Rc::clone(&calls);
    set_android_intent_handler(move |_, _| *counter.borrow_mut() += 1).unwrap();
    send(107, 1, &view("qa012b://temprano"));
    assert_eq!(dispatcher.drain(&mut tree), DrainReport::default());
    assert_eq!(*calls.borrow(), 0);
    let wakes_before_mount = wakes.load(Ordering::SeqCst);
    dispatcher.mark_mounted();
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        wakes_before_mount + 1,
        "el montaje despierta para entregar lo pendiente"
    );
    assert_eq!(dispatcher.drain(&mut tree).delivered, 1);
    assert_eq!(*calls.borrow(), 1);
}

#[test]
fn sin_handler_se_descarta_con_motivo() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let mut dispatcher = IntentDispatcher::new();
    dispatcher.attach(BridgeHandle::install(108, noop_wake()));
    dispatcher.mark_mounted();
    let before = android_intent_diagnostics();
    send(108, 1, &view("qa012b://sin-handler"));
    let report = dispatcher.drain(&mut tree);
    assert_eq!(report.no_handler, 1);
    assert_eq!(report.delivered, 0);
    let delta = diff(before);
    assert_eq!(delta.accepted, 1);
    assert_eq!(delta.dropped_no_handler, 1);
    // Un handler registrado después no recibe lo ya descartado.
    let calls = Rc::new(RefCell::new(0));
    let counter = Rc::clone(&calls);
    set_android_intent_handler(move |_, _| *counter.borrow_mut() += 1).unwrap();
    dispatcher.drain(&mut tree);
    assert_eq!(*calls.borrow(), 0);
    clear_android_intent_handler().unwrap();
    send(108, 2, &view("qa012b://tras-clear"));
    assert_eq!(dispatcher.drain(&mut tree).no_handler, 1);
}

#[test]
fn registrar_fuera_del_motor_falla() {
    let _lock = test_lock();
    let outcome = std::thread::spawn(|| set_android_intent_handler(|_, _| {}))
        .join()
        .unwrap();
    assert_eq!(outcome, Err(AndroidIntentHandlerError::NoEngineThread));
    let outcome = std::thread::spawn(clear_android_intent_handler)
        .join()
        .unwrap();
    assert_eq!(outcome, Err(AndroidIntentHandlerError::NoEngineThread));
}

#[test]
fn el_handler_puede_reemplazarse_a_si_mismo() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let mut dispatcher = IntentDispatcher::new();
    dispatcher.attach(BridgeHandle::install(109, noop_wake()));
    let log = Rc::new(RefCell::new(Vec::new()));
    let first_log = Rc::clone(&log);
    set_android_intent_handler(move |_, _| {
        first_log.borrow_mut().push("primero");
        let second_log = Rc::clone(&first_log);
        set_android_intent_handler(move |_, _| second_log.borrow_mut().push("segundo")).unwrap();
    })
    .unwrap();
    dispatcher.mark_mounted();
    send(109, 2, &view("qa012b://1"));
    send(109, 2, &view("qa012b://2"));
    dispatcher.drain(&mut tree);
    assert_eq!(*log.borrow(), vec!["primero", "segundo"]);
}

// --- 20..23: generaciones y cierre ---------------------------------------

#[test]
fn cambio_de_generacion_y_eventos_tardios() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let (mut old, old_seen) = mounted_dispatcher(110);
    send(110, 1, &view("qa012b://vieja"));
    old.drain(&mut tree);
    assert_eq!(old_seen.borrow().len(), 1);
    // Recreación: la generación vieja se cierra y entra la nueva.
    old.shutdown();
    drop(old);
    let (mut new, new_seen) = mounted_dispatcher(111);
    let before = android_intent_diagnostics();
    // Evento tardío de la generación anterior.
    let (_, receipt) = send(110, 2, &view("qa012b://tarde"));
    assert_eq!(receipt, Receipt::Dropped(Discard::StaleGeneration));
    // Java de la vieja re-enviando un id ya entregado, ahora con la nueva.
    let delivered = old_seen.borrow()[0].id() as i64;
    let receipt = receive_from_java(111, delivered, 1, Ok(view("qa012b://vieja").units()), 0);
    assert_eq!(receipt, Receipt::Dropped(Discard::Duplicate));
    send(111, 2, &view("qa012b://nueva"));
    new.drain(&mut tree);
    let delta = diff(before);
    assert_eq!(delta.dropped_stale_generation, 1);
    assert_eq!(delta.dropped_duplicate, 1);
    assert_eq!(new_seen.borrow().len(), 1);
    assert_eq!(new_seen.borrow()[0].generation(), 111);
    assert_eq!(old_seen.borrow().len(), 1, "la vieja no recibe más");
}

#[test]
fn cierre_con_eventos_pendientes_los_descarta_y_avisa_a_java_una_vez() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let closes = Arc::new(AtomicUsize::new(0));
    let mut dispatcher = IntentDispatcher::new();
    let mut bridge = BridgeHandle::install(112, noop_wake());
    let counter = Arc::clone(&closes);
    bridge.set_on_close(Box::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    dispatcher.attach(bridge);
    set_android_intent_handler(|_, _| panic!("no debe correr tras el cierre")).unwrap();
    for index in 0..3 {
        send(112, 2, &view(&format!("qa012b://p{index}")));
    }
    let before = android_intent_diagnostics();
    assert_eq!(dispatcher.shutdown(), 3);
    assert_eq!(dispatcher.shutdown(), 0, "idempotente");
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert_eq!(diff(before).dropped_closed, 3);
    dispatcher.mark_mounted();
    assert_eq!(dispatcher.drain(&mut tree), DrainReport::default());
    // Tras el cierre el router está vacío: lo que llegue se descarta.
    let (_, receipt) = send(112, 2, &view("qa012b://despues"));
    assert_eq!(receipt, Receipt::Dropped(Discard::Closed));
}

#[test]
fn una_generacion_no_cierra_el_router_de_la_siguiente() {
    let _lock = test_lock();
    let mut old = BridgeHandle::install(113, noop_wake());
    let new = BridgeHandle::install(114, noop_wake());
    // La vieja quedó cerrada al reemplazarla; su cierre explícito no toca la
    // nueva.
    old.close();
    assert_eq!(send(114, 2, &view("qa012b://ok")).1, Receipt::Accepted);
    drop(new);
}

// --- 24, 26: panic y referencias ------------------------------------------

#[test]
fn panic_del_handler_no_entrega_mas_y_suelta_todo_al_cerrar() {
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let mut dispatcher = IntentDispatcher::new();
    dispatcher.attach(BridgeHandle::install(115, noop_wake()));
    let calls = Rc::new(RefCell::new(0));
    let counter = Rc::clone(&calls);
    set_android_intent_handler(move |_, _| {
        *counter.borrow_mut() += 1;
        panic!("panic inyectado en el handler");
    })
    .unwrap();
    dispatcher.mark_mounted();
    send(115, 2, &view("qa012b://a"));
    send(115, 2, &view("qa012b://b"));
    let before = android_intent_diagnostics();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        dispatcher.drain(&mut tree);
    }));
    assert!(outcome.is_err());
    assert_eq!(*calls.borrow(), 1, "solo el evento en curso");
    // Cuarentena: la App cierra el puente sin volver a drenar.
    assert_eq!(dispatcher.shutdown(), 1);
    let delta = diff(before);
    assert_eq!(delta.delivered, 1);
    assert_eq!(delta.dropped_closed, 1);
    assert_eq!(Rc::strong_count(&calls), 1, "el handler se soltó");
}

#[test]
fn el_cierre_no_retiene_referencias() {
    let _lock = test_lock();
    let captured = Rc::new(());
    let in_handler = Rc::clone(&captured);
    let wake_state = Arc::new(());
    let in_wake = Arc::clone(&wake_state);
    let mut dispatcher = IntentDispatcher::new();
    dispatcher.attach(BridgeHandle::install(
        116,
        Arc::new(move || {
            let _ = &in_wake;
        }),
    ));
    set_android_intent_handler(move |_, _| {
        let _ = &in_handler;
    })
    .unwrap();
    send(116, 1, &view("qa012b://x"));
    drop(dispatcher);
    assert_eq!(Rc::strong_count(&captured), 1);
    assert_eq!(Arc::strong_count(&wake_state), 1);
    assert!(current_router().is_none());
    // Sin despachador vivo no se puede registrar.
    assert_eq!(
        set_android_intent_handler(|_, _| {}),
        Err(AndroidIntentHandlerError::NoEngineThread)
    );
}

// --- 27, 28: Store y actualización visual ---------------------------------

#[test]
fn el_handler_puede_actualizar_un_store_y_el_arbol() {
    use crate::state::Store;
    let _lock = test_lock();
    let mut tree = WidgetTree::new();
    let mut dispatcher = IntentDispatcher::new();
    dispatcher.attach(BridgeHandle::install(117, noop_wake()));
    let store = Store::new(String::new());
    let writer = store.clone();
    set_android_intent_handler(move |tree, event| {
        let path = event.intent().data().unwrap_or_default().to_owned();
        writer.update(|value| *value = path);
        tree.create_widget(
            None,
            crate::taffy::Style::default(),
            crate::tree::Paint::None,
        );
    })
    .unwrap();
    dispatcher.mark_mounted();
    send(117, 2, &view("qa012b://pantalla/2"));
    let widgets_before = tree.len();
    assert_eq!(dispatcher.drain(&mut tree).delivered, 1);
    assert_eq!(store.get(), "qa012b://pantalla/2");
    assert_eq!(tree.len(), widgets_before + 1);
}

// --- 29: datos sensibles --------------------------------------------------

#[test]
fn debug_y_logs_no_muestran_datos_sensibles() {
    let secret_uri = "qa012b://callback?code=CODIGO-SECRETO-123&state=xyz#token=TOKEN-ABC";
    let intent = decode(
        Enc::new()
            .action("android.intent.action.VIEW")
            .data(secret_uri)
            .extra("otp", b'I')
            .u32(424_242)
            .extra_text("password", "CLAVE-SECRETA")
            .units(),
    )
    .unwrap();
    let event = AndroidIntentEvent::new(7, AndroidIntentOrigin::New, intent);
    let text = format!("{event:?} {:?}", event.intent().extra("password"));
    for secret in [
        "CODIGO-SECRETO",
        "TOKEN-ABC",
        "CLAVE-SECRETA",
        "424242",
        "callback",
        "xyz",
    ] {
        assert!(!text.contains(secret), "Debug filtra {secret}: {text}");
    }
    assert!(text.contains("android.intent.action.VIEW"));
    assert!(text.contains("scheme=qa012b"));
    // Acción con contenido arbitrario: solo su longitud.
    let odd = AndroidIntent::new().with_action("token=SECRETO");
    assert!(!format!("{odd:?}").contains("SECRETO"));
    let line = drop_log_line(5, 9, 120, Discard::TooLarge);
    assert_eq!(
        line,
        "[android-intent] gen=5 id=9 units=120 dropped=too_large"
    );
}

// --- Builders públicos ------------------------------------------------------

#[test]
fn builders_publicos_para_probar_handlers_en_escritorio() {
    let intent = AndroidIntent::new()
        .with_action("android.intent.action.VIEW")
        .with_data("qa012b://x")
        .with_mime_type("text/plain")
        .with_category("b")
        .with_category("a")
        .with_category("b")
        .with_flags(4)
        .with_extra("z", AndroidIntentExtra::Int(1))
        .with_extra("a", AndroidIntentExtra::Bool(true))
        .with_extra("z", AndroidIntentExtra::Int(2));
    assert_eq!(intent.categories(), ["a", "b"]);
    assert_eq!(intent.extra_i32("z"), Some(2));
    let keys: Vec<&str> = intent.extras().map(|(key, _)| key).collect();
    assert_eq!(keys, ["a", "z"]);
    let event = AndroidIntentEvent::new(1, AndroidIntentOrigin::Initial, intent);
    assert_eq!(event.generation(), 0);
}

// --- Java y Rust comparten límites y formato --------------------------------

#[test]
fn constantes_de_java_coinciden_con_rust() {
    let java =
        include_str!("../../android/java/com/thinkly/engine/android/EngineIntentBridge.java");
    let constant = |name: &str| -> usize {
        let line = java
            .lines()
            .find(|line| line.contains(&format!(" {name} =")))
            .unwrap_or_else(|| panic!("{name} no está en EngineIntentBridge.java"));
        let value = line.split('=').nth(1).unwrap().trim().trim_end_matches(';');
        value
            .split('*')
            .map(|part| part.trim().parse::<usize>().unwrap())
            .product()
    };
    assert_eq!(constant("WIRE_VERSION"), usize::from(WIRE_VERSION));
    assert_eq!(
        constant("MAX_PENDING_BEFORE_ENABLE"),
        MAX_JAVA_PENDING_EVENTS
    );
    assert_eq!(constant("MAX_PAYLOAD_UNITS"), MAX_PAYLOAD_UNITS);
    assert_eq!(constant("MAX_URI_UNITS"), MAX_URI_UNITS);
    assert_eq!(constant("MAX_SHORT_TEXT_UNITS"), MAX_SHORT_TEXT_UNITS);
    assert_eq!(constant("MAX_CATEGORIES"), MAX_CATEGORIES);
    assert_eq!(constant("MAX_EXTRAS"), MAX_EXTRAS);
    assert_eq!(constant("MAX_EXTRA_TEXT_UNITS"), MAX_EXTRA_TEXT_UNITS);
    assert_eq!(constant("ORIGIN_INITIAL"), 1);
    assert_eq!(constant("ORIGIN_NEW"), 2);
    assert_eq!(constant("ORIGIN_RESTORED"), 3);
    for (name, counter) in [
        ("COUNT_RECEIVED", Handover::Received),
        ("COUNT_FORWARDED", Handover::Forwarded),
        ("COUNT_DIRECT", Handover::Direct),
        ("COUNT_TAKE_OVER", Handover::TakeOver),
        ("COUNT_INCOMPATIBLE", Handover::Incompatible),
        ("COUNT_FAILED", Handover::Failed),
        ("COUNT_DESTROYED", Handover::Destroyed),
    ] {
        assert_eq!(constant(name), counter as usize, "{name}");
    }
    assert_eq!(constant("COUNTERS"), Handover::COUNT);
    for (name, outcome) in [
        ("BUSY_FORWARDED", BusyOutcome::Forwarded),
        ("BUSY_TAKE_OVER", BusyOutcome::TakeOver),
        ("BUSY_INCOMPATIBLE", BusyOutcome::Incompatible),
        ("BUSY_OWNER_STUCK", BusyOutcome::OwnerStuck),
        ("BUSY_ASK_AGAIN", BusyOutcome::AskAgain),
    ] {
        assert_eq!(
            BusyOutcome::from_java(constant(name) as i32),
            outcome,
            "{name}"
        );
    }
    assert!(java.contains("native void nativeHandoverCount(int counter, int amount)"));
    assert!(java.contains("private static native void nativeIntentEvent("));
    assert!(
        java.contains("long generation, long seq, int origin, char[] payload, int javaDropped")
    );
}
