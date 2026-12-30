//! Pruebas de la aplicación de un plan contra una app simulada por TCP:
//! guardados a medias, errores recuperables, imágenes y procesos nuevos.

use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};

const VIEW: &str = r#"fn ui() { ui::view!(Column { key: "root", padding: 1 }) }"#;

/// App simulada: responde el protocolo y anota lo que recibió.
struct App {
    connection: Arc<Mutex<Option<TcpStream>>>,
    seen: Arc<Mutex<Vec<String>>>,
    /// Contenido de imagen que rechaza.
    invalid: &'static [u8],
}

impl App {
    fn new() -> Self {
        let app = Self {
            connection: Arc::default(),
            seen: Arc::default(),
            invalid: b"rota",
        };
        app.connect(0);
        app
    }

    /// Conecta un proceso con la baseline indicada, en lugar del anterior.
    fn connect(&self, mut baseline: u64) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        *self.connection.lock().unwrap() = Some(stream);
        let (mut socket, _) = listener.accept().unwrap();
        let (seen, invalid) = (Arc::clone(&self.seen), self.invalid);
        thread::spawn(move || {
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            loop {
                let (mut envelope, mut command) = (String::new(), String::new());
                if reader.read_line(&mut envelope).unwrap_or(0) == 0
                    || reader.read_line(&mut command).unwrap_or(0) == 0
                {
                    return;
                }
                let fields: Vec<_> = command.split_whitespace().collect();
                let mut body = |len: &str| {
                    let mut bytes = vec![0; len.parse().unwrap()];
                    reader.read_exact(&mut bytes).unwrap();
                    bytes
                };
                let (note, reply) = match fields[0] {
                    "READY" => ("READY".to_owned(), Some(format!("READY {}", fields[1]))),
                    "VIEW" => {
                        body(fields[2]);
                        baseline += 1;
                        ("VIEW".to_owned(), Some(format!("OK {} 1 0 0 0", fields[1])))
                    }
                    "ASSET" => {
                        let path = String::from_utf8(body(fields[2])).unwrap();
                        let reply = if body(fields[3]) == invalid {
                            "ASSET_REJECT imagen inválida".to_owned()
                        } else {
                            format!("ASSET_OK {} 1", fields[4])
                        };
                        (format!("ASSET {path}"), Some(reply))
                    }
                    "ERROR" => {
                        body(fields[1]);
                        ("ERROR".to_owned(), None)
                    }
                    other => (other.to_owned(), None),
                };
                seen.lock().unwrap().push(note);
                if let Some(reply) = reply {
                    let frame = hot_reload::encode_protocol_reply("test", 1, baseline, &reply);
                    socket.write_all(frame.as_bytes()).unwrap();
                }
            }
        });
    }

    /// Mensajes recibidos hasta `last`, que confirma que llegó todo.
    fn received(&self, last: &str) -> Vec<String> {
        let start = Instant::now();
        loop {
            let mut seen = self.seen.lock().unwrap();
            if seen.last().is_some_and(|note| note == last) {
                return std::mem::take(&mut *seen);
            }
            assert!(start.elapsed() < Duration::from_secs(5), "{seen:?}");
            drop(seen);
            thread::sleep(Duration::from_millis(1));
        }
    }
}

struct Rig {
    root: PathBuf,
    running: BTreeMap<PathBuf, String>,
    applied: hot_reload::AppliedViews,
    assets: SentAssets,
    baseline: u64,
    ready: Option<u64>,
    app: App,
}

impl Rig {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "nui-apply-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("assets")).unwrap();
        let root = crate::paths::canonicalize(root).unwrap();
        fs::write(root.join("src/ui.rs"), VIEW).unwrap();
        let running = BTreeMap::from([(root.join("src/ui.rs"), VIEW.to_owned())]);
        Self {
            applied: hot_reload::view_irs(&running, &root),
            root,
            running,
            assets: SentAssets::default(),
            baseline: 0,
            ready: None,
            app: App::new(),
        }
    }

    fn save(&self, path: &str, contents: impl AsRef<[u8]>) {
        fs::write(self.root.join(path), contents).unwrap();
    }

    fn apply(&mut self, changed: &[&str], settled: bool) -> HotCycle {
        let changed: Vec<_> = changed.iter().map(|path| self.root.join(path)).collect();
        let roots = std::slice::from_ref(&self.root);
        let files = Reader::new(roots, &self.root.join("target"), WatchFilter::All)
            .fresh()
            .unwrap();
        let plan = hot_reload::plan_observed(
            &changed,
            &files,
            Running {
                sources: &self.running,
                applied: &self.applied,
                linked: None,
                workspace: &self.root,
                project_root: &self.root,
            },
        );
        apply_plan(
            plan,
            settled,
            &self.running,
            &mut self.applied,
            &mut self.assets,
            &self.root,
            &self.root,
            &self.app.connection,
            "test",
            1,
            &mut self.baseline,
            &mut self.ready,
        )
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn una_vista_valida_se_aplica_sin_esperar_y_una_sola_vez() {
    let mut rig = Rig::new();
    rig.save("src/ui.rs", VIEW.replace('1', "2"));
    assert!(matches!(rig.apply(&["src/ui.rs"], false), HotCycle::Hot(_)));
    assert_eq!(rig.app.received("CLEAR"), ["READY", "VIEW", "CLEAR"]);
    // El mismo contenido no se envía de nuevo.
    assert!(matches!(rig.apply(&["src/ui.rs"], true), HotCycle::Hot(_)));
    assert_eq!(rig.app.received("CLEAR"), ["CLEAR"]);
    assert_eq!(rig.baseline, 1);
}

#[test]
fn un_guardado_a_medias_no_muestra_error_ni_recompila() {
    let mut rig = Rig::new();
    for text in ["", "fn ui() { ui::view!(Column { key: \"ro", "fn otra() {}"] {
        rig.save("src/ui.rs", text);
        let cycle = rig.apply(&["src/ui.rs"], false);
        assert!(matches!(cycle, HotCycle::Later), "{text}");
    }
    assert!(rig.app.seen.lock().unwrap().is_empty());
    rig.save("src/ui.rs", r#"fn ui() { ui::view!(Column { key: }) }"#);
    assert!(matches!(rig.apply(&["src/ui.rs"], false), HotCycle::Later));
    assert!(matches!(rig.apply(&["src/ui.rs"], true), HotCycle::Waiting));
    assert_eq!(rig.app.received("ERROR"), ["ERROR"]);
}

#[test]
fn corregir_un_error_quita_el_aviso_sin_recompilar() {
    let mut rig = Rig::new();
    rig.save("src/ui.rs", r#"fn ui() { ui::view!(Column { key: }) }"#);
    rig.apply(&["src/ui.rs"], true);
    rig.app.received("ERROR");
    rig.save("src/ui.rs", VIEW);
    assert!(matches!(rig.apply(&["src/ui.rs"], false), HotCycle::Hot(_)));
    assert_eq!(rig.app.received("CLEAR"), ["CLEAR"]);
}

#[test]
fn una_imagen_rechazada_es_recuperable() {
    let mut rig = Rig::new();
    rig.save("assets/foto.png", "rota");
    let half = rig.apply(&["assets/foto.png"], false);
    assert!(
        matches!(half, HotCycle::Later),
        "puede estar a medio escribir"
    );
    let cycle = rig.apply(&["assets/foto.png"], true);
    assert!(matches!(cycle, HotCycle::Waiting));
    rig.app.received("ERROR");
    assert!(rig.assets.paths.is_empty(), "no se da por aplicada");
    rig.save("assets/foto.png", "B");
    let cycle = rig.apply(&["assets/foto.png"], false);
    assert!(matches!(cycle, HotCycle::Hot(_)));
    let expected = ["ASSET assets/foto.png", "CLEAR"];
    assert_eq!(rig.app.received("CLEAR"), expected);
}

#[test]
fn un_proceso_nuevo_recibe_las_imagenes_ya_reemplazadas() {
    let mut rig = Rig::new();
    for name in ["assets/a.png", "assets/b.png"] {
        rig.save(name, "B");
        assert!(matches!(rig.apply(&[name], true), HotCycle::Hot(_)));
        rig.app.received("CLEAR");
    }
    // Con la misma conexión solo viaja lo que cambió.
    rig.save("assets/a.png", "C");
    rig.apply(&["assets/a.png"], true);
    assert_eq!(rig.app.received("CLEAR"), ["ASSET assets/a.png", "CLEAR"]);
    rig.app.connect(0);
    rig.save("assets/a.png", "D");
    assert!(matches!(
        rig.apply(&["assets/a.png"], true),
        HotCycle::Hot(_)
    ));
    let expected = ["READY", "ASSET assets/a.png", "ASSET assets/b.png", "CLEAR"];
    assert_eq!(rig.app.received("CLEAR"), expected);
}

#[test]
fn un_archivo_ilegible_avisa_y_deja_la_app_como_estaba() {
    let mut rig = Rig::new();
    let applied = rig.applied.clone();
    for (settled, waiting) in [(false, false), (true, true)] {
        let cycle = apply_plan(
            HotPlan::Unreadable("no se puede leer src/ui.rs".into()),
            settled,
            &rig.running,
            &mut rig.applied,
            &mut rig.assets,
            &rig.root,
            &rig.root,
            &rig.app.connection,
            "test",
            1,
            &mut rig.baseline,
            &mut rig.ready,
        );
        assert_eq!(matches!(cycle, HotCycle::Waiting), waiting);
        assert_eq!(matches!(cycle, HotCycle::Later), !waiting);
    }
    assert_eq!(rig.app.received("ERROR"), ["ERROR"]);
    assert_eq!((&rig.applied, rig.baseline), (&applied, 0));
}

#[test]
fn la_app_cerrada_no_se_anuncia_como_actualizada() {
    let mut rig = Rig::new();
    rig.save("src/ui.rs", VIEW.replace('1', "2"));
    rig.ready = Some(1);
    *rig.app.connection.lock().unwrap() = None;
    assert!(matches!(rig.apply(&["src/ui.rs"], false), HotCycle::Later));
    let cycle = rig.apply(&["src/ui.rs"], true);
    assert!(matches!(cycle, HotCycle::Rebuild(_)));
    assert_eq!(rig.baseline, 0);
}

// ---- Privacidad del estado que se guarda antes de recompilar

const SECRET: &str =
    r#"fn ui() { ui::view!(TextField { key: "clave", text: model.clave, secure: true }) }"#;

fn scan(rig: &Rig) -> hot_reload::SensitiveScan {
    let roots = std::slice::from_ref(&rig.root);
    let target = rig.root.join("target");
    sensitive_scan_on_disk(roots, &target, &rig.root, &rig.root, &rig.running)
}

#[test]
fn el_analisis_usa_el_disco_y_no_lo_que_ya_se_habia_observado() {
    let rig = Rig::new();
    assert!(scan(&rig).identities.is_empty());
    rig.save("src/ui.rs", SECRET);
    let found = scan(&rig);
    assert!(
        !found.identities.is_empty() || !found.unresolved.is_empty(),
        "{found:?}"
    );
}

#[cfg(unix)]
#[test]
fn lo_ilegible_nunca_equivale_a_no_tener_campos_sensibles() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::new();
    let mode = |path: &str, mode| {
        let path = rig.root.join(path);
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    mode("src/ui.rs", 0);
    let file = scan(&rig);
    mode("src/ui.rs", 0o644);
    assert_eq!(file.unresolved.len(), 1, "{file:?}");
    assert!(file.unresolved[0].ends_with("src/ui.rs:"));
    // Una carpeta ilegible oculta un número desconocido de fuentes.
    mode("src", 0);
    let folder = scan(&rig);
    mode("src", 0o755);
    assert_eq!(folder.unresolved, [""], "{folder:?}");
    assert_ne!(hot_reload::encode_save_message(&folder), b"SAVE\n");
    assert!(scan(&rig).unresolved.is_empty(), "se recupera solo");
}

#[test]
fn un_fuente_ignorado_por_la_vigilancia_igual_se_analiza() {
    let rig = Rig::new();
    // La vigilancia lo descarta por no estar enlazado, el análisis no.
    rig.save("src/sin_declarar.rs", SECRET);
    let found = scan(&rig);
    assert!(
        !found.identities.is_empty() || !found.unresolved.is_empty(),
        "{found:?}"
    );
}
