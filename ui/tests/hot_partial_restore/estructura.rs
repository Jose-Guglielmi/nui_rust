//! Cada nodo, componente y bloque queda donde lo pone el código nuevo.

use crate::banco::*;
use std::cell::Cell;
use ui::UiContext;

fn con_if() -> Banco {
    Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            Text { key: "x", text: "x" }
            if m.ver { Text { key: "si", text: "si" } }
            Text { key: "y", text: "y" }
        });
    })
}

#[test]
fn r01_un_nodo_nuevo_antes_de_un_if_queda_en_su_sitio() {
    let mut b = con_if();
    b.ver("x si y");
    b.aplica_o_rechaza(
        r#"Column { key: "p", Text { key: "x", text: "x" } Text { key: "n", text: "n" }
            if m.ver { Text { key: "si", text: "si" } } Text { key: "y", text: "y" } }"#,
        "x n si y",
    );
}

#[test]
fn r02_reordenar_nodos_alrededor_de_un_if() {
    let mut b = con_if();
    b.aplica_o_rechaza(
        r#"Column { key: "p", Text { key: "y", text: "y" }
            if m.ver { Text { key: "si", text: "si" } } Text { key: "x", text: "x" } }"#,
        "y si x",
    );
}

#[test]
fn r03_mover_un_nodo_al_otro_lado_del_if() {
    let mut b = con_if();
    b.aplica_o_rechaza(
        r#"Column { key: "p", if m.ver { Text { key: "si", text: "si" } }
            Text { key: "x", text: "x" } Text { key: "y", text: "y" } }"#,
        "si x y",
    );
}

#[test]
fn r04_un_nodo_nuevo_junto_a_un_componente() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Text { key: "x", text: "x" }
            Etiqueta { key: "c", dice: "c" }
            Text { key: "y", text: "y" }
        });
    });
    b.ver("x c y");
    b.aplica_o_rechaza(
        r#"Column { key: "p", Text { key: "x", text: "x" } Text { key: "n", text: "n" }
            Etiqueta { key: "c", dice: "c" } Text { key: "y", text: "y" } }"#,
        "x n c y",
    );
}

#[test]
fn r05_mover_un_componente_con_un_if_hermano() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            Etiqueta { key: "c", dice: "c" }
            Text { key: "x", text: "x" }
            if m.ver { Text { key: "si", text: "si" } }
        });
    });
    b.ver("c x si");
    b.aplica_o_rechaza(
        r#"Column { key: "p", Text { key: "x", text: "x" } Etiqueta { key: "c", dice: "c" }
            if m.ver { Text { key: "si", text: "si" } } }"#,
        "x c si",
    );
}

#[test]
fn r08_quitar_un_contenedor_conserva_a_su_hijo() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Column { key: "caja", TextField { key: "e", placeholder: "e", text: "" } }
            Text { key: "y", text: "y" }
        });
    });
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "hola");
    let quitar = r#"Column { key: "p", TextField { key: "e", placeholder: "e", text: "" } Text { key: "y", text: "y" } }"#;
    assert!(b.aplica_o_rechaza(quitar, "[hola] y"));
    // El cambio siguiente sigue siendo posible.
    b.aplicar(
        r#"Column { key: "p", TextField { key: "e", placeholder: "e", text: "" } Text { key: "y", text: "z" } }"#,
    );
    b.ver("[hola] z");
}

#[test]
fn r09_un_componente_sale_de_un_contenedor_eliminado() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Column { key: "caja", Etiqueta { key: "c", dice: "c" } }
            Text { key: "y", text: "y" }
        });
    });
    b.ver("c y");
    b.aplica_o_rechaza(
        r#"Column { key: "p", Etiqueta { key: "c", dice: "c" } Text { key: "y", text: "y" } }"#,
        "c y",
    );
}

#[test]
fn r19_un_cambio_rechazado_no_deja_nada_a_medias() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Text { key: "x", text: "x" }
            Etiqueta { key: "c", dice: "c" }
        });
    });
    let aplicado = b.aplica_o_rechaza(
        r#"Column { key: "p", Text { key: "x", text: "X" } Etiqueta { key: "c", dice: "c" }
            Inexistente { key: "i", dice: "i" } }"#,
        "imposible",
    );
    assert!(!aplicado);
}

#[test]
fn r20_un_hijo_montado_a_mano_sigue_en_la_pantalla() {
    let mut b = con_hijo_a_mano();
    b.ver("x y mano");
    b.aplicar(r#"Column { key: "p", Text { key: "x", text: "X" } Text { key: "y", text: "y" } }"#);
    b.ver("X y mano");
    b.aplicar(r#"Column { key: "p", Text { key: "y", text: "y" } Text { key: "x", text: "X" } Text { key: "z", text: "z" } }"#);
    b.ver("y X z mano");
}

#[test]
fn r29_un_nodo_quitado_dentro_de_otro_rescatado_no_queda_vivo() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Column { key: "caja", Column { key: "dentro",
                TextField { key: "e", placeholder: "e", text: "" }
                TextField { key: "sobra", placeholder: "sobra", text: "" } } }
        });
    });
    let vivos = b.tree.len();
    b.aplicar(r#"Column { key: "p", Column { key: "dentro", TextField { key: "e", placeholder: "e", text: "" } } }"#);
    b.ver("[]");
    assert!(
        b.tree.len() <= vivos - 2,
        "quedaron widgets sueltos: {} de {vivos}",
        b.tree.len()
    );
    assert_eq!(ui::hot::live_editor_count_for_test(b.tree.id()), 1);
}

#[test]
fn r30_quitar_un_nodo_junto_a_un_if() {
    let mut b = con_if();
    assert!(b.aplica_o_rechaza(
        r#"Column { key: "p", if m.ver { Text { key: "si", text: "si" } } Text { key: "y", text: "y" } }"#,
        "si y",
    ));
    b.m.ver.set(false);
    b.frame();
    b.ver("y");
    b.m.ver.set(true);
    b.frame();
    b.ver("si y");
}

#[test]
fn r31_un_componente_nuevo_junto_a_un_if() {
    let mut b = con_if();
    b.aplica_o_rechaza(
        r#"Column { key: "p", Text { key: "x", text: "x" } Etiqueta { key: "c", dice: "c" }
            if m.ver { Text { key: "si", text: "si" } } Text { key: "y", text: "y" } }"#,
        "x c si y",
    );
}

#[test]
fn r32_quitar_un_componente_entre_dos_bloques() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            if m.ver { Text { key: "si", text: "si" } }
            Contador { key: "c", tono: "c" }
            for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } }
        });
    });
    b.ver("si c 0 a1 a2");
    let desmontados = DESMONTADOS.with(Cell::get);
    if b.aplica_o_rechaza(
        r#"Column { key: "p", if m.ver { Text { key: "si", text: "si" } }
            for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } } }"#,
        "si a1 a2",
    ) {
        assert_eq!(DESMONTADOS.with(Cell::get), desmontados + 1);
    }
}

#[test]
fn r33_dos_if_intercambiados_conservan_lo_escrito_en_cada_uno() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            if m.ver { TextField { key: "e1", placeholder: "e1", text: "" } }
            if m.otro { TextField { key: "e2", placeholder: "e2", text: "" } }
        });
    });
    let e1 = b.editor("e1");
    escribir(&mut b.tree, &e1, "uno");
    b.aplica_o_rechaza(
        r#"Column { key: "p", if m.otro { TextField { key: "e2", placeholder: "e2", text: "" } }
            if m.ver { TextField { key: "e1", placeholder: "e1", text: "" } } }"#,
        "[] [uno]",
    );
    b.m.ver.set(false);
    b.frame();
    assert_eq!(b.pantalla().len(), 1, "cada condición sigue con su bloque");
}

#[test]
fn r34_un_if_y_un_for_intercambiados() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            if m.ver { Text { key: "si", text: "si" } }
            for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } }
        });
    });
    if b.aplica_o_rechaza(
        r#"Column { key: "p", for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } }
            if m.ver { Text { key: "si", text: "si" } } }"#,
        "a1 a2 si",
    ) {
        b.m.a.set(items(&[7], "a"));
        b.m.ver.set(false);
        b.frame();
        b.ver("a7");
    }
}

fn dos_campos() -> Banco {
    Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            TextField { key: "e", placeholder: "e", text: "" }
            Text { key: "y", text: "y" }
        });
    })
}

#[test]
fn r35_envolver_un_editor_no_lo_vuelve_a_montar() {
    let mut b = dos_campos();
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "hola");
    seleccionar(&mut b.tree, &e, 1, 3);
    let widget = enfocar(&mut b, "e");
    b.aplicar(
        r#"Column { key: "p", Row { key: "caja", padding: 4, TextField { key: "e", placeholder: "e", text: "" } } Text { key: "y", text: "y" } }"#,
    );
    b.ver("[hola] y");
    assert_eq!(id(&b.editor("e")), widget, "otro widget");
    assert_eq!(b.tree.focused(), Some(widget));
    assert_eq!(cursor(&b.editor("e")), (Some((1, 3)), 3));
    // Y de vuelta.
    b.aplicar(
        r#"Column { key: "p", TextField { key: "e", placeholder: "e", text: "" } Text { key: "y", text: "y" } }"#,
    );
    b.ver("[hola] y");
    assert_eq!(id(&b.editor("e")), widget);
    assert_eq!(b.tree.focused(), Some(widget));
}

#[test]
fn r36_padre_e_hijo_intercambian_su_lugar() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Column { key: "a", Text { key: "ta", text: "ta" }
                Column { key: "b", Text { key: "tb", text: "tb" } } }
        });
    });
    b.ver("ta tb");
    b.aplica_o_rechaza(
        r#"Column { key: "p", Column { key: "b", Text { key: "tb", text: "tb" }
            Column { key: "a", Text { key: "ta", text: "ta" } } } }"#,
        "tb ta",
    );
}

#[test]
fn r37_cambiar_el_tipo_de_un_contenedor_conserva_a_sus_hijos() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Column { key: "caja", TextField { key: "e", placeholder: "e", text: "" } Contador { key: "c", tono: "c" } }
        });
    });
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "hola");
    CONTADORES.with(|c| c.borrow().last().unwrap().set(5));
    b.frame();
    let montados = MONTADOS.with(Cell::get);
    for tipo in ["Row", "Scroll", "Column"] {
        b.aplicar(&format!(
            r#"Column {{ key: "p", {tipo} {{ key: "caja", TextField {{ key: "e", placeholder: "e", text: "" }} Contador {{ key: "c", tono: "c" }} }} }}"#
        ));
        b.ver("[hola] c 5");
    }
    assert_eq!(
        MONTADOS.with(Cell::get),
        montados,
        "el componente no se rehace"
    );
}

#[test]
fn r38_una_raiz_nueva_ocupa_el_sitio_de_la_anterior() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui.text("antes").mount();
        let _ = ui::view!(ui => Column { key: "p", Text { key: "x", text: "x" } });
        let _ = ui.text("despues").mount();
    });
    b.ver("antes x despues");
    b.aplica_o_rechaza(
        r#"Row { key: "p", Text { key: "x", text: "x2" } }"#,
        "antes x2 despues",
    );
    b.aplica_o_rechaza(
        r#"Column { key: "q", Text { key: "x", text: "x3" } }"#,
        "antes x3 despues",
    );
}

#[test]
fn r39_reemplazar_una_raiz_con_hijos_a_mano_se_rechaza() {
    let mut b = Banco::new(|ui, _| {
        let raiz = ui::view!(ui => Column { key: "p", Text { key: "x", text: "x" } });
        ui.with_parent(raiz, |ui| {
            let _ = ui.text("mano").mount();
        })
        .unwrap();
    });
    let aplicado = b.aplica_o_rechaza(
        r#"Row { key: "p", Text { key: "x", text: "x" } }"#,
        "x mano",
    );
    assert!(!aplicado);
}

/// Un hijo a mano entre los declarados sigue detrás del que tenía delante.
#[test]
fn r40_un_hijo_a_mano_en_medio_sigue_a_su_vecino() {
    let mut b = Banco::new(|ui, _| {
        let raiz = ui::view!(ui => Column { key: "p",
            Text { key: "x", text: "x" } Text { key: "y", text: "y" } });
        ui.with_parent(raiz, |ui| {
            let _ = ui.text("mano").mount();
        })
        .unwrap();
        let hijos = ui.tree().children(raiz).to_vec();
        ui.tree_mut()
            .set_children(raiz, &[hijos[0], hijos[2], hijos[1]]);
    });
    b.ver("x mano y");
    b.aplicar(
        r#"Column { key: "p", Text { key: "n", text: "n" } Text { key: "y", text: "y" } Text { key: "x", text: "x" } }"#,
    );
    b.ver("n y x mano");
    // Sin su vecino queda al principio, pero sigue.
    b.aplicar(r#"Column { key: "p", Text { key: "n", text: "n" } Text { key: "y", text: "y" } }"#);
    assert!(b.pantalla().contains(&"mano".to_string()));
}

#[test]
fn r41_reordenar_componentes_no_los_reconstruye() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Contador { key: "c1", tono: "c1" } Text { key: "x", text: "x" } Contador { key: "c2", tono: "c2" } });
    });
    CONTADORES.with(|c| c.borrow().last().unwrap().set(3));
    b.frame();
    b.ver("c1 0 x c2 3");
    let montados = MONTADOS.with(Cell::get);
    b.aplicar(
        r#"Column { key: "p", Contador { key: "c2", tono: "c2" } Contador { key: "c1", tono: "c1" } Text { key: "x", text: "x" } }"#,
    );
    b.ver("c2 3 c1 0 x");
    assert_eq!(MONTADOS.with(Cell::get), montados);
}

/// Mover y cambiar la prop en la misma edición.
#[test]
fn r42_mover_y_reconstruir_a_la_vez() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            Ficha { key: "f", tono: "t0" }
            if m.ver { Text { key: "si", text: "si" } }
            Text { key: "y", text: "y" }
        });
    });
    let e = b.editor("libre");
    escribir(&mut b.tree, &e, "Ana");
    b.aplica_o_rechaza(
        r#"Column { key: "p", if m.ver { Text { key: "si", text: "si" } } Text { key: "y", text: "y" }
            Ficha { key: "f", tono: "t1" } }"#,
        "si y t1 [Ana] [] []",
    );
}

#[test]
fn r43_un_componente_cambia_de_contenedor() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Row { key: "izq", Contador { key: "c", tono: "c" } }
            Row { key: "der", Text { key: "y", text: "y" } }
        });
    });
    CONTADORES.with(|c| c.borrow().last().unwrap().set(8));
    b.frame();
    b.aplica_o_rechaza(
        r#"Column { key: "p", Row { key: "izq" } Row { key: "der", Text { key: "y", text: "y" } Contador { key: "c", tono: "c" } } }"#,
        "y c 8",
    );
    // Después se puede reconstruir en su sitio nuevo.
    b.aplica_o_rechaza(
        r#"Column { key: "p", Row { key: "izq" } Row { key: "der", Contador { key: "c", tono: "d" } Text { key: "y", text: "y" } } }"#,
        "d 8 y",
    );
}

#[test]
fn r44_todas_las_instancias_de_la_vista_cambian() {
    fn tarjeta(ui: &mut UiContext<'_>, nombre: &str) {
        ui.with_key(nombre, |ui| {
            let _ = ui::view!(ui => Column { key: "t",
                Text { key: "x", text: "x" } TextField { key: "e", placeholder: "e", text: "" } });
        })
        .unwrap();
    }
    let mut b = Banco::new(|ui, _| {
        tarjeta(ui, "uno");
        tarjeta(ui, "dos");
    });
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "solo una");
    let antes = b.pantalla();
    b.aplicar(
        r#"Column { key: "t", TextField { key: "e", placeholder: "e", text: "" } Text { key: "x", text: "z" } }"#,
    );
    let despues = b.pantalla();
    assert_eq!(despues.iter().filter(|t| *t == "z").count(), 2);
    assert_eq!(
        antes.iter().filter(|t| t.contains("solo")).count(),
        despues.iter().filter(|t| t.contains("solo")).count()
    );
}

#[test]
fn r45_bloques_anidados_con_nodos_alrededor() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            if m.ver { Column { key: "c", Text { key: "x", text: "x" }
                for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } }
                Text { key: "y", text: "y" } } }
        });
    });
    b.ver("x a1 a2 y");
    b.aplica_o_rechaza(
        r#"Column { key: "p", if m.ver { Column { key: "c", Text { key: "y", text: "y" } Text { key: "n", text: "n" }
            for f in m.a, key = f.id { Text { key: "t", text: { f.nombre.clone() } } } Text { key: "x", text: "x" } } } }"#,
        "y n a1 a2 x",
    );
    b.m.a.set(items(&[3], "a"));
    b.frame();
    b.ver("y n a3 x");
}

/// Aplicar y deshacer muchas veces no acumula widgets ni editores.
#[test]
fn r46_ida_y_vuelta_no_acumula_nada() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Ficha { key: "f", tono: "t0" } Text { key: "y", text: "y" } });
    });
    let e = b.editor("libre");
    escribir(&mut b.tree, &e, "Ana");
    drop(e);
    let (widgets, editores) = (
        b.tree.len(),
        ui::hot::live_editor_count_for_test(b.tree.id()),
    );
    for n in 0..60 {
        b.aplicar(&format!(
            r#"Column {{ key: "p", Row {{ key: "caja", Ficha {{ key: "f", tono: "v{n}" }} }} Text {{ key: "n", text: "n" }} }}"#
        ));
        b.aplicar(
            r#"Column { key: "p", Ficha { key: "f", tono: "t0" } Text { key: "y", text: "y" } }"#,
        );
    }
    b.ver("t0 [Ana] [] [] y");
    assert_eq!(b.tree.len(), widgets);
    assert_eq!(ui::hot::live_editor_count_for_test(b.tree.id()), editores);
}

/// Hallado por la prueba generativa: el primer bloque pasa detrás de otro de
/// distinto tipo.
#[test]
fn r47_tres_bloques_de_distinto_tipo_rotan() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            if m.ver { Text { key: "si", text: "si" } }
            for f in m.b, key = f.id { Row { key: "rb", Text { key: "t", text: { f.nombre.clone() } } } }
            Text { key: "x", text: "x" }
            for f in m.a, key = f.id { Row { key: "ra", Text { key: "t", text: { f.nombre.clone() } } } }
        });
    });
    b.ver("si b1 b2 x a1 a2");
    b.aplicar(
        r#"Column { key: "p",
            for f in m.a, key = f.id { Row { key: "ra", Text { key: "t", text: { f.nombre.clone() } } } }
            if m.ver { Text { key: "si", text: "si" } }
            Text { key: "x", text: "x" }
            for f in m.b, key = f.id { Row { key: "rb", Text { key: "t", text: { f.nombre.clone() } } } } }"#,
    );
    b.ver("a1 a2 si x b1 b2");
    b.m.ver.set(false);
    b.m.a.set(items(&[4], "a"));
    b.frame();
    b.ver("a4 x b1 b2");
}

/// Hallado por la prueba generativa: el contenedor envuelto lleva dentro lo que
/// la vista no monta directamente (un componente, un bloque) y ahí está el foco.
#[test]
fn r48_envolver_un_contenedor_no_suelta_el_foco_de_su_interior() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            Row { key: "caja", Text { key: "x", text: "x" } Ficha { key: "f", tono: "t" }
                if m.ver { TextField { key: "e", placeholder: "e", text: "" } } }
        });
    });
    let original = r#"Row { key: "caja", Text { key: "x", text: "x" } Ficha { key: "f", tono: "t" }
        if m.ver { TextField { key: "e", placeholder: "e", text: "" } } }"#;
    for campo in ["libre", "nota", "e"] {
        let widget = enfocar(&mut b, campo);
        for dsl in [
            format!(r#"Column {{ key: "p", Row {{ key: "fuera", {original} }} }}"#),
            format!(r#"Column {{ key: "p", {original} }}"#),
        ] {
            if b.aplica_o_rechaza(&dsl, "x t [] [] [] []") {
                assert_eq!(b.tree.focused(), Some(widget), "{campo}: {dsl}");
                assert_eq!(b.tree.ime_active(), Some(widget), "{campo}: {dsl}");
            }
        }
    }
}

/// La vista de un componente cambia de raíz y después cambia la que lo contiene:
/// esta sigue sabiendo dónde está el componente.
#[test]
fn r49_la_raiz_de_un_componente_cambia_y_luego_cambia_su_contenedor() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            Text { key: "x", text: "x" }
            Contador { key: "c", tono: "c" }
            for f in m.a, key = f.id { Contador { key: "cf", tono: { f.nombre.clone() } } }
        });
    });
    b.ver("x c 0 a1 0 a2 0");
    let fuera = b.vista.clone();
    let dentro = VISTA_CONTADOR.with(|v| v.borrow().clone().unwrap());
    // La raíz del componente pasa de Column a Row, en todas sus instancias.
    b.vista = dentro;
    assert!(b.aplica_o_rechaza(
        r#"Row { key: "contador", Text { key: "tono", text: { tono.clone() } } Text { key: "veces", text: bind(veces) } }"#,
        "x c 0 a1 0 a2 0",
    ));
    b.vista = fuera;
    assert!(b.aplica_o_rechaza(
        r#"Column { key: "p", Contador { key: "c", tono: "c" }
            for f in m.a, key = f.id { Contador { key: "cf", tono: { f.nombre.clone() } } } Text { key: "x", text: "x" } }"#,
        "c 0 a1 0 a2 0 x",
    ));
    assert!(b.aplica_o_rechaza(
        r#"Column { key: "p", Contador { key: "c", tono: "d" }
            for f in m.a, key = f.id { Contador { key: "cf", tono: { f.nombre.clone() } } } Text { key: "x", text: "x" } }"#,
        "d 0 a1 0 a2 0 x",
    ));
    b.m.a.set(items(&[2, 1, 3], "a"));
    b.frame();
    b.ver("d 0 a2 0 a1 0 a3 0 x");
}

/// Tras cambiar en caliente la raíz de un componente, las instancias que nacen
/// después (una fila, un bloque que reaparece, otra página) también valen.
#[test]
fn r97_instancias_nuevas_de_un_componente_con_otra_raiz() {
    fn montar() -> Banco {
        Banco::new(|ui, m| {
            let _ = ui::view!(ui => Column { key: "p",
                Contador { key: "c", tono: "c" }
                if m.ver { Column { key: "si", Contador { key: "ci", tono: "ci" } } }
                for f in m.a, key = f.id { Contador { key: "cf", tono: { f.nombre.clone() } } }
                Text { key: "x", text: "x" }
            });
        })
    }
    let mut b = montar();
    let fuera = std::mem::replace(
        &mut b.vista,
        VISTA_CONTADOR.with(|v| v.borrow().clone().unwrap()),
    );
    let raiz = r#"Row { key: "otra", Text { key: "veces", text: bind(veces) } Text { key: "tono", text: { tono.clone() } } }"#;
    assert!(b.aplica_o_rechaza(raiz, "0 c 0 ci 0 a1 0 a2 x"));
    b.m.a.set(items(&[2, 5], "a"));
    b.m.ver.set(false);
    b.frame();
    b.ver("0 c 0 a2 0 a5 x");
    b.m.ver.set(true);
    b.frame();
    b.ver("0 c 0 ci 0 a2 0 a5 x");
    drop(b);
    let mut b = montar();
    b.vista = fuera;
    b.ver("0 c 0 ci 0 a1 0 a2 x");
    assert!(b.aplica_o_rechaza(
        r#"Column { key: "p", Text { key: "x", text: "x" } Contador { key: "c", tono: "d" }
            if m.ver { Column { key: "si", Contador { key: "ci", tono: "di" } } }
            for f in m.a, key = f.id { Contador { key: "cf", tono: { f.nombre.clone() } } } }"#,
        "x 0 d 0 di 0 a1 0 a2",
    ));
    // Y una tercera, con las dos vistas ya editadas.
    let fuera = b.vista.clone();
    drop(b);
    let mut b = montar();
    b.vista = fuera;
    b.ver("x 0 d 0 di 0 a1 0 a2");
    assert!(b.aplica_o_rechaza(
        r#"Column { key: "p", Contador { key: "c", tono: "e" }
            if m.ver { Column { key: "si", Contador { key: "ci", tono: "di" } } }
            for f in m.a, key = f.id { Contador { key: "cf", tono: { f.nombre.clone() } } } }"#,
        "0 e 0 di 0 a1 0 a2",
    ));
}
