//! Texto, selección, foco, teclado, scroll y señales al reconstruir.

use crate::banco::*;
use std::sync::atomic::Ordering;
use ui::hot::EditorHandle;

fn ficha() -> Banco {
    Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Ficha { key: "f", tono: "t0" } });
    })
}

const FICHA_T1: &str = r#"Column { key: "p", Ficha { key: "f", tono: "t1" } }"#;

#[test]
fn r10_reconstruir_no_ejecuta_on_change() {
    let mut b = ficha();
    let e = b.editor("libre");
    escribir(&mut b.tree, &e, "Ana");
    let antes = b.m.cambios.load(Ordering::SeqCst);
    b.aplicar(FICHA_T1);
    b.ver("t1 [Ana] [] []");
    assert_eq!(
        b.m.cambios.load(Ordering::SeqCst),
        antes,
        "on_change artificial"
    );
}

#[test]
fn r11_un_valor_del_modelo_sin_drenar_no_se_pisa() {
    let mut b = ficha();
    b.m.texto.set("viejo".into());
    b.frame();
    b.m.texto.set("nuevo".into());
    b.aplicar(FICHA_T1);
    assert_eq!(b.m.texto.get(), "nuevo", "la señal");
    b.ver("t1 [] [nuevo] []");
}

#[test]
fn r12_la_seleccion_conserva_su_direccion() {
    let mut b = ficha();
    let e = b.editor("libre");
    escribir(&mut b.tree, &e, "abcdef");
    seleccionar(&mut b.tree, &e, 5, 2);
    let antes = cursor(&e);
    b.aplicar(FICHA_T1);
    assert_eq!(cursor(&b.editor("libre")), antes);
    assert_eq!(antes.1, 2, "el cursor está al principio");
}

#[test]
fn r13_restore_focus_false_no_recupera_el_foco() {
    let mut b = ficha();
    let e = b.editor("libre");
    e.set_restore_focus(false);
    b.tree.set_focus(Some(id(&e)));
    CONSTRUCCIONES.with(|n| n.set(0));
    b.aplicar(FICHA_T1);
    // El editor nuevo nace con la política por defecto: la del anterior manda.
    assert_eq!(b.tree.focused(), None);
}

#[test]
fn r14_no_reabre_un_teclado_cerrado() {
    let mut b = ficha();
    let e = b.editor("libre");
    b.tree.set_focus(Some(id(&e)));
    assert_eq!(b.tree.ime_active(), Some(id(&e)));
    // El usuario cierra el teclado: queda el foco sin intención de teclado.
    b.tree.set_ime_active(id(&e), false);
    b.aplicar(FICHA_T1);
    let nuevo = id(&b.editor("libre"));
    assert_eq!(b.tree.focused(), Some(nuevo), "el foco sigue");
    assert_eq!(b.tree.ime_active(), None, "reabrió el teclado");
}

#[test]
fn r15_un_valor_inicial_nuevo_se_ve_si_nadie_escribio() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Ficha { key: "f", tono: "t", inicial: "uno" } });
    });
    b.ver("t [uno] [] []");
    b.aplicar(r#"Column { key: "p", Ficha { key: "f", tono: "t", inicial: "dos" } }"#);
    b.ver("t [dos] [] []");
}

#[test]
fn r16_el_scroll_interior_se_conserva() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Largo { key: "l", tono: "t0" } });
    });
    let buscar = |b: &Banco| {
        let mut pila = vec![b.raiz];
        while let Some(id) = pila.pop() {
            if b.tree.scroll_policy(id).is_some()
                && (b.tree.scroll_metrics(id)).is_some_and(|m| m.max_offset[1] > 0.0)
            {
                return id;
            }
            pila.extend(b.tree.children(id));
        }
        panic!("scroll")
    };
    let s = buscar(&b);
    let _ = b.tree.set_scroll_offset(s, [0.0, 320.0]);
    b.frame();
    b.aplicar(r#"Column { key: "p", Largo { key: "l", tono: "t1" } }"#);
    b.frame();
    assert_eq!(b.tree.scroll_offset(buscar(&b)), [0.0, 320.0]);
}

#[test]
fn r21_cambiar_de_registro_no_escribe_en_el_otro() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", PorRegistro { key: "f", cual: "a" } });
    });
    let e = b.editor("campo");
    escribir(&mut b.tree, &e, "Ana");
    b.frame();
    assert_eq!(b.m.texto.get(), "Ana");
    b.aplicar(r#"Column { key: "p", PorRegistro { key: "f", cual: "b" } }"#);
    assert_eq!(
        b.m.texto_b.get(),
        "",
        "el registro b recibió el texto del a"
    );
    b.ver("[]");
    b.aplicar(r#"Column { key: "p", PorRegistro { key: "f", cual: "a" } }"#);
    b.ver("[Ana]");
}

#[test]
fn r22_senales_creadas_en_una_funcion_auxiliar_conservan_el_texto() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", ConFormulario { key: "f", tono: "t0" } });
    });
    let e = b.editor("campo");
    escribir(&mut b.tree, &e, "Ana");
    b.frame();
    drop(e);
    b.aplicar(r#"Column { key: "p", ConFormulario { key: "f", tono: "t1" } }"#);
    b.ver("t1 [Ana]");
}

#[test]
fn r23_vaciar_el_modelo_sin_drenar_no_resucita_el_texto() {
    let mut b = ficha();
    let e = b.editor("enlazado");
    escribir(&mut b.tree, &e, "Ana");
    b.frame();
    b.m.texto.set(String::new());
    b.aplicar(FICHA_T1);
    assert_eq!(b.m.texto.get(), "");
    b.ver("t1 [] [] []");
}

#[test]
fn r24_el_foco_que_pide_el_codigo_nuevo_manda() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", ConFoco { key: "f", tono: "t0" } });
    });
    let uno = b.editor("uno");
    b.tree.set_focus(Some(id(&uno)));
    b.aplicar(r#"Column { key: "p", ConFoco { key: "f", tono: "pide" } }"#);
    let dos = id(&b.editor("dos"));
    assert_eq!(b.tree.focused(), Some(dos));
}

/// Cambiar el `bind` de un control obliga a montarlo de nuevo.
#[test]
fn r28_remontar_un_control_no_ejecuta_on_change_ni_reabre_el_teclado() {
    let mut b = Banco::new(|ui, m| {
        let campo = ui::focus::EditorRef::new();
        let otro = ui::focus::EditorRef::new();
        let _ = ui::view!(ui => Column { key: "p",
            TextField { key: "e", placeholder: "e", text: "", editor_ref: ref(campo), on_change: action(m.cambio) }
            TextField { key: "z", placeholder: "z", text: "", editor_ref: ref(otro) }
        });
    });
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "hola");
    b.tree.set_focus(Some(id(&e)));
    b.tree.set_ime_active(id(&e), false);
    let antes = b.m.cambios.load(Ordering::SeqCst);
    b.aplicar(
        r#"Column { key: "p", TextField { key: "e", placeholder: "e", text: "", on_change: action(m.cambio) }
            TextField { key: "z", placeholder: "z", text: "", editor_ref: ref(otro) } }"#,
    );
    b.ver("[hola] []");
    assert_eq!(
        b.m.cambios.load(Ordering::SeqCst),
        antes,
        "on_change artificial"
    );
    assert_eq!(b.tree.focused(), Some(id(&b.editor("e"))));
    assert_eq!(b.tree.ime_active(), None, "reabrió el teclado");
}

// ------------------------------------------------------------------ texto

fn enlazado(cual: &str, props: &str) -> String {
    format!(
        r#"Column {{ key: "p", TextField {{ key: "e", placeholder: "e", {cual} {props} }} TextField {{ key: "o", placeholder: "o", text: bind(m.texto_b) }} }}"#
    )
}

fn con_bind() -> Banco {
    Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            TextField { key: "e", placeholder: "e", text: bind(m.texto), on_change: action(m.cambio) }
            TextField { key: "o", placeholder: "o", text: bind(m.texto_b) }
        });
    })
}

#[test]
fn r70_cambiar_el_bind_muestra_la_otra_senal_sin_escribirla() {
    let mut b = con_bind();
    b.m.texto_b.set("de-b".into());
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "de-a");
    b.frame();
    enfocar(&mut b, "e");
    b.aplicar(&enlazado(
        "text: bind(m.texto_b),",
        "on_change: action(m.cambio)",
    ));
    b.ver("[de-b] [de-b]");
    assert_eq!(
        (b.m.texto.get(), b.m.texto_b.get()),
        ("de-a".into(), "de-b".into())
    );
    let nuevo = b.editor("e");
    assert_eq!(
        b.tree.focused(),
        Some(id(&nuevo)),
        "el foco sigue en el campo"
    );
    // El control nuevo escribe en su señal, no en la anterior.
    escribir(&mut b.tree, &nuevo, "+");
    b.frame();
    assert_eq!(b.m.texto.get(), "de-a");
    assert!(b.m.texto_b.get().contains('+'));
}

#[test]
fn r71_de_bind_a_literal_conserva_lo_que_se_ve() {
    let mut b = con_bind();
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "Ana");
    b.frame();
    b.aplicar(&enlazado(r#"text: "","#, ""));
    b.ver("[Ana] []");
    // Un literal con contenido es lo que pide el código.
    let mut b = con_bind();
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "Ana");
    b.frame();
    b.aplicar(&enlazado(r#"text: "código","#, ""));
    b.ver("[código] []");
}

#[test]
fn r72_un_literal_nuevo_no_ejecuta_on_change() {
    let mut b = Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p",
            TextField { key: "e", placeholder: "e", text: "uno", on_change: action(m.cambio) } });
    });
    let widget = id(&b.editor("e"));
    b.aplicar(
        r#"Column { key: "p", TextField { key: "e", placeholder: "e", text: "dos", on_change: action(m.cambio) } }"#,
    );
    b.ver("[dos]");
    assert_eq!(id(&b.editor("e")), widget);
    assert_eq!(b.m.cambios.load(Ordering::SeqCst), 0);
    // Y lo que escriba el usuario sí.
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "!");
    assert_eq!(b.m.cambios.load(Ordering::SeqCst), 1);
}

#[test]
fn r73_unicode_y_varias_lineas() {
    let mut b = ficha();
    let (libre, nota) = (b.editor("libre"), b.editor("nota"));
    escribir(&mut b.tree, &libre, "José 東京 👩‍👩‍👧 ñ");
    seleccionar(&mut b.tree, &libre, 7, 5);
    escribir(&mut b.tree, &nota, "uno\ndós\n\ntres");
    seleccionar(&mut b.tree, &nota, 2, 6);
    let antes = (cursor(&libre), cursor(&nota));
    b.aplicar(FICHA_T1);
    b.ver("t1 [José 東京 👩‍👩‍👧 ñ] [] [uno\ndós\n\ntres]");
    assert_eq!(
        (cursor(&b.editor("libre")), cursor(&b.editor("nota"))),
        antes
    );
}

/// La palabra que el teclado está componiendo es del usuario.
#[test]
fn r74_una_composicion_a_medias_se_confirma() {
    let mut b = ficha();
    for key in ["libre", "enlazado"] {
        let editor = b.editor(key);
        escribir(&mut b.tree, &editor, "hola ");
        b.frame();
        b.tree.set_focus(Some(id(&editor)));
        assert!(b.tree.dispatch_ime(&engine::config::ImeEvent::Preedit {
            text: "mun".into(),
            cursor: Some((3, 3)),
        }));
        // Otro editor lo reemplaza antes de que el teclado confirme.
        b.aplicar(&format!(
            r#"Column {{ key: "p", Ficha {{ key: "f", tono: "{key}" }} }}"#
        ));
        assert_eq!(valor(&b.tree, &b.editor(key)), "hola mun");
    }
    b.aplicar(FICHA_T1);
    b.ver("t1 [hola mun] [hola mun] []");
    assert_eq!(b.m.texto.get(), "hola mun");
}

#[test]
fn r75_editores_de_componentes_interiores() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Exterior { key: "x", tono: "e0" } });
    });
    let e = b.editor("libre");
    escribir(&mut b.tree, &e, "Ana");
    seleccionar(&mut b.tree, &e, 0, 2);
    enfocar(&mut b, "libre");
    b.aplicar(r#"Column { key: "p", Exterior { key: "x", tono: "e1" } }"#);
    b.ver("e1 fijo [Ana] [] []");
    let nuevo = b.editor("libre");
    assert_eq!(cursor(&nuevo), (Some((0, 2)), 2));
    assert_eq!(b.tree.focused(), Some(id(&nuevo)));
}

#[test]
fn r76_reconstruir_muchas_veces_conserva_siempre_lo_mismo() {
    let mut b = ficha();
    let e = b.editor("libre");
    escribir(&mut b.tree, &e, "Ana");
    seleccionar(&mut b.tree, &e, 1, 2);
    drop(e);
    let desde = CONSTRUCCIONES.with(|n| n.get());
    for n in 0..40 {
        b.aplicar(&format!(
            r#"Column {{ key: "p", Ficha {{ key: "f", tono: "v{n}" }} }}"#
        ));
        b.ver(&format!("v{n} [Ana] [] []"));
        assert_eq!(cursor(&b.editor("libre")), (Some((1, 2)), 2));
    }
    assert_eq!(
        CONSTRUCCIONES.with(|n| n.get()) - desde,
        40,
        "una construcción por cambio"
    );
}

/// El valor inicial nuevo gana cuando hay conflicto: lo escribió el código.
#[test]
fn r77_valor_inicial_nuevo_y_borrador() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Ficha { key: "f", tono: "t", inicial: "uno" } });
    });
    let e = b.editor("libre");
    escribir(&mut b.tree, &e, " editado");
    let escrito = valor(&b.tree, &e);
    b.aplicar(r#"Column { key: "p", Ficha { key: "f", tono: "u", inicial: "uno" } }"#);
    b.ver(&format!("u [{escrito}] [] []"));
    b.aplicar(r#"Column { key: "p", Ficha { key: "f", tono: "u", inicial: "dos" } }"#);
    b.ver("u [dos] [] []");
}

#[test]
fn r78_un_campo_que_pasa_a_area() {
    let mut b = con_bind();
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "Ana");
    b.frame();
    b.aplicar(
        r#"Column { key: "p", TextArea { key: "e", placeholder: "e", text: bind(m.texto) }
            TextField { key: "o", placeholder: "o", text: bind(m.texto_b) } }"#,
    );
    b.ver("[Ana] []");
    assert!(matches!(b.editor("e"), EditorHandle::TextArea(_)));
}

#[test]
fn r79_senales_locales_y_limpieza() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Contador { key: "c", tono: "t0" } });
    });
    CONTADORES.with(|c| c.borrow().last().unwrap().set(4));
    b.frame();
    let (montados, desmontados) = (MONTADOS.with(|n| n.get()), DESMONTADOS.with(|n| n.get()));
    for n in 1..=10 {
        b.aplicar(&format!(
            r#"Column {{ key: "p", Contador {{ key: "c", tono: "t{n}" }} }}"#
        ));
        b.ver(&format!("t{n} 4"));
    }
    assert_eq!(MONTADOS.with(|n| n.get()) - montados, 10);
    assert_eq!(
        DESMONTADOS.with(|n| n.get()) - desmontados,
        10,
        "cada una se limpia una vez"
    );
}

/// Casilla y deslizador locales: su valor vive en señales del componente.
#[test]
fn r80_casilla_y_deslizador_locales() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Controles { key: "c", tono: "t0" } });
    });
    let (casilla, nivel) = SENALES.with(|s| s.borrow().last().unwrap().clone());
    casilla.set(true);
    nivel.set(7.0);
    b.frame();
    b.aplicar(r#"Column { key: "p", Controles { key: "c", tono: "t1" } }"#);
    let (casilla, nivel) = SENALES.with(|s| s.borrow().last().unwrap().clone());
    assert_eq!((casilla.get(), nivel.get()), (true, 7.0));
}

// ------------------------------------------------------------------ foco

#[test]
fn r81_el_foco_fuera_del_componente_no_se_toca() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            TextField { key: "fuera", placeholder: "fuera", text: "" } Ficha { key: "f", tono: "t0" } });
    });
    let fuera = enfocar(&mut b, "fuera");
    let serie = b.tree.user_interaction_serial();
    b.aplicar(
        r#"Column { key: "p", TextField { key: "fuera", placeholder: "fuera", text: "" } Ficha { key: "f", tono: "t1" } }"#,
    );
    assert_eq!(b.tree.focused(), Some(fuera));
    assert_eq!(b.tree.ime_active(), Some(fuera));
    assert_eq!(
        b.tree.user_interaction_serial(),
        serie,
        "no cuenta como interacción"
    );
}

#[test]
fn r82_quitar_el_editor_enfocado_suelta_foco_y_teclado() {
    let mut b = con_bind();
    enfocar(&mut b, "e");
    b.aplicar(
        r#"Column { key: "p", TextField { key: "o", placeholder: "o", text: bind(m.texto_b) } }"#,
    );
    assert_eq!((b.tree.focused(), b.tree.ime_active()), (None, None));
}

#[test]
fn r83_un_teclado_abierto_sigue_abierto() {
    let mut b = ficha();
    enfocar(&mut b, "libre");
    b.aplicar(FICHA_T1);
    let nuevo = id(&b.editor("libre"));
    assert_eq!(
        (b.tree.focused(), b.tree.ime_active()),
        (Some(nuevo), Some(nuevo))
    );
}

/// Sin foco previo, reconstruir no enfoca nada.
#[test]
fn r84_sin_foco_no_aparece_foco() {
    let mut b = ficha();
    let e = b.editor("libre");
    escribir(&mut b.tree, &e, "Ana");
    b.tree.set_focus(None);
    b.aplicar(FICHA_T1);
    assert_eq!((b.tree.focused(), b.tree.ime_active()), (None, None));
}

/// Quitar y volver a poner un campo no resucita lo que tenía.
#[test]
fn r85_un_campo_quitado_y_repuesto_empieza_de_cero() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", TextField { key: "e", placeholder: "e", text: "" } Text { key: "x", text: "x" } });
    });
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "Ana");
    b.aplicar(r#"Column { key: "p", Text { key: "x", text: "x" } }"#);
    b.ver("x");
    b.aplicar(r#"Column { key: "p", TextField { key: "e", placeholder: "e", text: "" } Text { key: "x", text: "x" } }"#);
    b.ver("[] x");
}

// ------------------------------------------------------------------ scroll

#[ui::component]
fn Desplazable(ui: &mut ui::UiContext<'_>, tono: String, alto: f64) -> engine::tree::WidgetId {
    let raiz = ui::view!(ui => Column { key: "d",
        Text { key: "tono", text: { tono.clone() } }
        Scroll { key: "s", height: 100, width: 200, Text { key: "l", text: "l", min_height: 900 } }
    });
    if alto > 0.0 {
        let scroll = scroll_en_nuevo(ui.tree(), raiz);
        let _ = ui.tree_mut().set_scroll_offset(scroll, [0.0, alto as f32]);
    }
    raiz
}

fn scroll_en_nuevo(
    tree: &engine::tree::WidgetTree,
    raiz: engine::tree::WidgetId,
) -> engine::tree::WidgetId {
    let hijos = tree.children(raiz);
    hijos[1]
}

fn desplazable() -> Banco {
    Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Desplazable { key: "d", tono: "t0", alto: 0 } });
    })
}

#[test]
fn r86_el_scroll_se_conserva_muchas_veces_y_el_usuario_manda_despues() {
    let mut b = desplazable();
    let s = scroll_en(&b.tree, b.raiz);
    let _ = b.tree.set_scroll_offset(s, [0.0, 345.0]);
    b.frame();
    for n in 0..20 {
        b.aplicar(&format!(
            r#"Column {{ key: "p", Desplazable {{ key: "d", tono: "v{n}", alto: 0 }} }}"#
        ));
        assert_eq!(
            b.tree.scroll_offset(scroll_en(&b.tree, b.raiz)),
            [0.0, 345.0]
        );
    }
    let s = scroll_en(&b.tree, b.raiz);
    let _ = b.tree.set_scroll_offset(s, [0.0, 10.0]);
    let estilo = b.tree.style(b.raiz).clone();
    b.tree.set_style(b.raiz, estilo);
    b.frame();
    assert_eq!(b.tree.scroll_offset(s), [0.0, 10.0], "nada lo devuelve");
}

#[test]
fn r87_un_scroll_que_se_envuelve_no_se_mueve() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Scroll { key: "s", height: 100, width: 200, Text { key: "l", text: "l", min_height: 900 } } });
    });
    let s = scroll_en(&b.tree, b.raiz);
    let _ = b.tree.set_scroll_offset(s, [0.0, 200.0]);
    b.frame();
    b.aplicar(
        r#"Column { key: "p", Column { key: "caja", padding: 5, Scroll { key: "s", height: 100, width: 200, Text { key: "l", text: "l", min_height: 900 } } } }"#,
    );
    assert_eq!(scroll_en(&b.tree, b.raiz), s);
    assert_eq!(b.tree.scroll_offset(s), [0.0, 200.0]);
}

/// Un contenido más corto acota la posición sin error.
#[test]
fn r88_contenido_mas_corto() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p",
            Scroll { key: "s", height: 100, width: 200, Text { key: "l", text: "l", min_height: 900 } } });
    });
    let s = scroll_en(&b.tree, b.raiz);
    let _ = b.tree.set_scroll_offset(s, [0.0, 700.0]);
    b.frame();
    b.aplicar(
        r#"Column { key: "p", Scroll { key: "s", height: 100, width: 200, Text { key: "l", text: "l", min_height: 300 } } }"#,
    );
    assert_eq!(b.tree.scroll_offset(s)[1], 200.0);
}

// ------------------------------------------------- navegación y restauración

/// Una página tapada también cambia, y al volver conserva lo suyo.
#[test]
fn r89_paginas_tapadas() {
    let nav = ui::nav::Navigator::new();
    nav.route("a", |ui, _| {
        let _ = ui::view!(ui => Column { key: "pa", Ficha { key: "f", tono: "a0" } });
        VISTAS.with(|v| {
            v.borrow_mut()
                .push(ui::hot::last_registered_view_id().unwrap())
        });
    });
    nav.route("b", |ui, _| {
        let _ = ui::view!(ui => Column { key: "pb", TextField { key: "enb", placeholder: "enb", text: "" } });
    });
    nav.start("a");
    let mut app = Aplicacion::new(Some(nav.clone()), None, |_| {});
    let vista = VISTAS.with(|v| v.borrow().last().unwrap().clone());
    let e = app.editor("libre");
    escribir(&mut app.tree, &e, "en la primera");
    app.tree.set_focus(Some(id(&e)));
    nav.push("b");
    app.frame();
    let enb = app.editor("enb");
    app.tree.set_focus(Some(id(&enb)));
    app.aplicar(
        &vista,
        r#"Column { key: "pa", Ficha { key: "f", tono: "a1" } }"#,
    )
    .unwrap();
    assert_eq!(
        app.tree.focused(),
        Some(id(&enb)),
        "la página visible conserva el foco"
    );
    nav.pop();
    app.frame();
    let e = app.editor("libre");
    assert_eq!(valor(&app.tree, &e), "en la primera");
}

/// La misma ruta dos veces: cada página conserva lo suyo.
#[test]
fn r90_ruta_repetida() {
    let nav = ui::nav::Navigator::new();
    nav.route("a", |ui, _| {
        let _ = ui::view!(ui => Column { key: "pa", Ficha { key: "f", tono: "a0" } });
        VISTAS.with(|v| {
            v.borrow_mut()
                .push(ui::hot::last_registered_view_id().unwrap())
        });
    });
    nav.start("a");
    let mut app = Aplicacion::new(Some(nav.clone()), None, |_| {});
    let vista = VISTAS.with(|v| v.borrow().last().unwrap().clone());
    let primera = app.editor("libre");
    escribir(&mut app.tree, &primera, "primera");
    nav.push("a");
    app.frame();
    let editores = |app: &Aplicacion| {
        let mut salida = Vec::new();
        let mut pila = vec![app.tree.root().unwrap()];
        while let Some(widget) = pila.pop() {
            if let Some(editor) = ui::hot::live_editor_for_test(app.tree.id(), widget) {
                let EditorHandle::TextField(campo) = &editor else {
                    continue;
                };
                if campo.borrow().placeholder() == "libre" {
                    salida.push(editor.clone());
                }
            }
            pila.extend(app.tree.children(widget).iter().rev());
        }
        salida
    };
    let dos = editores(&app);
    assert_eq!(dos.len(), 2);
    let vacia = dos
        .iter()
        .find(|e| valor(&app.tree, e).is_empty())
        .unwrap()
        .clone();
    escribir(&mut app.tree, &vacia, "segunda");
    let antes = editores(&app)
        .iter()
        .map(|e| valor(&app.tree, e))
        .collect::<Vec<_>>();
    drop((primera, dos, vacia));
    app.aplicar(
        &vista,
        r#"Column { key: "pa", Ficha { key: "f", tono: "a1" } }"#,
    )
    .unwrap();
    let despues = editores(&app)
        .iter()
        .map(|e| valor(&app.tree, e))
        .collect::<Vec<_>>();
    assert_eq!(antes, despues);
    nav.pop();
    app.frame();
    assert_eq!(valor(&app.tree, &app.editor("libre")), "primera");
}

/// Cambiar la raíz de una página no rompe la navegación.
#[test]
fn r91_reemplazar_la_raiz_de_una_pagina_y_volver() {
    let nav = ui::nav::Navigator::new();
    nav.route("a", |ui, _| {
        let _ = ui::view!(ui => Column { key: "pa", TextField { key: "ea", placeholder: "ea", text: "" } });
        VISTAS.with(|v| v.borrow_mut().push(ui::hot::last_registered_view_id().unwrap()));
    });
    nav.route("b", |ui, _| {
        let _ = ui.text("b").mount();
    });
    nav.start("a");
    let mut app = Aplicacion::new(Some(nav.clone()), None, |_| {});
    let vista = VISTAS.with(|v| v.borrow().last().unwrap().clone());
    let e = app.editor("ea");
    escribir(&mut app.tree, &e, "hola");
    match app.aplicar(
        &vista,
        r#"Row { key: "pb", TextField { key: "ea", placeholder: "ea", text: "" } }"#,
    ) {
        Ok(()) | Err(ui::hot::HotError::NeedsRebuild(_)) => {}
        Err(error) => panic!("{error}"),
    }
    nav.push("b");
    app.frame();
    nav.pop();
    app.frame();
    assert_eq!(valor(&app.tree, &app.editor("ea")), "hola");
}

/// Un control vuelto a montar sigue participando en la restauración con su
/// nombre: recrear la actividad después no pierde lo escrito.
#[test]
fn r92_tras_remontar_un_control_la_captura_lo_incluye() {
    fn pagina(ui: &mut ui::UiContext<'_>) {
        let campo = ui::focus::EditorRef::new();
        let _ = ui::view!(ui => Column { key: "p",
            TextField { key: "e", placeholder: "e", text: "", editor_ref: ref(campo) } });
    }
    fn recreada(ui: &mut ui::UiContext<'_>) {
        let _ = ui::view!(ui => Column { key: "p", TextField { key: "e", placeholder: "e", text: "" } });
    }
    let mut app = Aplicacion::new(None, None, pagina);
    let vista = ui::hot::last_registered_view_id().unwrap();
    let e = app.editor("e");
    escribir(&mut app.tree, &e, "hola");
    drop(e);
    app.aplicar(
        &vista,
        r#"Column { key: "p", TextField { key: "e", placeholder: "e", text: "" } }"#,
    )
    .unwrap();
    let e = app.editor("e");
    escribir(&mut app.tree, &e, "!");
    let esperado = valor(&app.tree, &e);
    drop(e);
    let bytes = app.registro.save_bytes().unwrap();
    drop(app);
    let app = Aplicacion::new(None, Some(bytes), recreada);
    assert_eq!(valor(&app.tree, &app.editor("e")), esperado);
}

/// Lo mismo tras reconstruir un componente, con el scroll incluido.
#[test]
fn r93_tras_reconstruir_la_captura_sigue_completa() {
    let mut app = Aplicacion::new(None, None, |ui| {
        let _ = ui::view!(ui => Column { key: "p", Ficha { key: "f", tono: "t0" } Largo { key: "l", tono: "t0" } });
    });
    let vista = ui::hot::last_registered_view_id().unwrap();
    let e = app.editor("libre");
    escribir(&mut app.tree, &e, "Ana");
    drop(e);
    let s = scroll_en(&app.tree, app.tree.root().unwrap());
    let _ = app.tree.set_scroll_offset(s, [0.0, 250.0]);
    app.frame();
    app.aplicar(
        &vista,
        r#"Column { key: "p", Ficha { key: "f", tono: "t1" } Largo { key: "l", tono: "t1" } }"#,
    )
    .unwrap();
    let bytes = app.registro.save_bytes().unwrap();
    drop(app);
    let app = Aplicacion::new(None, Some(bytes), |ui| {
        let _ = ui::view!(ui => Column { key: "p", Ficha { key: "f", tono: "t1" } Largo { key: "l", tono: "t1" } });
    });
    assert_eq!(valor(&app.tree, &app.editor("libre")), "Ana");
    let s = scroll_en(&app.tree, app.tree.root().unwrap());
    assert_eq!(app.tree.scroll_offset(s), [0.0, 250.0]);
}

/// Remontar un mismo control muchas veces no acumula editores ni widgets.
#[test]
fn r94_remontar_muchas_veces_no_acumula() {
    let mut b = con_bind();
    let a = enlazado("text: bind(m.texto),", "on_change: action(m.cambio)");
    let c = enlazado("text: bind(m.texto_b),", "on_change: action(m.cambio)");
    b.aplicar(&c);
    let (widgets, editores) = (
        b.tree.len(),
        ui::hot::live_editor_count_for_test(b.tree.id()),
    );
    for _ in 0..50 {
        b.aplicar(&a);
        b.aplicar(&c);
    }
    assert_eq!(b.tree.len(), widgets);
    assert_eq!(ui::hot::live_editor_count_for_test(b.tree.id()), editores);
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "x");
    assert_eq!(
        b.m.cambios.load(Ordering::SeqCst),
        1,
        "un solo on_change vivo"
    );
}

/// Un cambio que solo toca estilos no reconstruye ni cambia widgets.
#[test]
fn r95_un_cambio_de_estilo_no_rehace_nada() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Ficha { key: "f", tono: "t0" } Text { key: "x", text: "x" } });
    });
    let widget = id(&b.editor("libre"));
    let construcciones = CONSTRUCCIONES.with(|n| n.get());
    for n in 0..30 {
        b.aplicar(&format!(
            r##"Column {{ key: "p", padding: {n}, gap: {n}, background: "#0000{n:02}", Ficha {{ key: "f", tono: "t0" }} Text {{ key: "x", text: "x{n}", font_size: {} }} }}"##,
            10 + n
        ));
    }
    assert_eq!(id(&b.editor("libre")), widget);
    assert_eq!(CONSTRUCCIONES.with(|n| n.get()), construcciones);
    b.ver("t0 [] [] [] x29");
}

/// El contrato de `on_change` con una señal escrita desde fuera es el mismo antes
/// y después de reconstruir; reconstruir en sí no avisa.
#[test]
fn r96_on_change_por_escritura_externa_no_cambia_tras_reconstruir() {
    let mut b = ficha();
    b.m.texto.set("uno".into());
    b.frame();
    let antes = b.m.cambios.load(Ordering::SeqCst);
    b.aplicar(FICHA_T1);
    assert_eq!(
        b.m.cambios.load(Ordering::SeqCst),
        antes,
        "reconstruir no avisa"
    );
    b.m.texto.set("dos".into());
    b.frame();
    assert_eq!(b.m.cambios.load(Ordering::SeqCst), 2 * antes);
    b.ver("t1 [] [dos] []");
}

/// Un campo que pasa a mostrar otra señal local.
#[ui::component]
fn Alterna(ui: &mut ui::UiContext<'_>, cual: String) -> engine::tree::WidgetId {
    let uno = engine::state::Signal::new(String::new());
    let dos = engine::state::Signal::new(String::new());
    let elegida = if cual == "dos" {
        dos.clone()
    } else {
        uno.clone()
    };
    ui::view!(ui => Column { key: "al",
        Text { key: "a", text: bind(uno) } Text { key: "b", text: bind(dos) }
        TextField { key: "e", placeholder: "e", text: bind(elegida) }
    })
}

#[test]
fn r101_otra_senal_local_no_recibe_el_borrador() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", Alterna { key: "c", cual: "uno" } });
    });
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "mío");
    b.frame();
    b.ver("mío  [mío]");
    b.aplicar(r#"Column { key: "p", Alterna { key: "c", cual: "dos" } }"#);
    b.ver("mío  []");
    b.aplicar(r#"Column { key: "p", Alterna { key: "c", cual: "uno" } }"#);
    b.ver("mío  [mío]");
}

/// Un área en lugar de un campo es otro control: solo se conserva lo que está en
/// una señal.
#[test]
fn r102_sin_senal_un_area_no_hereda_el_texto_del_campo() {
    let mut b = Banco::new(|ui, _| {
        let _ = ui::view!(ui => Column { key: "p", TextField { key: "e", placeholder: "e", text: "" } });
    });
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "suelto");
    enfocar(&mut b, "e");
    b.aplicar(r#"Column { key: "p", TextArea { key: "e", placeholder: "e", text: "" } }"#);
    b.ver("[]");
    assert_eq!(b.tree.focused(), None);
}

/// Cambiar el `bind` del editor enfocado rehace el control: el foco vuelve y el
/// texto es el de la señal nueva.
#[test]
fn r103_cambiar_el_bind_del_editor_enfocado_conserva_el_foco() {
    let mut b = Banco::new(|ui, _| {
        let uno = engine::state::Signal::new(String::new());
        let dos = engine::state::Signal::new(String::from("segundo"));
        let _ = ui::view!(ui => Column { key: "p",
            TextField { key: "e", placeholder: "e", text: bind(uno) }
            TextField { key: "f", placeholder: "f", text: bind(dos) }
        });
    });
    let vista = |texto: &str| {
        format!(
            r#"Column {{ key: "p",
                TextField {{ key: "e", placeholder: "e", text: {texto} }}
                TextField {{ key: "f", placeholder: "f", text: bind(dos) }}
            }}"#
        )
    };
    let e = b.editor("e");
    escribir(&mut b.tree, &e, "editado");
    enfocar(&mut b, "e");
    b.frame();
    for (texto, pantalla) in [
        ("bind(dos)", "[segundo] [segundo]"),
        ("bind(uno)", "[editado] [segundo]"),
        (r#""fijo""#, "[fijo] [segundo]"),
    ] {
        b.aplicar(&vista(texto));
        b.ver(pantalla);
        assert_eq!(b.tree.focused(), Some(id(&b.editor("e"))), "{texto}");
    }
}

/// El parche reconstruye la ficha, pero la consulta pertenece a la pantalla.
#[test]
fn veinte_recargas_conservan_la_tarea_y_liberan_el_handle_al_terminar() {
    use engine::state::{Admission, Resource, TaskOptions, default_executor};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let mut b = ficha();
    let e = b.editor("libre");
    escribir(&mut b.tree, &e, "borrador");
    seleccionar(&mut b.tree, &e, 6, 2);
    let seleccion = cursor(&e);
    let sesion = default_executor().unwrap().open_session();
    let carga = Resource::<u32, String>::new();
    let (inicio, iniciada) = mpsc::channel();
    let (fin, liberar) = mpsc::channel();
    let limite = Duration::from_secs(10);
    let tarea = carga.load_cancellable_in(&sesion, TaskOptions::default(), move |_| {
        inicio.send(()).unwrap();
        liberar.recv_timeout(limite).unwrap();
        Ok(154)
    });
    let Admission::Accepted(handle) = tarea else {
        panic!("no se admitió la consulta");
    };
    assert!(b.scope.own_task(handle));
    iniciada.recv_timeout(limite).unwrap();
    for i in 1..=20 {
        b.aplicar(&format!(
            r#"Column {{ key: "p", Ficha {{ key: "f", tono: "t{i}" }} }}"#
        ));
        b.ver(&format!("t{i} [borrador] [] []"));
        assert_eq!(cursor(&b.editor("libre")), seleccion);
        assert_eq!(b.scope.stats().tasks, 1);
    }
    fin.send(()).unwrap();
    let tope = Instant::now() + limite;
    while b.scope.stats().tasks != 0 {
        assert!(Instant::now() < tope, "handle retenido tras la respuesta");
        std::thread::yield_now();
    }
    assert_eq!(carga.value(), Some(154));
    assert_eq!(sesion.close(limite).still_running, 0);
}
