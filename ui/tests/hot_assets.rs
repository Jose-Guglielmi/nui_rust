//! Imágenes reemplazadas en caliente: toda instancia, viva o futura, muestra la
//! última versión recibida. Se comprueban los píxeles de la textura, no la
//! respuesta del protocolo.

#![cfg(debug_assertions)]

use engine::{
    EngineConfig,
    state::{Signal, StateRuntime, drain_ui},
    taffy::Style,
    tree::{Paint, WidgetId, WidgetTree},
};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};
use ui::{Scope, UiContext};

const COMPILED: [u8; 3] = [200, 10, 10];
const OTHER: [u8; 3] = [10, 10, 200];
const B: [u8; 3] = [1, 180, 1];
const C: [u8; 3] = [90, 90, 9];
const KEY: &str = "assets/hot-image.png";

/// BMP de un solo color: cada color es una versión distinta del archivo.
fn image(color: [u8; 3]) -> Vec<u8> {
    let (side, row) = (4_u32, 12_u32);
    let mut bytes = b"BM".to_vec();
    for value in [54 + row * side, 0, 54, 40, side, side] {
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(1_u16.to_le_bytes());
    bytes.extend(24_u16.to_le_bytes());
    for value in [0, row * side, 0, 0, 0, 0] {
        bytes.extend(value.to_le_bytes());
    }
    for _ in 0..side * side {
        bytes.extend([color[2], color[1], color[0]]);
    }
    bytes
}

/// `nui dev` de una sola app.
struct Dev {
    stream: TcpStream,
    replies: BufReader<TcpStream>,
    addr: String,
}

impl Dev {
    fn connect() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        ui::hot::install_at(&mut EngineConfig::default(), addr.clone());
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let replies = BufReader::new(stream.try_clone().unwrap());
        Self {
            stream,
            replies,
            addr,
        }
    }

    fn send(&mut self, tree: &mut WidgetTree, path: &str, bytes: &[u8]) -> String {
        let frame = ui_view::hot_asset::encode_message(path, bytes).unwrap();
        self.send_frame(tree, &frame)
    }

    fn send_frame(&mut self, tree: &mut WidgetTree, frame: &[u8]) -> String {
        self.stream.write_all(b"NUI 2 imagenes 1 0\n").unwrap();
        self.stream.write_all(frame).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while ui::hot::pump(tree) == 0 {
            assert!(Instant::now() < until, "la app no recibió el asset");
            thread::sleep(Duration::from_millis(1));
        }
        let mut reply = String::new();
        self.replies.read_line(&mut reply).unwrap();
        let payload = reply.trim().split_once(" 1 0 ").unwrap().1;
        payload.to_owned()
    }

    /// Cambia la imagen y devuelve cuántas instancias se actualizaron.
    fn change(&mut self, tree: &mut WidgetTree, color: [u8; 3]) -> usize {
        let reply = self.send(tree, KEY, &image(color));
        assert!(reply.starts_with("ASSET_OK "), "{reply}");
        reply.rsplit(' ').next().unwrap().parse().unwrap()
    }
}

/// La cola de actualizaciones de UI es del proceso: un test no debe consumir el
/// trabajo de otro.
static TURN: Mutex<()> = Mutex::new(());

struct App {
    tree: WidgetTree,
    root: WidgetId,
    _turn: Option<MutexGuard<'static, ()>>,
}

impl App {
    fn new() -> Self {
        let turn = TURN.lock().unwrap_or_else(|poison| poison.into_inner());
        Self {
            _turn: Some(turn),
            ..Self::recreated()
        }
    }

    /// Otra ventana de la app que ya tiene el turno.
    fn recreated() -> Self {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        Self {
            tree,
            root,
            _turn: None,
        }
    }

    /// Monta una vista bajo la raíz y devuelve su `Scope`.
    fn mount(&mut self, view: impl FnOnce(&mut UiContext<'_>)) -> Scope {
        let scope = Scope::new();
        let mut context = UiContext::new(&mut self.tree, &scope, self.root).unwrap();
        view(&mut context);
        scope
    }

    /// Color de cada imagen con textura, en orden de árbol.
    fn shown(&self) -> Vec<[u8; 3]> {
        fn visit(tree: &WidgetTree, id: WidgetId, out: &mut Vec<[u8; 3]>) {
            if let Paint::Texture { handle } = tree.paint(id) {
                let rgba = &tree.textures().get(*handle).unwrap().rgba;
                out.push([rgba[0], rgba[1], rgba[2]]);
            }
            for child in tree.children(id) {
                visit(tree, *child, out);
            }
        }
        let mut out = Vec::new();
        visit(&self.tree, self.root, &mut out);
        out
    }

    #[track_caller]
    fn expect(&mut self, colors: &[[u8; 3]]) {
        let until = Instant::now() + Duration::from_secs(5);
        while self.shown() != colors {
            assert!(
                Instant::now() < until,
                "se ven {:?}, se esperaban {colors:?}",
                self.shown()
            );
            thread::sleep(Duration::from_millis(1));
            drain_ui(&StateRuntime::new(), &mut self.tree);
        }
    }
}

fn embedded(ui: &mut UiContext<'_>) {
    let _ = ui::view!(ui => Column {
        key: "incluida",
        Image { key: "foto", src: { ui::ImageSource::Asset(include_bytes!("../assets/hot-image.png")) }, width: 8, height: 8 }
    });
}

fn by_path(ui: &mut UiContext<'_>) {
    let _ = ui::view!(ui => Column {
        key: "por_ruta",
        Image { key: "foto_ruta", src: "assets/hot-image.png", width: 8, height: 8 }
    });
}

fn unrelated(ui: &mut UiContext<'_>) {
    let _ = ui::view!(ui => Column {
        key: "ajena",
        Image { key: "otra", src: { ui::ImageSource::Asset(include_bytes!("../assets/hot-image-other.png")) }, width: 8, height: 8 }
    });
}

#[test]
fn una_instancia_nueva_usa_la_version_vigente_y_no_la_compilada() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    let _first = app.mount(embedded);
    app.expect(&[COMPILED]);
    assert_eq!(dev.change(&mut app.tree, B), 1);
    // Sin esperar otro frame: la versión nueva ya venía decodificada.
    assert_eq!(app.shown(), [B]);
    let _second = app.mount(embedded);
    assert_eq!(app.shown(), [B, B]);
    let _third = app.mount(by_path);
    assert_eq!(app.shown(), [B, B, B]);
}

#[test]
fn desmontar_todo_y_volver_a_montar_conserva_la_version() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    let mut scope = app.mount(embedded);
    app.expect(&[COMPILED]);
    dev.change(&mut app.tree, B);
    for _ in 0..3 {
        scope.dismount(&mut app.tree);
        assert_eq!(app.shown(), Vec::<[u8; 3]>::new());
        scope = app.mount(embedded);
        app.expect(&[B]);
    }
}

#[test]
fn cambiar_sin_instancias_montadas_vale_para_la_proxima() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    assert_eq!(dev.change(&mut app.tree, B), 0);
    let _view = app.mount(embedded);
    app.expect(&[B]);
    let _path = app.mount(by_path);
    app.expect(&[B, B]);
}

#[test]
fn volver_a_la_version_original_y_seguir_cambiando() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    let _first = app.mount(embedded);
    app.expect(&[COMPILED]);
    for color in [B, C, COMPILED, B, COMPILED, C] {
        dev.change(&mut app.tree, color);
        let mut other = app.mount(embedded);
        app.expect(&[color, color]);
        other.dismount(&mut app.tree);
    }
}

#[test]
fn una_imagen_ajena_no_se_toca() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    let _first = app.mount(embedded);
    let _other = app.mount(unrelated);
    app.expect(&[COMPILED, OTHER]);
    let before = app.tree.textures().len();
    assert_eq!(dev.change(&mut app.tree, B), 1);
    let _again = app.mount(unrelated);
    app.expect(&[B, OTHER, OTHER]);
    assert_eq!(app.tree.textures().len(), before + 1);
}

#[test]
fn una_imagen_invalida_se_rechaza_y_queda_la_anterior() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    let _first = app.mount(embedded);
    app.expect(&[COMPILED]);
    dev.change(&mut app.tree, B);
    let whole = image(C);
    for broken in [&b""[..], b"no es una imagen", &whole[..30], &whole[..60]] {
        let reply = dev.send(&mut app.tree, KEY, broken);
        assert!(reply.starts_with("ASSET_REJECT imagen inv"), "{reply}");
        assert_eq!(app.shown(), [B]);
    }
    let _second = app.mount(embedded);
    app.expect(&[B, B]);
    dev.change(&mut app.tree, C);
    assert_eq!(app.shown(), [C, C]);
}

#[test]
fn un_contenido_que_no_coincide_con_su_hash_se_rechaza() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    let _first = app.mount(embedded);
    app.expect(&[COMPILED]);
    let mut frame = ui_view::hot_asset::encode_message(KEY, &image(B)).unwrap();
    *frame.last_mut().unwrap() ^= 1;
    let reply = dev.send_frame(&mut app.tree, &frame);
    assert!(reply.starts_with("ASSET_REJECT "), "{reply}");
    let _second = app.mount(embedded);
    app.expect(&[COMPILED, COMPILED]);
}

#[test]
fn reenviar_la_misma_version_no_recarga_nada() {
    fn handles(tree: &WidgetTree, id: WidgetId, out: &mut Vec<String>) {
        if let Paint::Texture { handle } = tree.paint(id) {
            out.push(format!("{handle:?}"));
        }
        for child in tree.children(id) {
            handles(tree, *child, out);
        }
    }
    let (mut dev, mut app) = (Dev::connect(), App::new());
    let _first = app.mount(embedded);
    app.expect(&[COMPILED]);
    dev.change(&mut app.tree, B);
    let (mut before, mut after) = (Vec::new(), Vec::new());
    handles(&app.tree, app.root, &mut before);
    assert_eq!(dev.change(&mut app.tree, B), 1);
    handles(&app.tree, app.root, &mut after);
    assert_eq!(before, after);
}

#[ui::component]
fn Avatar(ui: &mut UiContext<'_>, name: String) -> WidgetId {
    ui::view!(ui => Column {
        key: "avatar",
        Text { key: "nombre", text: { name } }
        Image { key: "cara", src: { ui::ImageSource::Asset(include_bytes!("../assets/hot-image.png")) }, width: 8, height: 8 }
    })
}

#[derive(PartialEq)]
struct Row {
    id: u32,
}

struct Model {
    open: Signal<bool>,
    rows: Signal<Vec<Arc<Row>>>,
}

#[test]
fn las_ramas_y_filas_que_aparecen_despues_muestran_la_vigente() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    let row = |id| Arc::new(Row { id });
    let model = Arc::new(Model {
        open: Signal::new(false),
        rows: Signal::new(vec![row(1)]),
    });
    let mounted = Arc::clone(&model);
    let _view = app.mount(move |ui| {
        let model = mounted;
        let _ = ui::view!(ui => Column {
            key: "dinamica",
            if model.open {
                Row { key: "rama",
                    Avatar { key: "rama_componente", name: "Ana" }
                    Image { key: "rama_ruta", src: "assets/hot-image.png", width: 8, height: 8 }
                }
            }
            for row in model.rows, key = row.id {
                Avatar { key: "fila", name: "Luz" }
            }
        });
    });
    app.expect(&[COMPILED]);
    dev.change(&mut app.tree, B);
    model.open.set(true);
    model.rows.set(vec![row(3), row(1), row(2)]);
    app.expect(&[B; 5]);
    model.open.set(false);
    app.expect(&[B; 3]);
    dev.change(&mut app.tree, C);
    model.open.set(true);
    app.expect(&[C; 5]);
}

#[test]
fn un_componente_montado_despues_muestra_la_vigente() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    dev.change(&mut app.tree, B);
    let _view = app.mount(|ui| {
        let _ = ui::view!(ui => Column {
            key: "pagina",
            Avatar { key: "uno", name: "Ana" }
            Avatar { key: "dos", name: "Luz" }
        });
    });
    app.expect(&[B, B]);
}

#[test]
fn otra_fuente_en_la_misma_instancia_no_hereda_el_asset() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    let scope = Scope::new();
    let mut ui = UiContext::new(&mut app.tree, &scope, app.root).unwrap();
    let mut handle = ui.image(KEY).width(8.).height(8.).mount();
    drop(ui);
    dev.change(&mut app.tree, B);
    handle.set_placeholder(&mut app.tree, [0., 0., 0., 1.]);
    app.expect(&[B]);
    // Bytes propios: ya no es el asset, aunque la instancia lo haya sido.
    handle.set_source(&mut app.tree, ui::ImageSource::Bytes(image(C).into()));
    app.expect(&[C]);
    dev.change(&mut app.tree, OTHER);
    handle.set_placeholder(&mut app.tree, [1., 0., 0., 1.]);
    app.expect(&[C]);
    // Y vuelve a serlo si la fuente es otra vez su ruta.
    handle.set_source(&mut app.tree, KEY);
    app.expect(&[OTHER]);
}

#[test]
fn otro_hilo_de_ui_del_mismo_proceso_arranca_con_la_vigente() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    let _first = app.mount(embedded);
    dev.change(&mut app.tree, B);
    app.expect(&[B]);
    let addr = dev.addr.clone();
    // Android recrea la Activity con otro hilo y otra configuración.
    let shown = thread::spawn(move || {
        ui::hot::install_at(&mut EngineConfig::default(), addr);
        let mut app = App::recreated();
        let _view = app.mount(embedded);
        app.expect(&[B]);
        app.shown()
    });
    assert_eq!(shown.join().unwrap(), [B]);
}

#[test]
fn doscientos_cambios_no_acumulan_texturas() {
    let (mut dev, mut app) = (Dev::connect(), App::new());
    let _first = app.mount(embedded);
    let _second = app.mount(by_path);
    dev.change(&mut app.tree, B);
    app.expect(&[B, B]);
    let before = app.tree.textures().len();
    for step in 0..200_u8 {
        let color = [step, 255 - step, 7];
        assert_eq!(dev.change(&mut app.tree, color), 2);
        assert_eq!(app.shown(), [color, color]);
        let mut extra = app.mount(embedded);
        assert_eq!(app.shown().len(), 3);
        extra.dismount(&mut app.tree);
        assert_eq!(app.tree.textures().len(), before, "cambio {step}");
    }
}

#[test]
fn sin_nui_dev_se_usa_la_compilada() {
    let mut app = App::new();
    let _view = app.mount(embedded);
    app.expect(&[COMPILED]);
}
