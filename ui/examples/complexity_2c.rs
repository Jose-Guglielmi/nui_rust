//! Complejidad 2C: las cuatro interfaces escritas con las cuatro APIs.
//!
//! Interfaces: tarjeta con slots, formulario con validación y submit, etiqueta
//! que refleja un editor por evento y lista de mensajes con composer.
//! APIs: clásica (`compose` + handles), `UiContext` directo, builders de 2B y
//! composición 2C (funciones sobre `UiContext` con props y slots).
//!
//! Cada implementación está delimitada por `// BEGIN` / `// END`; `main` mide
//! las LOC no vacías entre marcadores leyendo este mismo archivo con
//! `include_str!`. Los componentes reutilizables de la variante composición y
//! los helpers propios de otras variantes llevan marcadores `*_defs` aparte:
//! `loc_uso` mide el punto de uso y `loc_total` suma uso + definiciones. El
//! test valida que las cuatro variantes de cada interfaz
//! producen el mismo árbol (nodos, forma, `Style`/`Paint` y listeners) y que la
//! etiqueta refleja el valor escrito en el editor en las cuatro APIs.

use engine::taffy::prelude::Size;
use engine::taffy::{AlignItems, FlexDirection, JustifyContent, LengthPercentage, Rect, Style};
use engine::tree::{Border, Paint, WidgetId, WidgetTree};
use ui::compose::{self, ContainerHandle, ContainerProps, text_paint};
use ui::controls::text_area::{
    TextAreaEvents, TextAreaHeightMode, TextAreaProps, mount_text_area_styled,
};
use ui::controls::text_field::{TextFieldEvents, TextFieldProps, mount_text_field};
use ui::{ContextStore, EditorTextStyle, Scope, UiContext};

const TEXT_COLOR: [f32; 4] = [0.9, 0.9, 0.95, 1.0];
const MUTED_COLOR: [f32; 4] = [0.65, 0.68, 0.75, 1.0];
const BACKGROUND: [f32; 4] = [0.12, 0.14, 0.2, 1.0];
const BORDER_COLOR: [f32; 4] = [0.3, 0.35, 0.45, 1.0];
const BUTTON_BACKGROUND: [f32; 4] = [0.2, 0.45, 0.9, 1.0];

fn bold_paint(text: impl Into<String>, size: f32, color: [f32; 4]) -> Paint {
    let mut paint = text_paint(text, size, color);
    if let Paint::Text { weight, .. } = &mut paint {
        *weight = Some(700.0);
    }
    paint
}

fn label_paint(value: &str) -> Paint {
    text_paint(format!("Valor: {value}"), 14.0, TEXT_COLOR)
}

fn update_label(tree: &mut WidgetTree, label: WidgetId, value: &str) {
    tree.set_paint(label, label_paint(value));
}

fn column_style(gap: f32) -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        gap: Size {
            width: LengthPercentage::length(gap),
            height: LengthPercentage::length(gap),
        },
        ..Style::default()
    }
}

fn card_style() -> ContainerProps {
    let mut props = ContainerProps::new(Style {
        flex_direction: FlexDirection::Column,
        padding: Rect::length(12.0),
        gap: Size {
            width: LengthPercentage::length(8.0),
            height: LengthPercentage::length(8.0),
        },
        ..Style::default()
    });
    props.paint = Paint::Solid { color: BACKGROUND };
    props.corner_radius = 8.0;
    props.border = Some(Border {
        width: 1.0,
        color: BORDER_COLOR,
    });
    props
}

fn button_props() -> ContainerProps {
    let mut props = ContainerProps::new(Style {
        flex_direction: FlexDirection::Row,
        padding: Rect::length(8.0),
        align_items: AlignItems::CENTER,
        ..Style::default()
    });
    props.paint = Paint::Solid {
        color: BUTTON_BACKGROUND,
    };
    props.corner_radius = 8.0;
    props
}

fn footer_props() -> ContainerProps {
    ContainerProps::new(Style {
        flex_direction: FlexDirection::Row,
        justify_content: JustifyContent::SPACE_BETWEEN,
        ..Style::default()
    })
}

// ---------------------------------------------------------------------------
// 1. Tarjeta con slots de encabezado y cuerpo.
// ---------------------------------------------------------------------------

fn tarjeta_clasica(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN tarjeta_clasica
    let card = compose::mount_container(tree, scope, Some(parent), card_style()).id();
    let _ = compose::mount_text(
        tree,
        scope,
        Some(card),
        "Título de la tarjeta",
        Style::default(),
        bold_paint("Título de la tarjeta", 16.0, TEXT_COLOR),
    );
    let _ = compose::mount_text(
        tree,
        scope,
        Some(card),
        "Contenido del slot",
        Style::default(),
        text_paint("Contenido del slot", 14.0, TEXT_COLOR),
    );
    let footer = compose::mount_container(tree, scope, Some(card), footer_props()).id();
    let _ = compose::mount_text(
        tree,
        scope,
        Some(footer),
        "Autor",
        Style::default(),
        text_paint("Autor", 12.0, MUTED_COLOR),
    );
    let _ = compose::mount_text(
        tree,
        scope,
        Some(footer),
        "hace 1 h",
        Style::default(),
        text_paint("hace 1 h", 12.0, MUTED_COLOR),
    );
    // END tarjeta_clasica
    0
}

fn tarjeta_uicontext(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN tarjeta_uicontext
    let mut ui = UiContext::new(tree, scope, parent).expect("raíz válida");
    let card = ui.mount_container(card_style()).id();
    ui.with_parent(card, |child| {
        let _ = child.mount_text(
            "Título de la tarjeta",
            Style::default(),
            bold_paint("Título de la tarjeta", 16.0, TEXT_COLOR),
        );
        let _ = child.mount_text(
            "Contenido del slot",
            Style::default(),
            text_paint("Contenido del slot", 14.0, TEXT_COLOR),
        );
        let footer = child.mount_container(footer_props()).id();
        child
            .with_parent(footer, |footer_child| {
                let _ = footer_child.mount_text(
                    "Autor",
                    Style::default(),
                    text_paint("Autor", 12.0, MUTED_COLOR),
                );
                let _ = footer_child.mount_text(
                    "hace 1 h",
                    Style::default(),
                    text_paint("hace 1 h", 12.0, MUTED_COLOR),
                );
            })
            .expect("footer válido");
    })
    .expect("tarjeta válida");
    // END tarjeta_uicontext
    0
}

fn tarjeta_builders(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN tarjeta_builders
    let mut ui = UiContext::new(tree, scope, parent).expect("raíz válida");
    let _ = ui
        .column()
        .padding(12.0)
        .gap(8.0)
        .radius(8.0)
        .border(1.0, BORDER_COLOR)
        .background(BACKGROUND)
        .children(|child| {
            let _ = child
                .text("Título de la tarjeta")
                .font_size(16.0)
                .color(TEXT_COLOR)
                .weight(700.0)
                .mount();
            let _ = child
                .text("Contenido del slot")
                .font_size(14.0)
                .color(TEXT_COLOR)
                .mount();
            let _ = child
                .row()
                .justify_content(JustifyContent::SPACE_BETWEEN)
                .children(|footer| {
                    let _ = footer
                        .text("Autor")
                        .font_size(12.0)
                        .color(MUTED_COLOR)
                        .mount();
                    let _ = footer
                        .text("hace 1 h")
                        .font_size(12.0)
                        .color(MUTED_COLOR)
                        .mount();
                });
        });
    // END tarjeta_builders
    0
}

// BEGIN tarjeta_composicion_defs
struct TarjetaProps<'a> {
    author: &'a str,
    time: &'a str,
}

fn tarjeta_2c<H, B>(
    ui: &mut UiContext<'_>,
    props: TarjetaProps<'_>,
    header: H,
    body: B,
) -> ContainerHandle
where
    H: FnOnce(&mut UiContext<'_>),
    B: FnOnce(&mut UiContext<'_>),
{
    ui.column()
        .padding(12.0)
        .gap(8.0)
        .radius(8.0)
        .border(1.0, BORDER_COLOR)
        .background(BACKGROUND)
        .children(|ui| {
            header(ui);
            body(ui);
            let _ = ui
                .row()
                .justify_content(JustifyContent::SPACE_BETWEEN)
                .children(|footer| {
                    let _ = footer
                        .text(props.author)
                        .font_size(12.0)
                        .color(MUTED_COLOR)
                        .mount();
                    let _ = footer
                        .text(props.time)
                        .font_size(12.0)
                        .color(MUTED_COLOR)
                        .mount();
                });
        })
}
// END tarjeta_composicion_defs

fn tarjeta_composicion(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN tarjeta_composicion
    let mut ui = UiContext::new(tree, scope, parent).expect("raíz válida");
    let _ = tarjeta_2c(
        &mut ui,
        TarjetaProps {
            author: "Autor",
            time: "hace 1 h",
        },
        |ui| {
            let _ = ui
                .text("Título de la tarjeta")
                .font_size(16.0)
                .color(TEXT_COLOR)
                .weight(700.0)
                .mount();
        },
        |ui| {
            let _ = ui
                .text("Contenido del slot")
                .font_size(14.0)
                .color(TEXT_COLOR)
                .mount();
        },
    );
    // END tarjeta_composicion
    0
}

// ---------------------------------------------------------------------------
// 2. Formulario con validación y submit.
// ---------------------------------------------------------------------------

// BEGIN formulario_campos_defs
fn email_props() -> TextFieldProps {
    TextFieldProps {
        placeholder: String::from("Email"),
        validator: Some(Box::new(|value: &str| value.contains('@'))),
        ..TextFieldProps::default()
    }
}

fn password_props() -> TextFieldProps {
    TextFieldProps {
        placeholder: String::from("Contraseña"),
        validator: Some(Box::new(|value: &str| value.chars().count() >= 8)),
        ..TextFieldProps::default()
    }
}
// END formulario_campos_defs

fn formulario_clasica(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN formulario_clasica
    let store = ContextStore::new();
    let form = compose::mount_container(
        tree,
        scope,
        Some(parent),
        ContainerProps::new(column_style(8.0)),
    )
    .id();
    let mut email = mount_text_field(tree, scope, &store, Some(form), email_props());
    email.set_events(TextFieldEvents {
        on_change: Some(Box::new(|_| {})),
        on_submit: None,
    });
    let mut password = mount_text_field(tree, scope, &store, Some(form), password_props());
    password.set_events(TextFieldEvents {
        on_change: None,
        on_submit: Some(Box::new(|_| {})),
    });
    let row = compose::mount_container(tree, scope, Some(form), footer_props()).id();
    let _ = compose::mount_text(
        tree,
        scope,
        Some(row),
        "Listo para enviar",
        Style::default(),
        text_paint("Listo para enviar", 12.0, MUTED_COLOR),
    );
    let button = compose::mount_container(tree, scope, Some(row), button_props()).id();
    let _ = compose::mount_text(
        tree,
        scope,
        Some(button),
        "Enviar",
        Style::default(),
        text_paint("Enviar", 14.0, TEXT_COLOR),
    );
    let listener = tree.add_click_listener(button, Box::new(|_, _| {}));
    let _ = scope.own_listener(listener);
    // END formulario_clasica
    3
}

fn formulario_uicontext(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN formulario_uicontext
    let store = ContextStore::new();
    let mut ui = UiContext::new(tree, scope, parent)
        .expect("raíz válida")
        .with_context_store(&store);
    let form = ui
        .mount_container(ContainerProps::new(column_style(8.0)))
        .id();
    let mut email = mount_text_field(ui.tree_mut(), scope, &store, Some(form), email_props());
    email.set_events(TextFieldEvents {
        on_change: Some(Box::new(|_| {})),
        on_submit: None,
    });
    let mut password = mount_text_field(ui.tree_mut(), scope, &store, Some(form), password_props());
    password.set_events(TextFieldEvents {
        on_change: None,
        on_submit: Some(Box::new(|_| {})),
    });
    ui.with_parent(form, |form_ui| {
        let row = form_ui.mount_container(footer_props()).id();
        form_ui
            .with_parent(row, |row_ui| {
                let _ = row_ui.mount_text(
                    "Listo para enviar",
                    Style::default(),
                    text_paint("Listo para enviar", 12.0, MUTED_COLOR),
                );
                let button = row_ui.mount_container(button_props()).id();
                row_ui
                    .with_parent(button, |button_ui| {
                        let _ = button_ui.mount_text(
                            "Enviar",
                            Style::default(),
                            text_paint("Enviar", 14.0, TEXT_COLOR),
                        );
                    })
                    .expect("botón válido");
                let _ = row_ui.listen_click(button, Box::new(|_, _| {}));
            })
            .expect("fila válida");
    })
    .expect("formulario válido");
    // END formulario_uicontext
    3
}

fn formulario_builders(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN formulario_builders
    let store = ContextStore::new();
    let mut ui = UiContext::new(tree, scope, parent)
        .expect("raíz válida")
        .with_context_store(&store);
    let _ = ui.column().gap(8.0).children(|child| {
        let _ = child
            .text_field()
            .placeholder("Email")
            .validator(|value| value.contains('@'))
            .on_change(|_| {})
            .mount();
        let _ = child
            .text_field()
            .placeholder("Contraseña")
            .validator(|value| value.chars().count() >= 8)
            .on_submit(|_| {})
            .mount();
        let _ = child
            .row()
            .justify_content(JustifyContent::SPACE_BETWEEN)
            .children(|row| {
                let _ = row
                    .text("Listo para enviar")
                    .font_size(12.0)
                    .color(MUTED_COLOR)
                    .mount();
                let _ = row
                    .row()
                    .padding(8.0)
                    .radius(8.0)
                    .background(BUTTON_BACKGROUND)
                    .align_items(AlignItems::CENTER)
                    .on_click(Box::new(|_, _| {}))
                    .children(|button| {
                        let _ = button
                            .text("Enviar")
                            .font_size(14.0)
                            .color(TEXT_COLOR)
                            .mount();
                    });
            });
    });
    // END formulario_builders
    3
}

// BEGIN formulario_composicion_defs
struct FormProps<'a> {
    email: &'a str,
    password: &'a str,
    status: &'a str,
}

fn formulario_2c(
    ui: &mut UiContext<'_>,
    props: FormProps<'_>,
    mut on_submit: impl FnMut(&str) + 'static,
) -> ContainerHandle {
    ui.column().gap(8.0).children(|ui| {
        let _ = ui
            .text_field()
            .placeholder(props.email)
            .validator(|value| value.contains('@'))
            .on_change(|_| {})
            .mount();
        let _ = ui
            .text_field()
            .placeholder(props.password)
            .validator(|value| value.chars().count() >= 8)
            .on_submit(move |value| on_submit(value))
            .mount();
        let _ = ui
            .row()
            .justify_content(JustifyContent::SPACE_BETWEEN)
            .children(|row| {
                let _ = row
                    .text(props.status)
                    .font_size(12.0)
                    .color(MUTED_COLOR)
                    .mount();
                let _ = row
                    .row()
                    .padding(8.0)
                    .radius(8.0)
                    .background(BUTTON_BACKGROUND)
                    .align_items(AlignItems::CENTER)
                    .on_click(Box::new(|_, _| {}))
                    .children(|button| {
                        let _ = button
                            .text("Enviar")
                            .font_size(14.0)
                            .color(TEXT_COLOR)
                            .mount();
                    });
            });
    })
}
// END formulario_composicion_defs

fn formulario_composicion(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN formulario_composicion
    let store = ContextStore::new();
    let mut ui = UiContext::new(tree, scope, parent)
        .expect("raíz válida")
        .with_context_store(&store);
    let _ = formulario_2c(
        &mut ui,
        FormProps {
            email: "Email",
            password: "Contraseña",
            status: "Listo para enviar",
        },
        |_| {},
    );
    // END formulario_composicion
    3
}

// ---------------------------------------------------------------------------
// 3. Etiqueta reflejando un editor mediante evento con acceso al árbol.
// ---------------------------------------------------------------------------

fn etiqueta_clasica(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN etiqueta_clasica
    let store = ContextStore::new();
    let column = compose::mount_container(
        tree,
        scope,
        Some(parent),
        ContainerProps::new(column_style(4.0)),
    )
    .id();
    let mut field = mount_text_field(
        tree,
        scope,
        &store,
        Some(column),
        TextFieldProps {
            placeholder: String::from("Nombre"),
            ..TextFieldProps::default()
        },
    );
    let label = compose::mount_text(
        tree,
        scope,
        Some(column),
        "Valor: —",
        Style::default(),
        label_paint("—"),
    )
    .id();
    field.set_on_change_with_tree(Some(Box::new(move |tree, value| {
        update_label(tree, label, value);
    })));
    field.set_value(tree, "Ana");
    // END etiqueta_clasica
    1
}

fn etiqueta_uicontext(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN etiqueta_uicontext
    let store = ContextStore::new();
    let (mut field, label) = {
        let mut ui = UiContext::new(tree, scope, parent)
            .expect("raíz válida")
            .with_context_store(&store);
        let column = ui
            .mount_container(ContainerProps::new(column_style(4.0)))
            .id();
        let field = mount_text_field(
            ui.tree_mut(),
            scope,
            &store,
            Some(column),
            TextFieldProps {
                placeholder: String::from("Nombre"),
                ..TextFieldProps::default()
            },
        );
        let label = ui
            .with_parent(column, |child| {
                child
                    .mount_text("Valor: —", Style::default(), label_paint("—"))
                    .id()
            })
            .expect("etiqueta válida");
        (field, label)
    };
    field.set_on_change_with_tree(Some(Box::new(move |tree, value| {
        update_label(tree, label, value);
    })));
    field.set_value(tree, "Ana");
    // END etiqueta_uicontext
    1
}

fn etiqueta_builders(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN etiqueta_builders
    let store = ContextStore::new();
    let mut ui = UiContext::new(tree, scope, parent)
        .expect("raíz válida")
        .with_context_store(&store);
    let _ = ui.column().gap(4.0).children(|child| {
        let mut field = child
            .text_field()
            .placeholder("Nombre")
            .mount()
            .expect("campo válido");
        let label = child
            .text("Valor: —")
            .font_size(14.0)
            .color(TEXT_COLOR)
            .mount()
            .id();
        field.set_on_change_with_tree(Some(Box::new(move |tree, value| {
            update_label(tree, label, value);
        })));
        field.set_value(child.tree_mut(), "Ana");
    });
    // END etiqueta_builders
    1
}

// BEGIN etiqueta_composicion_defs
struct EtiquetaProps<'a> {
    placeholder: &'a str,
}

fn etiqueta_2c(ui: &mut UiContext<'_>, props: EtiquetaProps<'_>) {
    let _ = ui.column().gap(4.0).children(|ui| {
        let mut field = ui
            .text_field()
            .placeholder(props.placeholder)
            .mount()
            .expect("campo válido");
        let label = ui
            .text("Valor: —")
            .font_size(14.0)
            .color(TEXT_COLOR)
            .mount()
            .id();
        field.set_on_change_with_tree(Some(Box::new(move |tree, value| {
            update_label(tree, label, value);
        })));
        field.set_value(ui.tree_mut(), "Ana");
    });
}
// END etiqueta_composicion_defs

fn etiqueta_composicion(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN etiqueta_composicion
    let store = ContextStore::new();
    let mut ui = UiContext::new(tree, scope, parent)
        .expect("raíz válida")
        .with_context_store(&store);
    etiqueta_2c(
        &mut ui,
        EtiquetaProps {
            placeholder: "Nombre",
        },
    );
    // END etiqueta_composicion
    1
}

// ---------------------------------------------------------------------------
// 4. Lista de mensajes con composer.
// ---------------------------------------------------------------------------

// BEGIN lista_clasica_defs
fn composer_area(tree: &mut WidgetTree, scope: &Scope, store: &ContextStore, parent: WidgetId) {
    let mut text_area = TextAreaProps::new("");
    text_area.placeholder = String::from("Escribí un mensaje");
    text_area.height_mode = TextAreaHeightMode::Auto {
        min_height: 44.0,
        max_height: Some(160.0),
    };
    let area = mount_text_area_styled(
        tree,
        scope,
        store,
        Some(parent),
        text_area,
        &EditorTextStyle {
            font_size: Some(16.0),
            ..EditorTextStyle::default()
        },
    );
    area.set_events(TextAreaEvents {
        on_change: Some(Box::new(|_| {})),
    });
}
// END lista_clasica_defs

fn lista_clasica(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN lista_clasica
    let store = ContextStore::new();
    let list = compose::mount_container(
        tree,
        scope,
        Some(parent),
        ContainerProps::new(column_style(6.0)),
    )
    .id();
    let messages = compose::mount_container(
        tree,
        scope,
        Some(list),
        ContainerProps::new(column_style(4.0)),
    )
    .id();
    for message in ["Ana: Hola", "Luis: ¿Cómo va?", "Ana: Todo bien"] {
        let _ = compose::mount_text(
            tree,
            scope,
            Some(messages),
            message,
            Style::default(),
            text_paint(message, 14.0, TEXT_COLOR),
        );
    }
    composer_area(tree, scope, &store, list);
    let row = compose::mount_container(tree, scope, Some(list), footer_props()).id();
    let _ = compose::mount_text(
        tree,
        scope,
        Some(row),
        "0 caracteres",
        Style::default(),
        text_paint("0 caracteres", 12.0, MUTED_COLOR),
    );
    let button = compose::mount_container(tree, scope, Some(row), button_props()).id();
    let _ = compose::mount_text(
        tree,
        scope,
        Some(button),
        "Enviar",
        Style::default(),
        text_paint("Enviar", 14.0, TEXT_COLOR),
    );
    let listener = tree.add_click_listener(button, Box::new(|_, _| {}));
    let _ = scope.own_listener(listener);
    // END lista_clasica
    2
}

fn lista_uicontext(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN lista_uicontext
    let store = ContextStore::new();
    let mut ui = UiContext::new(tree, scope, parent)
        .expect("raíz válida")
        .with_context_store(&store);
    let list = ui
        .mount_container(ContainerProps::new(column_style(6.0)))
        .id();
    {
        let mut parent_ui = UiContext::new(ui.tree_mut(), scope, list).expect("lista válida");
        let messages = parent_ui
            .mount_container(ContainerProps::new(column_style(4.0)))
            .id();
        parent_ui
            .with_parent(messages, |messages_ui| {
                for message in ["Ana: Hola", "Luis: ¿Cómo va?", "Ana: Todo bien"] {
                    let _ = messages_ui.mount_text(
                        message,
                        Style::default(),
                        text_paint(message, 14.0, TEXT_COLOR),
                    );
                }
            })
            .expect("mensajes válidos");
    }
    composer_area(ui.tree_mut(), scope, &store, list);
    ui.with_parent(list, |list_ui| {
        let row = list_ui.mount_container(footer_props()).id();
        list_ui
            .with_parent(row, |row_ui| {
                let _ = row_ui.mount_text(
                    "0 caracteres",
                    Style::default(),
                    text_paint("0 caracteres", 12.0, MUTED_COLOR),
                );
                let button = row_ui.mount_container(button_props()).id();
                row_ui
                    .with_parent(button, |button_ui| {
                        let _ = button_ui.mount_text(
                            "Enviar",
                            Style::default(),
                            text_paint("Enviar", 14.0, TEXT_COLOR),
                        );
                    })
                    .expect("botón válido");
                let _ = row_ui.listen_click(button, Box::new(|_, _| {}));
            })
            .expect("fila válida");
    })
    .expect("lista válida");
    // END lista_uicontext
    2
}

fn lista_builders(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN lista_builders
    let store = ContextStore::new();
    let mut ui = UiContext::new(tree, scope, parent)
        .expect("raíz válida")
        .with_context_store(&store);
    let _ = ui.column().gap(6.0).children(|child| {
        let _ = child.column().gap(4.0).children(|messages| {
            for message in ["Ana: Hola", "Luis: ¿Cómo va?", "Ana: Todo bien"] {
                let _ = messages
                    .text(message)
                    .font_size(14.0)
                    .color(TEXT_COLOR)
                    .mount();
            }
        });
        let _ = child
            .text_area()
            .placeholder("Escribí un mensaje")
            .auto_height()
            .min_height(44.0)
            .max_height(160.0)
            .font_size(16.0)
            .on_change(|_| {})
            .mount();
        let _ = child
            .row()
            .justify_content(JustifyContent::SPACE_BETWEEN)
            .children(|row| {
                let _ = row
                    .text("0 caracteres")
                    .font_size(12.0)
                    .color(MUTED_COLOR)
                    .mount();
                let _ = row
                    .row()
                    .padding(8.0)
                    .radius(8.0)
                    .background(BUTTON_BACKGROUND)
                    .align_items(AlignItems::CENTER)
                    .on_click(Box::new(|_, _| {}))
                    .children(|button| {
                        let _ = button
                            .text("Enviar")
                            .font_size(14.0)
                            .color(TEXT_COLOR)
                            .mount();
                    });
            });
    });
    // END lista_builders
    2
}

// BEGIN lista_composicion_defs
struct ListaProps<'a> {
    placeholder: &'a str,
    counter: &'a str,
}

fn lista_2c<M>(ui: &mut UiContext<'_>, props: ListaProps<'_>, messages: M) -> ContainerHandle
where
    M: FnOnce(&mut UiContext<'_>),
{
    ui.column().gap(6.0).children(|ui| {
        let _ = ui.column().gap(4.0).children(messages);
        let _ = ui
            .text_area()
            .placeholder(props.placeholder)
            .auto_height()
            .min_height(44.0)
            .max_height(160.0)
            .font_size(16.0)
            .on_change(|_| {})
            .mount();
        let _ = ui
            .row()
            .justify_content(JustifyContent::SPACE_BETWEEN)
            .children(|row| {
                let _ = row
                    .text(props.counter)
                    .font_size(12.0)
                    .color(MUTED_COLOR)
                    .mount();
                let _ = row
                    .row()
                    .padding(8.0)
                    .radius(8.0)
                    .background(BUTTON_BACKGROUND)
                    .align_items(AlignItems::CENTER)
                    .on_click(Box::new(|_, _| {}))
                    .children(|button| {
                        let _ = button
                            .text("Enviar")
                            .font_size(14.0)
                            .color(TEXT_COLOR)
                            .mount();
                    });
            });
    })
}
// END lista_composicion_defs

fn lista_composicion(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN lista_composicion
    let store = ContextStore::new();
    let mut ui = UiContext::new(tree, scope, parent)
        .expect("raíz válida")
        .with_context_store(&store);
    let _ = lista_2c(
        &mut ui,
        ListaProps {
            placeholder: "Escribí un mensaje",
            counter: "0 caracteres",
        },
        |messages| {
            for message in ["Ana: Hola", "Luis: ¿Cómo va?", "Ana: Todo bien"] {
                let _ = messages
                    .text(message)
                    .font_size(14.0)
                    .color(TEXT_COLOR)
                    .mount();
            }
        },
    );
    // END lista_composicion
    2
}

// ---------------------------------------------------------------------------
// Salida y medición de LOC.
// ---------------------------------------------------------------------------

type MountFn = fn(&mut WidgetTree, &Scope, WidgetId) -> usize;

struct VariantStat {
    nodes: usize,
    scopes: usize,
    listeners: usize,
}

fn mount_variant(mount: MountFn) -> VariantStat {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(
        None,
        Style {
            flex_direction: FlexDirection::Column,
            ..Style::default()
        },
        Paint::None,
    );
    let scope = Scope::new();
    let listeners = mount(&mut tree, &scope, root);
    VariantStat {
        nodes: tree.len() - 1,
        scopes: 1,
        listeners,
    }
}

const SOURCE: &str = include_str!("complexity_2c.rs");

fn loc_between(marker: &str) -> usize {
    let begin = format!("// BEGIN {marker}");
    let end = format!("// END {marker}");
    let mut inside = false;
    let mut lines = 0;
    for line in SOURCE.lines() {
        let line = line.trim();
        if line == begin {
            inside = true;
            continue;
        }
        if line == end {
            break;
        }
        if inside && !line.is_empty() {
            lines += 1;
        }
    }
    lines
}

fn main() {
    let cases: [(&str, &str, &str, &str, MountFn); 16] = [
        ("tarjeta", "clasica", "tarjeta_clasica", "", tarjeta_clasica),
        (
            "tarjeta",
            "uicontext",
            "tarjeta_uicontext",
            "",
            tarjeta_uicontext,
        ),
        (
            "tarjeta",
            "builders",
            "tarjeta_builders",
            "",
            tarjeta_builders,
        ),
        (
            "tarjeta",
            "composicion",
            "tarjeta_composicion",
            "tarjeta_composicion_defs",
            tarjeta_composicion,
        ),
        (
            "formulario",
            "clasica",
            "formulario_clasica",
            "formulario_campos_defs",
            formulario_clasica,
        ),
        (
            "formulario",
            "uicontext",
            "formulario_uicontext",
            "formulario_campos_defs",
            formulario_uicontext,
        ),
        (
            "formulario",
            "builders",
            "formulario_builders",
            "",
            formulario_builders,
        ),
        (
            "formulario",
            "composicion",
            "formulario_composicion",
            "formulario_composicion_defs",
            formulario_composicion,
        ),
        (
            "etiqueta",
            "clasica",
            "etiqueta_clasica",
            "",
            etiqueta_clasica,
        ),
        (
            "etiqueta",
            "uicontext",
            "etiqueta_uicontext",
            "",
            etiqueta_uicontext,
        ),
        (
            "etiqueta",
            "builders",
            "etiqueta_builders",
            "",
            etiqueta_builders,
        ),
        (
            "etiqueta",
            "composicion",
            "etiqueta_composicion",
            "etiqueta_composicion_defs",
            etiqueta_composicion,
        ),
        (
            "lista",
            "clasica",
            "lista_clasica",
            "lista_clasica_defs",
            lista_clasica,
        ),
        ("lista", "uicontext", "lista_uicontext", "", lista_uicontext),
        ("lista", "builders", "lista_builders", "", lista_builders),
        (
            "lista",
            "composicion",
            "lista_composicion",
            "lista_composicion_defs",
            lista_composicion,
        ),
    ];
    println!("componente | api | loc_uso | loc_total | nodos | scopes | listeners");
    for (component, api, use_marker, defs_marker, mount) in cases {
        let stat = mount_variant(mount);
        let loc_uso = loc_between(use_marker);
        let loc_total = loc_uso + loc_between(defs_marker);
        println!(
            "{} | {} | {} | {} | {} | {} | {}",
            component, api, loc_uso, loc_total, stat.nodes, stat.scopes, stat.listeners
        );
    }
}

// ---------------------------------------------------------------------------
// Equivalencia estructural y funcional.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    struct BuiltTree {
        tree: WidgetTree,
        root: WidgetId,
        _scope: Scope,
        listeners: usize,
    }

    fn build(mount: MountFn) -> BuiltTree {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        let scope = Scope::new();
        let listeners = mount(&mut tree, &scope, root);
        BuiltTree {
            tree,
            root,
            _scope: scope,
            listeners,
        }
    }

    fn assert_same_subtree(
        a: &WidgetTree,
        a_id: WidgetId,
        b: &WidgetTree,
        b_id: WidgetId,
        path: &str,
    ) {
        let a_children = a.children(a_id);
        let b_children = b.children(b_id);
        assert_eq!(
            a_children.len(),
            b_children.len(),
            "{path}: mismo número de hijos por padre"
        );
        assert_eq!(a.style(a_id), b.style(b_id), "{path}: mismo Style");
        assert_eq!(a.paint(a_id), b.paint(b_id), "{path}: mismo Paint");
        for (index, (a_child, b_child)) in a_children.iter().zip(b_children.iter()).enumerate() {
            assert_same_subtree(a, *a_child, b, *b_child, &format!("{path}/{index}"));
        }
    }

    fn assert_equivalent(first: &BuiltTree, second: &BuiltTree, component: &str) {
        assert_eq!(
            first.tree.len(),
            second.tree.len(),
            "{component}: mismo número de nodos"
        );
        assert_eq!(
            first.listeners, second.listeners,
            "{component}: mismos listeners"
        );
        assert_same_subtree(
            &first.tree,
            first.root,
            &second.tree,
            second.root,
            component,
        );
    }

    #[test]
    fn complexity_2c_equivalence() {
        let cases: [(&str, [MountFn; 4]); 4] = [
            (
                "tarjeta",
                [
                    tarjeta_clasica,
                    tarjeta_uicontext,
                    tarjeta_builders,
                    tarjeta_composicion,
                ],
            ),
            (
                "formulario",
                [
                    formulario_clasica,
                    formulario_uicontext,
                    formulario_builders,
                    formulario_composicion,
                ],
            ),
            (
                "etiqueta",
                [
                    etiqueta_clasica,
                    etiqueta_uicontext,
                    etiqueta_builders,
                    etiqueta_composicion,
                ],
            ),
            (
                "lista",
                [
                    lista_clasica,
                    lista_uicontext,
                    lista_builders,
                    lista_composicion,
                ],
            ),
        ];
        for (component, mounts) in cases {
            let built: Vec<BuiltTree> = mounts.iter().map(|mount| build(*mount)).collect();
            for pair in built.windows(2) {
                assert_equivalent(&pair[0], &pair[1], component);
            }
        }
    }

    #[test]
    fn label_reflects_editor_in_all_apis() {
        let mounts: [MountFn; 4] = [
            etiqueta_clasica,
            etiqueta_uicontext,
            etiqueta_builders,
            etiqueta_composicion,
        ];
        for mount in mounts {
            let built = build(mount);
            let column = built.tree.children(built.root)[0];
            let label = built.tree.children(column)[1];
            assert_eq!(
                built.tree.paint(label),
                &label_paint("Ana"),
                "el evento del editor actualizó la etiqueta"
            );
        }
    }
}
