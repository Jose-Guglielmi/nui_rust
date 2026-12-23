//! Listas: mover una mueve sus filas; otra colección no hereda nada.

use crate::banco::*;

fn dos_listas() -> Banco {
    Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } }
            for f in m.b, key = f.id { Text { key: "t", text: { f.nombre.clone() } } }
        });
    })
}

#[test]
fn r06_reordenar_dos_listas_con_la_misma_variable_y_clave() {
    let mut b = dos_listas();
    b.ver("a1 a2 b1 b2");
    b.aplica_o_rechaza(
        r#"Column { key: "p",
            for f in m.b, key = f.id { Text { key: "t", text: { f.nombre.clone() } } }
            for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } } }"#,
        "b1 b2 a1 a2",
    );
}

#[test]
fn r07_cambiar_la_coleccion_de_una_lista() {
    let mut b = dos_listas();
    b.aplica_o_rechaza(
        r#"Column { key: "p",
            for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } }
            for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } } }"#,
        "a1 a2 a1 a2",
    );
}

#[test]
fn r25_listas_intercambiadas_no_cruzan_el_texto_de_sus_filas() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            for f in m.a, key = f.id { Row { key: "r", Text { key: "t", text: { f.nombre.clone() } } TextField { key: "e", placeholder: "e", text: "" } } }
            for f in m.b, key = f.id { Row { key: "r", Text { key: "t", text: { f.nombre.clone() } } TextField { key: "e", placeholder: "e", text: "" } } }
        });
    });
    let e = b.editor("e");
    let _ = e;
    // Primera fila de `a`.
    let primera = editor_en(&b.tree, b.raiz, "e").expect("fila");
    escribir(&mut b.tree, &primera, "de-a1");
    b.ver("a1 [de-a1] a2 [] b1 [] b2 []");
    let fila = |lista: &str| {
        format!(
            r#"for f in m.{lista}, key = f.id {{ Row {{ key: "r", Text {{ key: "t", text: {{ f.nombre.clone() }} }} TextField {{ key: "e", placeholder: "e", text: "" }} }} }}"#
        )
    };
    let dsl = format!(r#"Column {{ key: "p", {} {} }}"#, fila("b"), fila("a"));
    let _ = b.intentar(&dsl);
    let pantalla = b.pantalla().join(" ");
    assert!(
        !pantalla.contains("b1 [de-a1]"),
        "la fila b1 recibió lo escrito en a1: {pantalla}"
    );
}

#[test]
fn r26_intercambiar_listas_con_cuerpos_distintos() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            for f in m.a, key = f.id { Etiqueta { key: "ea", dice: { f.nombre.clone() } } }
            for f in m.b, key = f.id { Etiqueta { key: "eb", dice: { f.nombre.clone() } } }
        });
    });
    b.ver("a1 a2 b1 b2");
    b.aplica_o_rechaza(
        r#"Column { key: "p",
            for f in m.b, key = f.id { Etiqueta { key: "eb", dice: { f.nombre.clone() } } }
            for f in m.a, key = f.id { Etiqueta { key: "ea", dice: { f.nombre.clone() } } } }"#,
        "b1 b2 a1 a2",
    );
}

#[test]
fn r27_mover_una_lista_respecto_de_un_nodo() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            Text { key: "x", text: "x" }
            for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } }
        });
    });
    b.aplica_o_rechaza(
        r#"Column { key: "p", for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } }
            Text { key: "x", text: "x" } }"#,
        "a1 a2 x",
    );
}

fn fila_editable(lista: &str, clave: &str) -> String {
    format!(
        r#"for f in m.{lista}, key = f.id {{ Row {{ key: "{clave}", Text {{ key: "t", text: {{ f.nombre.clone() }} }} TextField {{ key: "e", placeholder: "e", text: "" }} }} }}"#
    )
}

fn dos_editables() -> Banco {
    Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            for f in m.a, key = f.id { Row { key: "ra", Text { key: "t", text: { f.nombre.clone() } } TextField { key: "e", placeholder: "e", text: "" } } }
            for f in m.b, key = f.id { Row { key: "rb", Text { key: "t", text: { f.nombre.clone() } } TextField { key: "e", placeholder: "e", text: "" } } }
        });
    })
}

/// Escribe `texto` en el editor que sigue al texto `nombre`.
fn en_fila(b: &mut Banco, nombre: &str, texto: &str) {
    let mut editores = Vec::new();
    let mut pila = vec![b.raiz];
    let mut actual = String::new();
    while let Some(widget) = pila.pop() {
        if let Some(editor) = ui::hot::live_editor_for_test(b.tree.id(), widget) {
            editores.push((actual.clone(), editor));
            continue;
        }
        if let engine::tree::Paint::Text { content, .. } = b.tree.paint(widget) {
            actual = content.to_string();
        }
        pila.extend(b.tree.children(widget).iter().rev());
    }
    let (_, editor) = editores
        .into_iter()
        .find(|(n, _)| n == nombre)
        .expect("fila");
    escribir(&mut b.tree, &editor, texto);
}

#[test]
fn r50_mover_una_lista_lleva_consigo_lo_escrito_en_sus_filas() {
    let mut b = dos_editables();
    en_fila(&mut b, "a1", "de-a1");
    en_fila(&mut b, "b2", "de-b2");
    b.ver("a1 [de-a1] a2 [] b1 [] b2 [de-b2]");
    let dsl = format!(
        r#"Column {{ key: "p", {} {} }}"#,
        fila_editable("b", "rb"),
        fila_editable("a", "ra")
    );
    assert!(b.aplica_o_rechaza(&dsl, "b1 [] b2 [de-b2] a1 [de-a1] a2 []"));
    // Cada lista sigue a su colección.
    b.m.a.set(items(&[2, 1, 3], "a"));
    b.frame();
    b.ver("b1 [] b2 [de-b2] a2 [] a1 [de-a1] a3 []");
}

#[test]
fn r51_otra_coleccion_no_hereda_las_filas_con_la_misma_clave() {
    let mut b = dos_editables();
    en_fila(&mut b, "b1", "de-b1");
    let dsl = format!(
        r#"Column {{ key: "p", {} {} }}"#,
        fila_editable("a", "ra"),
        fila_editable("a", "rb")
    );
    b.aplica_o_rechaza(&dsl, "a1 [] a2 [] a1 [] a2 []");
}

#[test]
fn r52_cambiar_el_cuerpo_conserva_lo_escrito() {
    let mut b = dos_editables();
    en_fila(&mut b, "a2", "de-a2");
    b.aplicar(
        r#"Column { key: "p",
            for f in m.a, key = f.id { Row { key: "ra", padding: 8, TextField { key: "e", placeholder: "e", text: "" } Text { key: "t", text: { f.nombre.clone() } } Text { key: "n", text: "n" } } }
            for f in m.b, key = f.id { Row { key: "rb", Text { key: "t", text: { f.nombre.clone() } } TextField { key: "e", placeholder: "e", text: "" } } } }"#,
    );
    b.ver("[] a1 n [de-a2] a2 n b1 [] b2 []");
}

#[test]
fn r53_envolver_el_editor_de_cada_fila() {
    let mut b = dos_editables();
    en_fila(&mut b, "a1", "de-a1");
    b.aplica_o_rechaza(
        r#"Column { key: "p",
            for f in m.a, key = f.id { Row { key: "ra", Text { key: "t", text: { f.nombre.clone() } } Column { key: "w", TextField { key: "e", placeholder: "e", text: "" } } } }
            for f in m.b, key = f.id { Row { key: "rb", Text { key: "t", text: { f.nombre.clone() } } TextField { key: "e", placeholder: "e", text: "" } } } }"#,
        "a1 [de-a1] a2 [] b1 [] b2 []",
    );
    // Y sacarlo de la envoltura.
    let dsl = format!(
        r#"Column {{ key: "p", {} {} }}"#,
        fila_editable("a", "ra"),
        fila_editable("b", "rb")
    );
    b.aplica_o_rechaza(&dsl, "a1 [de-a1] a2 [] b1 [] b2 []");
}

#[test]
fn r54_una_lista_vacia_recibe_el_cuerpo_nuevo() {
    let mut b = dos_listas();
    b.m.a.set(Vec::new());
    b.frame();
    b.ver("b1 b2");
    b.aplicar(
        r#"Column { key: "p",
            for f in m.a, key = f.id { Row { key: "r", Text { key: "n", text: "n" } Text { key: "t", text: { f.nombre.clone() } } } }
            for f in m.b, key = f.id { Text { key: "t", text: { f.nombre.clone() } } } }"#,
    );
    b.m.a.set(items(&[5], "a"));
    b.frame();
    b.ver("n a5 b1 b2");
}

#[test]
fn r55_filas_formadas_por_componentes_con_estado_se_mueven() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            for f in m.a, key = f.id { Contador { key: "ca", tono: { f.nombre.clone() } } }
            for f in m.b, key = f.id { Contador { key: "cb", tono: { f.nombre.clone() } } }
        });
    });
    let ultimos = CONTADORES.with(|c| c.borrow().clone());
    for (n, senal) in ultimos.iter().rev().take(4).rev().enumerate() {
        senal.set(n as i32 + 1);
    }
    b.frame();
    b.ver("a1 1 a2 2 b1 3 b2 4");
    b.aplica_o_rechaza(
        r#"Column { key: "p",
            for f in m.b, key = f.id { Contador { key: "cb", tono: { f.nombre.clone() } } }
            for f in m.a, key = f.id { Contador { key: "ca", tono: { f.nombre.clone() } } } }"#,
        "b1 3 b2 4 a1 1 a2 2",
    );
}

#[test]
fn r56_el_cuerpo_pasa_de_componente_a_nodo_y_vuelve() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            for f in m.a, key = f.id { Etiqueta { key: "e", dice: { f.nombre.clone() } } }
        });
    });
    b.ver("a1 a2");
    b.aplica_o_rechaza(
        r#"Column { key: "p", for f in m.a, key = f.id { Row { key: "r", Text { key: "n", text: "n" } } } }"#,
        "n n",
    );
}

#[test]
fn r57_un_nodo_entre_dos_listas() {
    let mut b = dos_listas();
    b.aplica_o_rechaza(
        r#"Column { key: "p",
            for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } }
            Text { key: "medio", text: "medio" }
            for f in m.b, key = f.id { Text { key: "t", text: { f.nombre.clone() } } } }"#,
        "a1 a2 medio b1 b2",
    );
    // Los datos siguen llegando a cada lado.
    b.m.a.set(items(&[1, 2, 3], "a"));
    b.m.b.set(items(&[9], "b"));
    b.frame();
    b.ver("a1 a2 a3 medio b9");
}

#[test]
fn r58_quitar_una_lista_o_cambiar_su_clave_se_rechaza_entero() {
    let mut b = dos_editables();
    en_fila(&mut b, "a1", "de-a1");
    let quitar = format!(r#"Column {{ key: "p", {} }}"#, fila_editable("a", "ra"));
    assert!(!b.aplica_o_rechaza(&quitar, ""));
    let clave = r#"Column { key: "p",
        for f in m.a, key = f.nombre { Row { key: "ra", Text { key: "t", text: { f.nombre.clone() } } TextField { key: "e", placeholder: "e", text: "" } } }
        for f in m.b, key = f.id { Row { key: "rb", Text { key: "t", text: { f.nombre.clone() } } TextField { key: "e", placeholder: "e", text: "" } } } }"#;
    assert!(!b.aplica_o_rechaza(clave, ""));
    b.ver("a1 [de-a1] a2 [] b1 [] b2 []");
}

/// La reconstrucción del componente que contiene las listas las rehace: cada
/// fila recupera lo suyo.
#[ui::component]
fn ConListas(ui: &mut ui::UiContext<'_>, tono: String) -> engine::tree::WidgetId {
    let m = modelo();
    ui::view!(ui => Column { key: "cl",
        Text { key: "tono", text: { tono.clone() } }
        for f in m.a, key = f.id { TextField { key: "e", placeholder: "e", text: "" } }
        for f in m.b, key = f.id { TextField { key: "e", placeholder: "e", text: "" } }
    })
}

#[test]
fn r59_reconstruir_el_duenio_de_dos_listas() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", ConListas { key: "l", tono: "t0" } });
    });
    let mut n = 0;
    let mut pila = vec![b.raiz];
    while let Some(widget) = pila.pop() {
        if let Some(editor) = ui::hot::live_editor_for_test(b.tree.id(), widget) {
            n += 1;
            escribir(&mut b.tree, &editor, &format!("e{n}"));
        }
        pila.extend(b.tree.children(widget).iter().rev());
    }
    b.ver("t0 [e1] [e2] [e3] [e4]");
    // Una fila nueva y otro orden, sin drenar.
    b.m.a.set(items(&[2, 7, 1], "a"));
    b.aplicar(r#"Column { key: "p", ConListas { key: "l", tono: "t1" } }"#);
    b.ver("t1 [e2] [] [e1] [e3] [e4]");
}

/// Tras editar un componente en caliente, montar muchas filas cuesta lo mismo por
/// fila: cada instancia nueva adopta la edición sin repasar las demás.
#[test]
fn r98_muchas_filas_tras_editar_su_componente() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            for f in m.a, key = f.id { Contador { key: "c", tono: { f.nombre.clone() } } }
        });
    });
    b.vista = VISTA_CONTADOR.with(|v| v.borrow().clone().unwrap());
    b.aplicar(
        r#"Row { key: "contador", Text { key: "tono", text: { tono.clone() } } Text { key: "veces", text: bind(veces) } }"#,
    );
    let mut montar = |desde: u32, hasta: u32| {
        b.m.a.set(Vec::new());
        b.frame();
        b.m.a.set(items(&(desde..hasta).collect::<Vec<_>>(), "a"));
        let inicio = std::time::Instant::now();
        b.drenar();
        inicio.elapsed().as_secs_f64()
    };
    montar(0, 50);
    let pocas = montar(0, 100);
    let muchas = montar(0, 800);
    println!(
        "100 filas {:.1} ms, 800 filas {:.1} ms",
        pocas * 1e3,
        muchas * 1e3
    );
    assert!(muchas < pocas * 8.0 * 4.0, "crece más que las filas");
}

/// Dos bloques con el mismo origen solo se distinguen por su cuerpo: al
/// intercambiarlos, cada uno se lleva lo escrito en el suyo.
#[test]
fn r100_dos_listas_de_la_misma_coleccion_intercambian_su_lugar() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            for f in m.a, key = f.id { Row { key: "x", Text { key: "t", text: "x" } TextField { key: "ex", placeholder: "e", text: "" } } }
            for f in m.a, key = f.id { Row { key: "y", Text { key: "t", text: "y" } TextField { key: "ey", placeholder: "e", text: "" } } }
        });
    });
    b.ver("x [] x [] y [] y []");
    let e = b.editor("ex");
    escribir(&mut b.tree, &e, "de x");
    let e = b.editor("ey");
    escribir(&mut b.tree, &e, "de y");
    let antes = b.pantalla();
    b.aplicar(
        r#"Column { key: "p",
            for f in m.a, key = f.id { Row { key: "y", Text { key: "t", text: "y" } TextField { key: "ey", placeholder: "e", text: "" } } }
            for f in m.a, key = f.id { Row { key: "x", Text { key: "t", text: "x" } TextField { key: "ex", placeholder: "e", text: "" } } } }"#,
    );
    let (x, y) = antes.split_at(4);
    b.ver(&[y, x].concat().join(" "));
}
