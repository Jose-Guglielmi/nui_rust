//! Pruebas de la vigilancia: clasificación, tiempos con reloj inyectado, lectura
//! del árbol y secuencias aleatorias de guardados.

use super::*;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicUsize, Ordering};

const MS: fn(u64) -> Duration = Duration::from_millis;

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "nui-watch-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(crate::paths::canonicalize(path).unwrap())
    }

    fn write(&self, path: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        path
    }

    fn roots(&self) -> Vec<PathBuf> {
        vec![self.0.clone()]
    }

    fn reader(&self, filter: WatchFilter) -> Reader {
        Reader::new(&self.roots(), &self.0.join("target"), filter)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(self.0.join("src"), fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tree_of(files: &[(&str, &str)]) -> Tree {
    let files = files.iter().map(|(path, text)| {
        let stamp = FileStamp {
            modified: SystemTime::UNIX_EPOCH,
            len: text.len() as u64,
            content_hash: content_hash(text.as_bytes()),
            contents: Arc::from(text.as_bytes()),
        };
        (PathBuf::from(path), stamp)
    });
    Tree {
        files: files.collect(),
        ..Tree::default()
    }
}

fn role_of(path: &str, linked: Option<&[&str]>, sources: &[(&str, &str)]) -> Role {
    let tree = tree_of(sources);
    let linked = linked.map(|paths| paths.iter().map(PathBuf::from).collect());
    role(
        Path::new(path),
        &[PathBuf::from("/p")],
        linked.as_ref(),
        |path| tree.mentions(path),
    )
}

fn ignored(path: &str) -> bool {
    matches!(
        role_of(path, Some(&["/p/src/ui.rs"]), &[]),
        Role::Ignored(_)
    )
}

// ---- Clasificación

#[test]
fn los_archivos_de_paso_de_los_editores_no_cuentan() {
    for name in [
        ".DS_Store",
        "._ui.rs",
        "Thumbs.db",
        ".ui.rs.swp",
        ".ui.rs.swo",
        ".ui.rs.swx",
        "4913",
        "ui.rs~",
        "ui.rs.bak",
        "ui.rs.orig",
        "ui.rs.rej",
        "ui.rs.tmp",
        "ui.rs.tmp.4821.17a3",
        ".tmpA1b2C3",
        "sedAb12Cd",
        ".!4821!ui.rs",
        "#ui.rs#",
        ".#ui.rs",
        "ui.rs___jb_tmp___",
        "ui.rs___jb_old___",
        "ui.rs.vsctmp",
        ".goutputstream-X1Y2Z3",
        "descarga.part",
        "foto.png.crdownload",
        "~$informe.docx",
        ".~lock.tabla.ods#",
        "servidor.pid",
        "datos.lock",
        "registro.log",
        "datos.db-wal",
        "datos.db-shm",
        "datos.db-journal",
    ] {
        assert!(ignored(&format!("/p/src/{name}")), "{name}");
        // Sin una compilación previa la decisión es la misma.
        assert!(
            matches!(
                role_of(&format!("/p/src/{name}"), None, &[]),
                Role::Ignored(_)
            ),
            "{name}"
        );
    }
}

#[test]
fn las_carpetas_de_herramientas_y_temporales_no_cuentan() {
    for path in [
        "/p/.idea/workspace.xml",
        "/p/.vscode/settings.json",
        "/p/src/.cache/x.rs",
        "/p/.svn/entries",
        "/p/src/guardado.tmp/ui.rs",
        "/p/scripts/__pycache__/a.pyc",
    ] {
        assert!(ignored(path), "{path}");
    }
}

#[test]
fn lo_que_participa_en_la_compilacion_cuenta_siempre() {
    for path in [
        "/p/Cargo.toml",
        "/p/Cargo.lock",
        "/p/build.rs",
        "/p/rust-toolchain.toml",
        "/p/.cargo/config.toml",
        "/p/src/ui.rs",
    ] {
        for linked in [None, Some(&["/p/src/ui.rs"][..])] {
            assert_eq!(role_of(path, linked, &[]), Role::Input, "{path}");
        }
    }
}

#[test]
fn un_nombre_temporal_cuenta_si_cargo_lo_incorpora() {
    for path in [
        "/p/src/tabla.tmp",
        "/p/src/plantilla.bak",
        "/p/.datos/textos.rs",
        "/p/src/registro.log",
        "/p/README.md",
    ] {
        assert!(ignored(path), "{path}");
        assert_eq!(role_of(path, Some(&[path]), &[]), Role::Input, "{path}");
    }
}

#[test]
fn un_nombre_temporal_cuenta_si_un_fuente_lo_nombra() {
    let source = &[(
        "/p/src/ui.rs",
        "const T: &str = include_str!(\"tabla.tmp\");",
    )];
    assert_eq!(role_of("/p/src/tabla.tmp", None, source), Role::Input);
    assert!(matches!(
        role_of("/p/src/otra.tmp", None, source),
        Role::Ignored(_)
    ));
    let manifest = &[("/p/Cargo.toml", "readme = \"README.md\"")];
    let linked = Some(&["/p/src/ui.rs"][..]);
    assert_eq!(role_of("/p/README.md", linked, manifest), Role::Input);
}

#[test]
fn nombrar_un_archivo_no_es_contener_su_texto() {
    assert!(names("include_bytes!(\"../assets/foto.png\")", "foto.png"));
    assert!(names("icon = 'assets/foto.png'", "foto.png"));
    assert!(names("// ver foto.png, foto2.png", "foto.png"));
    assert!(!names(
        "\"mifoto.png\" \"foto.png2\" \"mi-foto.png\"",
        "foto.png"
    ));
    // El archivo de prueba de Vim no es una constante del programa.
    assert!(!names("const PUERTO: u16 = 4913;", "4913"));
    assert!(names("include!(\"datos/4913\")", "4913"));
    assert!(!names("cualquier cosa", ""));
}

#[test]
fn una_carpeta_declarada_por_build_rs_incluye_su_contenido() {
    let linked = Some(&["/p/idiomas"][..]);
    assert_eq!(role_of("/p/idiomas/es.log", linked, &[]), Role::Input);
    assert_eq!(role_of("/p/idiomas/sub/es.txt", linked, &[]), Role::Input);
    // La raíz entera no es una prueba sobre un archivo concreto.
    assert!(matches!(
        role_of("/p/es.log", Some(&["/p"]), &[]),
        Role::Ignored(_)
    ));
}

#[test]
fn un_modulo_sin_declarar_no_recompila_hasta_que_se_declara() {
    let linked = Some(&["/p/src/lib.rs"][..]);
    let without = &[("/p/src/lib.rs", "mod uia; // ui\nmod otro { }")];
    assert!(matches!(
        role_of("/p/src/ui.rs", linked, without),
        Role::Ignored(NOT_LINKED)
    ));
    for declaration in ["mod ui;", "pub(crate) mod  ui ;", "mod r#ui;", "mod\nui {"] {
        let with = &[("/p/src/lib.rs", declaration)];
        assert_eq!(
            role_of("/p/src/ui.rs", linked, with),
            Role::Input,
            "{declaration}"
        );
        assert_eq!(
            role_of("/p/src/ui/mod.rs", linked, with),
            Role::Input,
            "{declaration}"
        );
    }
    let path = &[("/p/src/lib.rs", "#[path = \"raro/ui.rs\"] mod vista;")];
    assert_eq!(role_of("/p/src/raro/ui.rs", linked, path), Role::Input);
}

#[test]
fn lo_desconocido_cuenta_y_los_assets_dependen_de_su_uso() {
    let linked = Some(&["/p/src/ui.rs"][..]);
    assert_eq!(role_of("/p/datos.json", linked, &[]), Role::Input);
    assert_eq!(role_of("/p/src/sin_extension", linked, &[]), Role::Input);
    assert_eq!(role_of("/p/assets/foto.png", linked, &[]), Role::Input);
    assert!(ignored("/p/assets/tabla.json"));
    let source = &[("/p/src/ui.rs", "leer(\"assets/tabla.json\")")];
    assert_eq!(role_of("/p/assets/tabla.json", linked, source), Role::Input);
    assert_eq!(role_of("/p/assets/tabla.json", None, &[]), Role::Input);
}

#[test]
fn nombres_legitimos_parecidos_a_temporales_cuentan() {
    for name in [
        "swap.rs",
        "bakery.rs",
        "logotipo.png",
        "template.rs",
        "partes.rs",
        "sedimento.rs",
        "tmp.rs",
        "4913.rs",
        "lock.rs",
    ] {
        assert_eq!(temporary_name(name), None, "{name}");
    }
}

#[test]
fn la_lista_de_cargo_admite_espacios_y_varias_lineas() {
    let text = "/t/app: /p/src/a.rs /p/con\\ espacio/b.rs\n\n/p/src/a.rs:\n/t/otro: /p/c.png\n";
    let expected: BTreeSet<_> = ["/p/src/a.rs", "/p/con espacio/b.rs", "/p/c.png"]
        .iter()
        .map(PathBuf::from)
        .collect();
    assert_eq!(parse_dep_info(text), expected);
    assert!(parse_dep_info("").is_empty());
}

// ---- Tiempos

#[test]
fn lo_aplicable_espera_poco_y_lo_dudoso_mas() {
    let start = Instant::now();
    let mut gate = Gate::default();
    assert_eq!((gate.ready(start), gate.deadline()), (None, None));
    gate.touch(start);
    assert_eq!(gate.ready(start + SETTLE - MS(1)), None);
    assert_eq!(gate.deadline(), Some(start + SETTLE));
    assert_eq!(gate.ready(start + SETTLE), Some(false));
    gate.doubt();
    assert_eq!(gate.deadline(), Some(start + DOUBT));
    assert_eq!(gate.ready(start + DOUBT - MS(1)), None);
    assert_eq!(gate.ready(start + DOUBT), Some(true));
}

#[test]
fn un_cambio_nuevo_reinicia_la_espera_dudosa() {
    let start = Instant::now();
    let mut gate = Gate::default();
    gate.touch(start);
    gate.doubt();
    gate.touch(start + MS(200));
    assert_eq!(gate.ready(start + MS(219)), None);
    assert_eq!(gate.ready(start + MS(220)), Some(false));
    gate.doubt();
    assert_eq!(gate.ready(start + DOUBT), None);
    assert_eq!(gate.ready(start + MS(200) + DOUBT), Some(true));
}

#[test]
fn una_rafaga_sin_pausas_avanza_igual() {
    let start = Instant::now();
    let mut gate = Gate::default();
    let (mut quick, mut settled) = (Vec::new(), None);
    for step in 0..2_500 {
        let now = start + MS(step * 5);
        gate.touch(now);
        match gate.ready(now) {
            Some(false) => {
                quick.push(step * 5);
                gate.doubt();
            }
            Some(true) => {
                settled = Some(step * 5);
                break;
            }
            None => {}
        }
    }
    assert_eq!(settled, Some(10_000));
    // Un intento cada 150 ms, no uno por escritura.
    assert_eq!(quick[..3], [150, 305, 460]);
    assert!(quick.len() <= 66, "{quick:?}");
}

#[test]
fn un_aviso_atrasado_no_retrocede_la_espera() {
    let start = Instant::now();
    let mut gate = Gate::default();
    gate.touch(start + MS(50));
    gate.touch(start);
    assert_eq!(gate.ready(start + MS(60)), None);
    assert_eq!(gate.ready(start + MS(70)), Some(false));
}

// ---- Lectura del árbol

#[test]
fn solo_se_relee_lo_que_cambio() {
    let dir = Dir::new();
    for index in 0..50 {
        dir.write(&format!("src/m{index}.rs"), format!("fn f{index}() {{}}"));
    }
    std::thread::sleep(RACY + MS(20));
    let mut reader = dir.reader(WatchFilter::All);
    let first = reader.scan().unwrap();
    assert_eq!((first.files.len(), reader.reads), (50, 50));
    let same = reader.scan().unwrap();
    assert!(Rc::ptr_eq(&first, &same));
    assert_eq!(reader.reads, 50);
    let edited = dir.write("src/m7.rs", "fn otra() {}");
    let next = reader.scan().unwrap();
    assert_eq!(reader.reads, 51);
    assert_eq!(changes(&first, &next, false), BTreeSet::from([edited]));
}

#[test]
fn detecta_un_reemplazo_del_mismo_tamano_y_la_misma_fecha() {
    let dir = Dir::new();
    let path = dir.write("src/ui.rs", "fn a() {}");
    let date = fs::metadata(&path).unwrap().modified().unwrap();
    let mut reader = dir.reader(WatchFilter::All);
    let before = reader.scan().unwrap();
    let other = dir.write("otro.txt", "fn b() {}");
    fs::OpenOptions::new()
        .write(true)
        .open(&other)
        .unwrap()
        .set_modified(date)
        .unwrap();
    fs::rename(&other, &path).unwrap();
    let after = reader.scan().unwrap();
    assert_eq!(changes(&before, &after, false), BTreeSet::from([path]));
}

#[test]
fn guardar_sin_cambios_solo_cuenta_como_reintento() {
    let dir = Dir::new();
    let path = dir.write("src/ui.rs", "fn a() {}");
    let mut reader = dir.reader(WatchFilter::All);
    let before = reader.scan().unwrap();
    std::thread::sleep(MS(15));
    dir.write("src/ui.rs", "fn a() {}");
    let after = reader.scan().unwrap();
    assert!(changes(&before, &after, false).is_empty());
    assert_eq!(changes(&before, &after, true), BTreeSet::from([path]));
}

#[cfg(unix)]
fn mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn un_archivo_ilegible_se_informa_sin_darlo_por_borrado() {
    let dir = Dir::new();
    let path = dir.write("src/ui.rs", "fn a() {}");
    let mut reader = dir.reader(WatchFilter::All);
    let before = reader.scan().unwrap();
    mode(&path, 0);
    let blocked = reader.scan().unwrap();
    assert!(blocked.unreadable.contains_key(&path));
    let expected = BTreeSet::from([path.clone()]);
    assert_eq!(changes(&before, &blocked, false), expected);
    mode(&path, 0o644);
    let back = reader.scan().unwrap();
    assert!(back.unreadable.is_empty());
    assert!(changes(&before, &back, false).is_empty());
}

#[cfg(unix)]
#[test]
fn una_carpeta_ilegible_conserva_lo_que_tenia() {
    let dir = Dir::new();
    let path = dir.write("src/ui.rs", "fn a() {}");
    let mut reader = dir.reader(WatchFilter::All);
    reader.scan().unwrap();
    mode(&dir.0.join("src"), 0);
    let blocked = reader.scan().unwrap();
    assert_eq!(blocked.text(&path), Some("fn a() {}"));
    assert!(blocked.unreadable.contains_key(&dir.0.join("src")));
    mode(&dir.0.join("src"), 0o755);
    assert!(reader.scan().unwrap().unreadable.is_empty());
}

#[test]
fn en_android_se_suma_lo_que_cargo_declaro() {
    let dir = Dir::new();
    let text = dir.write("textos/ayuda.txt", "hola");
    dir.write("textos/otro.txt", "no");
    dir.write("src/ui.rs", "");
    let mut reader = dir.reader(WatchFilter::AndroidInputs);
    assert!(!reader.scan().unwrap().files.contains_key(&text));
    reader.linked.insert(text.clone());
    let tree = reader.scan().unwrap();
    assert!(tree.files.contains_key(&text));
    assert_eq!(tree.files.len(), 2);
}

#[test]
fn solo_se_guarda_el_contenido_de_los_fuentes() {
    let dir = Dir::new();
    let image = dir.write("assets/foto.png", [7_u8; 4096]);
    let source = dir.write("src/ui.rs", "fn a() {}");
    let tree = dir.reader(WatchFilter::All).fresh().unwrap();
    assert!(tree.files[&image].contents.is_empty());
    assert_eq!(tree.files[&image].len, 4096);
    assert_eq!(tree.text(&source), Some("fn a() {}"));
}

// ---- Sesión

struct Sim {
    session: Session,
    now: Instant,
}

impl Sim {
    fn new(files: &[(&str, &str)]) -> Self {
        Self {
            session: Session::new(&[PathBuf::from("/p")], Rc::new(tree_of(files))),
            now: Instant::now(),
        }
    }

    fn save(&mut self, files: &[(&str, &str)]) -> Vec<(PathBuf, &'static str)> {
        self.session.observe(Rc::new(tree_of(files)), self.now)
    }

    fn after(&mut self, wait: Duration) -> Option<Attempt> {
        self.now += wait;
        self.session.next(self.now)
    }

    fn answer(&mut self, answer: Answer) {
        self.session.answer(answer);
    }

    fn built(&mut self, files: &[(&str, &str)]) {
        self.answer(Answer::Built {
            compiled: tree_of(files),
            dep_info: None,
        });
        self.session.rebase(self.now);
    }
}

fn paths(attempt: Option<Attempt>) -> Vec<String> {
    let attempt = attempt.expect("se esperaba un intento");
    let shown = attempt.changed.iter();
    shown.map(|path| path.display().to_string()).collect()
}

const FAILED: Answer = Answer::Kept { failed_build: true };
const SHOWN: Answer = Answer::Kept {
    failed_build: false,
};

#[test]
fn un_guardado_produce_un_solo_intento() {
    let mut sim = Sim::new(&[("/p/a.rs", "1")]);
    sim.save(&[("/p/a.rs", "2")]);
    assert!(sim.after(MS(5)).is_none());
    assert_eq!(paths(sim.after(SETTLE)), ["/p/a.rs"]);
    sim.answer(Answer::Done);
    assert!(sim.after(MS(5000)).is_none());
    assert_eq!(sim.session.deadline(), None);
}

#[test]
fn un_cambio_valido_no_se_pierde_por_el_error_de_otro_archivo() {
    let mut sim = Sim::new(&[("/p/a.rs", "1"), ("/p/b.rs", "1")]);
    sim.save(&[("/p/a.rs", "mal"), ("/p/b.rs", "2")]);
    assert_eq!(paths(sim.after(DOUBT)), ["/p/a.rs", "/p/b.rs"]);
    sim.answer(SHOWN);
    sim.save(&[("/p/a.rs", "1"), ("/p/b.rs", "2")]);
    assert_eq!(paths(sim.after(SETTLE)), ["/p/a.rs", "/p/b.rs"]);
    sim.answer(Answer::Done);
    assert!(sim.after(DOUBT).is_none());
}

#[test]
fn un_build_fallido_sigue_pendiente_hasta_compilar() {
    let old = [("/p/a.rs", "1"), ("/p/b.rs", "1")];
    let mut sim = Sim::new(&old);
    sim.save(&[("/p/a.rs", "no compila"), ("/p/b.rs", "2")]);
    assert!(sim.after(DOUBT).is_some());
    sim.answer(FAILED);
    assert!(sim.after(DOUBT).is_none(), "sin edición no se reintenta");
    let fixed = [("/p/a.rs", "3"), ("/p/b.rs", "2")];
    sim.save(&fixed);
    // `b.rs` nunca llegó a la app: olvidarlo sería anunciar un éxito falso.
    assert_eq!(paths(sim.after(DOUBT)), ["/p/a.rs", "/p/b.rs"]);
    sim.built(&fixed);
    assert!(sim.after(DOUBT).is_none());
}

#[test]
fn deshacer_un_error_vuelve_a_revisar_para_quitar_el_aviso() {
    let mut sim = Sim::new(&[("/p/a.rs", "1")]);
    sim.save(&[("/p/a.rs", "mal")]);
    assert!(sim.after(DOUBT).is_some());
    sim.answer(SHOWN);
    sim.save(&[("/p/a.rs", "1")]);
    let attempt = sim.after(SETTLE).unwrap();
    assert!(attempt.reverted);
    assert_eq!(attempt.changed, [PathBuf::from("/p/a.rs")]);
    sim.answer(Answer::Done);
    assert!(sim.after(DOUBT).is_none());
}

#[test]
fn ir_y_volver_antes_de_aplicar_no_hace_nada() {
    let mut sim = Sim::new(&[("/p/a.rs", "1")]);
    sim.save(&[("/p/a.rs", "")]);
    sim.now += MS(5);
    sim.save(&[("/p/a.rs", "1")]);
    assert!(sim.after(DOUBT).is_none());
    assert_eq!(sim.session.deadline(), None);
}

#[test]
fn un_guardado_a_medias_termina_en_un_solo_cambio() {
    let mut sim = Sim::new(&[("/p/a.rs", "1")]);
    sim.save(&[("/p/a.rs", "")]);
    assert!(!sim.after(SETTLE).unwrap().settled);
    sim.answer(Answer::Later);
    assert!(sim.after(MS(80)).is_none());
    sim.save(&[("/p/a.rs", "2")]);
    assert_eq!(paths(sim.after(SETTLE)), ["/p/a.rs"]);
    sim.answer(Answer::Done);
    assert!(sim.after(DOUBT).is_none());
}

#[test]
fn eliminar_y_recrear_no_es_un_borrado() {
    let mut sim = Sim::new(&[("/p/a.rs", "1")]);
    sim.save(&[]);
    assert!(!sim.after(SETTLE).unwrap().settled);
    sim.answer(Answer::Later);
    sim.now += MS(100);
    sim.save(&[("/p/a.rs", "1")]);
    let attempt = sim.after(SETTLE).unwrap();
    assert!(attempt.reverted);
    sim.answer(Answer::Done);
    assert!(sim.after(DOUBT).is_none());
}

#[test]
fn lo_editado_durante_un_build_queda_pendiente() {
    let mut sim = Sim::new(&[("/p/a.rs", "1")]);
    sim.save(&[("/p/a.rs", "2")]);
    assert!(sim.after(DOUBT).is_some());
    sim.answer(Answer::Built {
        compiled: tree_of(&[("/p/a.rs", "2")]),
        dep_info: None,
    });
    sim.save(&[("/p/a.rs", "3")]);
    sim.session.rebase(sim.now);
    assert_eq!(paths(sim.after(SETTLE)), ["/p/a.rs"]);
}

#[test]
fn deshacer_durante_un_build_tambien_queda_pendiente() {
    // Se observó 1, se compiló 2 y al terminar el disco dice 1 otra vez.
    let mut sim = Sim::new(&[("/p/a.rs", "1")]);
    sim.built(&[("/p/a.rs", "2")]);
    assert_eq!(paths(sim.after(SETTLE)), ["/p/a.rs"]);
}

#[test]
fn volver_a_guardar_reintenta_solo_un_build_fallido() {
    let dir = Dir::new();
    dir.write("src/a.rs", "1");
    let mut reader = dir.reader(WatchFilter::All);
    let mut session = Session::new(&dir.roots(), reader.scan().unwrap());
    let mut now = Instant::now();
    dir.write("src/a.rs", "no compila");
    session.observe(reader.scan().unwrap(), now);
    now += DOUBT;
    assert!(session.next(now).is_some());
    for (answer, retries) in [(FAILED, true), (Answer::Done, false)] {
        session.answer(answer);
        std::thread::sleep(MS(15));
        dir.write("src/a.rs", "no compila");
        session.observe(reader.scan().unwrap(), now);
        now += DOUBT;
        assert_eq!(session.next(now).is_some(), retries);
    }
}

#[test]
fn los_temporales_se_informan_una_vez_y_no_piden_nada() {
    let mut sim = Sim::new(&[("/p/a.rs", "1")]);
    let first = sim.save(&[("/p/a.rs", "1"), ("/p/a.rs.tmp.1", "x")]);
    assert_eq!(first.len(), 1);
    let second = sim.save(&[("/p/a.rs", "1"), ("/p/a.rs.tmp.2", "x")]);
    assert!(second.is_empty(), "{second:?}");
    assert!(sim.after(DOUBT).is_none());
    assert_eq!(sim.session.deadline(), None);
}

#[test]
fn un_temporal_no_demora_ni_oculta_el_archivo_que_reemplaza() {
    let mut sim = Sim::new(&[("/p/a.rs", "1")]);
    sim.save(&[("/p/a.rs", "1"), ("/p/a.rs.tmp", "2")]);
    sim.now += MS(3);
    sim.save(&[("/p/a.rs", "2")]);
    // Más temporales después del renombrado no reinician la espera.
    sim.now += MS(10);
    sim.save(&[("/p/a.rs", "2"), ("/p/.a.rs.swp", "x")]);
    assert_eq!(paths(sim.after(MS(10))), ["/p/a.rs"]);
}

#[test]
fn declarar_el_modulo_hace_contar_al_archivo_que_ya_estaba() {
    let mut sim = Sim::new(&[("/p/src/lib.rs", "")]);
    sim.session.linked = Some(BTreeSet::from([PathBuf::from("/p/src/lib.rs")]));
    let reported = sim.save(&[("/p/src/lib.rs", ""), ("/p/src/nuevo.rs", "1")]);
    assert_eq!(reported.len(), 1);
    assert!(sim.after(DOUBT).is_none());
    sim.save(&[("/p/src/lib.rs", "mod nuevo;"), ("/p/src/nuevo.rs", "1")]);
    let expected = ["/p/src/lib.rs", "/p/src/nuevo.rs"];
    assert_eq!(paths(sim.after(DOUBT)), expected);
}

#[test]
fn lo_ilegible_no_se_da_por_aplicado() {
    let mut sim = Sim::new(&[("/p/a.rs", "1"), ("/p/b.rs", "1")]);
    let mut blocked = tree_of(&[("/p/b.rs", "2")]);
    let path = PathBuf::from("/p/a.rs");
    blocked
        .unreadable
        .insert(path.clone(), "sin permiso".into());
    sim.session.observe(Rc::new(blocked), sim.now);
    assert!(sim.after(DOUBT).is_some());
    sim.answer(SHOWN);
    assert!(sim.after(DOUBT).is_none(), "no insiste mientras siga igual");
    sim.save(&[("/p/a.rs", "3"), ("/p/b.rs", "2")]);
    assert_eq!(paths(sim.after(SETTLE)), ["/p/a.rs", "/p/b.rs"]);
}

#[test]
fn un_build_rs_sin_rerun_if_no_permite_descartar_nada() {
    for (script, known) in [
        ("fn main() {}", false),
        ("println!(\"cargo::rerun-if-changed=x\")", true),
    ] {
        let dir = Dir::new();
        dir.write("build.rs", script);
        let source = dir.write("src/a.rs", "1");
        let deps = dir.write("target/app.d", format!("app: {}\n", source.display()));
        let tree = dir.reader(WatchFilter::All).fresh().unwrap();
        let mut session = Session::new(&dir.roots(), Rc::new(tree.clone()));
        let answer = Answer::Built {
            compiled: tree,
            dep_info: Some(deps),
        };
        session.answer(answer);
        assert_eq!(session.linked.is_some(), known, "{script}");
    }
}

#[test]
fn lo_que_escribe_cargo_no_pide_otro_build() {
    let dir = Dir::new();
    dir.write("src/a.rs", "1");
    dir.write("Cargo.lock", "viejo");
    let mut reader = dir.reader(WatchFilter::All);
    let mut session = Session::new(&dir.roots(), reader.scan().unwrap());
    let compiled = reader.fresh().unwrap();
    dir.write("Cargo.lock", "nuevo");
    session.answer(Answer::Built {
        compiled,
        dep_info: None,
    });
    adopt(&mut session, &mut reader, true);
    assert_eq!(session.deadline(), None);
    // Un cambio posterior sí es de otra persona o herramienta.
    dir.write("Cargo.lock", "ajeno");
    session.observe(reader.scan().unwrap(), Instant::now());
    assert!(session.deadline().is_some());
}

#[test]
fn un_build_fallido_no_se_repite_solo() {
    let dir = Dir::new();
    dir.write("src/a.rs", "1");
    let mut reader = dir.reader(WatchFilter::All);
    let mut session = Session::new(&dir.roots(), reader.scan().unwrap());
    let now = Instant::now();
    dir.write("src/a.rs", "no compila");
    session.observe(reader.scan().unwrap(), now);
    assert!(session.next(now + DOUBT).is_some());
    dir.write("Cargo.lock", "escrito por cargo");
    session.answer(FAILED);
    adopt(&mut session, &mut reader, false);
    assert_eq!(session.deadline(), None);
}

// ---- Bucle real, con los avisos del sistema

/// Corre la vigilancia de `dir` con un guion que se ejecuta en otro hilo.
/// Devuelve los archivos de cada intento.
fn observe_real(
    dir: &Dir,
    script: impl FnOnce(&Path) + Send,
    mut answer: impl FnMut(&[PathBuf], bool) -> Answer,
) -> Vec<Vec<String>> {
    let attempts = RefCell::new(Vec::new());
    let started = Cell::new(false);
    let finished = std::sync::atomic::AtomicBool::new(false);
    let (ready, go) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|threads| {
        let (root, finished) = (&dir.0, &finished);
        threads.spawn(move || {
            go.recv().unwrap();
            script(root);
            std::thread::sleep(DOUBT + MS(350));
            finished.store(true, Ordering::Relaxed);
        });
        watch_until(
            &dir.roots(),
            &dir.0.join("target"),
            WatchFilter::All,
            &mut |step| -> Result<Answer, String> {
                let WatchStep::Build {
                    changed, settled, ..
                } = step
                else {
                    return Ok(Answer::Done);
                };
                if !started.replace(true) {
                    ready.send(()).unwrap();
                    return Ok(Answer::Done);
                }
                let result = answer(&changed, settled);
                if !matches!(result, Answer::Later) {
                    let names = changed.iter().map(|path| {
                        let relative = path.strip_prefix(&dir.0).unwrap();
                        relative.display().to_string().replace('\\', "/")
                    });
                    attempts.borrow_mut().push(names.collect());
                }
                Ok(result)
            },
            || finished.load(Ordering::Relaxed),
        )
        .unwrap();
    });
    attempts.into_inner()
}

#[test]
fn guardado_atomico_real_un_solo_intento_y_rapido() {
    let dir = Dir::new();
    dir.write("src/a.rs", "1");
    std::thread::sleep(MS(200));
    let saved = std::sync::Mutex::new(None);
    let seen = Cell::new(None);
    let attempts = observe_real(
        &dir,
        |root| {
            fs::write(root.join("src/a.rs.tmp"), "2").unwrap();
            *saved.lock().unwrap() = Some(Instant::now());
            fs::rename(root.join("src/a.rs.tmp"), root.join("src/a.rs")).unwrap();
        },
        |_, _| {
            seen.set(Some(Instant::now()));
            Answer::Done
        },
    );
    assert_eq!(attempts, [["src/a.rs"]]);
    let elapsed = seen.get().unwrap() - saved.lock().unwrap().unwrap();
    assert!(elapsed < MS(1000), "{elapsed:?}");
}

#[test]
fn temporales_reales_no_producen_intentos() {
    let dir = Dir::new();
    dir.write("src/a.rs", "1");
    std::thread::sleep(MS(200));
    let attempts = observe_real(
        &dir,
        |root| {
            for name in [".a.rs.swp", "4913", "a.rs~", ".DS_Store", "a.rs.tmp.1.2"] {
                fs::write(root.join("src").join(name), "x").unwrap();
                std::thread::sleep(MS(10));
                fs::remove_file(root.join("src").join(name)).unwrap();
            }
            fs::create_dir_all(root.join("target/debug")).unwrap();
            fs::write(root.join("target/debug/a.o"), "x").unwrap();
        },
        |_, _| Answer::Done,
    );
    assert_eq!(attempts, Vec::<Vec<String>>::new());
}

#[cfg(unix)]
#[test]
fn un_archivo_ilegible_no_termina_la_vigilancia() {
    let dir = Dir::new();
    dir.write("src/a.rs", "1");
    std::thread::sleep(MS(200));
    let attempts = observe_real(
        &dir,
        |root| {
            let path = root.join("src/a.rs");
            mode(&path, 0);
            std::thread::sleep(DOUBT + MS(400));
            mode(&path, 0o644);
            fs::write(&path, "2").unwrap();
        },
        |_, settled| if settled { SHOWN } else { Answer::Later },
    );
    assert_eq!(attempts, [["src/a.rs"], ["src/a.rs"]]);
}

#[test]
fn la_carpeta_del_proyecto_puede_desaparecer_y_volver() {
    let dir = Dir::new();
    dir.write("src/a.rs", "1");
    std::thread::sleep(MS(200));
    let aside = dir.0.with_extension("aparte");
    let attempts = observe_real(
        &dir,
        |root| {
            fs::rename(root, &aside).unwrap();
            std::thread::sleep(MS(600));
            fs::rename(&aside, root).unwrap();
            fs::write(root.join("src/a.rs"), "2").unwrap();
            // Sin avisos de una carpeta que se reemplazó decide la comparación
            // de respaldo.
            std::thread::sleep(SAFETY_SCAN);
        },
        |_, _| Answer::Done,
    );
    assert_eq!(attempts, [["src/a.rs"]]);
}

// ---- Secuencias aleatorias

struct Random(u64);

impl Random {
    fn next(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

/// Disco simulado. El contenido dice qué haría con él la app: `v` se aplica en
/// caliente, `r` recompila, `e` es un error de vista, `f` no compila y `` es un
/// archivo a medio escribir.
#[derive(Default, Clone)]
struct Disk {
    files: BTreeMap<&'static str, String>,
    blocked: BTreeSet<&'static str>,
}

impl Disk {
    /// Lo que la app puede leer de cada fuente.
    fn sources(&self) -> [Option<Result<String, ()>>; 3] {
        SOURCES.map(|path| {
            if self.blocked.contains(path) {
                return Some(Err(()));
            }
            self.files.get(path).cloned().map(Ok)
        })
    }

    fn tree(&self) -> Tree {
        let listed: Vec<_> = self
            .files
            .iter()
            .filter(|(path, _)| !self.blocked.contains(*path))
            .map(|(path, text)| (*path, text.as_str()))
            .collect();
        let mut tree = tree_of(&listed);
        for path in &self.blocked {
            tree.unreadable.insert(path.into(), "sin permiso".into());
        }
        tree
    }
}

const SOURCES: [&str; 3] = ["/p/src/a.rs", "/p/src/b.rs", "/p/src/c.rs"];
const TEMPORARY: [&str; 4] = [
    "/p/src/a.rs.tmp",
    "/p/src/.b.rs.swp",
    "/p/src/4913",
    "/p/.DS_Store",
];

/// Ejecuta una secuencia y comprueba las garantías. Devuelve la cantidad de
/// intentos y de compilaciones.
fn run_sequence(seed: u64) -> (usize, usize) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let start = Instant::now();
    let mut now = start;
    let mut disk = Disk::default();
    for path in SOURCES {
        disk.files.insert(path, "v0".into());
    }
    let mut session = Session::new(&[PathBuf::from("/p")], Rc::new(disk.tree()));
    // Lo que muestra la app, y si tiene un error a la vista.
    let mut app = disk.files.clone();
    let mut error = false;
    let (mut attempts, mut builds, mut edits, mut version) = (0, 0, 0, 0);
    let mut last_edit = now;
    let mut first_edit: Option<Instant> = None;

    // Devuelve si la vigilancia tiene que notar el cambio.
    let mut edit = |disk: &mut Disk, random: &mut Random| -> bool {
        let before = disk.sources();
        version += 1;
        let path = SOURCES[random.next(3) as usize];
        let kind = ["v", "v", "v", "r", "e", "f", ""][random.next(7) as usize];
        match random.next(10) {
            0 | 1 => {
                let name = TEMPORARY[random.next(4) as usize];
                if disk.files.remove(name).is_none() {
                    disk.files.insert(name, format!("t{version}"));
                }
                return false;
            }
            2 => drop(disk.files.remove(path)),
            3 => drop(disk.blocked.insert(path)),
            4 => disk.blocked.clear(),
            _ if kind.is_empty() => drop(disk.files.insert(path, String::new())),
            _ => drop(disk.files.insert(path, format!("{kind}{version}"))),
        }
        disk.sources() != before
    };

    let steps = 4 + random.next(12);
    let mut pending: Vec<Instant> = Vec::new();
    let mut at = now;
    for _ in 0..steps {
        at += MS([1, 10, 40, 120, 400, 900][random.next(6) as usize]);
        pending.push(at);
    }
    // Al final alguien deja todo legible y válido.
    at += MS(random.next(300));
    let last = at;
    let mut finished = false;

    loop {
        // Siguiente instante en que pasa algo.
        let edit_at = pending.first().copied().or((!finished).then_some(last));
        let deadline = session.deadline();
        let Some(next) = [edit_at, deadline].into_iter().flatten().min() else {
            break;
        };
        now = now.max(next);
        if edit_at.is_some_and(|edit_at| edit_at <= now) {
            let relevant = if pending.is_empty() {
                finished = true;
                let before = disk.sources();
                disk.blocked.clear();
                version_all(&mut disk, seed);
                disk.sources() != before
            } else {
                pending.remove(0);
                edit(&mut disk, &mut random)
            };
            if relevant {
                edits += 1;
                last_edit = now;
                first_edit.get_or_insert(now);
            }
            session.observe(Rc::new(disk.tree()), now);
        }
        let Some(attempt) = session.next(now) else {
            continue;
        };
        attempts += 1;
        assert!(attempts < 40 * (edits + 1), "semilla {seed}: no termina");
        assert!(
            attempt
                .changed
                .iter()
                .all(|path| SOURCES.contains(&path.to_str().unwrap())),
            "semilla {seed}: un temporal produjo un intento"
        );
        let seen = Rc::clone(session.seen());
        let state = |path: &PathBuf| match seen.text(path) {
            _ if seen.unreadable.contains_key(path) => "bloqueado",
            None => "falta",
            Some("") => "",
            Some(text) => &text[..1],
        };
        let states: Vec<_> = attempt.changed.iter().map(state).collect();
        let doubtful = states.iter().any(|state| *state != "v");
        if doubtful && !attempt.settled {
            session.answer(Answer::Later);
            assert!(
                session.deadline().unwrap() > now,
                "semilla {seed}: gira en vacío"
            );
            continue;
        }
        if doubtful {
            // Nada definitivo se decide con el guardado en curso.
            let quiet = now - last_edit >= DOUBT;
            let limit = first_edit.is_some_and(|first| now - first >= DOUBT_LIMIT);
            assert!(quiet || limit, "semilla {seed}: decisión apresurada");
        }
        first_edit = None;
        if states
            .iter()
            .any(|state| matches!(*state, "bloqueado" | "e"))
        {
            error = true;
            session.answer(SHOWN);
        } else if doubtful {
            builds += 1;
            // Mientras compila puede cambiar el disco.
            let compiled = disk.clone();
            let ok = compiled.blocked.is_empty()
                && SOURCES.iter().all(|path| {
                    compiled
                        .files
                        .get(path)
                        .is_some_and(|text| text.starts_with('v') || text.starts_with('r'))
                });
            now += MS(random.next(900));
            let mut during = false;
            while pending.first().is_some_and(|at| *at <= now) {
                pending.remove(0);
                during |= edit(&mut disk, &mut random);
            }
            if ok {
                app = compiled.files.clone();
                error = false;
                let answer = Answer::Built {
                    compiled: compiled.tree(),
                    dep_info: None,
                };
                session.answer(answer);
            } else {
                error = true;
                session.answer(FAILED);
            }
            session.observe(Rc::new(disk.tree()), now);
            if ok {
                session.rebase(now);
            }
            if during {
                edits += 1;
                last_edit = now;
                first_edit = Some(now);
            }
        } else {
            let mut news = false;
            for path in &attempt.changed {
                let (name, text) = (path.to_str().unwrap(), seen.text(path).unwrap());
                let name = *SOURCES.iter().find(|source| **source == name).unwrap();
                news |= app.insert(name, text.to_owned()).as_deref() != Some(text);
            }
            // Un intento sin novedades solo existe para quitar un aviso o cerrar
            // un guardado que quedó a medias.
            assert_eq!(news, !attempt.reverted, "semilla {seed}: cambio repetido");
            error = false;
            session.answer(Answer::Done);
        }
    }
    for path in SOURCES {
        let (shown, wanted) = (app.get(path), disk.files.get(path));
        assert_eq!(shown, wanted, "semilla {seed}: la app no refleja {path}");
    }
    assert!(!error, "semilla {seed}: quedó un error a la vista");
    (attempts, builds)
}

fn version_all(disk: &mut Disk, seed: u64) {
    for (index, path) in SOURCES.iter().enumerate() {
        // A veces el final coincide con el contenido inicial.
        let text = if (seed >> index) & 1 == 0 {
            "v0".to_owned()
        } else {
            format!("v{seed}final")
        };
        disk.files.insert(path, text);
    }
}

#[test]
fn doce_mil_secuencias_terminan_con_la_app_igual_al_disco() {
    let (mut attempts, mut builds) = (0, 0);
    for seed in 1..=12_000 {
        let (tried, built) = run_sequence(seed);
        attempts += tried;
        builds += built;
    }
    // La mezcla tiene que recorrer los dos caminos.
    assert!(attempts > 20_000 && builds > 5_000, "{attempts} {builds}");
}

#[test]
fn diez_mil_nombres_aleatorios_no_ocultan_lo_que_participa() {
    let mut random = Random(77);
    let parts = [
        ".", "tmp", "bak", "~", "#", "swp", "ui", "rs", "log", "lock", "png", "a", "4913", "_",
    ];
    for _ in 0..10_000 {
        let length = 1 + random.next(5);
        let name: String = (0..length)
            .map(|_| parts[random.next(parts.len() as u64) as usize])
            .collect();
        if name.chars().all(|c| c == '.') {
            continue;
        }
        let path = format!("/p/src/{name}");
        assert_eq!(role_of(&path, Some(&[&path]), &[]), Role::Input, "{name}");
        let source = format!("include_bytes!(\"{name}\")");
        assert_eq!(
            role_of(&path, None, &[("/p/src/x.rs", &source)]),
            Role::Input,
            "{name}"
        );
        // La decisión no depende del orden ni del estado previo.
        assert_eq!(
            role_of(&path, Some(&["/p/src/x.rs"]), &[]),
            role_of(&path, Some(&["/p/src/x.rs"]), &[])
        );
    }
}
