//! Pruebas de la decisión sobre lo que observó la vigilancia: archivos
//! ilegibles, borrados, imágenes y vistas mezcladas en un mismo guardado.

use super::*;
use crate::watch::{Reader, WatchFilter};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Project {
    root: PathBuf,
    sources: BTreeMap<PathBuf, String>,
    linked: Option<BTreeSet<PathBuf>>,
}

const VIEW: &str = r#"fn ui() { ui::view!(Column { key: "root", padding: 1 }) }"#;
const VIEW_2: &str = r#"fn ui() { ui::view!(Column { key: "root", padding: 2 }) }"#;

impl Project {
    /// Proyecto compilado con estos archivos.
    fn new(files: &[(&str, &str)]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "nui-plan-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = crate::paths::canonicalize(root).unwrap();
        let mut project = Self {
            root,
            sources: BTreeMap::new(),
            linked: None,
        };
        for (path, text) in files {
            let path = project.write(path, text);
            if path.extension().is_some_and(|extension| extension == "rs") {
                project.sources.insert(path, (*text).to_owned());
            }
        }
        project
    }

    fn write(&self, path: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn remove(&self, path: &str) -> PathBuf {
        let path = self.root.join(path);
        std::fs::remove_file(&path).unwrap();
        path
    }

    fn link(&mut self, paths: &[&str]) {
        let paths = paths.iter().map(|path| self.root.join(path));
        self.linked = Some(paths.collect());
    }

    fn tree(&self) -> Tree {
        let target = self.root.join("target");
        Reader::new(std::slice::from_ref(&self.root), &target, WatchFilter::All)
            .fresh()
            .unwrap()
    }

    fn plan_with(&self, changed: &[PathBuf], tree: &Tree) -> HotPlan {
        let applied = AppliedViews::new();
        let app = Running {
            sources: &self.sources,
            applied: &applied,
            linked: self.linked.as_ref(),
            workspace: &self.root,
            project_root: &self.root,
        };
        plan_observed(changed, tree, app)
    }

    fn plan(&self, changed: &[PathBuf]) -> HotPlan {
        self.plan_with(changed, &self.tree())
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Resume un plan: cantidad de vistas y rutas de imágenes, o el motivo.
fn summary(plan: HotPlan) -> Result<(usize, Vec<String>), String> {
    match plan {
        HotPlan::Send(messages) => {
            let mut views = 0;
            let mut assets = Vec::new();
            for message in messages {
                match message {
                    HotMessage::View { .. } => views += 1,
                    HotMessage::Asset { path, .. } => assets.push(path),
                }
            }
            Ok((views, assets))
        }
        HotPlan::Rebuild(reason) => Err(format!("rebuild: {reason}")),
        HotPlan::Unreadable(reason) => Err(format!("ilegible: {reason}")),
        HotPlan::ShowError { path, .. } => Err(format!("error: {path}")),
    }
}

fn image_project(source: &str) -> (Project, PathBuf) {
    let project = Project::new(&[("src/ui.rs", source), ("assets/foto.png", "A")]);
    let image = project.write("assets/foto.png", "B");
    (project, image)
}

fn one_image() -> Result<(usize, Vec<String>), String> {
    Ok((0, vec!["assets/foto.png".to_owned()]))
}

#[test]
fn un_archivo_ilegible_prevalece_y_no_pide_rebuild() {
    let project = Project::new(&[("src/a.rs", VIEW), ("src/b.rs", VIEW)]);
    let good = project.write("src/a.rs", VIEW_2);
    let bad = project.root.join("src/b.rs");
    let mut tree = project.tree();
    tree.files.remove(&bad);
    tree.unreadable.insert(bad.clone(), "sin permiso".into());
    let reason = summary(project.plan_with(&[good, bad], &tree)).unwrap_err();
    assert!(reason.starts_with("ilegible: no se puede leer src/b.rs: sin permiso"));
}

#[test]
fn se_decide_con_lo_observado_y_no_con_lo_que_hay_ahora() {
    let project = Project::new(&[("src/a.rs", VIEW)]);
    let path = project.write("src/a.rs", VIEW_2);
    let seen = project.tree();
    project.write("src/a.rs", "fn ui() { esto no se observó }");
    assert_eq!(summary(project.plan_with(&[path], &seen)), Ok((1, vec![])));
}

#[test]
fn un_fuente_que_no_es_texto_pide_rebuild_sin_detenerse() {
    let project = Project::new(&[("src/a.rs", VIEW)]);
    let path = project.write("src/a.rs", [0xff, 0xfe]);
    let reason = summary(project.plan(&[path])).unwrap_err();
    assert!(reason.contains("no es texto UTF-8: src/a.rs"), "{reason}");
}

#[test]
fn borrar_un_fuente_de_la_app_recompila_y_uno_ajeno_no() {
    let mut project = Project::new(&[("src/a.rs", VIEW)]);
    let own = project.remove("src/a.rs");
    assert!(summary(project.plan(&[own])).is_err());
    project.link(&["src/main.rs"]);
    let other = project.root.join("src/suelto.rs");
    assert_eq!(
        summary(project.plan(std::slice::from_ref(&other))),
        Ok((0, vec![]))
    );
    // Sin la lista de Cargo no hay prueba de que no participe.
    project.linked = None;
    assert!(summary(project.plan(&[other])).is_err());
}

#[test]
fn un_guardado_mezcla_vista_e_imagen_en_un_solo_plan() {
    let source = r#"fn ui() { ui::view!(Image { key: "i", src: "assets/foto.png", width: 1 }) }"#;
    let (project, image) = image_project(source);
    let view = project.write("src/ui.rs", source.replace("width: 1", "width: 2"));
    assert_eq!(
        summary(project.plan(&[image, view])),
        Ok((1, vec!["assets/foto.png".to_owned()]))
    );
}

#[test]
fn un_error_de_vista_no_deja_pasar_la_imagen_del_mismo_guardado() {
    let (project, image) = image_project(VIEW);
    let view = project.write("src/ui.rs", r#"fn ui() { ui::view!(Column { key: }) }"#);
    let reason = summary(project.plan(&[image, view])).unwrap_err();
    assert_eq!(reason, "error: src/ui.rs");
}

#[test]
fn las_imagenes_que_el_runtime_conoce_se_reemplazan() {
    for source in [
        VIEW,
        r#"fn ui() { ui::view!(Image { key: "i", src: "assets/foto.png" }) }"#,
        r#"fn ui() { ui::view!(Image { key: "i", src: { ui::ImageSource::Asset(include_bytes!("../assets/foto.png")) } }) }"#,
        r#"fn ui() { ui::view!(Column { key: "c", if model.on { Image { key: "i", src: { ImageSource::Asset(include_bytes!("../assets/foto.png")) } } } }) }"#,
        // Otra imagen con un nombre que contiene al de esta.
        r#"const X: &[u8] = include_bytes!("../assets/mifoto.png");"#,
        r#"const X: &[u8] = include_bytes!("../otra/foto.png");"#,
    ] {
        let (project, image) = image_project(source);
        assert_eq!(summary(project.plan(&[image])), one_image(), "{source}");
    }
}

#[test]
fn las_imagenes_incorporadas_de_otra_forma_recompilan() {
    for source in [
        r#"const X: &[u8] = include_bytes!("../assets/foto.png");"#,
        r#"fn ui() { ui::view!(Avatar { key: "i", src: include_bytes!("../assets/foto.png") }) }"#,
        r#"const X: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/foto.png"));"#,
        r#"const X: &[u8] = include_bytes!("../assets/foto.png");
           fn ui() { ui::view!(Image { key: "i", src: { ImageSource::Asset(include_bytes!("../assets/foto.png")) } }) }"#,
    ] {
        let (project, image) = image_project(source);
        let reason = summary(project.plan(&[image])).unwrap_err();
        assert!(reason.starts_with("rebuild: assets/foto.png"), "{reason}");
    }
}

#[test]
fn un_uso_compilado_cuenta_aunque_el_fuente_ya_no_lo_tenga() {
    let source = r#"const X: &[u8] = include_bytes!("../assets/foto.png");"#;
    let (project, image) = image_project(source);
    project.write("src/ui.rs", VIEW);
    assert!(summary(project.plan(&[image])).is_err());
}

#[test]
fn manifiesto_build_rs_y_otra_dependencia_recompilan() {
    for file in ["Cargo.toml", "build.rs"] {
        let (project, image) = image_project(VIEW);
        project.write(file, "icono = \"assets/foto.png\"");
        let reason = summary(project.plan(&[image])).unwrap_err();
        assert!(reason.contains(file), "{reason}");
    }
    let (mut project, image) = image_project(VIEW);
    project.write("dep/assets/foto.png", "Z");
    project.link(&["src/ui.rs", "dep/assets/foto.png"]);
    let reason = summary(project.plan(&[image])).unwrap_err();
    assert!(reason.contains("otra dependencia"), "{reason}");
}

#[test]
fn si_cargo_la_incorporo_sin_un_uso_visible_recompila() {
    let (mut project, image) = image_project(VIEW);
    project.link(&["src/ui.rs", "assets/foto.png"]);
    let reason = summary(project.plan(std::slice::from_ref(&image))).unwrap_err();
    assert!(reason.contains("la incorpora al compilar"), "{reason}");
    project.link(&["src/ui.rs"]);
    assert_eq!(summary(project.plan(&[image])), one_image());
}

#[test]
fn eliminar_una_imagen_solo_recompila_si_estaba_incorporada() {
    let source = r#"fn ui() { ui::view!(Image { key: "i", src: { ImageSource::Asset(include_bytes!("../assets/foto.png")) } }) }"#;
    let (mut project, _) = image_project(source);
    let image = project.remove("assets/foto.png");
    project.link(&["src/ui.rs"]);
    assert_eq!(
        summary(project.plan(std::slice::from_ref(&image))),
        Ok((0, vec![]))
    );
    project.link(&["src/ui.rs", "assets/foto.png"]);
    let reason = summary(project.plan(&[image])).unwrap_err();
    assert!(reason.contains("imagen eliminada"), "{reason}");
}

#[test]
fn lo_que_no_es_una_imagen_de_assets_recompila() {
    let project = Project::new(&[("src/ui.rs", VIEW)]);
    for path in [
        "assets/datos.json",
        "assets/icono.rs",
        "datos.json",
        "otra/foto.png",
    ] {
        let changed = project.write(path, "x");
        let reason = summary(project.plan(&[changed])).unwrap_err();
        assert!(reason.starts_with("rebuild: "), "{path}: {reason}");
    }
}
