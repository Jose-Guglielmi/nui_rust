//! Formatos `NRS1` a `NRS4`: vectores fijos, entradas inválidas y límites.

use super::super::codec::{ENTRY_COST, seal};
use super::super::slot::{Applied, Codec, Data, Kind, MAX_DEPTH, Read, Slot, Value};
use super::super::stack::{MAX_INSTANCE, SavedPage};
use super::super::{
    DecodeError, Encoded, Entry, EntryKey, Limits, MAX_PATH, RestoreValue, SaveError, SavedEntry,
};
use super::*;

// Generados por un programa independiente a partir de la especificación. Si una
// prueba falla aquí, cambió el formato: hace falta otra versión, no otro vector.
const EMPTY: &str = "4e5253310d00000000084b7800000770656469646f73000000";
const TYPES: &str = "4e525331c2000000cf5776490000027161000012000002303101000100000230320200ff0100000230330300ffff0300000230340400ac0200000230350500ffffffffffffffffff01000002303606000000000230370700ff010000023038080001000002303909000200000231300a00ffffffffffffffffff0100000231310b00800100000231320c000000008000000231330d00000000000000f83f00000231340e0006c3b1f09f9491000002313524000000000231362400010700000231374e000100000231384e000200";
const LISTS: &str = "4e525331e0000000c4de1ab801ac020770656469646f7305312e342e30096375656e74612d31370600046b3ac3b101780208010202c3b201780200020046703a31322f633a696e76656e746172696f2f6c3a22696e76656e746172696f2220646973706f6e69626c6573235f2e6964202a2266696c61222f723a3132352f633a66696c610863616e746964616409004a4600046e6f74610e000a514120c3b1616e64c3ba3e08362f633a66696c610863616e7469646164090000212472657365727661646f73235f2e6964202a2266696c61222f723a3132352f633a66696c610863616e746964616409030a";

/// `NRS3` con dos editores y la pila vacía, de `scripts/nrs3.py` en 013-G.
const EDITORS: &str = "4e5253335a000000367fc35a000006707275656261000000020009633a636c69656e746507016e6f6d6272650f0001c799b249e604f631050c4a6f73c3a92050c3a972657a0a04090006016e6f74617310000070e6150419b1bee50370e6150419b1bee50301";

/// `NRS4` con dos scrolls y la pila vacía, de `scripts/nrs4.py` en 013-H.
const SCROLLS: &str = "4e5253347f000000a25b2d82000006707275656261000000020007633a6c697374610b02666f726d756c6172696f1100000000000000e037440000c8430000164400000000000096440007000a0270726f647563746f73110001000000000000f0450000c843000016440000000000f8404702efcdab8967452301000088c12a0000000000000000000442";

/// `NRS2` con cuatro páginas y sus valores, de `scripts/nrs2.py` en 013-E.
const NAV: &str = "4e52533282000000c112e75900000770656469646f7305312e302e30096375656e74612d31370406696e6963696f65000770656469646f73660007646574616c6c656703313534066564697461726803313534040005703a313031046e6f7461090002040132046e6f746109000404013305746578746f0e0009646574616c6c652d32040134046e6f7461090008";

fn hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|at| u8::from_str_radix(&text[2 * at..2 * at + 2], 16).unwrap())
        .collect()
}

fn limits() -> Limits {
    Limits::default()
}

fn decode(bytes: &[u8]) -> Result<Snapshot, DecodeError> {
    Snapshot::decode(bytes, &limits())
}

fn rejected(bytes: &[u8]) -> DecodeError {
    decode(bytes).expect_err("debía rechazarse")
}

/// Captura escrita a mano, con longitud y CRC correctos salvo que se diga.
struct Raw {
    metadata: Vec<u8>,
    count: u8,
    entries: Vec<u8>,
}

fn raw(count: u8, entries: &[&[u8]]) -> Raw {
    Raw {
        metadata: b"\x00\x00\x06prueba\x00\x00".to_vec(),
        count,
        entries: entries.concat(),
    }
}

impl Raw {
    fn bytes(&self) -> Vec<u8> {
        let mut bytes = b"NRS1\0\0\0\0\0\0\0\0".to_vec();
        bytes.extend(&self.metadata);
        bytes.push(self.count);
        bytes.extend(&self.entries);
        seal(&mut bytes);
        bytes
    }

    fn rejected(&self) -> DecodeError {
        rejected(&self.bytes())
    }
}

fn entry(path: &str, id: &str, kind: Kind, value: Value) -> SavedEntry {
    SavedEntry {
        path: path.into(),
        id: id.into(),
        kind,
        value,
        carries: 0,
    }
}

fn text(path: &str, id: &str, len: usize) -> SavedEntry {
    let value = "x".repeat(len);
    entry(path, id, <String as Codec>::KIND, Codec::to_value(&value))
}

fn number(path: &str, id: &str, value: u32) -> SavedEntry {
    entry(path, id, u32::KIND, value.to_value())
}

fn snapshot(mut entries: Vec<SavedEntry>) -> Snapshot {
    entries.sort_by(|a, b| (&a.path, &a.id).cmp(&(&b.path, &b.id)));
    Snapshot {
        config: config(),
        stack: Vec::new(),
        entries,
    }
}

fn encode(snapshot: &Snapshot) -> Encoded {
    snapshot.encode(&limits()).unwrap()
}

fn ids(bytes: &[u8], limits: &Limits) -> Vec<String> {
    let decoded = Snapshot::decode(bytes, limits).unwrap();
    (decoded.entries.iter())
        .map(|entry| entry.id.to_string())
        .collect()
}

#[test]
fn los_vectores_no_cambian() {
    let empty = fixture_with(Config::new("pedidos"));
    assert_eq!(empty.registry.save_bytes().unwrap(), hex(EMPTY));

    let f = fixture_with(Config::new("qa"));
    fn add<T: RestoreValue>(f: &Fixture, id: &str, value: T) {
        let signal = Signal::new(value);
        assert_eq!(
            f.registry.register(&f.scope, id, &signal),
            Registration::Registered
        );
        // La señal vive mientras viva el scope.
        f.scope.on_cleanup(move || drop(signal));
    }
    add(&f, "18", Some(Some(String::new())));
    add(&f, "17", Some(None::<String>));
    add(&f, "16", Some(7_u32));
    add(&f, "15", None::<u32>);
    add(&f, "14", "ñ🔑".to_string());
    add(&f, "13", 1.5_f64);
    add(&f, "12", -0.0_f32);
    add(&f, "11", 64_isize);
    add(&f, "10", i64::MIN);
    add(&f, "09", 1_i32);
    add(&f, "08", -1_i16);
    add(&f, "07", i8::MIN);
    add(&f, "06", 0_usize);
    add(&f, "05", u64::MAX);
    add(&f, "04", 300_u32);
    add(&f, "03", u16::MAX);
    add(&f, "02", u8::MAX);
    add(&f, "01", true);
    assert_eq!(f.registry.save_bytes().unwrap(), hex(TYPES));

    for vector in [EMPTY, TYPES, LISTS] {
        let decoded = decode(&hex(vector)).unwrap();
        assert_eq!(encode(&decoded).bytes, hex(vector));
    }
    let lists = decode(&hex(LISTS)).unwrap();
    assert_eq!(&*lists.config.owner, "cuenta-17");
    assert_eq!(&*lists.config.version, "1.4.0");
    assert_eq!(lists.config.schema, 300);
    assert!(lists.config.channel == Channel::Development);
    let keys: Vec<_> = (lists.entries.iter())
        .map(|entry| (&*entry.path, &*entry.id, entry.carries))
        .collect();
    let row = "p:12/c:inventario/l:\"inventario\" reservados#_.id *\"fila\"/r:125/c:fila";
    assert_eq!(keys[5], (row, "cantidad", 3));
    assert_eq!((keys[0], keys[1]), (("k:ñ", "x", 8), ("k:ò", "x", 0)));
}

/// Guarda `stored`, lo lee en otro registro y devuelve lo que recibe `initial`.
fn through<A: RestoreValue, B: RestoreValue>(stored: A, initial: B) -> (B, Stats) {
    let origin = fixture();
    let signal = Signal::new(stored);
    origin.registry.register(&origin.scope, "v", &signal);
    let bytes = origin.registry.save_bytes().unwrap();
    let target = fixture();
    target.registry.load_bytes(&bytes).unwrap();
    let signal = Signal::new(initial);
    target.registry.register(&target.scope, "v", &signal);
    target.registry.settle(&mut engine::tree::WidgetTree::new());
    (signal.get(), target.registry.stats())
}

#[test]
fn cada_tipo_conserva_sus_extremos() {
    macro_rules! same {
        ($initial:expr; $($stored:expr),*) => {$(
            let stored = $stored;
            assert_eq!(through(stored.clone(), $initial).0, stored);
        )*};
    }
    same!(false; true);
    same!(true; false);
    same!(1_u8; 0, 127, 128, u8::MAX);
    same!(1_u16; 0, 255, u16::MAX);
    same!(1_u32; 0, u32::MAX);
    same!(1_u64; 0, u64::from(u32::MAX) + 1, u64::MAX);
    same!(1_usize; 0, usize::MAX);
    same!(1_i8; i8::MIN, -1, 0, 63, 64, i8::MAX);
    same!(1_i16; i16::MIN, -1, i16::MAX);
    same!(1_i32; i32::MIN, -1, i32::MAX);
    same!(1_i64; i64::MIN, -1, i64::MAX);
    same!(1_isize; isize::MIN, isize::MAX);
    same!(1.0_f32; f32::MIN, f32::MAX, f32::MIN_POSITIVE, 1e-45, f32::INFINITY, f32::NEG_INFINITY);
    same!(1.0_f64; f64::MIN, f64::MAX, 5e-324, 0.1, f64::INFINITY, f64::NEG_INFINITY);
    same!("a".to_string(); String::new(), "ñandú\n\0|/%🔑".to_string(), "é".repeat(4096));
    same!(Some(1_u8); None, Some(0));
    same!(None::<Option<Option<bool>>>; Some(None), Some(Some(None)), Some(Some(Some(false))));
}

/// Los flotantes viajan bit a bit: ni se redondean ni se normalizan.
#[test]
fn los_flotantes_especiales_conservan_sus_bits() {
    for bits in [
        0x8000_0000_u32,
        0x7fc0_0000,
        0x7fa0_0001,
        0xffc1_2345,
        0xff80_0000,
        1,
    ] {
        let (value, _) = through(f32::from_bits(bits), 1.0_f32);
        assert_eq!(value.to_bits(), bits);
        let wide = (u64::from(bits) << 32) | 0x1234;
        assert_eq!(through(f64::from_bits(wide), 1.0_f64).0.to_bits(), wide);
    }
}

#[test]
fn otro_tipo_se_descarta_sin_convertirlo() {
    for (value, stats) in [
        through(7_i32, 1_i64),
        through(7_u32, 1),
        through(7_usize, 1),
        through(Some(7_i64), 1),
    ] {
        assert_eq!((value, stats.incompatible, stats.restored), (1, 1, 0));
    }
    assert_eq!(through(7_u8, Some(1_u8)).0, Some(1));
    assert_eq!(through(Some(7_u8), None::<Option<u8>>).0, None);
    assert_eq!(through(1.5_f32, 1.0_f64).0, 1.0);
}

#[test]
fn la_cabecera_se_comprueba_campo_a_campo() {
    let good = raw(0, &[]).bytes();
    assert!(decode(&good).unwrap().is_empty());

    assert_eq!(rejected(b""), DecodeError::Truncated);
    assert_eq!(rejected(b"NRX"), DecodeError::InvalidHeader);
    assert_eq!(rejected(&[0; 64]), DecodeError::InvalidHeader);
    // `NRS5` (foco) es la última versión conocida: la siguiente no.
    for version in [b'0', b'6', 0, 255] {
        let mut bytes = good.clone();
        bytes[3] = version;
        seal(&mut bytes);
        assert_eq!(rejected(&bytes), DecodeError::UnsupportedVersion);
    }
    // Ni un cuerpo de la versión 1 ni uno sin editores pasan por `NRS3`.
    let mut relabeled = good.clone();
    relabeled[3] = b'3';
    seal(&mut relabeled);
    assert_eq!(rejected(&relabeled), DecodeError::Truncated);
    // Ni por `NRS4`, que también exige la pila.
    let mut relabeled = good.clone();
    relabeled[3] = b'4';
    seal(&mut relabeled);
    assert_eq!(rejected(&relabeled), DecodeError::Truncated);
    // Ni por `NRS5`, que también la exige.
    let mut relabeled = good.clone();
    relabeled[3] = b'5';
    seal(&mut relabeled);
    assert_eq!(rejected(&relabeled), DecodeError::Truncated);
    // Un cuerpo de la versión 1 con la versión 2 no se reinterpreta: le falta la
    // pila, que nunca está vacía.
    let mut relabeled = good.clone();
    relabeled[3] = b'2';
    seal(&mut relabeled);
    assert_eq!(rejected(&relabeled), DecodeError::InvalidStack);
    for at in 0..good.len() {
        assert_eq!(rejected(&good[..at]), DecodeError::Truncated, "hasta {at}");
    }
    let mut longer = good.clone();
    longer.push(0);
    assert_eq!(rejected(&longer), DecodeError::InvalidLength);
    // El mismo byte, pero declarado: sobra dentro del cuerpo.
    seal(&mut longer);
    assert_eq!(rejected(&longer), DecodeError::InvalidLength);
    let mut crc = good.clone();
    crc[8] ^= 1;
    assert_eq!(rejected(&crc), DecodeError::InvalidIntegrity);

    let metadata = |metadata: &[u8]| {
        let mut raw = raw(0, &[]);
        raw.metadata = metadata.to_vec();
        raw.rejected()
    };
    assert_eq!(metadata(b"\x02\x00\x01a\0\0"), DecodeError::InvalidHeader);
    assert_eq!(metadata(b"\0\0\0\0\0"), DecodeError::InvalidHeader);
    // Esquema mayor que `u32`, y con un byte de sobra.
    let wide = b"\0\xff\xff\xff\xff\x10\x01a\0\0";
    assert_eq!(metadata(wide), DecodeError::InvalidHeader);
    assert_eq!(metadata(b"\0\x80\0\x01a\0\0"), DecodeError::InvalidHeader);
    assert_eq!(metadata(b"\0\0\x01\xff\0\0"), DecodeError::InvalidEncoding);
    let long = [b"\0\0\x81\x02".as_slice(), &[b'a'; 257], b"\0\0"].concat();
    assert_eq!(metadata(&long), DecodeError::TooLarge);
}

#[test]
fn cada_campo_de_una_entrada_se_valida() {
    // ruta «a», nombre «v», u8 = 1.
    let first: &[u8] = b"\0\x01a\x01v\x02\0\x01";
    assert_eq!(decode(&raw(1, &[first]).bytes()).unwrap().len(), 1);
    let one = |entry: &[u8]| raw(1, &[entry]).rejected();
    let second = |entry: &[u8]| raw(2, &[first, entry]).rejected();

    assert_eq!(one(b""), DecodeError::Truncated);
    assert_eq!(raw(2, &[first]).rejected(), DecodeError::Truncated);
    assert_eq!(raw(0, &[first]).rejected(), DecodeError::InvalidLength);

    // Textos.
    assert_eq!(
        one(b"\0\x01\xff\x01v\x02\0\x01"),
        DecodeError::InvalidEncoding
    );
    assert_eq!(
        one(b"\0\x01\n\x01v\x02\0\x01"),
        DecodeError::InvalidEncoding
    );
    assert_eq!(one(b"\0\x7fa\x01v\x02\0\x01"), DecodeError::InvalidLength);
    let huge = b"\0\xff\xff\xff\xff\xff\xff\xff\xff\xff\x01a\x01v\x02\0\x01";
    assert_eq!(one(huge), DecodeError::InvalidLength);
    assert_eq!(one(b"\0\x81\0a\x01v\x02\0\x01"), DecodeError::InvalidLength);
    let mut overflow = vec![0];
    overflow.extend([0xff; 9]);
    overflow.extend(b"\x02a\x01v\x02\0\x01");
    assert_eq!(one(&overflow), DecodeError::InvalidLength);

    // Identidades demasiado largas, enteras o sumando el prefijo.
    let long = [
        b"\0\x81\x20".as_slice(),
        &[b'a'; MAX_PATH + 1],
        b"\x01v\x02\0\x01",
    ]
    .concat();
    assert_eq!(one(&long), DecodeError::TooLarge);
    let long = [
        b"\0\x01a\x81\x02".as_slice(),
        &[b'v'; MAX_ID + 1],
        b"\x02\0\x01",
    ]
    .concat();
    assert_eq!(one(&long), DecodeError::TooLarge);
    let long = [
        b"\x01\x80\x20".as_slice(),
        &[b'b'; MAX_PATH],
        b"\x01v\x02\0\x01",
    ]
    .concat();
    assert_eq!(second(&long), DecodeError::TooLarge);

    // Prefijos compartidos: fuera de rango, cortando un carácter o más corto de
    // lo que podría ser.
    assert_eq!(one(b"\x01\x01a\x01v\x02\0\x01"), DecodeError::InvalidLength);
    assert_eq!(
        second(b"\x02\x01b\x01w\x02\0\x01"),
        DecodeError::InvalidLength
    );
    let split = raw(
        2,
        &[
            "\0\x02ñ\x01v\x02\0\x01".as_bytes(),
            b"\x01\x01b\x01v\x02\0\x01",
        ],
    );
    assert_eq!(split.rejected(), DecodeError::InvalidLength);
    assert_eq!(
        second(b"\0\x02ab\x01v\x02\0\x01"),
        DecodeError::InvalidLength
    );

    // Orden e identidad.
    assert_eq!(second(b"\x01\0\x01v\x02\0\x01"), DecodeError::DuplicateKey);
    assert_eq!(second(b"\x01\0\x01b\x02\0\x01"), DecodeError::InvalidOrder);
    assert_eq!(second(b"\0\x01A\x01w\x02\0\x01"), DecodeError::InvalidOrder);

    // Tipo, edad y valor.
    for tag in [0, 15, 0x1f, 0x20, 0xff] {
        let bytes = [b"\0\x01a\x01v".as_slice(), &[tag, 0, 0, 0]].concat();
        assert_eq!(one(&bytes), DecodeError::InvalidType, "tipo {tag}");
    }
    for age in [MAX_CARRIES + 1, 255] {
        let bytes = [b"\0\x01a\x01v\x02".as_slice(), &[age, 1]].concat();
        assert_eq!(one(&bytes), DecodeError::InvalidAge);
    }
    let value =
        |tag: u8, value: &[u8]| one(&[b"\0\x01a\x01v".as_slice(), &[tag, 0], value].concat());
    let invalid: [(u8, &[u8]); 12] = [
        (1, b"\x02"),
        (2, b"\x80\x02"),
        (2, b"\x81\0"),
        (3, b"\x80\x80\x04"),
        (4, b"\x80\x80\x80\x80\x10"),
        (5, b"\xff\xff\xff\xff\xff\xff\xff\xff\xff\x02"),
        (7, b"\x80\x02"),
        (8, b"\x80\x80\x04"),
        (9, b"\x80\x80\x80\x80\x10"),
        (0x22, b"\x02\x01"),
        (0xe2, b"\x08\x01"),
        (0x22, b"\xff"),
    ];
    for (tag, bytes) in invalid {
        assert_eq!(
            value(tag, bytes),
            DecodeError::InvalidValue,
            "tipo {tag:#x}"
        );
    }
    assert_eq!(value(12, b"\0\0\0"), DecodeError::Truncated);
    assert_eq!(value(13, b"\0\0\0\0\0\0\0"), DecodeError::Truncated);
    assert_eq!(value(14, b"\x02a"), DecodeError::InvalidLength);
    assert_eq!(value(14, b"\x01\xff"), DecodeError::InvalidEncoding);
    assert_eq!(value(0x22, b""), DecodeError::Truncated);
}

#[test]
fn los_limites_de_lectura_son_exactos() {
    let f = snapshot(vec![text("a", "t", 100), number("a", "v", 1)]);
    let bytes = encode(&f).bytes;
    let memory = 2 * (ENTRY_COST + 2) + 100;
    let exact = limits()
        .total(bytes.len())
        .text(100)
        .entries(2)
        .memory(memory);
    assert_eq!(ids(&bytes, &exact), ["t", "v"]);
    assert_eq!(f.encode(&exact).unwrap().bytes, bytes);
    for (short, error) in [
        (exact.total(bytes.len() - 1), DecodeError::TooLarge),
        (exact.text(99), DecodeError::TooLarge),
        (exact.entries(1), DecodeError::TooManyEntries),
        (exact.memory(memory - 1), DecodeError::TooLarge),
    ] {
        assert_eq!(Snapshot::decode(&bytes, &short).unwrap_err(), error);
        // Al guardar se omite lo que sobra en vez de fallar.
        let saved = f.encode(&short).unwrap();
        assert_eq!((saved.entries, saved.omitted + saved.oversized), (1, 1));
        assert_eq!(ids(&saved.bytes, &short), ["v"]);
    }
}

/// Nueve bytes por entrada que se expanden a miles.
#[test]
fn un_prefijo_compartido_no_agota_la_memoria() {
    let mut entries = [
        b"\0\x80\x20".as_slice(),
        &[b'a'; MAX_PATH],
        b"\x02!!\x02\0\x01",
    ]
    .concat();
    let mut count = 1_u32;
    for a in b'#'..b'~' {
        for b in b'!'..b'7' {
            entries.extend([b"\x80\x20\0\x02".as_slice(), &[a, b], b"\x02\0\x01"].concat());
            count += 1;
        }
    }
    let mut raw = raw(
        0x80 | (count & 0x7f) as u8,
        &[&[(count >> 7) as u8], &entries],
    );
    let bytes = raw.bytes();
    assert!(bytes.len() < 24 << 10, "{}", bytes.len());
    assert_eq!(rejected(&bytes), DecodeError::TooLarge);
    // Es el límite de memoria, y no otro, quien lo detiene.
    let roomy = limits().memory(16 << 20);
    assert_eq!(
        Snapshot::decode(&bytes, &roomy).unwrap().len(),
        count as usize
    );

    // Una cantidad declarada enorme tampoco reserva memoria.
    raw.entries = [&[0xff, 0xff, 0x7f], entries.as_slice()].concat();
    raw.count = 0xff;
    let many = limits().entries(usize::MAX).memory(usize::MAX);
    let error = Snapshot::decode(&raw.bytes(), &many).unwrap_err();
    assert!(error != DecodeError::TooManyEntries);
    assert_eq!(raw.rejected(), DecodeError::TooManyEntries);
}

#[test]
fn lo_grande_se_omite_sin_arrastrar_lo_pequeno() {
    let mut entries: Vec<_> = (0..100)
        .map(|n| number("p:1", &format!("n{n:03}"), n))
        .collect();
    entries.push(text("p:1", "a_enorme", 5 << 20));
    let saved = encode(&snapshot(entries));
    assert_eq!((saved.entries, saved.oversized, saved.omitted), (100, 1, 0));
    assert_eq!(decode(&saved.bytes).unwrap().len(), 100);

    // Varios textos admisibles que juntos no caben: sobreviven los menores.
    let mut entries: Vec<_> = (0..12)
        .map(|n| text("p:1", &format!("t{n:02}"), 8000 - 100 * n))
        .collect();
    entries.push(number("p:2", "z", 1));
    let saved = encode(&snapshot(entries));
    assert!(saved.bytes.len() <= 64 << 10);
    let kept = ids(&saved.bytes, &limits());
    assert_eq!(
        kept,
        ["t04", "t05", "t06", "t07", "t08", "t09", "t10", "t11", "z"]
    );
    assert_eq!((saved.entries, saved.omitted), (9, 4));
}

/// Lo que está en pantalla va antes que lo que nadie volvió a abrir, pero un
/// valor grande que no cabe no cierra el paso a los pendientes.
#[test]
fn el_estado_vigente_tiene_prioridad_sobre_el_pendiente() {
    let carried = |mut entry: SavedEntry| {
        entry.carries = 1;
        entry
    };
    let f = snapshot(vec![
        carried(text("p:1", "espera", 40)),
        text("p:2", "vigente", 60),
        text("p:2", "grande", 500),
        carried(number("p:3", "espera_corto", 1)),
    ]);
    let kept = |total| {
        let limits = limits().total(total);
        ids(&f.encode(&limits).unwrap().bytes, &limits)
    };
    assert_eq!(kept(125), ["vigente", "espera_corto"]);
    assert_eq!(kept(180), ["espera", "vigente", "espera_corto"]);
    assert_eq!(kept(4000).len(), 4);
}

#[test]
fn un_option_demasiado_profundo_no_se_serializa() {
    type Seven = Option<Option<Option<Option<Option<Option<Option<u8>>>>>>>;
    let deep: Seven = Some(Some(Some(Some(Some(Some(Some(9)))))));
    assert_eq!(<Seven as Codec>::KIND.depth, MAX_DEPTH);
    assert_eq!(through(deep, None).0, deep);

    let origin = fixture();
    let (deep, other) = (Signal::new(Some(deep)), Signal::new(1_u8));
    origin.registry.register(&origin.scope, "v", &deep);
    origin.registry.register(&origin.scope, "w", &other);
    assert_eq!(
        ids(&origin.registry.save_bytes().unwrap(), &limits()),
        ["w"]
    );
    assert_eq!(origin.registry.stats().oversized, 1);
    // En memoria sigue funcionando.
    assert_eq!(origin.registry.capture().unwrap().len(), 2);
}

#[test]
fn la_configuracion_no_valida_se_informa() {
    let long = "x".repeat(MAX_ID + 1);
    for config in [
        Config::new(""),
        Config::new(&*long),
        config().version(&*long),
        config().owner(&*long),
    ] {
        let f = fixture_with(config);
        assert_eq!(f.registry.save_bytes(), Err(SaveError::InvalidConfig));
    }
    let f = fixture_with(config().owner("x".repeat(MAX_ID)));
    assert!(decode(&f.registry.save_bytes().unwrap()).is_ok());
    let f = fixture_with(config().limits(limits().total(20)));
    assert_eq!(f.registry.save_bytes(), Err(SaveError::LimitTooSmall));
}

/// Una captura acotada no copia los textos que no van a caber.
#[test]
fn la_captura_acotada_elige_lo_mismo_que_el_codificador() {
    let sizes = [10, 64, 65, 3000, 8192, 8193, 20_000, 7000, 7000, 8000, 8001];
    let f = fixture_with(config().limits(limits().total(24 << 10)));
    let signals: Vec<_> = (sizes.iter().enumerate())
        .map(|(n, size)| {
            let signal = Signal::new("x".repeat(*size));
            f.registry.register(&f.scope, &format!("t{n:02}"), &signal);
            signal
        })
        .collect();
    let small = limits().total(24 << 10);
    let full = f.registry.capture().unwrap().encode(&small).unwrap();
    COPIED.set(0);
    let bounded = f.registry.capture_within(&small).unwrap();
    let kept: usize = bounded.entries.iter().map(|e| e.value.text_len()).sum();
    assert_eq!(COPIED.get(), kept, "solo se copia lo que se guarda");
    assert!(kept <= 24 << 10);
    let encoded = bounded.encode(&small).unwrap();
    assert_eq!(encoded.bytes, full.bytes);
    assert_eq!((encoded.omitted, encoded.oversized), (0, 0));
    let stats = f.registry.stats();
    assert_eq!(
        (stats.omitted, stats.oversized),
        (full.omitted, full.oversized)
    );
    assert_eq!((full.oversized, full.entries), (2, 6));
    drop(signals);
}

/// El pendiente de una señal ya registrada también se mide antes de copiarse.
#[test]
fn un_texto_pendiente_grande_se_guarda_o_se_omite_entero() {
    let origin = fixture();
    let signal = Signal::new("ñ".repeat(1000));
    origin.registry.register(&origin.scope, "v", &signal);
    let bytes = origin.registry.save_bytes().unwrap();

    let next = fixture();
    next.registry.load_bytes(&bytes).unwrap();
    // Sin destino: envejece. Con destino sin asentar: es el valor vigente.
    let waiting = decode(&next.registry.save_bytes().unwrap()).unwrap();
    assert_eq!(waiting.entries[0].carries, 1);
    let signal = Signal::new(String::new());
    next.registry.register(&next.scope, "v", &signal);
    assert_eq!(next.registry.save_bytes().unwrap(), bytes);
    assert!((next.registry.capture_within(&limits().text(1999)).unwrap()).is_empty());
    signal.mark_sensitive();
    assert!(
        decode(&next.registry.save_bytes().unwrap())
            .unwrap()
            .is_empty()
    );
}

/// Señal que otro hilo cambia entre las dos pasadas de una captura.
struct Racing {
    sensitive: bool,
    reads: Cell<usize>,
}

impl Slot for Racing {
    fn kind(&self) -> Kind {
        <String as Codec>::KIND
    }
    fn address(&self) -> usize {
        1
    }
    fn is_alive(&self) -> bool {
        true
    }
    fn is_sensitive(&self) -> bool {
        self.sensitive
    }
    fn read(&self, _: usize) -> Read {
        match self.reads.replace(self.reads.get() + 1) {
            0 => Read::Large {
                len: 100,
                untouched: true,
            },
            _ if self.sensitive => Read::Sensitive,
            _ => Read::Large {
                len: 1 << 30,
                untouched: false,
            },
        }
    }
    fn apply(&self, _: &Value, _: &mut engine::tree::WidgetTree) -> Applied {
        Applied::Dead
    }
}

#[test]
fn un_cambio_entre_las_dos_pasadas_se_respeta() {
    let race = |sensitive, pending: bool| {
        let f = fixture();
        if pending {
            let origin = snapshot(vec![text("", "v", 100)]);
            f.registry.load(origin).unwrap();
        }
        let key = EntryKey {
            path: "".into(),
            id: "v".into(),
        };
        let entry = Entry {
            token: 0,
            owner: f.scope.downgrade(),
            slot: Rc::new(Racing {
                sensitive,
                reads: Cell::new(0),
            }),
        };
        (f.registry.0.inner.borrow_mut().live).insert(key, vec![entry]);
        let captured = f.registry.capture_within(&limits()).unwrap().len();
        let stats = f.registry.stats();
        (captured, stats.sensitive, stats.omitted)
    };
    // Se marcó como sensible, con y sin un valor pendiente.
    assert_eq!(race(true, true), (0, 1, 0));
    assert_eq!(race(true, false), (0, 1, 0));
    // Creció hasta no caber; el pendiente no cambió.
    assert_eq!(race(false, false), (0, 0, 1));
    assert_eq!(race(false, true), (1, 0, 0));
}

#[test]
fn la_edad_sobrevive_a_los_bytes() {
    let carried = |generations: usize| {
        let origin = fixture();
        let signal = Signal::new(5);
        origin.registry.register(&origin.scope, "v", &signal);
        let mut bytes = origin.registry.save_bytes().unwrap();
        for _ in 0..generations {
            let next = fixture();
            next.registry.load_bytes(&bytes).unwrap();
            bytes = next.registry.save_bytes().unwrap();
            // Guardar dos veces no lo envejece.
            assert_eq!(next.registry.save_bytes().unwrap(), bytes);
        }
        decode(&bytes).unwrap().entries.first().map(|e| e.carries)
    };
    let ages = [0, 1, 7, 8, 9, 100].map(carried);
    assert_eq!(ages, [Some(0), Some(1), Some(7), Some(8), None, None]);
}

#[test]
fn unos_bytes_rechazados_no_gastan_la_carga() {
    let good = {
        let origin = fixture();
        let signal = Signal::new(5);
        origin.registry.register(&origin.scope, "v", &signal);
        origin.registry.save_bytes().unwrap()
    };
    let target = fixture();
    let signal = Signal::new(0);
    target.registry.register(&target.scope, "v", &signal);
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    let error = LoadError::Invalid(DecodeError::InvalidIntegrity);
    assert_eq!(target.registry.load_bytes(&bad), Err(error));
    assert_eq!(target.registry.stats().pending, 0);
    target.registry.settle(&mut engine::tree::WidgetTree::new());
    assert_eq!(signal.get(), 0);

    target.registry.load_bytes(&good).unwrap();
    // Antes de leer los bytes se mira si la generación admite otra carga.
    assert_eq!(
        target.registry.load_bytes(&bad),
        Err(LoadError::AlreadyLoaded)
    );
    target.registry.settle(&mut engine::tree::WidgetTree::new());
    assert_eq!(signal.get(), 5);
    target.registry.close();
    assert_eq!(target.registry.load_bytes(&good), Err(LoadError::Closed));
    assert_eq!(target.registry.save_bytes(), Err(SaveError::Closed));
}

// --- Generativas, con semilla fija ------------------------------------------

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }

    fn text(&mut self, max: usize) -> String {
        let letters = ['a', 'b', '/', ':', '%', 'ñ', 'ò', '漢', '🔑', '"', ' '];
        (0..self.below(max + 1))
            .map(|_| letters[self.below(letters.len())])
            .collect()
    }

    fn value(&mut self) -> (Kind, Value) {
        let kind = Kind::from_tag((self.below(8) << 5 | (1 + self.below(14))) as u8).unwrap();
        let some = self.below(usize::from(kind.depth) + 1) as u8;
        let bits = self.next() >> self.below(64);
        let data = match kind.tag() & 0x1f {
            _ if some < kind.depth => Data::Nothing,
            1 => Data::Bool(bits & 1 == 1),
            2 => Data::Unsigned((bits as u8).into()),
            3 => Data::Unsigned((bits as u16).into()),
            4 => Data::Unsigned((bits as u32).into()),
            5 | 6 => Data::Unsigned(bits),
            7 => Data::Signed((bits as i8).into()),
            8 => Data::Signed((bits as i16).into()),
            9 => Data::Signed((bits as i32).into()),
            10 | 11 => Data::Signed(bits as i64),
            12 => Data::Single(f32::from_bits(bits as u32)),
            13 => Data::Double(f64::from_bits(bits)),
            _ => Data::Text(self.text(90).into()),
        };
        (kind, Value { some, data })
    }

    fn snapshot(&mut self, max: usize) -> Snapshot {
        let mut entries: Vec<_> = (0..self.below(max + 1))
            .map(|_| {
                let (path, id) = (self.text(12), self.text(4));
                let (kind, value) = self.value();
                let carries = self.below(usize::from(MAX_CARRIES) + 1) as u8;
                SavedEntry {
                    carries,
                    ..entry(&path, &id, kind, value)
                }
            })
            .collect();
        entries.sort_by(|a, b| (&a.path, &a.id).cmp(&(&b.path, &b.id)));
        entries.dedup_by(|a, b| (&a.path, &a.id) == (&b.path, &b.id));
        snapshot(entries)
    }
}

#[test]
fn cualquier_captura_vuelve_igual() {
    let mut random = Random(0x013d_0001);
    for _ in 0..2000 {
        let original = random.snapshot(30);
        let saved = encode(&original);
        assert_eq!((saved.omitted, saved.oversized), (0, 0));
        let decoded = decode(&saved.bytes).unwrap();
        assert_eq!(decoded.len(), original.len());
        for (a, b) in original.entries.iter().zip(&decoded.entries) {
            assert!(a.path == b.path && a.id == b.id && a.kind == b.kind);
            assert_eq!((a.carries, a.value.some), (b.carries, b.value.some));
        }
        // Bit a bit, flotantes incluidos.
        assert_eq!(encode(&decoded).bytes, saved.bytes);

        // Con cualquier límite, lo que se guarda se puede leer con él.
        let tight = limits()
            .total(30 + random.below(600))
            .entries(random.below(20))
            .text(random.below(100))
            .memory(random.below(3000));
        let saved = original.encode(&tight).unwrap();
        assert_eq!(
            saved.entries + saved.omitted + saved.oversized,
            original.len()
        );
        assert_eq!(ids(&saved.bytes, &tight).len(), saved.entries);
    }
}

/// Bytes alterados con la integridad recalculada: llegan al validador interno.
/// O se rechazan, o son otra captura válida y se escriben exactamente igual.
#[test]
fn bytes_alterados_nunca_provocan_un_panic() {
    let mut random = Random(0x013d_0002);
    let (mut accepted, mut errors) = (0, std::collections::BTreeSet::new());
    for round in 0..60_000 {
        let mut bytes = match round % 4 {
            0 => hex(TYPES),
            1 => hex(LISTS),
            _ => encode(&random.snapshot(6)).bytes,
        };
        for _ in 0..1 + random.below(3) {
            let at = 12 + random.below(bytes.len() - 12);
            match random.below(5) {
                0 => bytes[at] = random.next() as u8,
                1 => bytes[at] ^= 1 << random.below(8),
                2 => bytes.insert(at, random.next() as u8),
                3 if bytes.len() > 14 => drop(bytes.remove(at)),
                _ => bytes[at] = [0, 0x7f, 0x80, 0xff][random.below(4)],
            }
        }
        seal(&mut bytes);
        match decode(&bytes) {
            Ok(snapshot) => {
                accepted += 1;
                assert_eq!(encode(&snapshot).bytes, bytes);
            }
            Err(error) => drop(errors.insert(format!("{error:?}"))),
        }
    }
    assert!(accepted > 1000, "{accepted}");
    // Se alcanzan las validaciones internas. Repetir una identidad entera al azar
    // es improbable: eso lo prueba `cada_campo_de_una_entrada_se_valida`.
    for error in [
        "InvalidAge",
        "InvalidEncoding",
        "InvalidHeader",
        "InvalidLength",
        "InvalidOrder",
        "InvalidType",
        "InvalidValue",
        "Truncated",
    ] {
        assert!(errors.contains(error), "{error}: {errors:?}");
    }
}

/// Sin recalcular nada: un cambio de un bit o un corte siempre se detecta.
#[test]
fn toda_corrupcion_de_un_bit_se_detecta() {
    for vector in [EMPTY, TYPES, LISTS, NAV] {
        let good = hex(vector);
        for at in 0..good.len() {
            assert!(decode(&good[..at]).is_err());
            for bit in 0..8 {
                let mut bytes = good.clone();
                bytes[at] ^= 1 << bit;
                assert!(decode(&bytes).is_err(), "byte {at}, bit {bit}");
            }
        }
    }
}

#[test]
fn los_diagnosticos_no_muestran_datos() {
    let f = fixture_with(config().owner("QA_SECRET_013D_DUENO"));
    let signal = Signal::new("QA_SECRET_013D_VALOR".to_string());
    f.registry.register(&f.scope, "QA_SECRET_013D_ID", &signal);
    let encoded = (f.registry.capture().unwrap()).encode(&limits()).unwrap();
    let decoded = decode(&encoded.bytes).unwrap();
    let shown = format!("{encoded:?} {decoded:?} {:?} {:?}", f.registry, config());
    assert!(!shown.contains("QA_SECRET"), "{shown}");
}

// --- Pila de navegación (NRS2) ----------------------------------------------

fn page(route: &str, instance: u64, params: &str) -> SavedPage {
    SavedPage {
        route: route.into(),
        params: params.into(),
        instance,
    }
}

/// `NRS2` sin valores con la pila escrita a mano: `pages` va tal cual detrás
/// de la cantidad `count`.
fn stack_bytes(count: &[u8], pages: &[u8]) -> Vec<u8> {
    let mut bytes = [
        b"NRS2".as_slice(),
        &[0; 8],
        b"\0\0\x01a\0\0",
        count,
        pages,
        b"\0",
    ]
    .concat();
    seal(&mut bytes);
    bytes
}

fn text_bytes(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut len = text.len();
    loop {
        let more = len > 0x7f;
        bytes.push((len as u8 & 0x7f) | (u8::from(more) << 7));
        len >>= 7;
        if !more {
            break;
        }
    }
    [bytes, text.as_bytes().to_vec()].concat()
}

#[test]
fn el_vector_de_navegacion_no_cambia() {
    let decoded = decode(&hex(NAV)).unwrap();
    let pages: Vec<_> = (decoded.stack.iter())
        .map(|page| (&*page.route, page.instance, &*page.params))
        .collect();
    assert_eq!(
        pages,
        [
            ("inicio", 101, ""),
            ("pedidos", 102, ""),
            ("detalle", 103, "154"),
            ("editar", 104, "154")
        ]
    );
    assert_eq!((decoded.pages(), decoded.len()), (4, 4));
    assert_eq!(encode(&decoded).bytes, hex(NAV));
    // Sin páginas se sigue escribiendo la versión 1, byte a byte.
    let mut values = decode(&hex(NAV)).unwrap();
    values.stack.clear();
    assert_eq!(encode(&values).bytes[3], b'1');
}

#[test]
fn cada_campo_de_la_pila_se_valida() {
    let one = |route: &str, instance: &[u8], params: &str| {
        [text_bytes(route), instance.to_vec(), text_bytes(params)].concat()
    };
    let good = one("a", b"\x01", "");
    assert_eq!(decode(&stack_bytes(b"\x01", &good)).unwrap().pages(), 1);
    let cases: [(&[u8], Vec<u8>, DecodeError); 9] = [
        (b"\0", Vec::new(), DecodeError::InvalidStack),
        (b"\x01", one("", b"\x01", ""), DecodeError::InvalidStack),
        (b"\x01", one("a", b"\0", ""), DecodeError::InvalidStack),
        // 2⁶³: por encima de lo que se guarda.
        (
            b"\x01",
            one("a", b"\x80\x80\x80\x80\x80\x80\x80\x80\x80\x01", ""),
            DecodeError::InvalidStack,
        ),
        (
            b"\x01",
            one("a", b"\x81\x00", ""),
            DecodeError::InvalidStack,
        ),
        (
            b"\x02",
            [good.clone(), good.clone()].concat(),
            DecodeError::InvalidStack,
        ),
        (
            b"\x01",
            one(&"r".repeat(257), b"\x01", ""),
            DecodeError::TooLarge,
        ),
        (
            b"\x01",
            one("a", b"\x01", &"x".repeat(1025)),
            DecodeError::TooLarge,
        ),
        (b"\x65", good.repeat(101), DecodeError::TooManyPages),
    ];
    for (n, (count, pages, error)) in cases.into_iter().enumerate() {
        assert_eq!(rejected(&stack_bytes(count, &pages)), error, "caso {n}");
    }
    // El mayor número que se guarda sí vale.
    let mut max = Vec::new();
    let mut value = MAX_INSTANCE;
    while value > 0x7f {
        max.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    max.push(value as u8);
    assert!(decode(&stack_bytes(b"\x01", &one("a", &max, ""))).is_ok());
    // Una pila que se corta a mitad.
    let full = stack_bytes(b"\x02", &[good.clone(), one("b", b"\x02", "z")].concat());
    let cut = [&full[..full.len() - 3], b"\0".as_slice()].concat();
    let mut cut = cut;
    seal(&mut cut);
    assert!(decode(&cut).is_err());
}

#[test]
fn los_limites_de_la_pila_tambien_se_aplican_al_leer() {
    let bytes = hex(NAV);
    let read = |limits: Limits| Snapshot::decode(&bytes, &limits).map(|s| s.pages());
    assert_eq!(read(limits().pages(4)), Ok(4));
    assert_eq!(read(limits().pages(3)), Err(DecodeError::TooManyPages));
    assert_eq!(read(limits().params(2)), Err(DecodeError::TooLarge));
    assert_eq!(read(limits().navigation(20)), Err(DecodeError::TooLarge));
    assert_eq!(
        read(limits().memory(4 * ENTRY_COST)),
        Err(DecodeError::TooLarge)
    );
}

#[test]
fn una_pila_que_no_cabe_se_guarda_desde_la_raiz_sin_sus_valores() {
    let mut snapshot = snapshot(vec![
        number("p:1", "n", 1),
        number("p:2", "n", 2),
        number("p:3/c:x", "n", 3),
        number("", "raiz", 9),
    ]);
    snapshot.stack = vec![page("a", 1, ""), page("b", 2, "x"), page("c", 3, "")];
    let full = encode(&snapshot);
    assert_eq!((full.pages, full.entries), (3, 4));
    for (limits, pages) in [
        (limits().pages(2), 2),
        (limits().params(0), 1),
        (limits().navigation(8), 1),
    ] {
        let encoded = snapshot.encode(&limits).unwrap();
        assert_eq!(encoded.pages, pages);
        let decoded = Snapshot::decode(&encoded.bytes, &limits).unwrap();
        let paths: Vec<_> = decoded.entries.iter().map(|e| e.path.to_string()).collect();
        assert!(
            paths.contains(&String::new()),
            "lo que no es de una página sigue"
        );
        assert_eq!(paths.len(), pages + 1, "{paths:?}");
    }
    // Una instancia que no se puede guardar corta ahí; un repetido, también.
    snapshot.stack[1].instance = MAX_INSTANCE + 1;
    assert_eq!(encode(&snapshot).pages, 1);
    snapshot.stack[1].instance = 1;
    assert_eq!(encode(&snapshot).pages, 1);
    // Sin sitio para ninguna página, `NRS1` con lo que no es de páginas.
    snapshot.stack[1].instance = 2;
    snapshot.stack[0].route = "".into();
    let encoded = encode(&snapshot);
    assert_eq!(
        (encoded.pages, encoded.entries, encoded.bytes[3]),
        (0, 1, b'1')
    );
}

// ------------------------------------------------------------------ NRS3

fn editor_entry(
    id: &str,
    area: bool,
    base: &str,
    draft: &str,
    travels: bool,
    at: (u64, u64),
) -> SavedEntry {
    use super::super::editor::fingerprint;
    use super::super::slot::{EditorData, Scalar};
    let scalar = if area { Scalar::Area } else { Scalar::Field };
    entry(
        "c:cliente",
        id,
        Kind { scalar, depth: 0 },
        Value {
            some: 0,
            data: Data::Editor(EditorData {
                base: fingerprint(base),
                base_len: base.len() as u64,
                draft: fingerprint(draft),
                text: travels.then(|| draft.into()),
                anchor: at.0,
                caret: at.1,
            }),
        },
    )
}

fn editors() -> Snapshot {
    snapshot(vec![
        editor_entry("\u{1}nombre", false, "José", "José Pérez", true, (10, 4)),
        editor_entry("\u{1}notas", true, "a\nb", "a\nb", false, (3, 1)),
    ])
}

#[test]
fn los_vectores_nrs3_no_cambian() {
    let bytes = encode(&editors()).bytes;
    assert_eq!(bytes, hex(EDITORS));
    let decoded = decode(&bytes).unwrap();
    let expected = editors();
    assert_eq!(decoded.entries.len(), expected.entries.len());
    for (got, want) in decoded.entries.iter().zip(&expected.entries) {
        assert_eq!(
            (&got.path, &got.id, got.carries),
            (&want.path, &want.id, want.carries)
        );
        assert!(got.kind == want.kind);
        let (Data::Editor(got), Data::Editor(want)) = (&got.value.data, &want.value.data) else {
            panic!("no es un editor");
        };
        assert!(got == want);
    }
    assert!(decoded.stack.is_empty());
    // Y vuelve a escribirse igual.
    assert_eq!(encode(&decoded).bytes, bytes);
}

/// Bytes de `EDITORS` cambiados en `at` y vueltos a sellar.
fn edited(change: impl FnOnce(&mut Vec<u8>)) -> DecodeError {
    let mut bytes = hex(EDITORS);
    change(&mut bytes);
    seal(&mut bytes);
    rejected(&bytes)
}

fn find(bytes: &[u8], needle: &[u8]) -> usize {
    bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap()
}

#[test]
fn un_editor_invalido_se_rechaza_entero() {
    // Marcas desconocidas.
    let error = edited(|b| {
        let at = find(b, b"\x01nombre") + 9;
        b[at] = 3;
    });
    assert_eq!(error, DecodeError::InvalidValue);
    // Ancla fuera de los 10 caracteres del texto que viaja.
    let error = edited(|b| {
        let at = find(b, "Pérez".as_bytes()) + "Pérez".len();
        b[at] = 11;
    });
    assert_eq!(error, DecodeError::InvalidValue);
    // Un editor sin el prefijo de los editores, y un valor con él.
    let error = edited(|b| {
        let at = find(b, b"\x01nombre");
        b[at] = b'_';
    });
    assert_eq!(error, DecodeError::InvalidValue);
    let error = edited(|b| {
        let at = find(b, b"\x01nombre") + 7;
        b[at] = 14;
    });
    assert_eq!(
        error,
        DecodeError::InvalidValue,
        "un texto no puede llevar el prefijo"
    );
    // Un editor dentro de un `Option` no existe.
    let error = edited(|b| {
        let at = find(b, b"\x01nombre") + 7;
        b[at] |= 1 << 5;
    });
    assert_eq!(error, DecodeError::InvalidType);
    // Truncado en cualquier punto.
    let bytes = hex(EDITORS);
    for len in HEADER_LEN..bytes.len() {
        let mut short = bytes[..len].to_vec();
        seal(&mut short);
        assert!(decode(&short).is_err(), "{len}");
    }
}

const HEADER_LEN: usize = 12;

#[test]
fn los_editores_solo_existen_en_nrs3() {
    // La misma entrada de editor en `NRS1`.
    let bytes = hex(EDITORS);
    let entries = &bytes[find(&bytes, b"\x09c:cliente") - 1..];
    let mut raw = raw(2, &[]);
    raw.entries = entries.to_vec();
    assert_eq!(raw.rejected(), DecodeError::InvalidType);
    // `NRS3` sin editores no es una forma válida: se escribe `NRS1`.
    let plain = encode(&snapshot(vec![number("a", "v", 1)])).bytes;
    assert_eq!(plain[3], b'1');
    let mut relabeled = plain.clone();
    relabeled[3] = b'3';
    relabeled.insert(HEADER_LEN + plain_config_len(&plain), 0);
    seal(&mut relabeled);
    assert_eq!(rejected(&relabeled), DecodeError::InvalidHeader);
}

/// Bytes de canal, esquema, app, versión y dueño de `config()`.
fn plain_config_len(_: &[u8]) -> usize {
    1 + 1 + 1 + "prueba".len() + 1 + 1
}

#[test]
fn el_presupuesto_cuenta_el_editor_entero() {
    let bytes = encode(&editors()).bytes;
    let exact = limits().total(bytes.len());
    assert_eq!(editors().encode(&exact).unwrap().bytes, bytes);
    // Un byte menos: sale un editor entero, nunca un texto a medias.
    let short = editors().encode(&limits().total(bytes.len() - 1)).unwrap();
    let decoded = decode(&short.bytes).unwrap();
    assert_eq!(decoded.entries.len(), 1);
    // Un texto por encima del límite no viaja.
    let small = editors().encode(&limits().text(9)).unwrap();
    let ids: Vec<_> = decode(&small.bytes)
        .unwrap()
        .entries
        .iter()
        .map(|e| e.id.to_string())
        .collect();
    assert_eq!(ids, ["\u{1}notas"]);
}

// ------------------------------------------------------------------ NRS4

fn scroll_data(anchors: Vec<(u64, f32)>) -> super::super::slot::ScrollData {
    super::super::slot::ScrollData {
        anchored: !anchors.is_empty(),
        horizontal: false,
        offset: [0.0, 7680.0],
        viewport: [400.0, 600.0],
        max: [0.0, 49400.0],
        anchors,
    }
}

fn scroll_entry(id: &str, data: super::super::slot::ScrollData) -> SavedEntry {
    use super::super::slot::Scalar;
    entry(
        "c:lista",
        id,
        Kind {
            scalar: Scalar::Scroll,
            depth: 0,
        },
        Value {
            some: 0,
            data: Data::Scroll(data),
        },
    )
}

fn scrolls() -> Snapshot {
    let mut form = scroll_data(Vec::new());
    form.offset = [0.0, 735.5];
    form.max = [0.0, 1200.0];
    snapshot(vec![
        scroll_entry("\u{2}formulario", form),
        scroll_entry(
            "\u{2}productos",
            scroll_data(vec![(0x0123_4567_89ab_cdef, -17.0), (42, 33.0)]),
        ),
    ])
}

fn scroll_of(snapshot: &Snapshot, index: usize) -> &super::super::slot::ScrollData {
    match &snapshot.entries[index].value.data {
        Data::Scroll(data) => data,
        _ => panic!("no es un scroll"),
    }
}

fn reencoded(data: super::super::slot::ScrollData) -> Result<Snapshot, DecodeError> {
    decode(&encode(&snapshot(vec![scroll_entry("\u{2}s", data)])).bytes)
}

#[test]
fn los_vectores_nrs4_no_cambian() {
    let bytes = encode(&scrolls()).bytes;
    assert_eq!(bytes, hex(SCROLLS));
    let decoded = decode(&bytes).unwrap();
    assert_eq!(decoded.entries.len(), 2);
    for index in 0..2 {
        assert!(scroll_of(&decoded, index) == scroll_of(&scrolls(), index));
    }
    assert_eq!(encode(&decoded).bytes, bytes, "una sola representación");
}

#[test]
fn nrs4_solo_con_scrolls_y_admite_editores() {
    // Sin scrolls no cambia nada: los vectores anteriores siguen iguales.
    assert_eq!(encode(&editors()).bytes, hex(EDITORS));
    let mut entries = scrolls().entries;
    entries.extend(editors().entries);
    let both = snapshot(entries);
    let bytes = encode(&both).bytes;
    assert_eq!(&bytes[..4], b"NRS4");
    assert_eq!(decode(&bytes).unwrap().entries.len(), 4);
    // Un `NRS3` relabelado como `NRS4` no tiene scrolls: otra representación.
    let mut relabeled = hex(EDITORS);
    relabeled[3] = b'4';
    seal(&mut relabeled);
    assert_eq!(rejected(&relabeled), DecodeError::InvalidHeader);
    // Un scroll no cabe en `NRS3`.
    let mut relabeled = hex(SCROLLS);
    relabeled[3] = b'3';
    seal(&mut relabeled);
    assert_eq!(rejected(&relabeled), DecodeError::InvalidType);
}

#[test]
fn nrs4_rechaza_coordenadas_invalidas() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 1.0e8] {
        let mut data = scroll_data(Vec::new());
        data.offset[1] = bad;
        assert_eq!(
            reencoded(data).err(),
            Some(DecodeError::InvalidValue),
            "{bad}"
        );
        let mut data = scroll_data(Vec::new());
        data.viewport[0] = bad;
        assert_eq!(
            reencoded(data).err(),
            Some(DecodeError::InvalidValue),
            "{bad}"
        );
        let mut data = scroll_data(Vec::new());
        data.max[1] = bad;
        assert_eq!(
            reencoded(data).err(),
            Some(DecodeError::InvalidValue),
            "{bad}"
        );
    }
    for bad in [f32::NAN, f32::INFINITY, -1.0e8, 1.0e8] {
        let data = scroll_data(vec![(1, bad)]);
        assert_eq!(
            reencoded(data).err(),
            Some(DecodeError::InvalidValue),
            "{bad}"
        );
    }
    // Una distancia negativa es válida: la fila asoma por arriba.
    assert!(reencoded(scroll_data(vec![(1, -250.0)])).is_ok());
}

#[test]
fn nrs4_rechaza_anclas_invalidas() {
    let many: Vec<(u64, f32)> = (0..=super::super::MAX_ANCHORS as u64)
        .map(|hash| (hash, 0.0))
        .collect();
    assert_eq!(
        reencoded(scroll_data(many)).err(),
        Some(DecodeError::InvalidValue)
    );
    let limit: Vec<(u64, f32)> = (0..super::super::MAX_ANCHORS as u64)
        .map(|hash| (hash, 0.0))
        .collect();
    assert!(reencoded(scroll_data(limit)).is_ok());
    assert_eq!(
        reencoded(scroll_data(vec![(7, 0.0), (7, 10.0)])).err(),
        Some(DecodeError::InvalidValue),
        "huella repetida"
    );
    let mut data = scroll_data(vec![(7, 0.0)]);
    data.anchored = false;
    assert_eq!(
        reencoded(data).err(),
        Some(DecodeError::InvalidValue),
        "anclas sin marca"
    );
    // Marcas desconocidas: el byte que sigue a tipo y edad.
    let mut bytes = encode(&snapshot(vec![scroll_entry(
        "\u{2}s",
        scroll_data(Vec::new()),
    )]))
    .bytes;
    let at = bytes.windows(2).position(|pair| pair == [17, 0]).unwrap() + 2;
    bytes[at] = 4;
    seal(&mut bytes);
    assert_eq!(rejected(&bytes), DecodeError::InvalidValue);
}

#[test]
fn nrs4_el_prefijo_y_el_tipo_van_juntos() {
    assert_eq!(
        decode(
            &encode(&snapshot(vec![scroll_entry(
                "sin-prefijo",
                scroll_data(Vec::new())
            )]))
            .bytes
        )
        .err(),
        Some(DecodeError::InvalidValue)
    );
    let plain = entry("c:lista", "\u{2}s", u32::KIND, 7_u32.to_value());
    assert_eq!(
        decode(&encode(&snapshot(vec![plain])).bytes).err(),
        Some(DecodeError::InvalidValue)
    );
}

#[test]
fn nrs4_los_scrolls_salen_antes_que_los_valores() {
    let mut entries: Vec<SavedEntry> = (0..20)
        .map(|n| {
            entry(
                "c:app",
                &format!("valor{n:02}"),
                u32::KIND,
                (n as u32).to_value(),
            )
        })
        .collect();
    let anchors: Vec<(u64, f32)> = (0..8).map(|hash| (hash, 0.0)).collect();
    for n in 0..20 {
        entries.push(scroll_entry(
            &format!("\u{2}s{n:02}"),
            scroll_data(anchors.clone()),
        ));
    }
    let all = snapshot(entries);
    let full = encode(&all);
    // Un presupuesto que no alcanza para todo: entran todos los valores y solo
    // algunos scrolls.
    let room = full.bytes.len() - 400;
    let limited = all.encode(&limits().total(room)).unwrap();
    let decoded = decode(&limited.bytes).unwrap();
    let values = decoded
        .entries
        .iter()
        .filter(|e| !e.kind.is_scroll())
        .count();
    let kept = decoded
        .entries
        .iter()
        .filter(|e| e.kind.is_scroll())
        .count();
    assert_eq!(values, 20);
    assert!(kept < 20 && kept > 0, "scrolls {kept}");
    assert_eq!(limited.omitted, 20 - kept);
}

#[test]
fn nrs4_tamano_por_modalidad() {
    let one = |data| {
        encode(&snapshot(vec![scroll_entry("\u{2}s", data)]))
            .bytes
            .len()
    };
    let empty = encode(&snapshot(Vec::new())).bytes.len();
    let position = one(scroll_data(Vec::new()));
    let anchors: Vec<(u64, f32)> = (0..8).map(|hash| (hash, 0.0)).collect();
    let anchored = one(scroll_data(anchors));
    // Pila vacía 1, prefijo 1, ruta 1 + 7, nombre 1 + 2, tipo y edad 2; el
    // valor de posición: marcas 1, seis flotantes 24 y la cantidad 1.
    assert_eq!(position - empty, 1 + 1 + 8 + 3 + 2 + 1 + 24 + 1);
    assert_eq!(anchored - position, 8 * 12);
}

#[test]
fn nrs4_bytes_alterados_no_provocan_un_panic() {
    let good = hex(SCROLLS);
    for at in 0..good.len() {
        for flip in [0x01_u8, 0x80, 0xff] {
            let mut bytes = good.clone();
            bytes[at] ^= flip;
            seal(&mut bytes);
            let _ = decode(&bytes);
        }
    }
}
