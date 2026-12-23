//! 013-F: el estado de interfaz va y vuelve por el estado guardado de la
//! plataforma sin que la app llame a `save_bytes`, `load_bytes` ni restaure
//! páginas.
//!
//! `SavedStateHost` hace de Android: entrega al arrancar lo que guardó la
//! generación anterior y pide bytes cuando "Android" guarda. Lo que pasa de una
//! generación a otra es solo lo que la plataforma guardaría en su `Bundle`.
//! Valores sintéticos.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::saved_state::SavedStateHost;
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::tree::WidgetTree;
use ui::UiContext;
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{self, Config, Limits, RestorationRegistry};

const SECRETO: &str = "QA_SENSITIVE_013F_marca";
const PRIVADO: &str = "QA_PRIVATE_013F_param";

fn contiene(bytes: &[u8], texto: &str) -> bool {
    bytes
        .windows(texto.len())
        .any(|parte| parte == texto.as_bytes())
}

/// Nota de intento de la app de cada prueba (ver `ui::restore`).
fn nota(app: &str) -> std::path::PathBuf {
    let seguro: String = app
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    std::env::temp_dir()
        .join("nui-restore-attempt")
        .join(seguro)
        .join(".nui-restore-attempt")
}

fn limpiar(app: &str) {
    let _ = std::fs::remove_file(nota(app));
}

/// Lo que Android guarda para la Activity entre generaciones.
#[derive(Default)]
struct Bundle(Option<Vec<u8>>);

impl Bundle {
    fn bytes(&self) -> &[u8] {
        self.0.as_deref().unwrap_or_default()
    }
}

#[derive(Default)]
struct Registro {
    montajes: BTreeMap<&'static str, usize>,
    cantidad: Option<Signal<i32>>,
    texto: Option<Signal<String>>,
    pestana: Option<Signal<i32>>,
    sensible: Option<Signal<String>>,
    params: Vec<(&'static str, String)>,
    /// Valor de negocio: no lo toca el registro.
    negocio: i32,
}

type Log = Rc<RefCell<Registro>>;

fn pagina(
    log: &Log,
    ruta: &'static str,
    falla: Rc<Cell<bool>>,
) -> impl Fn(&mut UiContext<'_>, String) + 'static {
    let log = log.clone();
    move |ui, params| {
        if ruta == "editar" && falla.get() {
            panic!("fallo de QA en el constructor de editar");
        }
        let (cantidad, texto, pestana) =
            (Signal::new(10), Signal::new(String::new()), Signal::new(0));
        restore::value(ui, "cantidad", &cantidad);
        restore::value(ui, "texto", &texto);
        restore::value(ui, "pestana", &pestana);
        let sensible = Signal::new(String::new());
        sensible.mark_sensitive();
        restore::value(ui, "sensible", &sensible);
        // Como los widgets de una app real: la página retiene sus señales.
        let propias = (
            cantidad.clone(),
            texto.clone(),
            pestana.clone(),
            sensible.clone(),
        );
        ui.scope().on_cleanup(move || drop(propias));
        let mut log = log.borrow_mut();
        *log.montajes.entry(ruta).or_default() += 1;
        log.params.push((ruta, params));
        log.cantidad = Some(cantidad);
        log.texto = Some(texto);
        log.pestana = Some(pestana);
        log.sensible = Some(sensible);
        drop(log);
        let _ = ui.text(ruta).mount();
    }
}

fn numero(params: &str) -> Option<String> {
    params.parse::<u32>().ok().map(|n| n.to_string())
}

struct Opciones {
    app: &'static str,
    dueno: &'static str,
    version: &'static str,
    esperar_dueno: bool,
    limites: Limits,
    restauracion: bool,
}

impl Opciones {
    fn de(app: &'static str) -> Self {
        Self {
            app,
            dueno: "cuenta-17",
            version: "1.0.0",
            esperar_dueno: false,
            limites: Limits::default(),
            restauracion: true,
        }
    }
}

/// Una generación: Activity, `App` y su host de estado de plataforma.
struct Gen {
    host: SavedStateHost,
    config: EngineConfig,
    tree: WidgetTree,
    nav: Navigator,
    registry: RestorationRegistry,
    log: Log,
    falla: Rc<Cell<bool>>,
}

enum Entrega<'a> {
    /// La plataforma ya entregó al montar (lo normal en Android).
    Antes(&'a Bundle),
    /// Todavía no: llega después del montaje.
    Tarde,
}

impl Gen {
    fn preparar(opciones: &Opciones) -> (Navigator, RestorationRegistry, Log, Rc<Cell<bool>>) {
        let (nav, log, falla) = (Navigator::new(), Log::default(), Rc::new(Cell::new(false)));
        for ruta in [
            "inicio",
            "inventario",
            "detalle",
            "editar",
            "historial",
            "configuracion",
            "privada",
            "autorizada",
        ] {
            nav.route(ruta, pagina(&log, ruta, falla.clone()));
        }
        nav.restore_with("detalle", numero)
            .restore_with("editar", numero)
            // Idempotente: al restaurar se vuelve a aplicar sobre lo guardado.
            .restore_with("autorizada", |p| numero(p.strip_prefix("ok-").unwrap_or(p)))
            .no_restore("privada")
            .start("inicio");
        let mut config = Config::new(opciones.app)
            .version(opciones.version)
            .owner(opciones.dueno)
            .limits(opciones.limites);
        if opciones.esperar_dueno {
            config = config.await_owner();
        }
        (nav, RestorationRegistry::new(config), log, falla)
    }

    fn arrancar(entrega: Entrega<'_>, opciones: &Opciones) -> Self {
        Self::arrancar_con(entrega, opciones, |_| {})
    }

    fn arrancar_con(entrega: Entrega<'_>, opciones: &Opciones, antes: impl FnOnce(&Self)) -> Self {
        let host = SavedStateHost::install();
        if let Entrega::Antes(bundle) = entrega {
            host.deliver(bundle.0.clone());
        }
        let (nav, registry, log, falla) = Self::preparar(opciones);
        let mut app = App::new("Inventario").navigator(nav.clone());
        if opciones.restauracion {
            app = app.restoration(registry.clone());
        }
        let config = ui::app::config(app);
        let gen_ = Self {
            host,
            config,
            tree: WidgetTree::new(),
            nav,
            registry,
            log,
            falla,
        };
        antes(&gen_);
        let mut gen_ = gen_;
        gen_.config.build_ui.take().unwrap()(&mut gen_.tree);
        gen_
    }

    /// Un frame; `presentado` dice si llegó a la superficie.
    fn frame(&mut self, presentado: bool) -> bool {
        if presentado {
            self.host.frame_presented();
        }
        let otro = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
        otro
    }

    /// Frames presentados hasta que la app no pida más.
    fn asentar(&mut self) {
        for _ in 0..8 {
            if !self.frame(true) {
                break;
            }
        }
    }

    fn ir(&mut self, ruta: &str, params: &str) {
        self.nav.push_with(ruta, params);
        self.asentar();
    }

    fn atras(&mut self) -> bool {
        let hecho = self.nav.pop();
        self.asentar();
        hecho
    }

    /// Android pide guardar: lo que se entregue sustituye al `Bundle`.
    fn guardar(&self, bundle: &mut Bundle) {
        if let Some(bytes) = self.host.save() {
            bundle.0 = (!bytes.is_empty()).then_some(bytes);
        }
    }

    fn arriba(&self) -> Option<String> {
        self.nav.current().map(|r| r.to_string())
    }

    fn montajes(&self, ruta: &str) -> usize {
        self.log.borrow().montajes.get(ruta).copied().unwrap_or(0)
    }

    fn cantidad(&self) -> i32 {
        self.log
            .borrow()
            .cantidad
            .as_ref()
            .map(Signal::get)
            .unwrap()
    }

    fn texto(&self) -> String {
        self.log.borrow().texto.as_ref().map(Signal::get).unwrap()
    }

    fn editar(&self, cantidad: i32, texto: &str, pestana: i32) {
        let log = self.log.borrow();
        log.cantidad.as_ref().unwrap().set(cantidad);
        log.texto.as_ref().unwrap().set(texto.to_owned());
        log.pestana.as_ref().unwrap().set(pestana);
        log.sensible.as_ref().unwrap().set(SECRETO.to_owned());
    }

    /// Cierre ordenado de la generación (Destroy).
    fn destruir(self) {
        let host = self.host.clone();
        drop(self);
        host.close();
    }

    /// Muerte del proceso: nada corre.
    fn matar(self) {
        std::mem::forget(self);
    }
}

/// Flujo de la demostración hasta Editar producto 154 con cantidad 37.
fn hasta_editar(gen_: &mut Gen) {
    gen_.asentar();
    gen_.ir("inventario", "");
    gen_.ir("detalle", "154");
    gen_.ir("editar", "154");
    gen_.editar(37, "nota autorizada", 2);
    gen_.asentar();
}

// ---------------------------------------------------------------- pruebas

#[test]
fn bytes_antes_de_montar_restauran_sin_construir_inicio() {
    let op = Opciones::de("pf-antes");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    a.matar();
    assert!(!contiene(bundle.bytes(), SECRETO));

    let mut b = Gen::arrancar(Entrega::Antes(&bundle), &op);
    // Antes de cualquier frame: la primera pantalla ya es la restaurada.
    assert_eq!(b.arriba().as_deref(), Some("editar"));
    assert_eq!(
        b.montajes("inicio"),
        0,
        "no se construye Inicio para tirarlo"
    );
    assert_eq!(b.montajes("editar"), 1);
    assert_eq!(
        (b.cantidad(), b.texto()),
        (37, "nota autorizada".to_owned())
    );
    assert_eq!(b.log.borrow().sensible.as_ref().unwrap().get(), "");
    b.asentar();
    assert!(b.atras());
    assert_eq!(b.arriba().as_deref(), Some("detalle"));
    assert!(
        b.log
            .borrow()
            .params
            .contains(&("detalle", "154".to_owned()))
    );
    assert!(b.atras());
    assert_eq!(b.arriba().as_deref(), Some("inventario"));
    assert!(b.atras());
    assert_eq!(b.arriba().as_deref(), Some("inicio"));
    b.destruir();
}

#[test]
fn entrega_tardia_reemplaza_la_pila_en_el_frame_siguiente() {
    let op = Opciones::de("pf-tarde");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    a.matar();

    let mut b = Gen::arrancar(Entrega::Tarde, &op);
    b.frame(true);
    assert_eq!(b.arriba().as_deref(), Some("inicio"));
    b.host.deliver(bundle.0.clone());
    b.asentar();
    assert_eq!(b.arriba().as_deref(), Some("editar"));
    assert_eq!(b.cantidad(), 37);
    assert!(!b.registry.is_restoring());
    b.destruir();
}

#[test]
fn los_bytes_se_consumen_una_vez_y_eventos_repetidos_no_cambian_nada() {
    let op = Opciones::de("pf-unica");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    let primero = bundle.0.clone();
    // Varias peticiones seguidas: mismo estado, mismos bytes.
    for _ in 0..5 {
        a.guardar(&mut bundle);
        assert_eq!(bundle.0, primero);
    }
    a.matar();
    let mut b = Gen::arrancar(Entrega::Antes(&bundle), &op);
    b.host.deliver(Some(b"otra entrega".to_vec()));
    b.asentar();
    assert_eq!(b.registry.stats().platform_received, 1);
    assert_eq!(b.montajes("editar"), 1, "un solo constructor");
    assert_eq!(
        engine::saved_state::take_platform_state(),
        engine::saved_state::PlatformState::Absent
    );
    b.destruir();
}

#[test]
fn la_generacion_nueva_no_ve_los_bytes_de_otra_activity() {
    let op = Opciones::de("pf-generacion");
    limpiar(op.app);
    let mut bundle_a = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&Bundle::default()), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle_a);
    // Otra Activity (reenvío de intent): su Bundle es suyo y está vacío.
    let mut b = Gen::arrancar(Entrega::Antes(&Bundle::default()), &op);
    b.asentar();
    assert_eq!(b.arriba().as_deref(), Some("inicio"));
    // `a` sigue con su estado; guardar en `b` no toca el Bundle de `a`.
    let mut bundle_b = Bundle::default();
    b.guardar(&mut bundle_b);
    assert_ne!(bundle_a.0, bundle_b.0);
    b.destruir();
    a.matar();
}

#[test]
fn una_generacion_que_no_monto_conserva_lo_recibido() {
    let op = Opciones::de("pf-intermedia");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    a.matar();
    // Activity intermedia que nunca montó la UI: sin handler, guarda lo suyo.
    let intermedia = SavedStateHost::install();
    intermedia.deliver(bundle.0.clone());
    let antes = bundle.0.clone();
    if let Some(bytes) = intermedia.save() {
        bundle.0 = Some(bytes);
    }
    assert_eq!(bundle.0, antes);
    intermedia.close();
    let mut c = Gen::arrancar(Entrega::Antes(&bundle), &op);
    c.asentar();
    assert_eq!(c.arriba().as_deref(), Some("editar"));
    c.destruir();
}

#[test]
fn cierre_durante_la_restauracion_no_aplica_nada() {
    let op = Opciones::de("pf-cierre");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    a.matar();
    let b = Gen::arrancar_con(Entrega::Tarde, &op, |g| g.registry.close());
    b.host.deliver(bundle.0.clone());
    let mut b = b;
    b.asentar();
    assert_eq!(b.montajes("editar"), 0);
    let mut despues = Bundle::default();
    b.guardar(&mut despues);
    assert!(despues.0.is_none(), "registro cerrado: no entrega nada");
    b.destruir();
}

#[test]
fn registro_desactivado_deja_el_bundle_como_estaba() {
    let mut op = Opciones::de("pf-desactivado");
    limpiar(op.app);
    op.restauracion = false;
    let mut bundle = Bundle(Some(b"de otra version".to_vec()));
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    a.asentar();
    assert_eq!(a.arriba().as_deref(), Some("inicio"));
    a.guardar(&mut bundle);
    assert_eq!(
        bundle.0.as_deref(),
        Some(&b"de otra version"[..]),
        "como antes de 013-F"
    );
    a.destruir();
}

#[test]
fn texto_que_excede_el_presupuesto_se_excluye_entero() {
    let op = Opciones::de("pf-presupuesto");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    let grande = "x".repeat(10 << 20);
    a.log.borrow().texto.as_ref().unwrap().set(grande);
    a.guardar(&mut bundle);
    assert!(bundle.bytes().len() <= 64 << 10);
    assert!(a.registry.stats().oversized >= 1);
    a.matar();
    let mut b = Gen::arrancar(Entrega::Antes(&bundle), &op);
    b.asentar();
    assert_eq!(
        (b.cantidad(), b.texto()),
        (37, String::new()),
        "fuera entero, no truncado"
    );
    b.destruir();
}

#[test]
fn captura_invalida_arranca_limpio_y_no_deja_nota() {
    let op = Opciones::de("pf-invalida");
    limpiar(op.app);
    for bundle in [
        Bundle(Some(b"NRS2 basura".to_vec())),
        Bundle(Some(vec![0; 4096])),
        Bundle(Some(Vec::new())),
    ] {
        let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
        a.asentar();
        assert_eq!(a.arriba().as_deref(), Some("inicio"));
        assert_eq!(a.montajes("inicio"), 1);
        assert!(!nota(op.app).exists());
        a.destruir();
    }
}

#[test]
fn otra_version_arranca_limpio() {
    let op = Opciones::de("pf-version");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    a.matar();
    let mut nueva = Opciones::de("pf-version");
    nueva.version = "2.0.0";
    let mut b = Gen::arrancar(Entrega::Antes(&bundle), &nueva);
    b.asentar();
    assert_eq!(b.arriba().as_deref(), Some("inicio"));
    assert_eq!(b.montajes("editar"), 0);
    b.destruir();
}

#[test]
fn otro_dueno_no_ejecuta_constructores_restaurados() {
    let op = Opciones::de("pf-dueno");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    a.matar();
    let mut otra = Opciones::de("pf-dueno");
    otra.dueno = "cuenta-18";
    let mut b = Gen::arrancar(Entrega::Antes(&bundle), &otra);
    b.asentar();
    assert_eq!(b.arriba().as_deref(), Some("inicio"));
    assert_eq!((b.montajes("detalle"), b.montajes("editar")), (0, 0));
    assert!(!nota(op.app).exists());
    b.destruir();
}

#[test]
fn cambio_de_dueno_en_marcha_no_guarda_lo_del_anterior() {
    let op = Opciones::de("pf-cambio");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.registry.change_owner("cuenta-18");
    a.guardar(&mut bundle);
    a.matar();
    // Ni el dueño anterior ni el nuevo recuperan las páginas del anterior.
    for dueno in ["cuenta-17", "cuenta-18"] {
        let mut op = Opciones::de("pf-cambio");
        op.dueno = dueno;
        let mut b = Gen::arrancar(Entrega::Antes(&bundle), &op);
        b.asentar();
        assert_eq!(b.montajes("editar"), 0, "{dueno}");
        b.destruir();
    }
}

#[test]
fn ruta_privada_y_parametros_sin_autorizar_no_llegan_a_la_plataforma() {
    let op = Opciones::de("pf-privada");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    a.asentar();
    a.ir("inventario", "");
    a.ir("autorizada", &format!("ok-{}", 7));
    a.ir("historial", PRIVADO);
    a.ir("privada", PRIVADO);
    a.guardar(&mut bundle);
    assert!(!contiene(bundle.bytes(), PRIVADO));
    assert!(
        !contiene(bundle.bytes(), "ok-7"),
        "solo lo transformado por restore_with"
    );
    a.matar();
    let mut b = Gen::arrancar(Entrega::Antes(&bundle), &op);
    b.asentar();
    // `historial` trae parámetros sin autorizar: corta la pila ahí.
    assert_eq!(b.arriba().as_deref(), Some("autorizada"));
    assert_eq!((b.montajes("privada"), b.montajes("historial")), (0, 0));
    assert!(
        b.log
            .borrow()
            .params
            .contains(&("autorizada", "7".to_owned()))
    );
    b.destruir();
}

#[test]
fn render_omitido_no_confirma_la_restauracion() {
    let op = Opciones::de("pf-omitido");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    a.matar();
    let mut b = Gen::arrancar(Entrega::Antes(&bundle), &op);
    // `on_frame` corre con el render omitido o fallido: no basta.
    for _ in 0..5 {
        b.frame(false);
    }
    assert!(b.registry.is_restoring());
    assert!(
        nota(op.app).exists(),
        "la nota sigue mientras no se presente"
    );
    assert!(b.frame(true) || !b.registry.is_restoring());
    assert!(!b.registry.is_restoring());
    assert!(!nota(op.app).exists(), "presentado: la nota se borra");
    b.destruir();
}

#[test]
fn arranque_fallido_repetido_empieza_limpio_y_luego_recupera() {
    let op = Opciones::de("pf-fallido");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    a.matar();

    // 1) El constructor restaurado falla: el proceso muere sin confirmar.
    let fallo = catch_unwind(AssertUnwindSafe(|| {
        let host = SavedStateHost::install();
        host.deliver(bundle.0.clone());
        let (nav, registry, _log, falla) = Gen::preparar(&op);
        falla.set(true);
        let app = App::new("Inventario").navigator(nav).restoration(registry);
        let mut config = ui::app::config(app);
        let mut tree = WidgetTree::new();
        let build = config.build_ui.take().unwrap();
        std::mem::forget(config);
        build(&mut tree);
    }));
    assert!(fallo.is_err());
    assert!(nota(op.app).exists(), "el intento quedó anotado");

    // 2) Android entrega lo mismo otra vez: arranque limpio, sin bucle.
    let mut b = Gen::arrancar(Entrega::Antes(&bundle), &op);
    b.falla.set(true);
    b.asentar();
    assert_eq!(b.arriba().as_deref(), Some("inicio"));
    assert_eq!(b.montajes("editar"), 0);
    assert_eq!(b.registry.stats().platform_unconfirmed, 1);
    assert!(!nota(op.app).exists());
    // 3) Una captura nueva y válida vuelve con normalidad.
    b.falla.set(false);
    b.ir("inventario", "");
    b.ir("detalle", "9");
    b.guardar(&mut bundle);
    b.matar();
    let mut c = Gen::arrancar(Entrega::Antes(&bundle), &op);
    c.asentar();
    assert_eq!(c.arriba().as_deref(), Some("detalle"));
    assert!(!nota(op.app).exists());
    c.destruir();
}

#[test]
fn una_nota_de_otra_captura_no_impide_restaurar() {
    let op = Opciones::de("pf-otra-nota");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    a.matar();
    std::fs::create_dir_all(nota(op.app).parent().unwrap()).unwrap();
    std::fs::write(nota(op.app), "nra1 0123456789abcdef\n").unwrap();
    let mut b = Gen::arrancar(Entrega::Antes(&bundle), &op);
    b.asentar();
    assert_eq!(b.arriba().as_deref(), Some("editar"));
    b.destruir();
}

#[test]
fn dueno_pendiente_retiene_sin_mostrar_nada_privado() {
    let op = Opciones::de("pf-pendiente");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    a.matar();
    let original = bundle.0.clone();

    let mut espera = Opciones::de("pf-pendiente");
    espera.esperar_dueno = true;
    let mut b = Gen::arrancar(Entrega::Antes(&bundle), &espera);
    b.asentar();
    assert_eq!(b.arriba().as_deref(), Some("inicio"));
    assert_eq!(
        b.montajes("editar"),
        0,
        "nada de la captura antes de confirmar"
    );
    assert!(b.registry.awaits_owner());
    // Android guarda mientras se verifica la sesión: se conserva la captura.
    b.guardar(&mut bundle);
    assert_eq!(bundle.0, original);
    b.registry.confirm_owner("cuenta-17");
    b.asentar();
    assert_eq!(b.arriba().as_deref(), Some("editar"));
    assert_eq!(b.cantidad(), 37);
    b.destruir();

    // Otra cuenta: se rechaza sin ejecutar nada.
    let mut c = Gen::arrancar(Entrega::Antes(&bundle), &espera);
    c.asentar();
    c.registry.confirm_owner("cuenta-99");
    c.asentar();
    assert_eq!(c.arriba().as_deref(), Some("inicio"));
    assert_eq!(c.montajes("editar"), 0);
    c.destruir();

    // Sesión inválida: la app la descarta.
    let mut d = Gen::arrancar(Entrega::Antes(&bundle), &espera);
    d.asentar();
    d.registry.discard_saved();
    d.asentar();
    assert_eq!(d.montajes("editar"), 0);
    let mut despues = Bundle::default();
    d.guardar(&mut despues);
    assert!(!despues.bytes().is_empty());
    assert!(!contiene(despues.bytes(), "editar"));
    d.destruir();
}

#[test]
fn pagina_cubierta_no_envejece_con_recreaciones_y_una_cerrada_no_vuelve() {
    let op = Opciones::de("pf-edad");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    a.asentar();
    a.ir("inventario", "");
    a.ir("detalle", "154");
    a.editar(41, "cubierta", 1);
    a.ir("historial", "");
    a.guardar(&mut bundle);
    a.matar();
    // 50 recreaciones sin volver nunca a `detalle`.
    for _ in 0..50 {
        let mut g = Gen::arrancar(Entrega::Antes(&bundle), &op);
        g.asentar();
        assert_eq!(g.arriba().as_deref(), Some("historial"));
        g.guardar(&mut bundle);
        g.destruir();
    }
    let mut b = Gen::arrancar(Entrega::Antes(&bundle), &op);
    b.asentar();
    assert!(b.atras());
    assert_eq!(b.arriba().as_deref(), Some("detalle"));
    assert_eq!(b.cantidad(), 41);
    // Cerrada a propósito: no vuelve por pendientes viejos.
    assert!(b.atras());
    b.guardar(&mut bundle);
    b.destruir();
    let mut c = Gen::arrancar(Entrega::Antes(&bundle), &op);
    c.asentar();
    assert_eq!(c.arriba().as_deref(), Some("inventario"));
    c.ir("detalle", "154");
    assert_eq!(c.cantidad(), 10, "valores de la página cerrada descartados");
    c.destruir();
}

#[test]
fn el_valor_de_negocio_no_viaja_por_la_plataforma() {
    let op = Opciones::de("pf-negocio");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.log.borrow_mut().negocio = 5;
    a.guardar(&mut bundle);
    a.matar();
    let b = Gen::arrancar(Entrega::Antes(&bundle), &op);
    assert_eq!(b.log.borrow().negocio, 0);
    b.destruir();
}

#[test]
fn diez_recreaciones_en_el_mismo_proceso() {
    let op = Opciones::de("pf-diez");
    limpiar(op.app);
    let mut bundle = Bundle::default();
    let mut a = Gen::arrancar(Entrega::Antes(&bundle), &op);
    hasta_editar(&mut a);
    a.guardar(&mut bundle);
    a.destruir();
    for i in 0..10 {
        let mut g = Gen::arrancar(Entrega::Antes(&bundle), &op);
        g.asentar();
        assert_eq!(g.arriba().as_deref(), Some("editar"), "recreación {i}");
        assert_eq!(g.cantidad(), 37);
        assert_eq!(g.montajes("editar"), 1);
        g.guardar(&mut bundle);
        g.destruir();
    }
    assert!(!nota(op.app).exists());
}
