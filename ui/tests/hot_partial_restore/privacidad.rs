//! Lo protegido no se copia, no se muestra en otro sitio y no aparece en
//! mensajes.

use crate::banco::*;

const SECRETO_A: &str = "QA_SECRET_HOT_013J_A";
const SECRETO_B: &str = "QA_SECRET_HOT_013J_B";

fn acceso() -> Banco {
    Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Acceso { key: "a", tono: "t0" } });
    })
}

fn sin_secretos(b: &Banco) {
    let pantalla = b.pantalla().join(" ");
    assert!(!pantalla.contains("QA_SECRET"), "{pantalla}");
}

#[test]
fn r60_reconstruir_no_traslada_un_editor_seguro() {
    let mut b = acceso();
    let (usuario, clave) = (b.editor("usuario"), b.editor("clave"));
    escribir(&mut b.tree, &usuario, "ana");
    escribir(&mut b.tree, &clave, SECRETO_A);
    enfocar(&mut b, "clave");
    b.aplicar(r#"Column { key: "p", Acceso { key: "a", tono: "t1" } }"#);
    b.ver("t1 [ana] []");
    let nuevo = b.editor("clave");
    assert_eq!(cursor(&nuevo), (None, 0), "la posición revela la longitud");
    assert_eq!(
        b.tree.focused(),
        Some(id(&nuevo)),
        "el foco no es contenido"
    );
    sin_secretos(&b);
}

#[test]
fn r61_un_cambio_visual_mantiene_vivo_al_editor_seguro() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            TextField { key: "clave", placeholder: "clave", text: "", secure: true }
            Text { key: "x", text: "x" } });
    });
    let clave = b.editor("clave");
    escribir(&mut b.tree, &clave, SECRETO_A);
    let widget = id(&clave);
    b.aplicar(
        r##"Column { key: "p", padding: 12, background: "#ff0000", TextField { key: "clave", placeholder: "clave", text: "", secure: true, height: 60 }
            Text { key: "x", text: "z" } }"##,
    );
    let ahora = b.editor("clave");
    assert_eq!(id(&ahora), widget);
    assert_eq!(valor(&b.tree, &ahora), SECRETO_A);
    // Envolverlo tampoco lo rehace.
    b.aplicar(
        r#"Column { key: "p", Row { key: "caja", TextField { key: "clave", placeholder: "clave", text: "", secure: true } } Text { key: "x", text: "z" } }"#,
    );
    assert_eq!(valor(&b.tree, &b.editor("clave")), SECRETO_A);
}

#[test]
fn r62_pasar_a_sensible_no_recibe_lo_escrito_antes() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Protegible { key: "a", protege: false } });
    });
    let dato = b.editor("dato");
    escribir(&mut b.tree, &dato, SECRETO_A);
    seleccionar(&mut b.tree, &dato, 2, 9);
    b.aplicar(r#"Column { key: "p", Protegible { key: "a", protege: true } }"#);
    let nuevo = b.editor("dato");
    assert!(nuevo.is_sensitive());
    assert_eq!(valor(&b.tree, &nuevo), "");
    assert_eq!(cursor(&nuevo), (None, 0));
}

#[test]
fn r63_dejar_de_ser_sensible_no_revela_lo_escrito() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Protegible { key: "a", protege: true } });
    });
    let dato = b.editor("dato");
    escribir(&mut b.tree, &dato, SECRETO_A);
    b.aplicar(r#"Column { key: "p", Protegible { key: "a", protege: false } }"#);
    b.ver("[]");
}

#[test]
fn r64_una_senal_marcada_a_mitad_de_camino_excluye_a_su_editor() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", PorRegistro { key: "f", cual: "a" } });
    });
    let campo = b.editor("campo");
    escribir(&mut b.tree, &campo, SECRETO_A);
    b.frame();
    b.m.texto.mark_sensitive();
    b.aplicar(r#"Column { key: "p", PorRegistro { key: "f", cual: "b" } }"#);
    b.ver("[]");
    assert_eq!(b.m.texto_b.get(), "");
}

/// La instancia vecina y el otro control nunca reciben el secreto.
#[test]
fn r65_dos_instancias_no_comparten_secretos() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Acceso { key: "a", tono: "a0" } Acceso { key: "b", tono: "b0" } });
    });
    let mut pila = vec![b.raiz];
    let mut secretos = [SECRETO_A, SECRETO_B].into_iter();
    while let Some(widget) = pila.pop() {
        if let Some(editor) = ui::hot::live_editor_for_test(b.tree.id(), widget) {
            if editor.is_sensitive() {
                escribir(&mut b.tree, &editor, secretos.next().unwrap());
            }
            continue;
        }
        pila.extend(b.tree.children(widget).iter().rev());
    }
    // Reordenar los conserva en su sitio; reconstruir solo borra el suyo.
    b.aplicar(
        r#"Column { key: "p", Acceso { key: "b", tono: "b0" } Acceso { key: "a", tono: "a1" } }"#,
    );
    b.ver(&format!("b0 [] [{SECRETO_B}] a1 [] []"));
}

#[test]
fn r66_los_mensajes_y_debug_no_contienen_lo_escrito() {
    let mut b = acceso();
    let clave = b.editor("clave");
    escribir(&mut b.tree, &clave, SECRETO_A);
    let malo =
        r#"Column { key: "p", Acceso { key: "a", tono: "t1" } Inexistente { key: "z", x: "y" } }"#;
    let error = b.intentar(malo).unwrap_err();
    assert!(!format!("{error} {error:?}").contains("QA_SECRET"));
    let bueno = ui_view::encode(
        &ui_view::parse_view(
            r#"Column { key: "p", Acceso { key: "a", tono: "t1" } }"#
                .parse()
                .unwrap(),
        )
        .unwrap(),
    );
    let informe = ui::hot::apply(&mut b.tree, &b.vista, &bueno).unwrap();
    assert!(!format!("{informe:?}").contains("QA_SECRET"));
}

/// El registro que se guarda en disco tampoco lo ve tras un hot reload.
#[test]
fn r67_la_captura_posterior_no_contiene_el_secreto() {
    let mut app = Aplicacion::new(None, None, |ui| {
        let _ = ui::view!(ui => Column { key: "p", Acceso { key: "a", tono: "t0" } });
    });
    let vista = ui::hot::last_registered_view_id().unwrap();
    let (usuario, clave) = (app.editor("usuario"), app.editor("clave"));
    escribir(&mut app.tree, &usuario, "visible-ana");
    escribir(&mut app.tree, &clave, SECRETO_A);
    app.aplicar(
        &vista,
        r#"Column { key: "p", Acceso { key: "a", tono: "t1" } }"#,
    )
    .unwrap();
    let bytes = app.registro.save_bytes().unwrap();
    let contiene = |texto: &str| bytes.windows(texto.len()).any(|w| w == texto.as_bytes());
    assert!(contiene("visible-ana"), "la captura no prueba nada");
    assert!(!contiene(SECRETO_A));
}
