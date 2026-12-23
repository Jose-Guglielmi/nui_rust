//! Macro declarativa `view!` para el crate `ui`.
//!
//! `view!` parsea una vista (ver `ui-view`) y la expande a las mismas llamadas
//! que se escribirían a mano con la API de `ui`. Se invoca dentro de una
//! función que tenga en alcance una variable mutable `ui: &mut ui::UiContext`;
//! para nombrar otra variable usá `view!(mi_ui => Column { ... })`.
//!
//! ```ignore
//! # use std::rc::Rc;
//! # use engine::state::Signal;
//! # use engine::taffy::Style;
//! # use engine::tree::{Paint, WidgetTree};
//! # use ui::{Scope, UiContext};
//! struct Modelo {
//!     mensaje: Signal<String>,
//! }
//!
//! impl Modelo {
//!     fn saludar(&self) {
//!         self.mensaje.set("hola".to_string());
//!     }
//! }
//!
//! let mut tree = WidgetTree::new();
//! let root = tree.create_widget(None, Style::default(), Paint::None);
//! let scope = Scope::new();
//! let modelo = Rc::new(Modelo {
//!     mensaje: Signal::new("inicial".to_string()),
//! });
//! {
//!     let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
//!     let _vista = ui::view!(ui => Column {
//!         key: "tarjeta", padding: 20, background: "#1E2638", radius: 16,
//!         Text { key: "saludo", text: bind(modelo.mensaje), font_size: 16 }
//!         Button { key: "saludar", text: "Saludar", on_click: action(modelo.saludar) }
//!     });
//! }
//! ```
//!
//! # Regla de ownership de `bind` y `action`
//!
//! * `bind(<ruta>)` se usa tal cual: debe ser una ruta a un
//!   `engine::state::Signal<T>` visible en el punto de expansión. La macro
//!   monta el texto con el valor inicial y registra el binding; el
//!   `BindingHandle` se descarta porque (por contrato del engine) el binding
//!   vive mientras el nodo viva.
//! * `action(<ruta>)` exige que la RUTA RECEPTORA (todo menos el último
//!   segmento) sea `Clone`; la macro hace `let destino = receptor.clone();` y
//!   devuelve `move || destino.metodo()`. Con `modelo.saludar` y un
//!   `Rc<Modelo>` esto compila sin mover el modelo original. Una ruta de un
//!   solo segmento se trata como función libre (`move || nombre()`).

use proc_macro2::{Ident, Span, TokenStream, TokenTree};
use quote::{quote, quote_spanned};
use std::collections::HashMap;
use std::path::Path;
use syn::parse::ParseStream;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::visit_mut::VisitMut;
use syn::{FnArg, ItemFn, LitFloat, LitStr, Pat, ReturnType, Token, Type};

use ui_view::{ForNode, IfNode, Kind, PropName, Value, ViewChild, ViewNode};

/// Expande una vista declarativa a las llamadas de la API de `ui`.
///
/// Ver la documentación del crate para la sintaxis y las reglas de ownership.
#[proc_macro]
pub fn view(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    expand(input.into())
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

/// Declara una función de montaje reutilizable desde `view!`.
#[proc_macro_attribute]
pub fn component(
    _attr: proc_macro::TokenStream,
    item: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    match expand_component(syn::parse_macro_input!(item as ItemFn)) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

/// Reescribe solo `Signal::new(...)` escrito en el cuerpo del componente.
/// `view!` y los controles del framework no pasan por este visitor.
struct SignalNewRewriter;

impl VisitMut for SignalNewRewriter {
    fn visit_expr_call_mut(&mut self, call: &mut syn::ExprCall) {
        let is_signal_new = match &*call.func {
            syn::Expr::Path(path) if path.qself.is_none() => {
                let segments = &path.path.segments;
                segments.len() >= 2
                    && segments[segments.len() - 2].ident == "Signal"
                    && segments[segments.len() - 1].ident == "new"
            }
            _ => false,
        };
        if is_signal_new {
            *call.func = syn::parse_quote!(::ui::hot::component_local_signal);
        }
        syn::visit_mut::visit_expr_call_mut(self, call);
    }
}

fn expand_component(mut function: ItemFn) -> Result<TokenStream, syn::Error> {
    let ident = function.sig.ident.clone();
    SignalNewRewriter.visit_block_mut(&mut function.block);
    let implementation = Ident::new(&format!("__ui_component_impl_{ident}"), ident.span());
    function.sig.ident = implementation.clone();
    if function.sig.asyncness.is_some() || !function.sig.generics.params.is_empty() {
        return Err(syn::Error::new(
            ident.span(),
            "#[ui::component] no admite funciones async ni genéricas",
        ));
    }
    let mut args = function.sig.inputs.iter_mut();
    let Some(FnArg::Typed(_ui_arg)) = args.next() else {
        return Err(syn::Error::new(
            ident.span(),
            "el primer parámetro debe ser `&mut UiContext<'_>`",
        ));
    };
    let mut records = Vec::new();
    let mut required = Vec::new();
    for arg in args {
        let FnArg::Typed(arg) = arg else {
            return Err(syn::Error::new(ident.span(), "parámetro self no permitido"));
        };
        let Pat::Ident(pat) = &*arg.pat else {
            return Err(syn::Error::new(
                arg.pat.span(),
                "cada prop debe tener un nombre",
            ));
        };
        let name = pat.ident.clone();
        let ty = (*arg.ty).clone();
        let default = take_default_attribute(&mut arg.attrs)?;
        let optional = is_option_type(&ty);
        let default = default.map(syn::parse2::<syn::Expr>).transpose()?;
        let is_required = default.is_none() && !optional;
        let state_index = if is_required {
            let index = required.len();
            required.push(Ident::new(&format!("__State{index}"), name.span()));
            Some(index)
        } else {
            None
        };
        records.push((name, ty, optional, default, state_index));
    }
    let known = records
        .iter()
        .map(|(name, ..)| name.to_string())
        .collect::<Vec<_>>();
    let required_names = records
        .iter()
        .filter(|(_, _, optional, default, _)| !*optional && default.is_none())
        .map(|(name, ..)| name.to_string())
        .collect::<Vec<_>>();
    validate_component_props(&known, &required_names, &known)
        .map_err(|error| syn::Error::new(ident.span(), error.to_string()))?;

    let state_names = &required;
    let missing_args = state_names.iter().map(|_| quote!(__Missing));
    let present_args = state_names.iter().map(|_| quote!(__Present));
    let props_generics = if required.is_empty() {
        quote!()
    } else {
        quote!(<#(#state_names = __Missing),*>)
    };
    let missing_props = if required.is_empty() {
        quote!(Props)
    } else {
        quote!(Props<#(#missing_args),*>)
    };
    let complete_props = if required.is_empty() {
        quote!(Props)
    } else {
        quote!(Props<#(#present_args),*>)
    };
    let fields = records.iter().map(|(name, ty, optional, _, _)| {
        let storage_ty = if *optional {
            quote!(#ty)
        } else {
            quote!(::core::option::Option<#ty>)
        };
        quote!(pub #name: #storage_ty)
    });
    let defaults = records
        .iter()
        .map(|(name, _, optional, default, _)| match default {
            Some(expr) => quote!(#name: ::core::option::Option::Some(#expr)),
            None if *optional => quote!(#name: ::core::option::Option::None),
            None => quote!(#name: ::core::option::Option::None),
        });
    let setters = records.iter().map(|(name, ty, optional, _, state_index)| {
        let setter = Ident::new(&format!("with_{name}"), name.span());
        let setter_type = quote!(impl ::core::convert::Into<#ty>);
        let impl_generics = if required.is_empty() {
            quote!()
        } else {
            quote!(<#(#state_names),*>)
        };
        let current_props = if required.is_empty() {
            quote!(Props)
        } else {
            let params = state_names.iter().map(|state| quote!(#state));
            quote!(Props<#(#params),*>)
        };
        let assignment = if *optional {
            quote!(self.#name = value.into();)
        } else {
            quote!(self.#name = ::core::option::Option::Some(value.into());)
        };
        if let Some(index) = state_index {
            let target_args = state_names.iter().enumerate().map(|(i, state)| {
                if i == *index {
                    quote!(__Present)
                } else {
                    quote!(#state)
                }
            });
            let target_props = quote!(Props<#(#target_args),*>);
            let target_literal_args = state_names.iter().enumerate().map(|(i, state)| {
                if i == *index {
                    quote!(__Present)
                } else {
                    quote!(#state)
                }
            });
            let target_literal = quote!(Props::<#(#target_literal_args),*>);
            let moved_fields = records.iter().map(|(field, _, _, _, _)| {
                if field == name {
                    quote!(#field: ::core::option::Option::Some(value.into()))
                } else {
                    quote!(#field: self.#field)
                }
            });
            quote! {
                impl #impl_generics #current_props {
                    pub fn #setter(self, value: #setter_type) -> #target_props {
                        #target_literal {
                            #(#moved_fields,)*
                            __required: ::core::marker::PhantomData,
                        }
                    }
                }
            }
        } else {
            quote! {
                impl #impl_generics #current_props {
                    pub fn #setter(mut self, value: #setter_type) -> Self {
                        #assignment
                        self
                    }
                }
            }
        }
    });
    let required_marker = if required.is_empty() {
        quote!()
    } else {
        quote!(__required: ::core::marker::PhantomData<(#(#state_names,)*)>)
    };
    let default_marker = if required.is_empty() {
        quote!()
    } else {
        quote!(__required: ::core::marker::PhantomData)
    };
    let call = records.iter().map(|(name, _, optional, default, _)| match default {
        Some(expr) => quote!(props.#name.unwrap_or_else(|| #expr)),
        None if *optional => quote!(props.#name),
        None => quote!(props.#name.expect(concat!("missing required component prop: ", stringify!(#name)))),
    });
    // The original function remains the implementation; the named props type
    // provides a stable, explicit call surface for view!.
    let vis = function.vis.clone();
    let _output = match &function.sig.output {
        ReturnType::Default => quote!(()),
        ReturnType::Type(_, ty) => quote!(#ty),
    };
    let call_args = call.collect::<Vec<_>>();
    let hot_arg_names = records
        .iter()
        .enumerate()
        .map(|(index, _)| Ident::new(&format!("__hot_prop_{index}"), Span::call_site()))
        .collect::<Vec<_>>();
    let hot_arg_bindings = records
        .iter()
        .zip(&hot_arg_names)
        .map(|((name, ty, optional, default, _), arg_name)| {
            let field = name.to_string();
            let convert = if hot_type_supported(ty) {
                quote!(
                    <#ty as ::ui::hot::FromHotValue>::from_hot_value(__value)
                        .ok_or_else(|| format!("prop {:?} no compatible con su tipo", #field))?
                )
            } else {
                quote!(::ui::hot::unsupported_hot_prop::<#ty>(#field)?)
            };
            let missing = match default {
                Some(expr) => quote!(#expr),
                None if *optional => quote!(::core::option::Option::None),
                None => quote!(
                    return ::core::result::Result::Err(
                        format!("falta el prop requerido {:?}", #field)
                    )
                ),
            };
            quote! {
                let #arg_name: #ty = {
                    if let Some((_, __value)) = __props.iter().find(|(name, _)| name == #field) {
                        #convert
                    } else {
                        #missing
                    }
                };
            }
        })
        .collect::<Vec<_>>();
    Ok(quote! {
        #[allow(non_snake_case)]
        #function
        #[allow(non_snake_case)]
        #vis mod #ident {
            #[doc(hidden)]
            pub struct __Missing;
            #[doc(hidden)]
            pub struct __Present;
            pub struct Props #props_generics {
                #(#fields,)*
                #required_marker
            }
            impl ::core::default::Default for #missing_props {
                fn default() -> Self { Self { #(#defaults,)* #default_marker } }
            }
            #(#setters)*
            pub fn mount(ui: &mut ::ui::UiContext<'_>, props: #complete_props) -> ::ui::__view::WidgetId {
                // Montado a mano dentro de otro componente: sus señales locales
                // no se mezclan con las del que lo contiene.
                #[cfg(debug_assertions)]
                let __signal_group = ::ui::hot::component_signal_group(stringify!(#ident));
                super::#implementation(ui, #(#call_args),*)
            }
            #[cfg(debug_assertions)]
            pub fn __ui_hot_construct(
                ui: &mut ::ui::UiContext<'_>,
                __props: &::ui::hot::HotProps,
                __previous_signals: ::core::option::Option<&[::ui::hot::HotLocalSignal]>,
            ) -> ::core::result::Result<
                (::ui::__view::WidgetId, ::std::vec::Vec<::ui::hot::HotLocalSignal>, ::core::option::Option<::std::string::String>),
                ::std::string::String,
            > {
                #(#hot_arg_bindings)*
                let (__root, __signals, __mismatch) = ::ui::hot::capture_component_signals(
                    __previous_signals,
                    || super::#implementation(ui, #(#hot_arg_names),*),
                );
                ::core::result::Result::Ok((__root, __signals, __mismatch))
            }
            #[cfg(debug_assertions)]
            pub fn __ui_hot_mount(
                ui: &mut ::ui::UiContext<'_>,
                props: #complete_props,
            ) -> (::ui::__view::WidgetId, ::std::vec::Vec<::ui::hot::HotLocalSignal>) {
                let __previous = ::ui::hot::take_rebuilt_signals(ui.scope(), stringify!(#ident));
                let (__root, __signals, __mismatch) = ::ui::hot::capture_component_signals(
                    __previous.as_deref(),
                    || super::#implementation(ui, #(#call_args),*),
                );
                ::ui::hot::report_rebuild_mismatch(__mismatch);
                (__root, __signals)
            }
            #[cfg(debug_assertions)]
            pub fn __ui_hot_validate(
                __props: &::ui::hot::HotProps,
            ) -> ::core::result::Result<(), ::std::string::String> {
                #(#hot_arg_bindings)*
                let _ = (#(#hot_arg_names),*);
                ::core::result::Result::Ok(())
            }
        }
    })
}

fn is_option_type(ty: &Type) -> bool {
    let Type::Path(path) = ty else { return false };
    path.path
        .segments
        .last()
        .is_some_and(|segment| segment.ident == "Option")
}

fn hot_type_supported(ty: &Type) -> bool {
    match ty {
        Type::Reference(reference) => {
            reference.mutability.is_none()
                && reference
                    .lifetime
                    .as_ref()
                    .is_some_and(|lifetime| lifetime.ident == "static")
                && matches!(&*reference.elem, Type::Path(path) if path.path.is_ident("str"))
        }
        Type::Path(path) => {
            let Some(segment) = path.path.segments.last() else {
                return false;
            };
            match segment.ident.to_string().as_str() {
                "String" | "bool" | "i32" | "i64" | "u32" | "usize" | "f32" | "f64" => true,
                "Option" => match &segment.arguments {
                    syn::PathArguments::AngleBracketed(args) => args.args.iter().any(
                        |arg| matches!(arg, syn::GenericArgument::Type(inner) if hot_type_supported(inner))
                    ),
                    _ => false,
                },
                _ => false,
            }
        }
        _ => false,
    }
}

fn take_default_attribute(
    attrs: &mut Vec<syn::Attribute>,
) -> Result<Option<TokenStream>, syn::Error> {
    let mut found: Option<TokenStream> = None;
    let mut kept = Vec::with_capacity(attrs.len());
    for attr in attrs.drain(..) {
        if !attr.path().is_ident("default") {
            kept.push(attr);
            continue;
        }
        if found.is_some() {
            return Err(syn::Error::new(
                attr.span(),
                "solo se permite un atributo `default` por prop",
            ));
        }
        let expr = attr.parse_args::<syn::Expr>()?;
        found = Some(quote!(#expr));
    }
    *attrs = kept;
    Ok(found)
}

#[derive(Debug, PartialEq, Eq)]
enum ComponentPropError {
    Missing(String),
    Unknown(String),
}

fn validate_component_props(
    known: &[String],
    required: &[String],
    provided: &[String],
) -> Result<(), ComponentPropError> {
    if let Some(unknown) = provided.iter().find(|prop| !known.contains(prop)) {
        return Err(ComponentPropError::Unknown(unknown.clone()));
    }
    if let Some(missing) = required.iter().find(|prop| !provided.contains(prop)) {
        return Err(ComponentPropError::Missing(missing.clone()));
    }
    Ok(())
}

impl std::fmt::Display for ComponentPropError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(prop) => write!(f, "falta la prop requerida `{prop}`"),
            Self::Unknown(prop) => write!(f, "prop desconocida `{prop}`"),
        }
    }
}

#[cfg(test)]
mod component_validation_tests {
    use super::{ComponentPropError, validate_component_props};

    #[test]
    fn accepts_known_optional_and_required_props() {
        let known = strings(&["titulo", "detalle"]);
        let required = strings(&["titulo"]);
        assert_eq!(
            validate_component_props(&known, &required, &strings(&["titulo"])),
            Ok(())
        );
    }

    #[test]
    fn reports_a_missing_required_prop() {
        let known = strings(&["titulo", "detalle"]);
        let required = strings(&["titulo"]);
        assert_eq!(
            validate_component_props(&known, &required, &[]),
            Err(ComponentPropError::Missing("titulo".into()))
        );
    }

    #[test]
    fn reports_an_unknown_prop() {
        let known = strings(&["titulo"]);
        assert_eq!(
            validate_component_props(&known, &[], &strings(&["color"])),
            Err(ComponentPropError::Unknown("color".into()))
        );
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }
}

#[cfg(test)]
mod auto_capture_identity_tests {
    use super::{
        AutoCaptureSpec, auto_capture_suffixes, collect_auto_captures, expand, list_names,
    };
    use quote::quote;

    #[test]
    fn los_editores_sensibles_se_protegen_antes_de_cualquier_captura() {
        let expansion = expand(quote! {
            Column {
                key: "login",
                TextField { key: "usuario", text: bind(m.usuario) }
                TextField { key: "copia", text: bind(m.clave) }
                TextField { key: "clave", text: bind(m.clave), secure: true }
            }
        })
        .unwrap()
        .to_string();
        let protect = expansion.find("protect_auto").expect("exclusión emitida");
        let keep = expansion.find("keep_auto_with_legacy_key").unwrap();
        assert!(protect < keep, "{expansion}");
        assert_eq!(expansion.matches("protect_auto").count(), 1);
        assert_eq!(expansion.matches("keep_auto_with_legacy_key").count(), 2);
        assert!(expansion.contains(". protect (true)"), "{expansion}");
    }

    /// Nombres de los `for` de la vista, en orden.
    fn nombres(vista: proc_macro2::TokenStream) -> Vec<Option<String>> {
        let node = ui_view::parse_view(vista).unwrap();
        let mut nombres: Vec<_> = list_names(&node).into_values().collect();
        nombres.sort();
        nombres
    }

    #[test]
    fn el_nombre_de_una_lista_sale_de_su_declaracion() {
        assert_eq!(
            nombres(quote! { Column { key: "inventario",
                for p in m.disponibles, key = p.id { Text { key: "fila", text: "a" } }
                Row { key: "otras",
                    for p in m.reservados, key = StableKey::new(p.id.as_str()) {
                        Fila { key: "fila", nombre: "b" }
                    }
                }
            } }),
            [
                Some(r#""inventario" m.disponibles#_.id "fila""#.to_owned()),
                Some(
                    r#""inventario">"otras" m.reservados#StableKey::new(_.id.as_str()) *"fila""#
                        .to_owned()
                ),
            ]
        );
    }

    #[test]
    fn el_nombre_ignora_la_variable_el_orden_y_el_estilo() {
        let una = nombres(quote! { Column { key: "c",
            for p in a, key = f(p.p, "p") { Text { key: "t", text: "a" } }
            for p in b, key = p.id { Text { key: "t", text: "a" } }
        } });
        let otra = nombres(quote! { Column { key: "c", gap: 4.0,
            for q in b, key = q.id { Text { key: "t", text: "otro", grow: 1.0 } }
            Text { key: "nuevo", text: "n" }
            for q in a, key = f(q.p, "p") { Text { key: "t", text: "a" } }
        } });
        assert_eq!(una, otra);
        assert!(una.iter().all(Option::is_some));
    }

    #[test]
    fn dos_listas_iguales_quedan_sin_nombre_salvo_que_difiera_su_cuerpo() {
        let iguales = nombres(quote! { Column { key: "c",
            for p in a, key = p.id { Text { key: "t", text: "1" } }
            for p in a, key = p.id { Text { key: "t", text: "2" } }
            for p in b, key = p.id { Text { key: "t", text: "3" } }
        } });
        assert_eq!(iguales.iter().filter(|nombre| nombre.is_none()).count(), 2);
        let distintas = nombres(quote! { Column { key: "c",
            for p in a, key = p.id { Text { key: "t1", text: "1" } }
            for p in a, key = p.id { Text { key: "t2", text: "2" } }
        } });
        assert!(distintas.iter().all(Option::is_some));
        // Las ramas de un `if` comparten ámbito; el cuerpo de un `for`, no.
        let ramas = nombres(quote! { Column { key: "c",
            if ver {
                Column { key: "r", for p in a, key = p.id { Text { key: "t", text: "1" } } }
            } else {
                Column { key: "r", for p in a, key = p.id { Text { key: "t", text: "2" } } }
            }
        } });
        assert_eq!(ramas, [None, None]);
        let anidadas = nombres(quote! { Column { key: "c",
            for g in x, key = g.id {
                Column { key: "g", for p in g.filas, key = p.id { Text { key: "t", text: "1" } } }
            }
            for g in y, key = g.id {
                Column { key: "g", for p in g.filas, key = p.id { Text { key: "t", text: "1" } } }
            }
        } });
        assert!(anidadas.iter().all(Option::is_some));
    }

    /// Las partes van entre comillas: ninguna `key` puede imitar a otra.
    #[test]
    fn las_claves_no_pueden_imitar_otro_nombre() {
        let vista = |raiz: &str, caja: &str| {
            nombres(quote! { Column { key: #raiz,
                Column { key: #caja, for p in a, key = p.id { Text { key: "t", text: "1" } } }
            } })
        };
        assert_ne!(vista("a", "b\">\"c"), vista("a\">\"b", "c"));
    }

    #[test]
    fn captures_include_widget_route_property_and_normalized_bind() {
        let node = ui_view::parse_view(quote! {
            Column { key: "ajustes",
                TextField { key: "nota", text: bind(nav.nota) }
                if nav.visible {
                    Column { key: "opciones",
                        Checkbox { key: "activo", label: "Activo", checked: bind(nav.activo) }
                    }
                }
            }
        })
        .unwrap();
        let mut specs = Vec::new();
        collect_auto_captures(&node, &mut Vec::new(), &mut Vec::new(), &mut specs);

        assert_eq!(
            auto_capture_suffixes(&specs),
            [
                "ajustes/nota.text=nav.nota",
                "ajustes/if.condition=nav.visible",
                "ajustes/if/then/opciones/activo.checked=nav.activo",
            ]
        );
    }

    #[test]
    fn duplicate_structural_keys_receive_deterministic_occurrence_suffixes() {
        let spec = AutoCaptureSpec {
            route: vec!["ajustes".into(), "nota".into()],
            prop: "text".into(),
            bind: "nav.nota".into(),
            sensitive: false,
        };
        assert_eq!(
            auto_capture_suffixes(&[spec.clone(), spec]),
            [
                "ajustes/nota.text=nav.nota~0",
                "ajustes/nota.text=nav.nota~1",
            ]
        );
    }

    #[test]
    fn structural_capture_skips_for_item_paths_and_derived_conditions() {
        let node = ui_view::parse_view(quote! {
            Column { key: "root",
                for row in model.rows, key = row.uid {
                    Column { key: "row",
                        TextField { key: "nota", text: bind(row.note) }
                        if row.visible && model.enabled {
                            Text { key: "visible", text: "visible" }
                        }
                        Checkbox { key: "enabled", label: "Habilitado", checked: bind(model.enabled) }
                    }
                }
            }
        })
        .unwrap();
        let mut specs = Vec::new();
        collect_auto_captures(&node, &mut Vec::new(), &mut Vec::new(), &mut specs);

        assert_eq!(
            auto_capture_suffixes(&specs),
            ["root/for/item%3Arow/row/enabled.checked=model.enabled"]
        );
    }

    #[test]
    fn condition_capture_uses_structural_key_without_a_second_registration() {
        let expansion = expand(quote! {
            ui => Column { key: "root",
                if model.visible {
                    Text { key: "shown", text: "shown" }
                }
            }
        })
        .unwrap()
        .to_string();

        assert!(
            expansion.contains("keep_auto_with_legacy_key"),
            "{expansion}"
        );
        assert!(
            expansion.contains("root/if.condition=model.visible"),
            "{expansion}"
        );
        assert!(!expansion.contains("keep_auto ("), "{expansion}");
    }
}

#[cfg(test)]
mod hot_asset_expansion_tests {
    use super::{expand_image, include_bytes_asset_path};
    use quote::quote;
    use syn::Ident;

    #[test]
    fn extrae_literal_de_asset_embebido_en_la_expresion() {
        let path = include_bytes_asset_path(
            "ui::ImageSource::Asset(include_bytes!(\"../assets/icon.png\"))",
        )
        .expect("literal include_bytes");
        assert_eq!(path.value(), "../assets/icon.png");
    }

    #[test]
    fn ignora_bytes_dinamicos_o_no_asociados_a_un_asset() {
        assert!(include_bytes_asset_path("modelo.imagen").is_none());
        assert!(include_bytes_asset_path("ImageSource::Bytes(bytes)").is_none());
    }

    #[test]
    fn registra_el_origen_del_include_bytes_en_la_expansion() {
        let node = ui_view::parse_view(quote! {
            Image {
                key: "embedded",
                src: { ui::ImageSource::Asset(include_bytes!("../assets/icon.png")) }
            }
        })
        .unwrap();
        let expansion = expand_image(&node, &Ident::new("ui", super::Span::call_site()))
            .unwrap()
            .to_string();
        assert!(expansion.contains("asset_key_from_include"), "{expansion}");
        assert!(expansion.contains("CARGO_MANIFEST_DIR"), "{expansion}");
    }
}

fn expand(input: TokenStream) -> Result<TokenStream, syn::Error> {
    let (ui, rest) = parse_input(input)?;
    let node = ui_view::parse::parse_view(rest.clone())?;
    let ir = ui_view::encode(&node);
    let ir_literal = LitStr::new(&ir, Span::call_site());
    let view_id = structural_view_identity(&rest).map_or_else(
        || quote!(concat!(file!(), ":legacy:", line!(), ":", column!())),
        |(function_path, ordinal)| {
            let function_path = LitStr::new(&function_path, Span::call_site());
            let ordinal = LitStr::new(&ordinal.to_string(), Span::call_site());
            quote!(concat!(file!(), ":", #function_path, "#view", #ordinal))
        },
    );
    LIST_NAMES.with(|names| *names.borrow_mut() = list_names(&node));
    let root = expand_node(&node, &ui)?;
    let binds = expand_binds(&node)?;
    let expression_values = expand_expression_value_specs(&node, &[])?;
    let editor_refs = expand_editor_refs(&node)?;
    let auto_keeps = expand_auto_keeps(&node, &ui)?;
    let actions = expand_actions(&node)?;
    let back_registration = expand_root_back_registration(&node, &ui)?;
    let component_constructors = component_constructor_registrations(&node);
    Ok(quote!({
        // La función y el ordinal estructural no dependen de las líneas del
        // archivo. Si el macro no pudo identificar unívocamente su sitio,
        // conserva una identidad legacy: uidectl nunca enviará hot en ese caso.
        let __ui_view_view_id = #view_id;
        #[cfg(debug_assertions)]
        let __ui_view_root = {
            const __UI_VIEW_IR: &str = #ir_literal;
            #(#component_constructors)*
            let __ui_view_instance_id = ::ui::hot::next_view_instance_id();
            let mut __ui_view_keys = ::std::vec::Vec::new();
            let mut __ui_view_buttons = ::std::vec::Vec::new();
            let mut __ui_view_editors = ::std::vec::Vec::new();
            let mut __ui_view_checkboxes = ::std::vec::Vec::new();
            let mut __ui_view_sliders = ::std::vec::Vec::new();
            let mut __ui_view_flows: ::std::vec::Vec<::ui::hot::FlowHandle> =
                ::std::vec::Vec::new();
            // El nombre de tipo de esta closure identifica la función
            // contenedora sin depender de la línea de la invocación.
            let __ui_view_auto_scope = ::std::format!(
                "{}#{}#{}",
                file!(),
                module_path!(),
                ::std::any::type_name_of_val(&|| {}),
            );
            // Restaurar autocapturas antes de que el montaje lea los valores
            // iniciales de los controles retenidos.
            #auto_keeps
            let __ui_view_binds = ::ui::hot::merge_expression_value_specs(
                #binds,
                #expression_values,
            );
            let __ui_view_root = #root;
            let __ui_view_actions = #actions;
            ::ui::hot::register_view(::ui::hot::ViewRegistration {
                view_id: __ui_view_view_id,
                instance_id: __ui_view_instance_id,
                ir_text: __UI_VIEW_IR,
                keys: __ui_view_keys,
                buttons: __ui_view_buttons,
                editors: __ui_view_editors,
                editor_refs: #editor_refs,
                checkboxes: __ui_view_checkboxes,
                sliders: __ui_view_sliders,
                components: ::std::vec::Vec::new(),
                binds: __ui_view_binds,
                actions: __ui_view_actions,
                flows: __ui_view_flows,
                scope: #ui.scope().clone(),
                store: #ui.context_store().cloned(),
            }, #ui.tree_mut());
            // Una instancia que nace tras un hot reload adopta la última versión
            // de la vista, que puede tener otra raíz.
            ::ui::hot::current_root(#ui.tree().id(), __ui_view_root)
        };
        #[cfg(not(debug_assertions))]
        let __ui_view_root = #root;
        #[cfg(not(debug_assertions))]
        {
            #back_registration
        }
        __ui_view_root
    }))
}

fn component_constructor_registrations(node: &ViewNode) -> Vec<TokenStream> {
    fn collect(node: &ViewNode, names: &mut Vec<String>) {
        for child in &node.children {
            match child {
                ViewChild::Node(node) => collect(node, names),
                ViewChild::Component { name, .. } => {
                    if !names.contains(name) {
                        names.push(name.clone());
                    }
                }
                ViewChild::If(flow) => {
                    collect(&flow.then_node, names);
                    if let Some(other) = &flow.else_node {
                        collect(other, names);
                    }
                }
                ViewChild::For(flow) => collect(&flow.body, names),
            }
        }
    }

    let mut names = Vec::new();
    collect(node, &mut names);
    names
        .into_iter()
        .map(|name| {
            let component = Ident::new(&name, Span::call_site());
            quote! {
                ::ui::hot::register_component_constructor(
                    stringify!(#component),
                    #component::__ui_hot_construct,
                    #component::__ui_hot_validate,
                );
            }
        })
        .collect()
}

fn auto_keep_allowed(path: &str, for_items: &[String]) -> bool {
    let root = path.split('.').next().unwrap_or(path);
    !for_items.iter().any(|item| item == root)
}

fn parse_input(input: TokenStream) -> Result<(Ident, TokenStream), syn::Error> {
    syn::parse::Parser::parse2(parse_input_inner, input)
}

/// Reconoce el prefijo opcional `nombre =>` y devuelve el resto de la vista.
fn parse_input_inner(stream: ParseStream<'_>) -> Result<(Ident, TokenStream), syn::Error> {
    let variable = if stream.peek(syn::Ident) && stream.peek2(Token![=>]) {
        let variable: Ident = stream.parse()?;
        stream.parse::<Token![=>]>()?;
        variable
    } else {
        Ident::new("ui", Span::call_site())
    };
    let rest: TokenStream = stream.parse()?;
    Ok((variable, rest))
}

#[derive(Debug)]
struct MacroViewSite {
    line: usize,
    column: usize,
    body: String,
    function_path: Option<String>,
    ordinal: usize,
}

struct MacroViewScanner {
    modules: Vec<String>,
    impls: Vec<Option<String>>,
    functions: Vec<String>,
    ordinals: Vec<usize>,
    external_modules: Vec<String>,
    sites: Vec<MacroViewSite>,
}

impl<'ast> Visit<'ast> for MacroViewScanner {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item.content.is_some() {
            self.modules.push(normalize_ident(&item.ident));
            visit::visit_item_mod(self, item);
            self.modules.pop();
        } else {
            visit::visit_item_mod(self, item);
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.enter_function(normalize_ident(&item.sig.ident), |visitor| {
            visit::visit_item_fn(visitor, item);
        });
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.enter_function(normalize_ident(&item.sig.ident), |visitor| {
            visit::visit_impl_item_fn(visitor, item);
        });
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.enter_function(normalize_ident(&item.sig.ident), |visitor| {
            visit::visit_trait_item_fn(visitor, item);
        });
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let impl_name = if item.generics.params.is_empty() {
            simple_type_path(&item.self_ty)
        } else {
            None
        };
        self.impls.push(impl_name);
        visit::visit_item_impl(self, item);
        self.impls.pop();
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        self.impls.push(Some(normalize_ident(&item.ident)));
        visit::visit_item_trait(self, item);
        self.impls.pop();
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if mac
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "view")
        {
            let (body, _) = split_view_prefix(mac.tokens.clone());
            let span = body.clone().into_iter().next().map_or_else(
                || mac.path.segments.last().unwrap().ident.span(),
                |t| t.span(),
            );
            let ordinal = self.ordinals.last().copied();
            let function_path =
                if self.functions.is_empty() || self.impls.iter().any(Option::is_none) {
                    None
                } else {
                    let mut segments = self.external_modules.clone();
                    segments.extend(self.modules.iter().cloned());
                    segments.extend(self.impls.iter().flatten().cloned());
                    segments.extend(self.functions.iter().cloned());
                    Some(segments.join("::"))
                };
            if let Some(ordinal) = ordinal {
                *self.ordinals.last_mut().expect("ordinal de función") += 1;
                self.sites.push(MacroViewSite {
                    line: span.start().line,
                    column: span.start().column,
                    body: body.to_string(),
                    function_path,
                    ordinal,
                });
            }
        }
        visit::visit_macro(self, mac);
    }
}

impl MacroViewScanner {
    fn enter_function(&mut self, name: String, visit_body: impl FnOnce(&mut Self)) {
        self.functions.push(name);
        self.ordinals.push(0);
        visit_body(self);
        self.ordinals.pop();
        self.functions.pop();
    }
}

fn normalize_ident(ident: &Ident) -> String {
    ident.to_string().trim_start_matches("r#").to_string()
}

fn simple_type_path(ty: &Type) -> Option<String> {
    let Type::Path(path) = ty else { return None };
    if path.qself.is_some() {
        return None;
    }
    let mut segments = Vec::new();
    for segment in &path.path.segments {
        if !matches!(segment.arguments, syn::PathArguments::None) {
            return None;
        }
        segments.push(normalize_ident(&segment.ident));
    }
    Some(segments.join("::"))
}

fn split_view_prefix(tokens: TokenStream) -> (TokenStream, Option<String>) {
    let trees: Vec<_> = tokens.into_iter().collect();
    if let (
        Some(proc_macro2::TokenTree::Ident(prefix)),
        Some(proc_macro2::TokenTree::Punct(eq)),
        Some(proc_macro2::TokenTree::Punct(greater)),
    ) = (trees.first(), trees.get(1), trees.get(2))
        && eq.as_char() == '='
        && greater.as_char() == '>'
    {
        let prefix = normalize_ident(prefix);
        (trees.into_iter().skip(3).collect(), Some(prefix))
    } else {
        (trees.into_iter().collect(), None)
    }
}

fn external_module_path(path: &Path) -> Vec<String> {
    let components: Vec<String> = path
        .components()
        .filter_map(|component| component.as_os_str().to_str().map(str::to_string))
        .collect();
    let Some(src_index) = components.iter().rposition(|component| component == "src") else {
        return Vec::new();
    };
    let mut modules = components[src_index + 1..].to_vec();
    if modules.first().is_some_and(|part| part == "bin") {
        if modules.len() <= 2 || (modules.len() == 3 && modules[2] == "main.rs") {
            return Vec::new();
        }
        modules.drain(..2);
    }
    let Some(file) = modules.pop() else {
        return Vec::new();
    };
    if file != "mod.rs" && file != "lib.rs" && file != "main.rs" {
        let Some(stem) = Path::new(&file).file_stem().and_then(|stem| stem.to_str()) else {
            return Vec::new();
        };
        modules.push(stem.to_string());
    }
    modules
        .into_iter()
        .map(|module| module.trim_start_matches("r#").to_string())
        .collect()
}

fn structural_view_identity(tokens: &TokenStream) -> Option<(String, usize)> {
    let first = tokens.clone().into_iter().next()?;
    let span = first.span();
    let path = span.local_file()?;
    let source = std::fs::read_to_string(&path).ok()?;
    let file = syn::parse_file(&source).ok()?;
    let mut scanner = MacroViewScanner {
        modules: Vec::new(),
        impls: Vec::new(),
        functions: Vec::new(),
        ordinals: Vec::new(),
        external_modules: external_module_path(&path),
        sites: Vec::new(),
    };
    scanner.visit_file(&file);
    let body = tokens.to_string();
    let matching: Vec<_> = scanner
        .sites
        .iter()
        .filter(|site| site.body == body && site.function_path.is_some())
        .collect();
    let exact: Vec<_> = matching
        .iter()
        .copied()
        .filter(|site| site.line == span.start().line && site.column == span.start().column)
        .collect();
    let site = match exact.as_slice() {
        [site] => *site,
        [] => match matching.as_slice() {
            [site] => *site,
            _ => return None,
        },
        _ => return None,
    };
    Some((site.function_path.clone()?, site.ordinal))
}

fn expand_node(node: &ViewNode, ui: &Ident) -> Result<TokenStream, syn::Error> {
    expand_node_with_tracking(node, ui, true)
}

fn is_common_style_prop(prop: PropName) -> bool {
    prop.is_common_view_prop()
}

fn expand_node_with_tracking(
    node: &ViewNode,
    ui: &Ident,
    track_key: bool,
) -> Result<TokenStream, syn::Error> {
    let body = match node.kind {
        Kind::Column | Kind::Row | Kind::Scroll => expand_container(node, ui, track_key)?,
        Kind::Text => expand_text(node, ui)?,
        Kind::Button => expand_button(node, ui, track_key)?,
        Kind::TextField | Kind::TextArea => expand_editor(node, ui, track_key)?,
        Kind::Checkbox => expand_checkbox(node, ui, track_key)?,
        Kind::Switch => expand_switch(node, ui)?,
        Kind::Slider => expand_slider(node, ui)?,
        Kind::Image => expand_image(node, ui)?,
    };
    let key = LitStr::new(&node.key, Span::call_site());
    let common_props = view_common_props(node)?;
    let resolved_common_props = quote! {
        let mut __ui_view_common_props = ::std::vec![#(#common_props),*];
        ::ui::hot::resolve_view_tokens(
            &mut __ui_view_common_props,
            #ui.context_store(),
        )
        .expect("los tokens de tema de view! deben estar validados en compilación");
    };
    let semantic_props = semantic_props(node)?;
    let text_binding = if node.kind == Kind::Text {
        if let Some(Value::Bind(path)) = node
            .props
            .iter()
            .find_map(|(prop, value)| (*prop == PropName::Text).then_some(value))
        {
            let signal = path_tokens(path)?;
            quote! {
                // `bind_text` captures typography from the current Paint;
                // install common props first so later signal updates preserve them.
                ::ui::__view::bind_text_at(
                    #ui.tree_mut(),
                    __ui_view_node_id,
                    &#signal,
                );
            }
        } else {
            quote!()
        }
    } else {
        quote!()
    };
    let kind = match node.kind {
        Kind::Column => quote!(::ui::hot::Kind::Column),
        Kind::Row => quote!(::ui::hot::Kind::Row),
        Kind::Text => quote!(::ui::hot::Kind::Text),
        Kind::Button => quote!(::ui::hot::Kind::Button),
        Kind::TextField => quote!(::ui::hot::Kind::TextField),
        Kind::TextArea => quote!(::ui::hot::Kind::TextArea),
        Kind::Checkbox => quote!(::ui::hot::Kind::Checkbox),
        Kind::Switch => quote!(::ui::hot::Kind::Switch),
        Kind::Slider => quote!(::ui::hot::Kind::Slider),
        Kind::Scroll => quote!(::ui::hot::Kind::Scroll),
        Kind::Image => quote!(::ui::hot::Kind::Image),
    };
    let id = if matches!(
        node.kind,
        Kind::Button
            | Kind::TextField
            | Kind::TextArea
            | Kind::Checkbox
            | Kind::Switch
            | Kind::Slider
            | Kind::Image
    ) {
        quote!(__ui_view_node.borrow().id())
    } else {
        quote!(__ui_view_node.id())
    };
    let track = if track_key {
        quote! {
            #[cfg(debug_assertions)]
            __ui_view_keys.push((#key, __ui_view_node_id));
        }
    } else {
        quote! {
            #[cfg(debug_assertions)]
            {
                let __ui_view_dynamic_id = __ui_view_node_id;
                let __ui_view_dynamic_tree = #ui.tree().id();
                let __ui_view_dynamic_scope = #ui.scope().clone();
                ::ui::hot::register_dynamic_node(
                    __ui_view_view_id,
                    __ui_view_instance_id,
                    #key,
                    #ui.tree_mut(),
                    __ui_view_dynamic_tree,
                    __ui_view_dynamic_id,
                    &__ui_view_dynamic_scope,
                );
            }
        }
    };
    // Un `Scroll` vuelve a su posición o a su fila de referencia (013-H).
    let register_scroll = if node.restores_scroll() {
        quote! {
            #ui.__view_restore_scroll(#key, __ui_view_node_id);
        }
    } else {
        quote!()
    };
    let register_image = if node.kind == Kind::Image {
        quote! {
            ::ui::hot::register_live_image(
                #ui.tree().id(),
                ::std::rc::Rc::clone(&__ui_view_node),
                &__ui_view_mount_scope,
            );
        }
    } else {
        quote!()
    };
    let register_slider = if node.kind == Kind::Slider && track_key {
        quote! {
            #[cfg(debug_assertions)]
            __ui_view_sliders.push((#key, ::std::rc::Rc::clone(&__ui_view_node)));
        }
    } else {
        quote!()
    };
    Ok(quote!({
        let __ui_view_node = #body;
        let __ui_view_mount_scope = #ui.scope().clone();
        let __ui_view_node_id = #id;
        #resolved_common_props
        ::ui::hot::mount_common_style(
            #ui.tree_mut(),
            __ui_view_node_id,
            #kind,
            &__ui_view_common_props,
            &__ui_view_mount_scope,
        );
        #ui.with_view_context(|__ui_view_context| {
            ::ui::__view::describe_view_node(
                __ui_view_context,
                __ui_view_node_id,
                #kind,
                &[#(#semantic_props),*],
            );
        });
        #register_image
        #register_scroll
        #register_slider
        #text_binding
        #track
        __ui_view_node_id
    }))
}

fn semantic_props(node: &ViewNode) -> Result<Vec<TokenStream>, syn::Error> {
    let mut result = Vec::new();
    for (prop, value) in &node.props {
        if !matches!(
            prop,
            PropName::Text
                | PropName::Label
                | PropName::Placeholder
                | PropName::Checked
                | PropName::Value
                | PropName::Min
                | PropName::Max
                | PropName::Step
                | PropName::Alt
                | PropName::A11yLabel
                | PropName::Secure
        ) {
            continue;
        }
        let name = match prop {
            PropName::Text => quote!(::ui::hot::PropName::Text),
            PropName::Label => quote!(::ui::hot::PropName::Label),
            PropName::Placeholder => quote!(::ui::hot::PropName::Placeholder),
            PropName::Checked => quote!(::ui::hot::PropName::Checked),
            PropName::Value => quote!(::ui::hot::PropName::Value),
            PropName::Min => quote!(::ui::hot::PropName::Min),
            PropName::Max => quote!(::ui::hot::PropName::Max),
            PropName::Step => quote!(::ui::hot::PropName::Step),
            PropName::Alt => quote!(::ui::hot::PropName::Alt),
            PropName::A11yLabel => quote!(::ui::hot::PropName::A11yLabel),
            PropName::Secure => quote!(::ui::hot::PropName::Secure),
            _ => unreachable!(),
        };
        let value = match value {
            Value::Str(text) => {
                let text = LitStr::new(text, Span::call_site());
                quote!(::ui::hot::Value::Str(#text.to_string()))
            }
            Value::Bool(checked) => quote!(::ui::hot::Value::Bool(#checked)),
            Value::Expr(expr) => {
                let expr = expression_tokens(expr)?;
                if *prop == PropName::Checked {
                    quote!(::ui::hot::Value::Bool((#expr) as bool))
                } else if matches!(
                    prop,
                    PropName::Value | PropName::Min | PropName::Max | PropName::Step
                ) {
                    quote!(::ui::hot::Value::Num((#expr) as f64))
                } else {
                    quote!(::ui::hot::Value::Str((#expr).to_string()))
                }
            }
            Value::Bind(path) if *prop == PropName::Text => {
                let path = path_tokens(path)?;
                quote!(::ui::hot::Value::Str(::ui::__view::signal_text(&#path)))
            }
            Value::Bind(path) if *prop == PropName::Checked => {
                let path = path_tokens(path)?;
                quote!(::ui::hot::Value::Bool((#path).get()))
            }
            Value::Bind(path) if *prop == PropName::Value => {
                let path = path_tokens(path)?;
                quote!(::ui::hot::Value::Num((#path).get() as f64))
            }
            Value::Num(number)
                if matches!(
                    prop,
                    PropName::Value | PropName::Min | PropName::Max | PropName::Step
                ) =>
            {
                let number = number_tokens(*number);
                quote!(::ui::hot::Value::Num((#number) as f64))
            }
            _ => continue,
        };
        result.push(quote!((#name, #value)));
    }
    Ok(result)
}

fn view_common_props(node: &ViewNode) -> Result<Vec<TokenStream>, syn::Error> {
    let mut result = Vec::new();
    for (prop, value) in &node.props {
        if node.kind == Kind::Button
            && matches!(
                prop,
                PropName::Background | PropName::Color | PropName::Radius | PropName::FontSize
            )
        {
            continue;
        }
        if !matches!(
            prop,
            PropName::Background
                | PropName::Color
                | PropName::Radius
                | PropName::Padding
                | PropName::Margin
                | PropName::Width
                | PropName::Height
                | PropName::Grow
                | PropName::Shrink
                | PropName::MinWidth
                | PropName::MaxWidth
                | PropName::MinHeight
                | PropName::MaxHeight
                | PropName::FontSize
                | PropName::Weight
                | PropName::LineHeight
                | PropName::TextAlign
                | PropName::MaxLines
                | PropName::Border
                | PropName::BorderColor
                | PropName::Opacity
                | PropName::AlignSelf
                | PropName::Wrap
                | PropName::CheckColor
                | PropName::PlaceholderColor
                | PropName::ImeAction
                | PropName::Direction
        ) {
            continue;
        }
        let name = match prop {
            PropName::Background => quote!(::ui::hot::PropName::Background),
            PropName::Color => quote!(::ui::hot::PropName::Color),
            PropName::Radius => quote!(::ui::hot::PropName::Radius),
            PropName::Padding => quote!(::ui::hot::PropName::Padding),
            PropName::Margin => quote!(::ui::hot::PropName::Margin),
            PropName::Width => quote!(::ui::hot::PropName::Width),
            PropName::Height => quote!(::ui::hot::PropName::Height),
            PropName::Grow => quote!(::ui::hot::PropName::Grow),
            PropName::Shrink => quote!(::ui::hot::PropName::Shrink),
            PropName::MinWidth => quote!(::ui::hot::PropName::MinWidth),
            PropName::MaxWidth => quote!(::ui::hot::PropName::MaxWidth),
            PropName::MinHeight => quote!(::ui::hot::PropName::MinHeight),
            PropName::MaxHeight => quote!(::ui::hot::PropName::MaxHeight),
            PropName::FontSize => quote!(::ui::hot::PropName::FontSize),
            PropName::Weight => quote!(::ui::hot::PropName::Weight),
            PropName::LineHeight => quote!(::ui::hot::PropName::LineHeight),
            PropName::TextAlign => quote!(::ui::hot::PropName::TextAlign),
            PropName::MaxLines => quote!(::ui::hot::PropName::MaxLines),
            PropName::Border => quote!(::ui::hot::PropName::Border),
            PropName::BorderColor => quote!(::ui::hot::PropName::BorderColor),
            PropName::Opacity => quote!(::ui::hot::PropName::Opacity),
            PropName::AlignSelf => quote!(::ui::hot::PropName::AlignSelf),
            PropName::Wrap => quote!(::ui::hot::PropName::Wrap),
            PropName::CheckColor => quote!(::ui::hot::PropName::CheckColor),
            PropName::PlaceholderColor => quote!(::ui::hot::PropName::PlaceholderColor),
            PropName::ImeAction => quote!(::ui::hot::PropName::ImeAction),
            PropName::Direction => quote!(::ui::hot::PropName::Direction),
            _ => unreachable!(),
        };
        let value = match value {
            Value::Num(number) => {
                let number = number_tokens(*number);
                quote!(::ui::hot::Value::Num((#number) as f64))
            }
            Value::Color(rgb, alpha) => {
                quote!(::ui::hot::Value::Color(#rgb, #alpha))
            }
            Value::Token(name) => {
                let name = LitStr::new(name, Span::call_site());
                quote!(::ui::hot::Value::Token(#name.to_string()))
            }
            Value::Str(value) => {
                let value = LitStr::new(value, Span::call_site());
                quote!(::ui::hot::Value::Str(#value.to_string()))
            }
            Value::Expr(source)
                if matches!(
                    prop,
                    PropName::Radius
                        | PropName::Padding
                        | PropName::Margin
                        | PropName::Width
                        | PropName::Height
                        | PropName::Grow
                        | PropName::Shrink
                        | PropName::MinWidth
                        | PropName::MaxWidth
                        | PropName::MinHeight
                        | PropName::MaxHeight
                        | PropName::FontSize
                        | PropName::LineHeight
                        | PropName::MaxLines
                        | PropName::Border
                        | PropName::Opacity
                ) =>
            {
                let expression = expression_tokens(source)?;
                quote!(::ui::hot::Value::Num((#expression) as f64))
            }
            Value::Expr(source)
                if matches!(
                    prop,
                    PropName::Background | PropName::Color | PropName::BorderColor
                ) =>
            {
                let expression = expression_tokens(source)?;
                quote!(::ui::hot::rgba_value(#expression))
            }
            Value::Expr(source)
                if matches!(
                    prop,
                    PropName::Weight | PropName::TextAlign | PropName::AlignSelf | PropName::Wrap
                ) =>
            {
                let expression = expression_tokens(source)?;
                quote!(::ui::hot::Value::Str((#expression).to_string()))
            }
            Value::Expr(_) => {
                return Err(invalid_prop(node, *prop));
            }
            _ => return Err(invalid_prop(node, *prop)),
        };
        result.push(quote!((#name, #value)));
    }
    Ok(result)
}

fn expand_image(node: &ViewNode, ui: &Ident) -> Result<TokenStream, syn::Error> {
    let mut src = None;
    let mut hot_asset_path = None;
    let mut calls = Vec::new();
    for (prop, value) in &node.props {
        match (prop, value) {
            (PropName::Src, Value::Str(path)) => {
                let path = LitStr::new(path, Span::call_site());
                hot_asset_path = Some(quote!(
                    ::ui::hot::asset_key_from_project_path(#path)
                ));
                src = Some(quote!(#path))
            }
            (PropName::Src, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                if let Some(path) = include_bytes_asset_path(source) {
                    hot_asset_path = Some(quote!(
                        ::ui::hot::asset_key_from_include(
                            env!("CARGO_MANIFEST_DIR"),
                            file!(),
                            #path,
                        )
                    ));
                }
                src = Some(quote!((#expression)))
            }
            (PropName::Width | PropName::Height | PropName::Radius, Value::Num(number)) => {
                let value = number_tokens(*number);
                let method = match prop {
                    PropName::Width => Ident::new("width", Span::call_site()),
                    PropName::Height => Ident::new("height", Span::call_site()),
                    _ => Ident::new("radius", Span::call_site()),
                };
                calls.push(quote!(.#method((#value) as f32)));
            }
            (PropName::Width | PropName::Height | PropName::Radius, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                let method = match prop {
                    PropName::Width => Ident::new("width", Span::call_site()),
                    PropName::Height => Ident::new("height", Span::call_site()),
                    _ => Ident::new("radius", Span::call_site()),
                };
                calls.push(quote!(.#method((#expression) as f32)));
            }
            (PropName::Fit, Value::Str(value)) => {
                let variant = match value.as_str() {
                    "contain" => quote!(::ui::Fit::Contain),
                    "cover" => quote!(::ui::Fit::Cover),
                    "fill" => quote!(::ui::Fit::Fill),
                    "none" => quote!(::ui::Fit::None),
                    _ => return Err(invalid_prop(node, *prop)),
                };
                calls.push(quote!(.fit(#variant)));
            }
            (PropName::Placeholder, Value::Color(rgb, alpha)) => {
                let rgba = quote!(::ui::__view::srgb_rgba_from_hex(#rgb, #alpha));
                calls.push(quote!(.placeholder(#rgba)));
            }
            (PropName::Placeholder, Value::Token(name)) => {
                let name = LitStr::new(name, Span::call_site());
                calls.push(quote!(
                    .placeholder(
                        ::ui::hot::resolve_view_color(#ui.context_store(), #name)
                            .expect("token cromático de view! validado en compilación")
                    )
                ));
            }
            (prop, _) if is_common_style_prop(*prop) => {}
            _ => return Err(invalid_prop(node, *prop)),
        }
    }
    let src = src.ok_or_else(|| syn::Error::new(Span::call_site(), "Image requiere `src`"))?;
    let hot_asset_path = hot_asset_path
        .map(|path| quote!(.hot_asset_path(#path)))
        .unwrap_or_default();
    Ok(quote!(::std::rc::Rc::new(::std::cell::RefCell::new(
        (#ui.image(#src) #(#calls)* #hot_asset_path).mount()
    ))))
}

/// Extrae el literal de `ImageSource::Asset(include_bytes!("..."))`.
fn include_bytes_asset_path(source: &str) -> Option<LitStr> {
    fn ungroup(expression: &syn::Expr) -> &syn::Expr {
        match expression {
            syn::Expr::Paren(paren) => ungroup(&paren.expr),
            syn::Expr::Group(group) => ungroup(&group.expr),
            expression => expression,
        }
    }

    let expression = syn::parse_str::<syn::Expr>(source).ok()?;
    let syn::Expr::Call(call) = ungroup(&expression) else {
        return None;
    };
    let syn::Expr::Path(function) = ungroup(&call.func) else {
        return None;
    };
    if function.path.segments.last()?.ident != "Asset" || call.args.len() != 1 {
        return None;
    }
    let syn::Expr::Macro(asset_macro) = ungroup(call.args.first()?) else {
        return None;
    };
    if asset_macro.mac.path.segments.last()?.ident != "include_bytes" {
        return None;
    }
    syn::parse2::<LitStr>(asset_macro.mac.tokens.clone()).ok()
}

/// Nombres de `bind(<ruta>)` únicos, en orden de primera aparición.
fn collect_binds(node: &ViewNode, out: &mut Vec<String>) {
    for (_, value) in &node.props {
        if let Value::Bind(path) = value
            && !out.contains(path)
        {
            out.push(path.clone());
        }
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => collect_binds(child, out),
            ViewChild::If(flow) => {
                collect_expression_paths(&flow.cond, out);
                collect_binds(&flow.then_node, out);
                if let Some(other) = &flow.else_node {
                    collect_binds(other, out);
                }
            }
            ViewChild::For(flow) => {
                // El origen iterable pertenece al scope que monta el flujo;
                // las rutas del item siguen generándose dentro de cada fila.
                if !out.contains(&flow.each) {
                    out.push(flow.each.clone());
                }
            }
            ViewChild::Component { .. } => {}
        }
    }
}

fn collect_expression_paths(source: &str, out: &mut Vec<String>) {
    if let Ok(paths) = ui_view::expression_paths(source) {
        for path in paths {
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
}

/// Rutas de expresiones que pertenecen al scope actual. Los flujos anidados
/// generan sus propios resolvers; sus expresiones no se filtran al scope padre.
fn collect_scope_expression_paths(node: &ViewNode, out: &mut Vec<String>) {
    for (_, value) in &node.props {
        if let Value::Expr(source) = value {
            collect_expression_paths(source, out);
        }
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => collect_scope_expression_paths(child, out),
            ViewChild::Component { props, .. } => {
                for (_, value) in props {
                    if let Value::Expr(source) = value {
                        collect_expression_paths(source, out);
                    }
                }
            }
            ViewChild::If(_) | ViewChild::For(_) => {}
        }
    }
}

/// Emite lectores escalares del conjunto de rutas declarado por las
/// expresiones compiladas en este scope.
fn expand_expression_value_specs(
    node: &ViewNode,
    extra_sources: &[&str],
) -> Result<TokenStream, syn::Error> {
    let mut paths = Vec::new();
    collect_scope_expression_paths(node, &mut paths);
    for source in extra_sources {
        collect_expression_paths(source, &mut paths);
    }
    let readers = paths
        .iter()
        .map(|path| {
            let route = path_tokens(path)?;
            let name = LitStr::new(path, Span::call_site());
            Ok(quote! {
                if let ::core::option::Option::Some(__ui_view_value) =
                    ::ui::try_hot_value!(&(#route))
                {
                    __ui_view_expression_values.push(
                        ::ui::hot::expression_value_spec(#name, __ui_view_value)
                    );
                }
            })
        })
        .collect::<Result<Vec<_>, syn::Error>>()?;
    Ok(quote!({
        let mut __ui_view_expression_values = ::std::vec::Vec::new();
        #(#readers)*
        __ui_view_expression_values
    }))
}

/// Extrae rutas del item que aparecen en expresiones compiladas bajo una fila.
/// Recorre ramas `if` y flujos anidados que capturan el item exterior, pero
/// respeta el shadowing de un `for` que reutiliza el mismo nombre.
fn collect_item_expression_paths(node: &ViewNode, item: &str, out: &mut Vec<String>) {
    fn add_source(source: &str, item: &str, out: &mut Vec<String>) {
        let mut paths = Vec::new();
        collect_expression_paths(source, &mut paths);
        for path in paths {
            if path.split('.').next() == Some(item) && !out.contains(&path) {
                out.push(path);
            }
        }
    }

    for (_, value) in &node.props {
        if let Value::Expr(source) = value {
            add_source(source, item, out);
        }
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => collect_item_expression_paths(child, item, out),
            ViewChild::If(flow) => {
                add_source(&flow.cond, item, out);
                collect_item_expression_paths(&flow.then_node, item, out);
                if let Some(other) = &flow.else_node {
                    collect_item_expression_paths(other, item, out);
                }
            }
            ViewChild::For(flow) => {
                add_source(&flow.each, item, out);
                add_source(&flow.key_expr, item, out);
                if flow.item != item {
                    collect_item_expression_paths(&flow.body, item, out);
                }
            }
            ViewChild::Component { props, .. } => {
                for (_, value) in props {
                    if let Value::Expr(source) = value {
                        add_source(source, item, out);
                    }
                }
            }
        }
    }
}

/// Genera cierres tipados `&Item -> Option<HotValue>` para rutas del item. El
/// tipo se infiere usando el item real de la fila, y el runtime los conserva
/// type-erased para volver a leer cada ruta al actualizar una clave existente.
fn expand_item_expression_accessors(
    node: &ViewNode,
    item: &str,
    key_expression: &str,
) -> Result<TokenStream, syn::Error> {
    let mut paths = Vec::new();
    collect_item_expression_paths(node, item, &mut paths);
    collect_expression_paths(key_expression, &mut paths);
    paths.retain(|path| path.split('.').next() == Some(item));
    let item_ident = Ident::new(item, Span::call_site());
    let accessors = paths
        .iter()
        .map(|path| {
            let route = path_tokens(path)?;
            let name = LitStr::new(path, Span::call_site());
            Ok(quote! {
                ::ui::hot::item_expression_accessor(
                    #item_ident,
                    #name,
                    |__ui_view_accessor_item| {
                        let #item_ident = __ui_view_accessor_item;
                        ::ui::try_hot_value!(&(#route))
                    },
                )
            })
        })
        .collect::<Result<Vec<_>, syn::Error>>()?;
    Ok(quote!(::std::vec![#(#accessors),*]))
}

/// Recopila fuentes de imagen que dependen del item de la fila. Se conserva
/// la expresión Rust tipada para que hot/IR pueda montar y actualizar el
/// `ImageHandle` retenido sin convertir `PathBuf`/bytes a un escalar IR.
fn collect_item_image_sources(node: &ViewNode, item: &str, out: &mut Vec<(String, String)>) {
    if node.kind == Kind::Image
        && let Some(Value::Expr(source)) = node
            .props
            .iter()
            .find_map(|(prop, value)| (*prop == PropName::Src).then_some(value))
    {
        let mut paths = Vec::new();
        collect_expression_paths(source, &mut paths);
        if paths
            .iter()
            .any(|path| path.split('.').next() == Some(item))
        {
            out.push((node.key.clone(), source.clone()));
        }
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => collect_item_image_sources(child, item, out),
            ViewChild::If(flow) => {
                collect_item_image_sources(&flow.then_node, item, out);
                if let Some(other) = &flow.else_node {
                    collect_item_image_sources(other, item, out);
                }
            }
            ViewChild::For(flow) if flow.item != item => {
                collect_item_image_sources(&flow.body, item, out);
            }
            ViewChild::For(_) | ViewChild::Component { .. } => {}
        }
    }
}

fn expand_item_image_source_accessors(
    node: &ViewNode,
    item: &str,
) -> Result<TokenStream, syn::Error> {
    let mut sources = Vec::new();
    collect_item_image_sources(node, item, &mut sources);
    let item_ident = Ident::new(item, Span::call_site());
    let accessors = sources
        .iter()
        .map(|(key, source)| {
            let key = LitStr::new(key, Span::call_site());
            let expression = expression_tokens(source)?;
            Ok(quote! {
                ::ui::hot::item_image_source_accessor(
                    #item_ident,
                    #key,
                    |__ui_view_source_item| {
                        let #item_ident = __ui_view_source_item;
                        (#expression)
                    },
                )
            })
        })
        .collect::<Result<Vec<_>, syn::Error>>()?;
    Ok(quote!(::std::vec![#(#accessors),*]))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AutoCaptureSpec {
    route: Vec<String>,
    prop: String,
    bind: String,
    /// Editor `secure`/`sensitive`: se protege en vez de capturarse.
    sensitive: bool,
}

fn auto_capture_prop(node: &ViewNode) -> Option<PropName> {
    match node.kind {
        Kind::TextField | Kind::TextArea => Some(PropName::Text),
        Kind::Checkbox | Kind::Switch => Some(PropName::Checked),
        Kind::Slider => Some(PropName::Value),
        _ => None,
    }
}

fn collect_auto_captures(
    node: &ViewNode,
    route: &mut Vec<String>,
    for_items: &mut Vec<String>,
    out: &mut Vec<AutoCaptureSpec>,
) {
    route.push(node.key.clone());
    if let Some(prop) = auto_capture_prop(node)
        && let Some(Value::Bind(bind)) = node
            .props
            .iter()
            .find_map(|(found, value)| (*found == prop).then_some(value))
        && auto_keep_allowed(bind, for_items)
    {
        out.push(AutoCaptureSpec {
            route: route.clone(),
            prop: prop.as_str().to_owned(),
            bind: bind.clone(),
            sensitive: node.is_sensitive_editor(),
        });
    }

    for child in &node.children {
        match child {
            ViewChild::Node(child) => collect_auto_captures(child, route, for_items, out),
            ViewChild::If(flow) => {
                let condition_bind = syn::parse_str::<syn::Expr>(&flow.cond)
                    .ok()
                    .and_then(|expression| expression_path(&expression));
                if let Some(bind) = condition_bind
                    && auto_keep_allowed(&bind, for_items)
                {
                    let mut condition_route = route.clone();
                    condition_route.push("if".to_owned());
                    out.push(AutoCaptureSpec {
                        route: condition_route,
                        prop: "condition".to_owned(),
                        bind,
                        sensitive: false,
                    });
                }

                route.push("if".to_owned());
                route.push("then".to_owned());
                collect_auto_captures(&flow.then_node, route, for_items, out);
                route.pop();
                route.pop();
                if let Some(else_node) = &flow.else_node {
                    route.push("if".to_owned());
                    route.push("else".to_owned());
                    collect_auto_captures(else_node, route, for_items, out);
                    route.pop();
                    route.pop();
                }
            }
            ViewChild::For(flow) => {
                route.push("for".to_owned());
                route.push(format!("item:{}", flow.item));
                for_items.push(flow.item.clone());
                collect_auto_captures(&flow.body, route, for_items, out);
                for_items.pop();
                route.pop();
                route.pop();
            }
            ViewChild::Component { .. } => {}
        }
    }
    route.pop();
}

fn escape_auto_key_segment(segment: &str) -> String {
    let mut escaped = String::new();
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-') {
            escaped.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(escaped, "%{byte:02X}");
        }
    }
    escaped
}

fn auto_capture_suffixes(specs: &[AutoCaptureSpec]) -> Vec<String> {
    let bases = specs
        .iter()
        .map(|spec| {
            let route = spec
                .route
                .iter()
                .map(|segment| escape_auto_key_segment(segment))
                .collect::<Vec<_>>()
                .join("/");
            format!("{route}.{}={}", spec.prop, spec.bind)
        })
        .collect::<Vec<_>>();
    let mut totals = HashMap::new();
    for base in &bases {
        *totals.entry(base.clone()).or_insert(0_usize) += 1;
    }
    let mut seen = HashMap::new();
    bases
        .into_iter()
        .map(|base| {
            if totals[&base] == 1 {
                base
            } else {
                let occurrence = seen.entry(base.clone()).or_insert(0_usize);
                let suffix = format!("{base}~{}", *occurrence);
                *occurrence += 1;
                suffix
            }
        })
        .collect()
}

fn expand_auto_keeps(node: &ViewNode, ui: &Ident) -> Result<TokenStream, syn::Error> {
    let mut specs = Vec::new();
    collect_auto_captures(node, &mut Vec::new(), &mut Vec::new(), &mut specs);
    // Los sufijos se calculan en orden de vista, para que marcar un campo no
    // cambie la clave de los demás; las exclusiones se emiten primero porque
    // una señal compartida también puede estar en un campo normal.
    let mut specs: Vec<_> = specs.iter().zip(auto_capture_suffixes(&specs)).collect();
    specs.sort_by_key(|(spec, _)| !spec.sensitive);
    let captures = specs
        .into_iter()
        .enumerate()
        .map(|(index, (spec, suffix))| {
            let signal = path_tokens(&spec.bind)?;
            let suffix = LitStr::new(&suffix, Span::call_site());
            let legacy_bind = LitStr::new(&spec.bind, Span::call_site());
            let signal_ident =
                Ident::new(&format!("__ui_view_auto_signal_{index}"), Span::call_site());
            let register = if spec.sensitive {
                quote!(::ui::hot::protect_auto_in)
            } else {
                quote!(::ui::hot::keep_auto_with_legacy_key_in)
            };
            Ok(quote! {
                let #signal_ident = #signal.clone();
                #register(
                    #ui.scope(),
                    &::std::format!("{}/{}", __ui_view_auto_scope, #suffix),
                    &::std::format!("{}:{}", __ui_view_view_id, #legacy_bind),
                    &#signal_ident,
                );
            })
        })
        .collect::<Result<Vec<_>, syn::Error>>()?;
    Ok(quote!(#(#captures)*))
}

fn collect_editor_binds(node: &ViewNode, out: &mut Vec<String>) {
    if matches!(node.kind, Kind::TextField | Kind::TextArea)
        && let Some(Value::Bind(path)) = node
            .props
            .iter()
            .find_map(|(prop, value)| (*prop == PropName::Text).then_some(value))
        && !out.contains(path)
    {
        out.push(path.clone());
    }
    for child in &node.children {
        if let ViewChild::Node(child) = child {
            collect_editor_binds(child, out);
        }
    }
}

fn collect_checkbox_binds(node: &ViewNode, out: &mut Vec<String>) {
    if node.kind == Kind::Checkbox
        && let Some(Value::Bind(path)) = node
            .props
            .iter()
            .find_map(|(prop, value)| (*prop == PropName::Checked).then_some(value))
        && !out.contains(path)
    {
        out.push(path.clone());
    }
    for child in &node.children {
        if let ViewChild::Node(child) = child {
            collect_checkbox_binds(child, out);
        }
    }
}

fn collect_user_control_binds(node: &ViewNode, out: &mut Vec<String>) {
    let prop = match node.kind {
        Kind::Switch => Some(PropName::Checked),
        Kind::Slider => Some(PropName::Value),
        _ => None,
    };
    if let Some(prop) = prop
        && let Some(Value::Bind(path)) = node
            .props
            .iter()
            .find_map(|(found, value)| (*found == prop).then_some(value))
        && !out.contains(path)
    {
        out.push(path.clone());
    }
    for child in &node.children {
        if let ViewChild::Node(child) = child {
            collect_user_control_binds(child, out);
        }
    }
}

fn collect_kind_bind(node: &ViewNode, kind: Kind, prop: PropName, out: &mut Vec<String>) {
    if node.kind == kind
        && let Some(Value::Bind(path)) = node
            .props
            .iter()
            .find_map(|(found, value)| (*found == prop).then_some(value))
        && !out.contains(path)
    {
        out.push(path.clone());
    }
    for child in &node.children {
        if let ViewChild::Node(child) = child {
            collect_kind_bind(child, kind, prop, out);
        }
    }
}

/// Nombres de `action(<ruta>)` únicos, en orden de primera aparición.
fn collect_actions(node: &ViewNode, out: &mut Vec<String>) {
    for (_, value) in &node.props {
        if let Value::Action(path) = value
            && !out.contains(path)
        {
            out.push(path.clone());
        }
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => collect_actions(child, out),
            ViewChild::If(flow) => {
                collect_actions(&flow.then_node, out);
                if let Some(node) = &flow.else_node {
                    collect_actions(node, out);
                }
            }
            ViewChild::For(_) => {}
            ViewChild::Component { .. } => {}
        }
    }
}

fn expand_binds(node: &ViewNode) -> Result<TokenStream, syn::Error> {
    let mut paths = Vec::new();
    collect_binds(node, &mut paths);
    let mut iterable_paths = Vec::new();
    collect_iterable_paths(node, &mut iterable_paths);
    let mut editor_paths = Vec::new();
    collect_editor_binds(node, &mut editor_paths);
    let mut checkbox_paths = Vec::new();
    collect_checkbox_binds(node, &mut checkbox_paths);
    let mut user_control_paths = Vec::new();
    collect_user_control_binds(node, &mut user_control_paths);
    let mut switch_paths = Vec::new();
    collect_kind_bind(node, Kind::Switch, PropName::Checked, &mut switch_paths);
    let mut slider_paths = Vec::new();
    collect_kind_bind(node, Kind::Slider, PropName::Value, &mut slider_paths);
    let mut specs = Vec::with_capacity(paths.len());
    for (index, path) in paths.iter().enumerate() {
        let signal = path_tokens(path)?;
        let is_iterable = iterable_paths.contains(path);
        let name = LitStr::new(path, Span::call_site());
        let signal_ident = Ident::new(&format!("__ui_view_bind_signal_{index}"), Span::call_site());
        let mount_editor = if editor_paths.contains(path) {
            quote!(Some({
                let __ui_view_editor_signal = #signal.clone();
                ::std::rc::Rc::new(move |tree: &mut ::ui::__view::WidgetTree,
                                        widget: ::ui::__view::WidgetId| {
                    ::ui::hot::apply_field(tree, widget, &__ui_view_editor_signal.get());
                    ::ui::__view::bind_with_at(
                        tree, widget, &__ui_view_editor_signal, ::ui::hot::apply_field,
                    );
                }) as ::ui::hot::BindMount
            }))
        } else {
            quote!(None)
        };
        let editor_change = if editor_paths.contains(path) {
            let change_ident = Ident::new(
                &format!("__ui_view_editor_change_{index}"),
                Span::call_site(),
            );
            quote!(Some({
                let #change_ident = #signal.clone();
                ::std::rc::Rc::new(move |value: ::std::string::String| {
                    #change_ident.set(value);
                }) as ::ui::hot::EditorChange
            }))
        } else {
            quote!(None)
        };
        let mount_checkbox = if checkbox_paths.contains(path) {
            let checkbox_signal_ident = Ident::new(
                &format!("__ui_view_checkbox_signal_{index}"),
                Span::call_site(),
            );
            quote!(Some(::std::rc::Rc::new(
                {
                    let #checkbox_signal_ident = #signal.clone();
                    move |ui: &mut ::ui::UiContext<'_>,
                      label: ::std::string::String,
                      on_change: ::core::option::Option<::std::boxed::Box<dyn FnMut(bool)>>| {
                    ::ui::__view::mount_checkbox(ui, label, &#checkbox_signal_ident, on_change)
                }
                }
            ) as ::std::rc::Rc<dyn Fn(
                &mut ::ui::UiContext<'_>,
                ::std::string::String,
                ::core::option::Option<::std::boxed::Box<dyn FnMut(bool)>>,
            ) -> ::ui::controls::checkbox::CheckboxHandle>))
        } else {
            quote!(None)
        };
        let mount_switch = if switch_paths.contains(path) {
            let switch_signal_ident = Ident::new(
                &format!("__ui_view_switch_signal_{index}"),
                Span::call_site(),
            );
            quote!(Some(::std::rc::Rc::new(
                {
                    let #switch_signal_ident = #signal.clone();
                    move |ui: &mut ::ui::UiContext<'_>,
                          label: ::std::string::String,
                          on_change: ::core::option::Option<::std::boxed::Box<dyn FnMut(bool)>>| {
                        ::ui::__view::mount_switch(
                            ui,
                            label,
                            &#switch_signal_ident,
                            on_change,
                        )
                    }
                }
            ) as ::ui::hot::SwitchMount))
        } else {
            quote!(None)
        };
        let mount_slider = if slider_paths.contains(path) {
            let slider_signal_ident = Ident::new(
                &format!("__ui_view_slider_signal_{index}"),
                Span::call_site(),
            );
            quote!(Some(::std::rc::Rc::new(
                {
                    let #slider_signal_ident = #signal.clone();
                    move |ui: &mut ::ui::UiContext<'_>,
                          mut props: ::ui::controls::slider::SliderProps| {
                        props.value = #slider_signal_ident.clone();
                        ::ui::__view::mount_slider(ui, props)
                    }
                }
            ) as ::ui::hot::SliderMount))
        } else {
            quote!(None)
        };
        let initial = if is_iterable {
            quote!(::std::string::String::new())
        } else {
            quote!(::ui::__view::signal_text(&#signal))
        };
        let mount = if is_iterable {
            quote!(|_: &mut ::ui::__view::WidgetTree, _: ::ui::__view::WidgetId| {})
        } else {
            quote!({
                let #signal_ident = #signal.clone();
                move |tree: &mut ::ui::__view::WidgetTree,
                      widget: ::ui::__view::WidgetId| {
                    ::ui::__view::bind_text_at(&mut *tree, widget, &#signal_ident);
                }
            })
        };
        specs.push(quote!(
            {
                ::ui::hot::bind_spec(
                    #name,
                    #initial,
                    #mount,
                    #mount_editor,
                    #editor_change,
                    #mount_checkbox,
                    #mount_switch,
                    #mount_slider,
                    #signal.clone(),
                )
            }
        ));
    }
    Ok(quote!(::std::vec![#(#specs),*]))
}

/// Captura las referencias `editor_ref: ref(ruta)` de nodos montados en este
/// entorno. Los `for` anidados crean su propio entorno tipado por fila.
fn expand_editor_refs(node: &ViewNode) -> Result<TokenStream, syn::Error> {
    let mut paths = Vec::new();
    collect_editor_ref_paths(node, &mut paths, false);
    let references = paths
        .iter()
        .map(|path| {
            let name = LitStr::new(path, Span::call_site());
            let reference = path_tokens(path)?;
            Ok::<_, syn::Error>(quote!((#name.to_owned(), #reference.clone())))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(quote!(::std::vec![#(#references),*]))
}

fn collect_editor_ref_paths(node: &ViewNode, paths: &mut Vec<String>, include_for: bool) {
    for (prop, value) in &node.props {
        if *prop == PropName::EditorRef
            && let Value::EditorRef(path) = value
            && !paths.contains(path)
        {
            paths.push(path.clone());
        }
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => collect_editor_ref_paths(child, paths, include_for),
            ViewChild::If(flow) => {
                collect_editor_ref_paths(&flow.then_node, paths, include_for);
                if let Some(other) = &flow.else_node {
                    collect_editor_ref_paths(other, paths, include_for);
                }
            }
            ViewChild::For(flow) if include_for => {
                collect_editor_ref_paths(&flow.body, paths, include_for);
            }
            ViewChild::For(_) | ViewChild::Component { .. } => {}
        }
    }
}

fn collect_iterable_paths(node: &ViewNode, out: &mut Vec<String>) {
    for child in &node.children {
        match child {
            ViewChild::Node(node) => collect_iterable_paths(node, out),
            ViewChild::If(flow) => {
                collect_iterable_paths(&flow.then_node, out);
                if let Some(other) = &flow.else_node {
                    collect_iterable_paths(other, out);
                }
            }
            ViewChild::For(flow) => {
                if !out.contains(&flow.each) {
                    out.push(flow.each.clone());
                }
            }
            ViewChild::Component { .. } => {}
        }
    }
}

fn expand_actions(node: &ViewNode) -> Result<TokenStream, syn::Error> {
    let mut uses = Vec::new();
    collect_action_uses(node, &mut uses);
    let mut specs = Vec::with_capacity(uses.len());
    for usage in &uses {
        let name = LitStr::new(&usage.path, Span::call_site());
        let invoke = usage
            .invoke
            .then(|| action_closure(&usage.path, ActionMode::Invoke))
            .transpose()?;
        let enter = usage
            .enter
            .then(|| action_closure(&usage.path, ActionMode::Enter))
            .transpose()?;
        let backspace = usage
            .backspace
            .then(|| action_closure(&usage.path, ActionMode::Backspace))
            .transpose()?;
        let back = usage
            .back
            .then(|| action_closure(&usage.path, ActionMode::Back))
            .transpose()?;
        let invoke = match invoke {
            Some(closure) => quote!(Some(::std::rc::Rc::new(#closure) as ::ui::hot::NoArgAction)),
            None => quote!(None),
        };
        let enter = match enter {
            Some(closure) => {
                quote!(Some(::std::rc::Rc::new(#closure) as ::ui::hot::EnterAction))
            }
            None => quote!(None),
        };
        let backspace = match backspace {
            Some(closure) => {
                quote!(Some(::std::rc::Rc::new(#closure) as ::ui::hot::BackspaceAction))
            }
            None => quote!(None),
        };
        let back = match back {
            Some(closure) => quote!(Some(::std::rc::Rc::new(#closure) as ::ui::hot::BackAction)),
            None => quote!(None),
        };
        specs.push(quote! {
            ::ui::hot::action_spec(
                #name,
                ::ui::hot::ActionFn::with_back(#invoke, #enter, #backspace, #back),
            )
        });
    }
    Ok(quote!(::std::vec![#(#specs),*]))
}

#[derive(Default)]
struct ActionUse {
    path: String,
    invoke: bool,
    enter: bool,
    backspace: bool,
    back: bool,
}

fn collect_action_uses(node: &ViewNode, out: &mut Vec<ActionUse>) {
    for (prop, value) in &node.props {
        let Value::Action(path) = value else {
            continue;
        };
        let Some(usage) = out.iter_mut().find(|usage| usage.path == *path) else {
            out.push(ActionUse {
                path: path.clone(),
                ..ActionUse::default()
            });
            let usage = out.last_mut().expect("se acaba de insertar la acción");
            mark_action_use(usage, *prop);
            continue;
        };
        mark_action_use(usage, *prop);
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => collect_action_uses(child, out),
            ViewChild::If(flow) => {
                collect_action_uses(&flow.then_node, out);
                if let Some(other) = &flow.else_node {
                    collect_action_uses(other, out);
                }
            }
            ViewChild::For(_) | ViewChild::Component { .. } => {}
        }
    }
}

fn mark_action_use(usage: &mut ActionUse, prop: PropName) {
    match prop {
        PropName::OnEnter => usage.enter = true,
        PropName::OnBackspaceAtStart => usage.backspace = true,
        PropName::OnBack => usage.back = true,
        _ => usage.invoke = true,
    }
}

fn expand_root_back_registration(node: &ViewNode, ui: &Ident) -> Result<TokenStream, syn::Error> {
    let Some(Value::Action(path)) = node
        .props
        .iter()
        .find_map(|(prop, value)| (*prop == PropName::OnBack).then_some(value))
    else {
        return Ok(TokenStream::new());
    };
    let closure = action_closure(path, ActionMode::Back)?;
    Ok(quote!({
        let __ui_view_back_scope = #ui.scope().clone();
        let mut __ui_view_back_action = #closure;
        let _ = ::ui::back::on_back(
            &__ui_view_back_scope,
            #ui.tree_mut(),
            move |_tree| __ui_view_back_action(),
        );
    }))
}

fn expand_container(
    node: &ViewNode,
    ui: &Ident,
    track_keys: bool,
) -> Result<TokenStream, syn::Error> {
    let scroll_horizontal = node.kind == Kind::Scroll
        && node.props.iter().any(|(prop, value)| {
            *prop == PropName::Direction
                && matches!(value, Value::Str(direction) if direction == "horizontal")
        });
    let mut builder = if node.kind == Kind::Column {
        quote!(#ui.column())
    } else if node.kind == Kind::Scroll {
        if scroll_horizontal {
            quote!(#ui.row().scroll_policy(::ui::ScrollPolicy::HORIZONTAL))
        } else {
            quote!(#ui.column().scroll_policy(::ui::ScrollPolicy::VERTICAL))
        }
    } else {
        quote!(#ui.row())
    };
    // Las props de layout usadas por contenedores no se aplican como estilo
    // común: deben llegar al builder incluso en montajes compilados/release.
    for (prop, value) in &node.props {
        let method = match prop {
            PropName::Grow => Some("grow"),
            PropName::Shrink => Some("shrink"),
            PropName::MinWidth => Some("min_width"),
            PropName::MaxWidth => Some("max_width"),
            PropName::MinHeight => Some("min_height"),
            PropName::MaxHeight => Some("max_height"),
            _ => None,
        };
        if let Some(method) = method {
            let method = Ident::new(method, Span::call_site());
            let value = match value {
                Value::Num(value) => number_tokens(*value),
                Value::Expr(source) => expression_tokens(source)?,
                _ => return Err(invalid_prop(node, *prop)),
            };
            builder = quote!(#builder.#method((#value) as f32));
        } else if *prop == PropName::Wrap {
            let wrap = match value {
                Value::Str(value) if value == "wrap" => {
                    quote!(::engine::taffy::FlexWrap::Wrap)
                }
                Value::Str(value) if value == "nowrap" => {
                    quote!(::engine::taffy::FlexWrap::NoWrap)
                }
                _ => return Err(invalid_prop(node, *prop)),
            };
            builder = quote!(#builder.wrap(#wrap));
        }
    }
    for (prop, value) in &node.props {
        if is_common_style_prop(*prop) {
            continue;
        }
        match (prop, value) {
            (PropName::OnBack, Value::Action(_)) => {}
            (PropName::OnClick, Value::Action(path))
                if matches!(node.kind, Kind::Column | Kind::Row) =>
            {
                let closure = action_closure(path, ActionMode::Invoke)?;
                builder = quote!(
                    #builder.on_click(::std::boxed::Box::new({
                        let mut __ui_view_on_click = #closure;
                        move |_tree, _id| __ui_view_on_click()
                    }))
                );
            }
            (PropName::Direction, Value::Str(direction)) if node.kind == Kind::Scroll => {
                builder = match direction.as_str() {
                    "vertical" => quote!(#builder.scroll_policy(::ui::ScrollPolicy::VERTICAL)),
                    "horizontal" => quote!(#builder.scroll_policy(::ui::ScrollPolicy::HORIZONTAL)),
                    _ => return Err(invalid_prop(node, *prop)),
                };
            }
            (PropName::Direction, _) if node.kind == Kind::Scroll => {}
            (PropName::Padding, Value::Num(number)) => {
                let number = number_tokens(*number);
                builder = quote!(#builder.padding(#number));
            }
            (PropName::Padding, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                builder = quote!(#builder.padding((#expression) as f32));
            }
            (PropName::Gap, Value::Num(number)) => {
                let number = number_tokens(*number);
                builder = quote!(#builder.gap(#number));
            }
            (PropName::Gap, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                builder = quote!(#builder.gap((#expression) as f32));
            }
            (PropName::Radius, Value::Num(number)) => {
                let number = number_tokens(*number);
                builder = quote!(#builder.radius(#number));
            }
            (PropName::Radius, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                builder = quote!(#builder.radius((#expression) as f32));
            }
            (PropName::Width | PropName::Height, Value::Num(number)) => {
                let number = number_tokens(*number);
                builder = if *prop == PropName::Width {
                    quote!(#builder.width(#number))
                } else {
                    quote!(#builder.height(#number))
                };
            }
            (PropName::Width | PropName::Height, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                builder = if *prop == PropName::Width {
                    quote!(#builder.width((#expression) as f32))
                } else {
                    quote!(#builder.height((#expression) as f32))
                };
            }
            (PropName::Width | PropName::Height, Value::Str(value)) => {
                builder = match (*prop, value.as_str()) {
                    (PropName::Width, "100%") => quote!(#builder.fill_width()),
                    (PropName::Height, "100%") => quote!(#builder.fill_height()),
                    _ => builder,
                };
            }
            (PropName::Align, Value::Str(value)) => {
                let align = match value.as_str() {
                    "start" => quote!(::ui::__view::AlignItems::FLEX_START),
                    "center" => quote!(::ui::__view::AlignItems::CENTER),
                    "end" => quote!(::ui::__view::AlignItems::FLEX_END),
                    "stretch" => quote!(::ui::__view::AlignItems::STRETCH),
                    _ => return Err(invalid_prop(node, *prop)),
                };
                builder = quote!(#builder.align_items(#align));
            }
            (PropName::Align, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                builder = quote!(#builder.align_items(#expression));
            }
            (PropName::Justify, Value::Str(value)) => {
                let justify = match value.as_str() {
                    "start" => quote!(::ui::__view::JustifyContent::FLEX_START),
                    "center" => quote!(::ui::__view::JustifyContent::CENTER),
                    "end" => quote!(::ui::__view::JustifyContent::FLEX_END),
                    "between" => quote!(::ui::__view::JustifyContent::SPACE_BETWEEN),
                    _ => return Err(invalid_prop(node, *prop)),
                };
                builder = quote!(#builder.justify_content(#justify));
            }
            (PropName::Justify, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                builder = quote!(#builder.justify_content(#expression));
            }
            (PropName::Background, Value::Color(rgb, alpha)) => {
                let color = color_tokens(*rgb, *alpha);
                builder = quote!(#builder.background(#color));
            }
            (PropName::Background, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                builder = quote!(#builder.background(#expression));
            }
            // Se registra tras el montaje (`restores_scroll`).
            (PropName::Restore, Value::Bool(_)) if node.kind == Kind::Scroll => {}
            (prop, _) if is_common_style_prop(*prop) => {}
            _ => return Err(invalid_prop(node, *prop)),
        }
    }

    if node.children.is_empty() {
        Ok(quote!({
            let __ui_view_container = #builder.mount();
            __ui_view_container
        }))
    } else {
        let mut statements = Vec::with_capacity(node.children.len());
        for child in &node.children {
            let child = expand_child(child, ui, track_keys)?;
            statements.push(quote!({
                let __ui_view_child = #child;
            }));
        }
        Ok(quote!({
            let __ui_view_container = #builder.children(|#ui| {
                #(#statements)*
            });
            __ui_view_container
        }))
    }
}

fn expand_text(node: &ViewNode, ui: &Ident) -> Result<TokenStream, syn::Error> {
    let mut text: Option<TokenStream> = None;

    for (prop, value) in &node.props {
        if is_common_style_prop(*prop) {
            continue;
        }
        match (prop, value) {
            (PropName::Text, Value::Str(value)) => {
                let literal = LitStr::new(value, Span::call_site());
                text = Some(quote!(#literal));
            }
            (PropName::Text, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                text = Some(quote!((#expression).to_string()));
            }
            (PropName::Text, Value::Bind(path)) => {
                let signal = path_tokens(path)?;
                text = Some(quote!(::ui::__view::signal_text(&#signal)));
            }
            (prop, _) if is_common_style_prop(*prop) => {}
            _ => return Err(invalid_prop(node, *prop)),
        }
    }

    let text = text.ok_or_else(|| {
        syn::Error::new(
            Span::call_site(),
            format!("falta la prop `text` en el nodo {:?}", node.key),
        )
    })?;
    let builder = quote!(#ui.text(#text));

    Ok(quote!((#builder.mount())))
}

fn expand_button(node: &ViewNode, ui: &Ident, track: bool) -> Result<TokenStream, syn::Error> {
    let mut label: Option<TokenStream> = None;
    let mut action: Option<String> = None;
    let mut background: Option<TokenStream> = None;
    let mut color: Option<TokenStream> = None;
    let mut radius: Option<TokenStream> = None;
    let mut font_size: Option<TokenStream> = None;
    for (prop, value) in &node.props {
        if is_common_style_prop(*prop)
            && !(node.kind == Kind::Button
                && matches!(
                    prop,
                    PropName::Background | PropName::Color | PropName::Radius | PropName::FontSize
                ))
        {
            continue;
        }
        match (prop, value) {
            (PropName::Text, Value::Str(value)) => {
                let literal = LitStr::new(value, Span::call_site());
                label = Some(quote!(#literal));
            }
            (PropName::Text, Value::Expr(source)) => {
                // Buttons accept an owned label, and this expression is
                // evaluated once for each mounted instance.
                let expression = expression_tokens(source)?;
                label = Some(quote!((#expression).to_string()));
            }
            (PropName::OnClick, Value::Action(path)) => action = Some(path.clone()),
            (PropName::Background, Value::Color(rgb, alpha)) => {
                background = Some(color_tokens(*rgb, *alpha));
            }
            (PropName::Background, Value::Token(name)) => {
                let name = LitStr::new(name, Span::call_site());
                background = Some(quote!(
                    ::ui::hot::resolve_view_color(#ui.context_store(), #name)
                        .expect("token cromático de view! validado en compilación")
                ));
            }
            (PropName::Background, Value::Expr(source)) => {
                background = Some(expression_tokens(source)?);
            }
            (PropName::Color, Value::Color(rgb, alpha)) => {
                color = Some(color_tokens(*rgb, *alpha));
            }
            (PropName::Color, Value::Token(name)) => {
                let name = LitStr::new(name, Span::call_site());
                color = Some(quote!(
                    ::ui::hot::resolve_view_color(#ui.context_store(), #name)
                        .expect("token cromático de view! validado en compilación")
                ));
            }
            (PropName::Color, Value::Expr(source)) => {
                color = Some(expression_tokens(source)?);
            }
            (PropName::Radius, Value::Num(number)) => radius = Some(number_tokens(*number)),
            (PropName::Radius, Value::Token(name)) => {
                let name = LitStr::new(name, Span::call_site());
                radius = Some(quote!(
                    ::ui::hot::resolve_view_number(#ui.context_store(), #name)
                        .expect("token de radio de view! validado en compilación")
                ));
            }
            (PropName::Radius, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                radius = Some(quote!((#expression) as f32));
            }
            (PropName::FontSize, Value::Num(number)) => font_size = Some(number_tokens(*number)),
            (PropName::FontSize, Value::Token(name)) => {
                let name = LitStr::new(name, Span::call_site());
                font_size = Some(quote!(
                    ::ui::hot::resolve_view_number(#ui.context_store(), #name)
                        .expect("token tipográfico de view! validado en compilación")
                ));
            }
            (PropName::FontSize, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                font_size = Some(quote!((#expression) as f32));
            }
            (prop, _) if is_common_style_prop(*prop) => {}
            _ => return Err(invalid_prop(node, *prop)),
        }
    }
    let label = label.ok_or_else(|| {
        syn::Error::new(
            Span::call_site(),
            format!("falta la prop `text` en el nodo {:?}", node.key),
        )
    })?;
    let on_activate = match action {
        Some(path) => {
            let closure = action_closure(&path, ActionMode::Invoke)?;
            quote!(::core::option::Option::Some(::std::boxed::Box::new(#closure)))
        }
        None => quote!(::core::option::Option::None),
    };
    let key = LitStr::new(&node.key, Span::call_site());
    let register = if track {
        quote! {
            #[cfg(debug_assertions)]
            __ui_view_buttons.push((#key, __ui_button.clone()));
        }
    } else {
        quote! {
            #[cfg(debug_assertions)]
            let __ui_button_scope = #ui.scope().clone();
            #[cfg(debug_assertions)]
            ::ui::hot::register_dynamic_button(
                __ui_view_view_id,
                __ui_view_instance_id,
                #key,
                #ui.tree_mut(),
                __ui_button.clone(),
                &__ui_button_scope,
            );
        }
    };
    let background = background
        .map(|value| quote!(::core::option::Option::Some(#value)))
        .unwrap_or_else(|| quote!(::core::option::Option::None));
    let color = color
        .map(|value| quote!(::core::option::Option::Some(#value)))
        .unwrap_or_else(|| quote!(::core::option::Option::None));
    let radius = radius
        .map(|value| quote!(::core::option::Option::Some(#value)))
        .unwrap_or_else(|| quote!(::core::option::Option::None));
    let font_size = font_size
        .map(|value| quote!(::core::option::Option::Some(#value)))
        .unwrap_or_else(|| quote!(::core::option::Option::None));
    Ok(quote!({
        let __ui_button = ::std::rc::Rc::new(::std::cell::RefCell::new(
            #ui.with_view_context(|__ui_view_context| {
                ::ui::__view::mount_button(__ui_view_context, #label, #on_activate)
            })
        ));
        __ui_button.borrow_mut().set_view_style(
            #ui.tree_mut(),
            #background,
            #color,
            #radius,
            #font_size,
        );
        #register
        __ui_button
    }))
}

fn expand_editor(node: &ViewNode, ui: &Ident, track: bool) -> Result<TokenStream, syn::Error> {
    let mut signal_path = None;
    let mut initial = quote!("".to_string());
    let mut placeholder = None;
    let mut width = None;
    let mut height = None;
    let mut color = None;
    let mut background = None;
    let mut submit_action = None;
    let mut enter_action = None;
    let mut backspace_action = None;
    let mut change_action = None;
    let mut editor_ref_path = None;
    for (prop, value) in &node.props {
        if is_common_style_prop(*prop) {
            continue;
        }
        match (prop, value) {
            (PropName::Text, Value::Bind(path)) => {
                let signal = path_tokens(path)?;
                signal_path = Some(path.clone());
                initial = quote!(::ui::__view::signal_text(&#signal));
            }
            (PropName::Text, Value::Str(value)) => {
                let literal = LitStr::new(value, Span::call_site());
                initial = quote!(#literal.to_string());
            }
            (PropName::Text, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                initial = quote!((#expression).to_string());
            }
            (PropName::Placeholder, Value::Str(value)) => {
                let literal = LitStr::new(value, Span::call_site());
                placeholder = Some(quote!(#literal.to_string()));
            }
            (PropName::Placeholder, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                placeholder = Some(quote!((#expression).to_string()));
            }
            (PropName::OnSubmit, Value::Action(path)) if node.kind == Kind::TextField => {
                submit_action = Some(action_closure(path, ActionMode::Invoke)?);
            }
            (PropName::OnEnter, Value::Action(path)) => {
                enter_action = Some(action_closure(path, ActionMode::Enter)?);
            }
            (PropName::OnBackspaceAtStart, Value::Action(path)) => {
                backspace_action = Some(action_closure(path, ActionMode::Backspace)?);
            }
            (PropName::OnChange, Value::Action(path)) => {
                change_action = Some(action_closure(path, ActionMode::Invoke)?);
            }
            (PropName::EditorRef, Value::EditorRef(path)) => {
                editor_ref_path = Some(path.clone());
            }
            // Se aplican juntas tras el montaje (`is_sensitive_editor`).
            (
                PropName::Secure | PropName::Sensitive | PropName::Restore | PropName::RestoreFocus,
                Value::Bool(_),
            ) => {}
            (PropName::Width | PropName::Height, Value::Num(value)) => {
                let value = number_tokens(*value);
                let value = quote!(::ui::__view::Dimension::length(#value));
                if *prop == PropName::Width {
                    width = Some(value);
                } else {
                    height = Some(value);
                }
            }
            (PropName::Width | PropName::Height, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                let value = quote!(::ui::__view::Dimension::length((#expression) as f32));
                if *prop == PropName::Width {
                    width = Some(value);
                } else {
                    height = Some(value);
                }
            }
            (PropName::Width | PropName::Height, Value::Str(value)) => {
                let value = match value.as_str() {
                    "100%" => quote!(::ui::__view::Dimension::percent(1.0)),
                    "auto" => quote!(::ui::__view::Dimension::auto()),
                    _ => return Err(invalid_prop(node, *prop)),
                };
                if *prop == PropName::Width {
                    width = Some(value);
                } else {
                    height = Some(value);
                }
            }
            (PropName::Color, Value::Color(rgb, alpha)) => {
                color = Some(color_tokens(*rgb, *alpha));
            }
            (PropName::Color, Value::Expr(source)) => {
                color = Some(expression_tokens(source)?);
            }
            (PropName::Background, Value::Color(rgb, alpha)) => {
                background = Some(color_tokens(*rgb, *alpha));
            }
            (PropName::Background, Value::Expr(source)) => {
                background = Some(expression_tokens(source)?);
            }
            (prop, _) if is_common_style_prop(*prop) => {}
            _ => return Err(invalid_prop(node, *prop)),
        }
    }
    let placeholder = placeholder.unwrap_or_else(|| quote!("".to_string()));
    let key = LitStr::new(&node.key, Span::call_site());
    let is_field = node.kind == Kind::TextField;
    let width = width.map_or_else(
        || quote!(::core::option::Option::None),
        |value| quote!(::core::option::Option::Some(#value)),
    );
    let height = height.map_or_else(
        || quote!(::core::option::Option::None),
        |value| quote!(::core::option::Option::Some(#value)),
    );
    let color = color.map_or_else(
        || quote!(::core::option::Option::None),
        |value| quote!(::core::option::Option::Some(#value)),
    );
    let background = background.map_or_else(
        || quote!(::core::option::Option::None),
        |value| quote!(::core::option::Option::Some(#value)),
    );
    let signal_change = signal_path
        .as_ref()
        .map(|path| path_tokens(path))
        .transpose()?;
    let callback = match (signal_change, change_action) {
        (None, None) => quote!(::core::option::Option::None),
        (Some(signal), None) => quote!(::core::option::Option::Some(
            ::std::boxed::Box::new({
                let __ui_view_signal = #signal.clone();
                move |_tree, __ui_view_value| {
                    __ui_view_signal.set(__ui_view_value.to_string());
                }
            })
        )),
        (None, Some(action)) => quote!(::core::option::Option::Some(
            ::std::boxed::Box::new({
                let mut __ui_view_action = #action;
                move |_tree, _value| {
                    __ui_view_action();
                }
            })
        )),
        (Some(signal), Some(action)) => quote!(::core::option::Option::Some(
            ::std::boxed::Box::new({
                let __ui_view_signal = #signal.clone();
                let mut __ui_view_action = #action;
                move |_tree, __ui_view_value| {
                    __ui_view_signal.set(__ui_view_value.to_string());
                    __ui_view_action();
                }
            })
        )),
    };
    let mount_editor = if is_field {
        quote!(#ui.with_view_context(|__ui_view_context| {
            ::ui::__view::mount_view_text_field(
                __ui_view_context, __ui_view_initial, &__ui_view_placeholder, #callback, #width, #height, #color, #background
            )
        }))
    } else {
        quote!(#ui.with_view_context(|__ui_view_context| {
            ::ui::__view::mount_view_text_area(
                __ui_view_context, __ui_view_initial, &__ui_view_placeholder, #callback, #width, #height, #color, #background
            )
        }))
    };
    let handle_ty = if is_field {
        quote!(::ui::controls::text_field::TextFieldHandle)
    } else {
        quote!(::ui::controls::text_area::TextAreaHandle)
    };
    let register_editor = if is_field {
        quote!(::ui::hot::EditorHandle::TextField(__ui_view_editor.clone()))
    } else {
        quote!(::ui::hot::EditorHandle::TextArea(__ui_view_editor.clone()))
    };
    // La protección va antes que el enlace: la señal queda marcada antes de
    // recibir cualquier edición.
    let protect = if node.is_sensitive_editor() {
        let secure = node.flag(PropName::Secure);
        quote!(#register_editor.protect(#secure);)
    } else {
        quote!()
    };
    let restore_focus = if node.restores_focus() {
        quote!()
    } else {
        quote!(#register_editor.set_restore_focus(false);)
    };
    // Después de proteger y enlazar: el registro ya ve si es sensible.
    let restore = if node.restores_editor() {
        let model = match signal_path.as_ref() {
            Some(path) => {
                let signal = path_tokens(path)?;
                quote!(::core::option::Option::Some(&#signal))
            }
            None => quote!(::core::option::Option::None),
        };
        quote! {
            #restore_focus
            let _ = ::ui::restore::__view_editor(&#ui, #key, &#register_editor, #model);
        }
    } else {
        quote!()
    };
    let signal_binding = if let Some(path) = signal_path.as_ref() {
        let signal = path_tokens(path)?;
        let apply = if is_field {
            quote!(::ui::hot::apply_field)
        } else {
            quote!(::ui::hot::apply_area)
        };
        quote! {
            ::ui::hot::register_live_editor(
                #ui.tree().id(),
                #ui.scope(),
                #register_editor,
            );
            #protect
            #register_editor.link_signal(&#signal);
            ::ui::__view::bind_with_at(
                #ui.tree_mut(),
                __ui_view_editor.borrow().id(),
                &#signal,
                #apply,
            );
            #restore
        }
    } else {
        quote! {
            ::ui::hot::register_live_editor(
                #ui.tree().id(),
                #ui.scope(),
                #register_editor,
            );
            #protect
            #restore
        }
    };
    let register = if track {
        quote! {
            #[cfg(debug_assertions)]
            __ui_view_editors.push((#key, #register_editor));
        }
    } else {
        quote!()
    };
    let register_editor_ref = editor_ref_path
        .map(|path| {
            let reference = path_tokens(&path)?;
            Ok::<_, syn::Error>(quote! {
                // `tree_mut()` toma un préstamo mutable del UiContext. Clonar
                // el scope antes de tomarlo evita evaluar `scope()` mientras
                // ese préstamo sigue vivo en la llamada; la expansión debug
                // registra refs desde el runtime y no compila este camino.
                let __ui_view_editor_ref_scope = #ui.scope().clone();
                ::ui::focus::register_editor_ref(
                    #ui.tree_mut(),
                    &__ui_view_editor_ref_scope,
                    #reference.clone(),
                    #register_editor,
                );
            })
        })
        .transpose()?
        .unwrap_or_default();
    let submit = if is_field {
        submit_action.map_or_else(
            || quote!(),
            |callback| {
                quote! {
                    {
                        let mut __ui_view_action = #callback;
                        __ui_view_editor.borrow().set_on_submit_with_tree(Some(
                            ::std::boxed::Box::new(move |_tree, _text| {
                                __ui_view_action();
                            })
                        ));
                    }
                }
            },
        )
    } else {
        quote!()
    };
    let enter = enter_action.map_or_else(
        || quote!(),
        |callback| {
            quote! {
                {
                        let mut __ui_view_action = #callback;
                    __ui_view_editor.borrow().set_on_enter_intercept(Some(
                            ::std::boxed::Box::new(move |_tree, snapshot| {
                                __ui_view_action(snapshot)
                        })
                    ));
                }
            }
        },
    );
    let backspace = backspace_action.map_or_else(
        || quote!(),
        |callback| {
            quote! {
                {
                        let mut __ui_view_action = #callback;
                    __ui_view_editor.borrow().set_on_backspace_at_start(Some(
                            ::std::boxed::Box::new(move |_tree, snapshot| {
                                __ui_view_action(snapshot);
                            })
                    ));
                }
            }
        },
    );
    Ok(quote!({
        let __ui_view_initial = #initial;
        let __ui_view_placeholder = #placeholder;
        let __ui_view_editor: ::std::rc::Rc<::std::cell::RefCell<#handle_ty>> =
            ::std::rc::Rc::new(::std::cell::RefCell::new(#mount_editor));
        #signal_binding
        #register_editor_ref
        #submit
        #enter
        #backspace
        #register
        __ui_view_editor
    }))
}

fn expand_checkbox(node: &ViewNode, ui: &Ident, track: bool) -> Result<TokenStream, syn::Error> {
    let accessible_label = node
        .props
        .iter()
        .find_map(|(prop, value)| (*prop == PropName::A11yLabel).then_some(value))
        .map(|value| match value {
            Value::Str(value) => {
                let value = LitStr::new(value, Span::call_site());
                Ok(quote!(#value.to_string()))
            }
            Value::Expr(source) => {
                let expression = expression_tokens(source)?;
                Ok(quote!((#expression).to_string()))
            }
            _ => Err(invalid_prop(node, PropName::A11yLabel)),
        })
        .transpose()?;
    let mut label: Option<TokenStream> = None;
    let mut signal_path = None;
    let mut action = None;
    let mut color = None;
    let mut check_color = None;
    let mut initial_checked = quote!(false);
    for (prop, value) in &node.props {
        if is_common_style_prop(*prop) {
            continue;
        }
        match (prop, value) {
            (PropName::Label, Value::Str(value)) => {
                let literal = LitStr::new(value, Span::call_site());
                label = Some(quote!(#literal));
            }
            (PropName::Label, Value::Expr(source)) => {
                let expression = expression_tokens(source)?;
                label = Some(quote!((#expression).to_string()));
            }
            (PropName::Checked, Value::Bind(path)) => signal_path = Some(path.clone()),
            (PropName::Checked, Value::Expr(source)) => {
                initial_checked = expression_tokens(source)?;
            }
            (PropName::OnChange, Value::Action(path)) => {
                action = Some(action_closure(path, ActionMode::Invoke)?)
            }
            (PropName::Color, Value::Color(rgb, alpha)) => {
                color = Some(color_tokens(*rgb, *alpha));
            }
            (PropName::Color, Value::Expr(source)) => {
                color = Some(expression_tokens(source)?);
            }
            (PropName::CheckColor, Value::Color(rgb, alpha)) => {
                check_color = Some(color_tokens(*rgb, *alpha));
            }
            (PropName::CheckColor, Value::Expr(source)) => {
                check_color = Some(expression_tokens(source)?);
            }
            (prop, _) if is_common_style_prop(*prop) => {}
            _ => return Err(invalid_prop(node, *prop)),
        }
    }
    let label = label.ok_or_else(|| invalid_prop(node, PropName::Label))?;
    let on_change = action.map_or_else(
        || quote!(::core::option::Option::None),
        |closure| quote!({
            let __ui_view_action: ::std::boxed::Box<dyn Fn()> = ::std::boxed::Box::new(#closure);
            ::core::option::Option::Some(::std::boxed::Box::new(move |_checked: bool| {
                __ui_view_action();
            }))
        }),
    );
    let key = LitStr::new(&node.key, Span::call_site());
    let register = if track {
        quote! {
            #[cfg(debug_assertions)]
            __ui_view_checkboxes.push((#key, __ui_view_checkbox.clone()));
        }
    } else {
        quote!()
    };
    let mount = if let Some(path) = signal_path {
        let signal = path_tokens(&path)?;
        quote!(#ui.with_view_context(|__ui_view_context| {
            ::ui::__view::mount_checkbox(__ui_view_context, #label, &#signal, #on_change)
        }))
    } else {
        quote!(#ui.with_view_context(|__ui_view_context| {
            ::ui::__view::mount_checkbox_local(__ui_view_context, #label, #initial_checked, #on_change)
        }))
    };
    let set_color = color.map_or_else(
        || quote!(),
        |color| {
            quote!(::ui::__view::set_view_text_color(
            #ui.tree_mut(), __ui_view_checkbox.borrow().id(), #color
        );)
        },
    );
    let set_check_color = check_color.map_or_else(
        || quote!(),
        |value| {
            quote!(__ui_view_checkbox.borrow_mut().set_check_color(
            #ui.tree_mut(), ::core::option::Option::Some(#value)
        );)
        },
    );
    let set_accessible_label = accessible_label.map_or_else(
        || quote!(),
        |label| quote!(__ui_view_checkbox.borrow_mut().set_accessible_label(#label);),
    );
    Ok(quote!({
        let __ui_view_checkbox = ::std::rc::Rc::new(::std::cell::RefCell::new(
            #mount
        ));
        #set_color
        #set_check_color
        #set_accessible_label
        ::ui::hot::register_live_checkbox(
            #ui.tree().id(),
            __ui_view_checkbox.clone(),
            #ui.scope(),
        );
        #register
        __ui_view_checkbox
    }))
}

fn expand_switch(node: &ViewNode, ui: &Ident) -> Result<TokenStream, syn::Error> {
    let label_value = node
        .props
        .iter()
        .find_map(|(prop, value)| (*prop == PropName::Label).then_some(value))
        .ok_or_else(|| invalid_prop(node, PropName::Label))?;
    let label = match label_value {
        Value::Str(value) => {
            let value = LitStr::new(value, Span::call_site());
            quote!(#value.to_string())
        }
        Value::Expr(source) => {
            let expression = expression_tokens(source)?;
            quote!((#expression).to_string())
        }
        _ => return Err(invalid_prop(node, PropName::Label)),
    };
    let signal_path = node
        .props
        .iter()
        .find_map(|(prop, value)| (*prop == PropName::Checked).then_some(value))
        .and_then(|value| match value {
            Value::Bind(path) => Some(path.as_str()),
            _ => None,
        })
        .ok_or_else(|| invalid_prop(node, PropName::Checked))?;
    let signal = path_tokens(signal_path)?;
    let action = node
        .props
        .iter()
        .find_map(|(prop, value)| match (prop, value) {
            (PropName::OnChange, Value::Action(path)) => {
                Some(action_closure(path, ActionMode::Invoke))
            }
            _ => None,
        })
        .transpose()?;
    let on_change = action.map_or_else(
        || quote!(::core::option::Option::None),
        |closure| quote!({
            let __ui_view_action: ::std::boxed::Box<dyn Fn()> = ::std::boxed::Box::new(#closure);
            ::core::option::Option::Some(::std::boxed::Box::new(move |_checked: bool| {
                __ui_view_action();
            }))
        }),
    );
    let accessible_label = node
        .props
        .iter()
        .find_map(|(prop, value)| (*prop == PropName::A11yLabel).then_some(value))
        .map(|value| match value {
            Value::Str(value) => {
                let value = LitStr::new(value, Span::call_site());
                Ok(quote!(#value.to_string()))
            }
            Value::Expr(source) => {
                let expression = expression_tokens(source)?;
                Ok(quote!((#expression).to_string()))
            }
            _ => Err(invalid_prop(node, PropName::A11yLabel)),
        })
        .transpose()?;
    let set_accessible_label = accessible_label.map_or_else(
        || quote!(),
        |label| quote!(__ui_view_switch.set_accessible_label(#label);),
    );
    Ok(quote!({
        let mut __ui_view_switch = #ui.with_view_context(|__ui_view_context| {
            ::ui::__view::mount_switch(
                __ui_view_context,
                #label,
                &#signal,
                #on_change,
            )
        });
        #set_accessible_label
        let __ui_view_switch = ::std::rc::Rc::new(::std::cell::RefCell::new(__ui_view_switch));
        #[cfg(debug_assertions)]
        ::ui::hot::register_live_switch(
            #ui.tree().id(),
            __ui_view_switch.clone(),
            #ui.scope(),
        );
        __ui_view_switch
    }))
}

fn expand_slider(node: &ViewNode, ui: &Ident) -> Result<TokenStream, syn::Error> {
    let signal_path = node
        .props
        .iter()
        .find_map(|(prop, value)| (*prop == PropName::Value).then_some(value))
        .and_then(|value| match value {
            Value::Bind(path) => Some(path.as_str()),
            _ => None,
        })
        .ok_or_else(|| invalid_prop(node, PropName::Value))?;
    let signal = path_tokens(signal_path)?;
    let label_prop = node
        .props
        .iter()
        .find_map(|(prop, value)| (*prop == PropName::A11yLabel).then_some(value))
        .or_else(|| {
            node.props
                .iter()
                .find_map(|(prop, value)| (*prop == PropName::Label).then_some(value))
        })
        .ok_or_else(|| invalid_prop(node, PropName::Label))?;
    let label = match label_prop {
        Value::Str(value) => {
            let value = LitStr::new(value, Span::call_site());
            quote!(#value.to_string())
        }
        Value::Expr(source) => {
            let expression = expression_tokens(source)?;
            quote!((#expression).to_string())
        }
        _ => return Err(invalid_prop(node, PropName::Label)),
    };
    let min = numeric_prop(node, PropName::Min, quote!(0.0))?;
    let max = numeric_prop(node, PropName::Max, quote!(100.0))?;
    let step = node
        .props
        .iter()
        .find_map(|(prop, value)| (*prop == PropName::Step).then_some(value))
        .map(|value| numeric_value_tokens(value, node, PropName::Step))
        .transpose()?
        .map_or_else(
            || quote!(::core::option::Option::None),
            |value| quote!(::core::option::Option::Some(#value)),
        );
    let width = numeric_prop(node, PropName::Width, quote!(200.0))?;
    let on_change = node
        .props
        .iter()
        .find_map(|(prop, value)| match (prop, value) {
            (PropName::OnChange, Value::Action(path)) => {
                Some(action_closure(path, ActionMode::Invoke))
            }
            _ => None,
        })
        .transpose()?
        .map_or_else(
            || quote!(::core::option::Option::None),
            |closure| quote!({
                let __ui_view_action: ::std::boxed::Box<dyn Fn()> = ::std::boxed::Box::new(#closure);
                ::core::option::Option::Some(::std::boxed::Box::new(move |_value: f32| {
                    __ui_view_action();
                }))
            }),
        );
    Ok(quote!(::std::rc::Rc::new(::std::cell::RefCell::new(
        #ui.with_view_context(|__ui_view_context| {
            ::ui::__view::mount_slider(
                __ui_view_context,
                ::ui::controls::slider::SliderProps {
                    label: #label,
                    min: (#min) as f32,
                    max: (#max) as f32,
                    step: #step,
                    width: (#width) as f32,
                    value: #signal.clone(),
                    on_change: #on_change,
                },
            )
        })
    ))))
}

fn numeric_prop(
    node: &ViewNode,
    prop: PropName,
    default: TokenStream,
) -> Result<TokenStream, syn::Error> {
    node.props
        .iter()
        .find_map(|(found, value)| (*found == prop).then_some(value))
        .map(|value| numeric_value_tokens(value, node, prop))
        .transpose()
        .map(|value| value.unwrap_or(default))
}

fn numeric_value_tokens(
    value: &Value,
    node: &ViewNode,
    prop: PropName,
) -> Result<TokenStream, syn::Error> {
    match value {
        Value::Num(value) => Ok(number_tokens(*value)),
        Value::Expr(source) => expression_tokens(source),
        _ => Err(invalid_prop(node, prop)),
    }
}

fn expand_child(
    child: &ViewChild,
    ui: &Ident,
    track_keys: bool,
) -> Result<TokenStream, syn::Error> {
    match child {
        ViewChild::Node(node) => expand_node_with_tracking(node, ui, track_keys),
        ViewChild::If(flow) => expand_if(flow, ui),
        ViewChild::For(flow) => expand_for(flow, ui),
        ViewChild::Component {
            name,
            key,
            props,
            span,
            prop_spans,
        } => expand_component_mount(name, key, props, Some(*span), prop_spans, ui, None),
    }
}

fn expand_component_mount(
    name: &str,
    key: &str,
    props: &[(String, Value)],
    component_span: Option<ui_view::ViewSpan>,
    prop_spans: &[ui_view::ViewSpan],
    ui: &Ident,
    flow_owner: Option<&Ident>,
) -> Result<TokenStream, syn::Error> {
    let props_type = Ident::new("Props", Span::call_site());
    let component = Ident::new(name, Span::call_site());
    let setters = props
        .iter()
        .enumerate()
        .map(|(index, (field_name, value))| {
            let setter = Ident::new(&format!("with_{field_name}"), Span::call_site());
            let span = prop_spans
                .get(index)
                .map_or(Span::call_site(), |span| span.0);
            let value = match value {
                Value::Expr(source) => {
                    let expr: syn::Expr = syn::parse_str(source)?;
                    quote!(#expr)
                }
                Value::Str(value) => {
                    let lit = LitStr::new(value, Span::call_site());
                    quote!(#lit)
                }
                Value::Bool(value) => quote!(#value),
                Value::Num(value) => {
                    let lit = LitFloat::new(&value.to_string(), Span::call_site());
                    quote!(#lit)
                }
                _ => {
                    return Err(syn::Error::new(
                        Span::call_site(),
                        "prop de componente no compatible",
                    ));
                }
            };
            Ok::<_, syn::Error>(quote_spanned!(span=> . #setter(#value)))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let component_call = if let Some(span) = component_span {
        quote_spanned!(span.0=> #component::mount(__ui_view_component_ui, __ui_view_component_props))
    } else {
        quote!(#component::mount(__ui_view_component_ui, __ui_view_component_props))
    };
    let component_hot_call = if let Some(span) = component_span {
        quote_spanned!(span.0=> #component::__ui_hot_mount(__ui_view_component_ui, __ui_view_component_props))
    } else {
        quote!(#component::__ui_hot_mount(__ui_view_component_ui, __ui_view_component_props))
    };
    let key_literal = LitStr::new(key, Span::call_site());
    let name_literal = LitStr::new(name, Span::call_site());
    let hot_props = props.iter().map(|(name, value)| {
        let name = LitStr::new(name, Span::call_site());
        let value = match value {
            Value::Str(value) => {
                let v = LitStr::new(value, Span::call_site());
                quote!(::ui::hot::Value::Str(#v.to_owned()))
            }
            Value::Bool(value) => quote!(::ui::hot::Value::Bool(#value)),
            Value::Num(value) => {
                let v = LitFloat::new(&value.to_string(), Span::call_site());
                quote!(::ui::hot::Value::Num(#v as f64))
            }
            Value::Expr(value) => {
                let v = LitStr::new(value, Span::call_site());
                quote!(::ui::hot::Value::Expr(#v.to_owned()))
            }
            Value::Color(rgb, alpha) => quote!(::ui::hot::Value::Color(#rgb, #alpha)),
            Value::Token(value) => {
                let v = LitStr::new(value, Span::call_site());
                quote!(::ui::hot::Value::Token(#v.to_owned()))
            }
            Value::Bind(value) => {
                let v = LitStr::new(value, Span::call_site());
                quote!(::ui::hot::Value::Bind(#v.to_owned()))
            }
            Value::Action(value) => {
                let v = LitStr::new(value, Span::call_site());
                quote!(::ui::hot::Value::Action(#v.to_owned()))
            }
            Value::EditorRef(value) => {
                let v = LitStr::new(value, Span::call_site());
                quote!(::ui::hot::Value::EditorRef(#v.to_owned()))
            }
        };
        quote!((#name.to_owned(), #value))
    });
    let component_registration = if let Some(owner) = flow_owner {
        quote! {
            ::ui::hot::register_flow_component_instance(
                #owner,
                ::ui::hot::ComponentInstance {
                    name: #name_literal.to_owned(),
                    key: #key_literal.to_owned(),
                    props: ::std::vec![#(#hot_props),*],
                    scope: __ui_view_component_scope.clone(),
                    root: __ui_view_component_widget,
                    parent: __ui_view_component_parent,
                    index: __ui_view_component_index,
                    local_signals: __ui_view_component_signals.clone(),
                },
            );
        }
    } else {
        quote! {
            ::ui::hot::register_component_instance(
                __ui_view_view_id,
                __ui_view_instance_id,
                ::ui::hot::ComponentInstance {
                    name: #name_literal.to_owned(),
                    key: #key_literal.to_owned(),
                    props: ::std::vec![#(#hot_props),*],
                    scope: __ui_view_component_scope.clone(),
                    root: __ui_view_component_widget,
                    parent: __ui_view_component_parent,
                    index: __ui_view_component_index,
                    local_signals: __ui_view_component_signals.clone(),
                },
            );
        }
    };
    Ok(quote!({
        let __ui_view_component_props = #component::#props_type::default() #(#setters)*;
        // Cada llamada es una región de ownership independiente, aunque el
        // componente conserve el mismo padre visual. Así un hot-remount puede
        // desmontar sus listeners/subscripciones sin afectar a los hermanos.
        #[cfg(debug_assertions)]
        let __ui_view_component_scope = #ui.scope().child_component(#key_literal);
        #[cfg(debug_assertions)]
        let (__ui_view_component_root, __ui_view_component_signals) = {
            let __ui_view_component_ui = (&mut *#ui).with_scope(
                &__ui_view_component_scope,
                |__ui_view_component_ui| #component_hot_call,
            ).expect("view!: scope de componente inválido durante el montaje");
            __ui_view_component_ui
        };
        #[cfg(debug_assertions)]
        {
            let __ui_view_component_widget = __ui_view_component_root;
            let __ui_view_component_parent = #ui.parent();
            if let Some(__ui_view_component_index) = #ui.tree().children(__ui_view_component_parent)
                .iter().position(|child| *child == __ui_view_component_widget)
            {
                #component_registration
            }
        }
        // En release el scope propio solo hace falta para restaurar estado.
        #[cfg(not(debug_assertions))]
        let __ui_view_component_root = ::ui::restore::component(
            &mut *#ui,
            #key_literal,
            |__ui_view_component_ui| #component_call,
        );
        __ui_view_component_root
    }))
}

/// Compile-time counterpart of the synthetic wrapper used to keep a
/// component-root flow representable in the serialized IR.
fn expand_flow_root(node: &ViewNode, ui: &Ident) -> Result<TokenStream, syn::Error> {
    // La identidad usa la `key` del componente, igual que en debug: el estado
    // guardado no puede depender del perfil de compilación.
    if let Some(key) = node.key.strip_prefix("__ui_flow_component_root_")
        && let [
            ViewChild::Component {
                name,
                props,
                span,
                prop_spans,
                ..
            },
        ] = node.children.as_slice()
    {
        expand_component_mount(name, key, props, Some(*span), prop_spans, ui, None)
    } else {
        expand_node_with_tracking(node, ui, false)
    }
}

fn expand_if(flow: &IfNode, ui: &Ident) -> Result<TokenStream, syn::Error> {
    expand_if_internal(flow, ui, true, None)
}

/// Genera una señal para una condición simple o una expresión derivada de
/// señales ya visibles en el scope.
fn condition_signal_tokens(source: &str, ui: &Ident) -> Result<TokenStream, syn::Error> {
    let expression = syn::parse_str::<syn::Expr>(source)?;
    if let Some(path) = expression_path(&expression) {
        let signal = path_tokens(&path)?;
        return Ok(quote!(#signal.clone()));
    }
    if !condition_expression_supported(&expression) {
        return Err(syn::Error::new(
            Span::call_site(),
            format!("condición fuera del subconjunto escalar: {source}"),
        ));
    }

    let mut paths = Vec::new();
    collect_expression_paths(source, &mut paths);
    let dependencies = paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let name = Ident::new(
                &format!("__ui_view_condition_dependency_{index}"),
                Span::call_site(),
            );
            let signal = path_tokens(path)?;
            Ok((name, quote!(#signal.clone())))
        })
        .collect::<Result<Vec<_>, syn::Error>>()?;
    let names = dependencies
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    let dependency_map = paths
        .iter()
        .cloned()
        .zip(names.iter().cloned())
        .collect::<std::collections::HashMap<_, _>>();
    let initial_expression = lower_condition_expression(&expression, &dependency_map)?;
    let declarations = dependencies
        .iter()
        .map(|(name, signal)| quote!(let #name = #signal;))
        .collect::<Vec<_>>();
    let subscriptions = dependencies
        .iter()
        .enumerate()
        .map(|(index, _)| {
            let target = Ident::new(
                &format!("__ui_view_condition_target_{index}"),
                Span::call_site(),
            );
            let source_dependency = Ident::new(
                &format!("__ui_view_condition_source_{index}"),
                Span::call_site(),
            );
            let closure_dependencies = dependencies
                .iter()
                .enumerate()
                .map(|(dependency_index, (name, _))| {
                    let local = Ident::new(
                        &format!("__ui_view_condition_recompute_{index}_{dependency_index}"),
                        Span::call_site(),
                    );
                    (local, name)
                })
                .collect::<Vec<_>>();
            let closure_map = paths
                .iter()
                .cloned()
                .zip(closure_dependencies.iter().map(|(local, _)| local.clone()))
                .collect::<std::collections::HashMap<_, _>>();
            let recompute_expression = lower_condition_expression(&expression, &closure_map)?;
            let clone_dependencies = closure_dependencies
                .iter()
                .map(|(local, name)| quote!(let #local = #name.clone();))
                .collect::<Vec<_>>();
            let source_name = &dependencies[index].0;
            Ok(quote!({
                #(#clone_dependencies)*
                let #source_dependency = #source_name.clone();
                let #target = __ui_view_condition_target.clone();
                #source_dependency.subscribe(move |_| {
                    #target.set(#recompute_expression);
                })
            }))
        })
        .collect::<Result<Vec<_>, syn::Error>>()?;
    Ok(quote!({
        #(#declarations)*
        let __ui_view_condition_initial = #initial_expression;
        ::ui::hot::derived_condition_signal(
            __ui_view_condition_initial,
            #ui.scope(),
            move |__ui_view_condition_target| {
                ::std::vec![#(#subscriptions),*]
            },
        )
    }))
}

fn expression_path(expression: &syn::Expr) -> Option<String> {
    match expression {
        syn::Expr::Path(path) if path.qself.is_none() => Some(
            path.path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect::<Vec<_>>()
                .join("."),
        ),
        syn::Expr::Field(field) => {
            let syn::Member::Named(member) = &field.member else {
                return None;
            };
            Some(format!("{}.{}", expression_path(&field.base)?, member))
        }
        _ => None,
    }
}

fn condition_expression_supported(expression: &syn::Expr) -> bool {
    use syn::{BinOp, Expr, Lit, UnOp};
    match expression {
        Expr::Lit(literal) => matches!(
            literal.lit,
            Lit::Bool(_) | Lit::Int(_) | Lit::Float(_) | Lit::Str(_)
        ),
        Expr::Path(path) => {
            path.qself.is_none()
                && path.path.leading_colon.is_none()
                && path.path.segments.iter().all(|segment| {
                    matches!(segment.arguments, syn::PathArguments::None)
                        && !segment.ident.to_string().starts_with("r#")
                })
        }
        Expr::Field(field) => {
            matches!(field.member, syn::Member::Named(_))
                && condition_expression_supported(&field.base)
        }
        Expr::Paren(paren) => condition_expression_supported(&paren.expr),
        Expr::Group(group) => condition_expression_supported(&group.expr),
        Expr::Unary(unary) => {
            matches!(unary.op, UnOp::Not(_) | UnOp::Neg(_))
                && condition_expression_supported(&unary.expr)
        }
        Expr::Binary(binary) => {
            matches!(
                binary.op,
                BinOp::Add(_)
                    | BinOp::Sub(_)
                    | BinOp::Mul(_)
                    | BinOp::Div(_)
                    | BinOp::Rem(_)
                    | BinOp::Eq(_)
                    | BinOp::Ne(_)
                    | BinOp::Lt(_)
                    | BinOp::Le(_)
                    | BinOp::Gt(_)
                    | BinOp::Ge(_)
                    | BinOp::And(_)
                    | BinOp::Or(_)
            ) && condition_expression_supported(&binary.left)
                && condition_expression_supported(&binary.right)
        }
        Expr::If(if_expression) => {
            if_expression.else_branch.is_some()
                && condition_expression_supported(&if_expression.cond)
                && condition_block_expression(&if_expression.then_branch)
                    .is_some_and(condition_expression_supported)
                && if_expression
                    .else_branch
                    .as_ref()
                    .is_some_and(|(_, expression)| match &**expression {
                        Expr::Block(block) => condition_block_expression(&block.block)
                            .is_some_and(condition_expression_supported),
                        expression => condition_expression_supported(expression),
                    })
        }
        Expr::Macro(mac) if mac.mac.path.is_ident("format") => {
            use syn::parse::Parser;
            let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
            let Ok(args) = parser.parse2(mac.mac.tokens.clone()) else {
                return false;
            };
            matches!(args.first(), Some(Expr::Lit(literal)) if matches!(literal.lit, Lit::Str(_)))
                && args.iter().skip(1).all(condition_expression_supported)
        }
        _ => false,
    }
}

fn condition_block_expression(block: &syn::Block) -> Option<&syn::Expr> {
    if block.stmts.len() != 1 {
        return None;
    }
    match block.stmts.first()? {
        syn::Stmt::Expr(expression, None) => Some(expression),
        _ => None,
    }
}

fn lower_condition_expression(
    expression: &syn::Expr,
    dependencies: &std::collections::HashMap<String, Ident>,
) -> Result<TokenStream, syn::Error> {
    use syn::{BinOp, Expr, Lit, UnOp};
    match expression {
        Expr::Lit(literal)
            if matches!(
                literal.lit,
                Lit::Bool(_) | Lit::Int(_) | Lit::Float(_) | Lit::Str(_)
            ) =>
        {
            let literal = &literal.lit;
            Ok(quote!(#literal))
        }
        Expr::Path(_) | Expr::Field(_) => {
            let path = expression_path(expression).ok_or_else(|| {
                syn::Error::new(expression.span(), "path de condición no soportado")
            })?;
            let dependency = dependencies.get(&path).ok_or_else(|| {
                syn::Error::new(
                    expression.span(),
                    format!("path de condición no enlazado: {path}"),
                )
            })?;
            Ok(quote!(#dependency.get()))
        }
        Expr::Paren(paren) => {
            let inner = lower_condition_expression(&paren.expr, dependencies)?;
            Ok(quote!((#inner)))
        }
        Expr::Group(group) => {
            let inner = lower_condition_expression(&group.expr, dependencies)?;
            Ok(quote!((#inner)))
        }
        Expr::Unary(unary) if matches!(unary.op, UnOp::Not(_) | UnOp::Neg(_)) => {
            let operand = lower_condition_expression(&unary.expr, dependencies)?;
            let operator = &unary.op;
            Ok(quote!(#operator (#operand)))
        }
        Expr::Binary(binary)
            if matches!(
                binary.op,
                BinOp::Add(_)
                    | BinOp::Sub(_)
                    | BinOp::Mul(_)
                    | BinOp::Div(_)
                    | BinOp::Rem(_)
                    | BinOp::Eq(_)
                    | BinOp::Ne(_)
                    | BinOp::Lt(_)
                    | BinOp::Le(_)
                    | BinOp::Gt(_)
                    | BinOp::Ge(_)
                    | BinOp::And(_)
                    | BinOp::Or(_)
            ) =>
        {
            let left = lower_condition_expression(&binary.left, dependencies)?;
            let right = lower_condition_expression(&binary.right, dependencies)?;
            let operator = &binary.op;
            Ok(quote!((#left #operator #right)))
        }
        Expr::If(if_expression) => {
            let condition = lower_condition_expression(&if_expression.cond, dependencies)?;
            let then_expression = condition_block_expression(&if_expression.then_branch)
                .ok_or_else(|| {
                    syn::Error::new(if_expression.then_branch.span(), "bloque if no soportado")
                })?;
            let then_expression = lower_condition_expression(then_expression, dependencies)?;
            let (_, else_expression) = if_expression.else_branch.as_ref().ok_or_else(|| {
                syn::Error::new(expression.span(), "la expresión if requiere else")
            })?;
            let else_expression = match &**else_expression {
                Expr::Block(block) => {
                    let expression = condition_block_expression(&block.block)
                        .ok_or_else(|| syn::Error::new(block.span(), "bloque else no soportado"))?;
                    lower_condition_expression(expression, dependencies)?
                }
                expression => lower_condition_expression(expression, dependencies)?,
            };
            Ok(quote!(if #condition { #then_expression } else { #else_expression }))
        }
        Expr::Macro(mac) if mac.mac.path.is_ident("format") => {
            use syn::parse::Parser;
            let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
            let args = parser.parse2(mac.mac.tokens.clone()).map_err(|error| {
                syn::Error::new(mac.span(), format!("format! no soportado: {error}"))
            })?;
            let Some(Expr::Lit(format)) = args.first() else {
                return Err(syn::Error::new(mac.span(), "format! requiere literal"));
            };
            if !matches!(format.lit, Lit::Str(_)) {
                return Err(syn::Error::new(
                    mac.span(),
                    "format! requiere literal string",
                ));
            }
            let format = &format.lit;
            let values = args
                .iter()
                .skip(1)
                .map(|argument| lower_condition_expression(argument, dependencies))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(quote!(::std::format!(#format #(, #values)*)))
        }
        _ => Err(syn::Error::new(
            expression.span(),
            "condición fuera del subconjunto escalar",
        )),
    }
}

fn expand_if_internal(
    flow: &IfNode,
    ui: &Ident,
    register_handle: bool,
    dynamic_flow: Option<&Ident>,
) -> Result<TokenStream, syn::Error> {
    let signal = condition_signal_tokens(&flow.cond, ui)?;
    let then_ui = Ident::new("__ui_view_then_ui", Span::call_site());
    let then_node_release = expand_flow_root(&flow.then_node, &then_ui)?;
    let then_captures = capture_roots(&flow.then_node, None);
    let (then_outer, then_inner) = capture_bindings(&then_captures, "then");
    let then_ir = LitStr::new(&ui_view::encode(&flow.then_node), Span::call_site());
    let then_binds = expand_binds(&flow.then_node)?;
    let then_editor_refs = expand_editor_refs(&flow.then_node)?;
    let then_expression_values =
        expand_expression_value_specs(&flow.then_node, &[flow.cond.as_str()])?;
    let then_item_expression_accessors = quote!(::std::vec::Vec::new());
    let then_actions = expand_actions(&flow.then_node)?;
    let then_paths = flow_path_literals(&flow.then_node);
    let then_flows = expand_nested_flow_mounts(&flow.then_node, &then_ui)?;
    let then_owner = Ident::new("__ui_view_then_owner_id", Span::call_site());
    let then_components = expand_nested_component_mounts(&flow.then_node, &then_owner)?;
    let flow_result = if register_handle {
        quote! {
            __ui_view_flows.push(__ui_view_if_handle);
            __ui_view_if_sentinel
        }
    } else {
        quote!((__ui_view_if_sentinel, __ui_view_if_handle))
    };
    let dynamic_templates = dynamic_flow.map_or_else(
        || quote!(),
        |dynamic_flow| {
            let else_update = if flow.else_node.is_some() {
                quote! {
                    if let Some(__ui_view_live_else) = &__ui_view_live_if.else_node {
                        *__ui_view_else_template.borrow_mut() = (**__ui_view_live_else).clone();
                    }
                }
            } else {
                quote!()
            };
            quote! {
                if let ::ui::hot::ViewChild::If(__ui_view_live_if) = #dynamic_flow {
                    *__ui_view_then_template.borrow_mut() = (*__ui_view_live_if.then_node).clone();
                    #else_update
                }
            }
        },
    );

    let else_mount_debug = if flow.else_node.is_some() {
        let else_ui = Ident::new("__ui_view_else_ui", Span::call_site());
        let else_captures = capture_roots(else_node_ref(flow), None);
        let (else_outer, else_inner) = capture_bindings(&else_captures, "else");
        quote!({
            #(#else_outer)*
            ::core::option::Option::Some(::std::boxed::Box::new(
                move |#else_ui: &mut ::ui::UiContext<'_>| {
                    #(#else_inner)*
                    ::ui::hot::mount_flow_ir(
                        #else_ui,
                        &__ui_view_else_template_mount.borrow(),
                        &__ui_view_else_env,
                    )
                }
            ))
        })
    } else {
        quote!(::core::option::Option::None)
    };
    let else_mount_release = if let Some(else_node) = &flow.else_node {
        let else_ui = Ident::new("__ui_view_else_ui", Span::call_site());
        let else_node = expand_flow_root(else_node, &else_ui)?;
        let else_captures = capture_roots(else_node_ref(flow), None);
        let (else_outer, else_inner) = capture_bindings(&else_captures, "else");
        quote!({
            #(#else_outer)*
            ::core::option::Option::Some(::std::boxed::Box::new(
                move |#else_ui: &mut ::ui::UiContext<'_>| {
                    #(#else_inner)*
                    #else_node
                }
            ))
        })
    } else {
        quote!(::core::option::Option::None)
    };

    let else_setup = if let Some(else_node) = &flow.else_node {
        let else_ir = LitStr::new(&ui_view::encode(else_node), Span::call_site());
        let else_binds = expand_binds(else_node)?;
        let else_editor_refs = expand_editor_refs(else_node)?;
        let else_expression_values =
            expand_expression_value_specs(else_node, &[flow.cond.as_str()])?;
        let else_item_expression_accessors = quote!(::std::vec::Vec::new());
        let else_actions = expand_actions(else_node)?;
        let else_paths = flow_path_literals(else_node);
        let else_flows = expand_nested_flow_mounts(
            else_node,
            &Ident::new("__ui_view_else_ui", Span::call_site()),
        )?;
        let else_owner = Ident::new("__ui_view_else_owner_id", Span::call_site());
        let else_components = expand_nested_component_mounts(else_node, &else_owner)?;
        quote! {
            let __ui_view_else_template = ::std::rc::Rc::new(::std::cell::RefCell::new(
                ::ui::hot::decode_flow_template(#else_ir).expect("IR else válida"),
            ));
            let __ui_view_else_template_mount = ::std::rc::Rc::clone(&__ui_view_else_template);
            let __ui_view_else_nodes = ::ui::hot::FlowNodeRegistry::default();
            let __ui_view_else_owner_id = ::ui::hot::next_flow_owner_id();
            let __ui_view_else_env = ::ui::hot::FlowEnv::new(
                __ui_view_view_id, __ui_view_instance_id,
                __ui_view_else_owner_id, __ui_view_else_nodes.clone(),
                ::ui::hot::FlowEnvRegistrations {
                    binds: #else_binds,
                    expression_values: #else_expression_values,
                    item_expression_accessors: #else_item_expression_accessors,
                    item_image_source_accessors: ::std::vec::Vec::new(),
                    editor_refs: #else_editor_refs,
                    actions: #else_actions,
                    flows: ::std::vec![#(#else_flows),*],
                    components: ::std::vec![#(#else_components),*],
                },
            );
            let __ui_view_else_paths: ::std::collections::HashSet<&'static str> =
                [#(#else_paths),*].into_iter().collect();
        }
    } else {
        quote!()
    };
    let else_template_arg = if flow.else_node.is_some() {
        quote!(::core::option::Option::Some(__ui_view_else_template))
    } else {
        quote!(::core::option::Option::None)
    };
    let else_paths_arg = if flow.else_node.is_some() {
        quote!(::core::option::Option::Some(__ui_view_else_paths))
    } else {
        quote!(::core::option::Option::None)
    };
    let else_nodes_arg = if flow.else_node.is_some() {
        quote!(::core::option::Option::Some(__ui_view_else_nodes))
    } else {
        quote!(::core::option::Option::None)
    };
    Ok(quote!({
        let __ui_view_if_signal = #signal;
        #[cfg(debug_assertions)]
        {
        #(#then_outer)*
        let __ui_view_then_template = ::std::rc::Rc::new(::std::cell::RefCell::new(
            ::ui::hot::decode_flow_template(#then_ir).expect("IR then válida"),
        ));
        let __ui_view_then_template_mount = ::std::rc::Rc::clone(&__ui_view_then_template);
        let __ui_view_then_nodes = ::ui::hot::FlowNodeRegistry::default();
        let __ui_view_then_owner_id = ::ui::hot::next_flow_owner_id();
        let __ui_view_then_env = ::ui::hot::FlowEnv::new(
            __ui_view_view_id, __ui_view_instance_id,
            __ui_view_then_owner_id, __ui_view_then_nodes.clone(),
            ::ui::hot::FlowEnvRegistrations {
                binds: #then_binds,
                expression_values: #then_expression_values,
                item_expression_accessors: #then_item_expression_accessors,
                item_image_source_accessors: ::std::vec::Vec::new(),
                editor_refs: #then_editor_refs,
                actions: #then_actions,
                flows: ::std::vec![#(#then_flows),*],
                components: ::std::vec![#(#then_components),*],
            },
        );
        let __ui_view_then_paths: ::std::collections::HashSet<&'static str> =
            [#(#then_paths),*].into_iter().collect();
        #else_setup
        #dynamic_templates
        let (__ui_view_if_sentinel, __ui_view_if_handle) =
        ::ui::__view::mount_view_if_hot(
            #ui,
            &__ui_view_if_signal,
            __ui_view_then_template,
            __ui_view_then_nodes,
            __ui_view_then_paths,
            move |#then_ui: &mut ::ui::UiContext<'_>| {
                #(#then_inner)*
                ::ui::hot::mount_flow_ir(
                    #then_ui,
                    &__ui_view_then_template_mount.borrow(),
                    &__ui_view_then_env,
                )
            },
            #else_template_arg,
            #else_nodes_arg,
            #else_paths_arg,
            #else_mount_debug,
        );
        #flow_result
        }
        #[cfg(not(debug_assertions))]
        {
            #(#then_outer)*
            ::ui::__view::mount_view_if(
                #ui,
                &__ui_view_if_signal,
                move |#then_ui: &mut ::ui::UiContext<'_>| {
                    #(#then_inner)*
                    #then_node_release
                },
                #else_mount_release,
            )
        }
    }))
}

fn else_node_ref(flow: &IfNode) -> &ViewNode {
    flow.else_node.as_deref().expect("el bloque else existe")
}

fn expand_for(flow: &ForNode, ui: &Ident) -> Result<TokenStream, syn::Error> {
    expand_for_internal(flow, ui, true, None)
}

fn expand_for_internal(
    flow: &ForNode,
    ui: &Ident,
    register_handle: bool,
    dynamic_flow: Option<&Ident>,
) -> Result<TokenStream, syn::Error> {
    expand_for_internal_scoped(flow, ui, register_handle, dynamic_flow)
}

thread_local! {
    /// Nombre de cada `for` de la vista que se está expandiendo, por la
    /// dirección de su nodo: la IR no cambia durante la expansión.
    static LIST_NAMES: std::cell::RefCell<HashMap<*const ForNode, Option<String>>> =
        std::cell::RefCell::default();
}

/// Nombre de cada `for` de `view!`, para que dos listas hermanas no compartan
/// la identidad de sus filas.
///
/// Lo forman la `key` de la raíz de la vista, la `key` del contenedor, la
/// colección, la expresión de la clave y la `key` del cuerpo: solo lo que
/// escribe el autor, nunca la línea ni el orden. Mover una lista entre sus
/// hermanas lo conserva; cambiar de qué colección o con qué clave se llena lo
/// cambia, y su estado anterior se descarta.
///
/// Dos `for` que coinciden en todo, dentro del mismo cuerpo, quedan sin nombre:
/// no hay con qué saber cuál es cuál.
fn list_names(root: &ViewNode) -> HashMap<*const ForNode, Option<String>> {
    fn visit<'a>(region: &str, node: &'a ViewNode, found: &mut Vec<(String, &'a ForNode)>) {
        for child in &node.children {
            match child {
                ViewChild::Node(child) => visit(region, child, found),
                ViewChild::If(flow) => {
                    visit(region, &flow.then_node, found);
                    if let Some(node) = &flow.else_node {
                        visit(region, node, found);
                    }
                }
                ViewChild::For(flow) => found.push((list_name(region, &node.key, flow), flow)),
                ViewChild::Component { .. } => {}
            }
        }
    }
    let mut names = HashMap::new();
    // Cada cuerpo de `for` es otro ámbito: sus listas cuelgan de la fila.
    let mut regions = vec![root];
    while let Some(region) = regions.pop() {
        let mut found = Vec::new();
        visit(&region.key, region, &mut found);
        let mut uses = HashMap::<&str, usize>::new();
        for (name, _) in &found {
            *uses.entry(name).or_default() += 1;
        }
        for (name, flow) in &found {
            let unique = uses[name.as_str()] == 1;
            names.insert(std::ptr::from_ref(*flow), unique.then(|| name.clone()));
            regions.push(&flow.body);
        }
    }
    names
}

/// Las `key` van entre comillas y escapadas: dos nombres distintos no pueden
/// dar el mismo texto.
fn list_name(root: &str, container: &str, flow: &ForNode) -> String {
    let mut name = format!("{root:?}");
    if container != root {
        name.push_str(&format!(">{container:?}"));
    }
    let key = item_independent(&flow.key_expr, &flow.item);
    let (component, body) = match flow.body.key.strip_prefix("__ui_flow_component_root_") {
        Some(key) => ("*", key),
        None => ("", flow.body.key.as_str()),
    };
    name.push_str(&format!(" {}#{key} {component}{body:?}", flow.each));
    name
}

/// Cambiar el nombre de la variable del `for` no cambia la lista.
fn item_independent(source: &str, item: &str) -> String {
    fn rename(tokens: TokenStream, item: &str) -> TokenStream {
        let mut field = false;
        tokens
            .into_iter()
            .map(|token| {
                let renamed = match token {
                    TokenTree::Ident(ident) if ident == item && !field => {
                        TokenTree::Ident(Ident::new("_", ident.span()))
                    }
                    TokenTree::Group(group) => TokenTree::Group(proc_macro2::Group::new(
                        group.delimiter(),
                        rename(group.stream(), item),
                    )),
                    token => token,
                };
                field = matches!(&renamed, TokenTree::Punct(punct) if punct.as_char() == '.');
                renamed
            })
            .collect()
    }
    source.parse::<TokenStream>().map_or_else(
        |_| source.to_owned(),
        // Sin espacios que dependan de cómo los imprima el compilador.
        |tokens| compact(rename(tokens, item)),
    )
}

/// Texto de los tokens con un espacio solo entre palabras.
fn compact(tokens: TokenStream) -> String {
    fn append(tokens: TokenStream, out: &mut String) {
        for token in tokens {
            match token {
                TokenTree::Group(group) => {
                    let (open, close) = match group.delimiter() {
                        proc_macro2::Delimiter::Parenthesis => ("(", ")"),
                        proc_macro2::Delimiter::Brace => ("{", "}"),
                        proc_macro2::Delimiter::Bracket => ("[", "]"),
                        proc_macro2::Delimiter::None => ("", ""),
                    };
                    out.push_str(open);
                    append(group.stream(), out);
                    out.push_str(close);
                }
                TokenTree::Punct(punct) => out.push(punct.as_char()),
                word => {
                    if out.ends_with(|last: char| last.is_alphanumeric() || "_\"'".contains(last)) {
                        out.push(' ');
                    }
                    out.push_str(&word.to_string());
                }
            }
        }
    }
    let mut out = String::new();
    append(tokens, &mut out);
    out
}

fn expand_for_internal_scoped(
    flow: &ForNode,
    ui: &Ident,
    register_handle: bool,
    dynamic_flow: Option<&Ident>,
) -> Result<TokenStream, syn::Error> {
    let signal = path_tokens(&flow.each)?;
    let item = Ident::new(&flow.item, Span::call_site());
    let name = LIST_NAMES
        .with(|names| names.borrow().get(&std::ptr::from_ref(flow)).cloned())
        .ok_or_else(|| syn::Error::new(Span::call_site(), "view!: `for` sin registrar"))?;
    let name = match name {
        Some(name) => quote!(::core::option::Option::Some(#name)),
        None => quote!(::core::option::Option::None),
    };
    let key_expr: syn::Expr = syn::parse_str(&flow.key_expr).map_err(|error| {
        syn::Error::new(
            Span::call_site(),
            format!("expresión key inválida: {error}"),
        )
    })?;
    let body_ui = Ident::new("__ui_view_item_ui", Span::call_site());
    let body = expand_flow_root(&flow.body, &body_ui)?;
    let captures = capture_roots(&flow.body, Some(&flow.item));
    let (outer, inner) = capture_bindings(&captures, "item");
    let body_ir = LitStr::new(&ui_view::encode(&flow.body), Span::call_site());
    let binds = expand_binds(&flow.body)?;
    let editor_refs = expand_editor_refs(&flow.body)?;
    let expression_values = expand_expression_value_specs(&flow.body, &[flow.key_expr.as_str()])?;
    let item_expression_accessors =
        expand_item_expression_accessors(&flow.body, &flow.item, &flow.key_expr)?;
    let item_image_source_accessors = expand_item_image_source_accessors(&flow.body, &flow.item)?;
    let update_capture_declarations = captures.iter().map(|root| {
        let captured = Ident::new(
            &format!("__ui_view_item_update_capture_{root}"),
            Span::call_site(),
        );
        quote!(let #captured = #root.clone();)
    });
    let update_capture_restores = captures.iter().map(|root| {
        let captured = Ident::new(
            &format!("__ui_view_item_update_capture_{root}"),
            Span::call_site(),
        );
        quote!(let #root = #captured.clone();)
    });
    let actions = expand_actions(&flow.body)?;
    let nested_flows = expand_nested_flow_mounts(&flow.body, &body_ui)?;
    let flow_owner = Ident::new("__ui_view_flow_owner_id", Span::call_site());
    let nested_components = expand_nested_component_mounts(&flow.body, &flow_owner)?;
    let mut paths = Vec::new();
    collect_binds(&flow.body, &mut paths);
    collect_actions(&flow.body, &mut paths);
    collect_editor_ref_paths(&flow.body, &mut paths, true);
    let path_literals = paths
        .iter()
        .map(|path| LitStr::new(path, Span::call_site()));
    let flow_result = if register_handle {
        quote! {
            __ui_view_flows.push(__ui_view_flow_handle);
            __ui_view_flow_host
        }
    } else {
        quote!((__ui_view_flow_host, __ui_view_flow_handle))
    };
    let dynamic_template = dynamic_flow.map_or_else(
        || quote!(),
        |dynamic_flow| {
            quote! {
                if let ::ui::hot::ViewChild::For(__ui_view_live_for) = #dynamic_flow {
                    *__ui_view_flow_template.borrow_mut() = (*__ui_view_live_for.body).clone();
                }
            }
        },
    );
    Ok(quote!({
        let __ui_view_each_signal = #signal.clone();
        #(#outer)*
        #[cfg(debug_assertions)]
        {
            let __ui_view_flow_nodes = ::ui::hot::FlowNodeRegistry::default();
            let __ui_view_flow_nodes_for_rows = __ui_view_flow_nodes.clone();
            let __ui_view_flow_nodes_for_updates = __ui_view_flow_nodes.clone();
            #(#update_capture_declarations)*
            let __ui_view_flow_template = ::std::rc::Rc::new(::std::cell::RefCell::new(
                ::ui::hot::decode_flow_template(#body_ir)
                    .expect("IR de flujo emitida por view! válida"),
            ));
            let __ui_view_flow_paths: ::std::collections::HashSet<&'static str> =
                [#(#path_literals),*].into_iter().collect();
            #dynamic_template
            let __ui_view_flow_template_for_mount =
                ::std::rc::Rc::clone(&__ui_view_flow_template);
            let (__ui_view_flow_host, __ui_view_flow_handle) =
                ::ui::__view::mount_view_for_hot(
                    #ui,
                    #name,
                    &__ui_view_each_signal,
                    move |#item| (#key_expr).clone(),
                    __ui_view_flow_template,
                    __ui_view_flow_nodes,
                    __ui_view_flow_paths,
                    move |#body_ui: &mut ::ui::UiContext<'_>, #item| {
                        #(#inner)*
                        let __ui_view_flow_item_expression_accessors =
                            #item_expression_accessors;
                        let __ui_view_flow_item_image_source_accessors =
                            #item_image_source_accessors;
                        let __ui_view_flow_owner_id = ::ui::hot::next_flow_owner_id();
                        let __ui_view_flow_env = ::ui::hot::FlowEnv::new(
                            __ui_view_view_id,
                            __ui_view_instance_id,
                            __ui_view_flow_owner_id,
                            __ui_view_flow_nodes_for_rows.clone(),
                            ::ui::hot::FlowEnvRegistrations {
                                binds: #binds,
                                expression_values: #expression_values,
                                item_expression_accessors:
                                    __ui_view_flow_item_expression_accessors,
                                item_image_source_accessors:
                                    __ui_view_flow_item_image_source_accessors,
                                editor_refs: #editor_refs,
                                actions: #actions,
                                flows: ::std::vec![#(#nested_flows),*],
                                components: ::std::vec![#(#nested_components),*],
                            },
                        );
                        let __ui_view_flow_node =
                            __ui_view_flow_template_for_mount.borrow().clone();
                        ::ui::hot::mount_flow_ir(
                            #body_ui,
                            &__ui_view_flow_node,
                            &__ui_view_flow_env,
                        )
                    },
                    move |__ui_view_tree: &mut ::ui::__view::WidgetTree,
                          __ui_view_row: ::ui::__view::WidgetId,
                          #item: &_| {
                        #(#update_capture_restores)*
                        ::ui::hot::update_flow_expression_values(
                            __ui_view_tree,
                            &__ui_view_flow_nodes_for_updates,
                            __ui_view_row,
                            #item,
                        );
                    },
                );
            #flow_result
        }
        #[cfg(not(debug_assertions))]
        {
            ::ui::__view::mount_view_list(
                #ui,
                #name,
                &__ui_view_each_signal,
                move |#item| (#key_expr).clone(),
                move |#body_ui: &mut ::ui::UiContext<'_>, #item| {
                    #(#inner)*
                    #body
                },
            )
        }
    }))
}

fn capture_roots(node: &ViewNode, excluded: Option<&str>) -> Vec<Ident> {
    fn add_path(path: &str, excluded: Option<&str>, roots: &mut Vec<Ident>) {
        if let Some(root) = path.split('.').next()
            && root != excluded.unwrap_or("")
            && root != "ui"
            && !roots.iter().any(|existing| existing == root)
        {
            roots.push(Ident::new(root, Span::call_site()));
        }
    }
    fn visit(node: &ViewNode, excluded: Option<&str>, roots: &mut Vec<Ident>) {
        for (_, value) in &node.props {
            match value {
                Value::Bind(path) | Value::Action(path) => add_path(path, excluded, roots),
                Value::Expr(source) => {
                    let mut paths = Vec::new();
                    collect_expression_paths(source, &mut paths);
                    for path in paths {
                        add_path(&path, excluded, roots);
                    }
                }
                _ => {}
            }
        }
        for child in &node.children {
            match child {
                ViewChild::Node(node) => visit(node, excluded, roots),
                ViewChild::If(flow) => {
                    add_path(&flow.cond, excluded, roots);
                    visit(&flow.then_node, excluded, roots);
                    if let Some(node) = &flow.else_node {
                        visit(node, excluded, roots);
                    }
                }
                ViewChild::For(flow) => {
                    add_path(&flow.each, excluded, roots);
                    visit(&flow.body, Some(&flow.item), roots);
                }
                ViewChild::Component { props, .. } => {
                    for (_, value) in props {
                        if let Value::Expr(source) = value {
                            let mut paths = Vec::new();
                            collect_expression_paths(source, &mut paths);
                            for path in paths {
                                add_path(&path, excluded, roots);
                            }
                        }
                    }
                }
            }
        }
    }
    let mut roots = Vec::new();
    visit(node, excluded, &mut roots);
    roots
}

fn capture_bindings(roots: &[Ident], label: &str) -> (Vec<TokenStream>, Vec<TokenStream>) {
    let mut outer = Vec::new();
    let mut inner = Vec::new();
    for root in roots {
        let capture = Ident::new(
            &format!("__ui_view_{label}_capture_{root}"),
            Span::call_site(),
        );
        outer.push(quote!(let #capture = #root.clone();));
        inner.push(quote!(let #root = #capture.clone();));
    }
    (outer, inner)
}

fn capture_flow_roots(child: &ViewChild) -> Vec<Ident> {
    let mut roots = match child {
        ViewChild::If(flow) => {
            let mut roots = capture_roots(&flow.then_node, None);
            if let Some(node) = &flow.else_node {
                for root in capture_roots(node, None) {
                    if !roots.contains(&root) {
                        roots.push(root);
                    }
                }
            }
            roots
        }
        ViewChild::For(flow) => capture_roots(&flow.body, Some(&flow.item)),
        ViewChild::Node(_) => Vec::new(),
        ViewChild::Component { .. } => Vec::new(),
    };
    let extra = match child {
        ViewChild::If(flow) => vec![flow.cond.as_str()],
        ViewChild::For(flow) => vec![flow.each.as_str(), flow.key_expr.as_str()],
        ViewChild::Node(_) => Vec::new(),
        ViewChild::Component { .. } => Vec::new(),
    };
    for path in extra {
        if let Some(root) = path.split('.').next()
            && root != "ui"
            && !matches!(child, ViewChild::For(flow) if root == flow.item)
        {
            let root = Ident::new(root, Span::call_site());
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots
}

fn flow_path_literals(node: &ViewNode) -> Vec<LitStr> {
    fn visit(node: &ViewNode, paths: &mut Vec<String>) {
        for (_, value) in &node.props {
            let path = match value {
                Value::Bind(path) | Value::Action(path) | Value::EditorRef(path) => Some(path),
                _ => None,
            };
            if let Some(path) = path
                && !paths.contains(path)
            {
                paths.push(path.clone());
            }
        }
        for child in &node.children {
            match child {
                ViewChild::Node(node) => visit(node, paths),
                ViewChild::If(flow) => {
                    visit(&flow.then_node, paths);
                    if let Some(node) = &flow.else_node {
                        visit(node, paths);
                    }
                }
                ViewChild::For(flow) => visit(&flow.body, paths),
                ViewChild::Component { .. } => {}
            }
        }
    }
    let mut paths = Vec::new();
    visit(node, &mut paths);
    paths
        .iter()
        .map(|path| LitStr::new(path, Span::call_site()))
        .collect()
}

/// Emite los callbacks de los flujos que aparecen directamente en una
/// plantilla (también bajo contenedores normales). Sus cuerpos son las
/// expansiones hot habituales, de modo que conservan bindings y acciones
/// capturados para la fila/rama propietaria.
fn expand_nested_flow_mounts(node: &ViewNode, _ui: &Ident) -> Result<Vec<TokenStream>, syn::Error> {
    fn visit(node: &ViewNode, prefix: &str, out: &mut Vec<TokenStream>) -> Result<(), syn::Error> {
        for (index, child) in node.children.iter().enumerate() {
            let path = if prefix.is_empty() {
                index.to_string()
            } else {
                format!("{prefix}/{index}")
            };
            match child {
                ViewChild::Node(child) => visit(child, &path, out)?,
                ViewChild::If(flow) => {
                    let nested_ui = Ident::new("__ui_view_nested_ui", Span::call_site());
                    let nested_flow = Ident::new("__ui_view_nested_flow", Span::call_site());
                    let mount = expand_if_internal(flow, &nested_ui, false, Some(&nested_flow))?;
                    let captures = capture_flow_roots(child);
                    let capture_bindings = captures.iter().map(|root| {
                        let captured =
                            Ident::new(&format!("__ui_nested_capture_{root}"), Span::call_site());
                        quote!(let #captured = #root.clone();)
                    });
                    let restore_bindings = captures.iter().map(|root| {
                        let captured =
                            Ident::new(&format!("__ui_nested_capture_{root}"), Span::call_site());
                        quote!(let #root = #captured.clone();)
                    });
                    let path = LitStr::new(&out.len().to_string(), Span::call_site());
                    out.push(quote! {{
                        #(#capture_bindings)*
                        (#path, ::std::rc::Rc::new(::std::cell::RefCell::new(::std::boxed::Box::new(move |#nested_ui: &mut ::ui::UiContext<'_>, #nested_flow: &::ui::hot::ViewChild| {
                            #(#restore_bindings)*
                            #mount
                        }) as ::std::boxed::Box<dyn for<'a, 'b> ::core::ops::FnMut(&mut ::ui::UiContext<'a>, &'b ::ui::hot::ViewChild) -> (::ui::__view::WidgetId, ::ui::hot::FlowHandle)>)) as ::ui::hot::FlowMount)
                    }});
                }
                ViewChild::For(flow) => {
                    let nested_ui = Ident::new("__ui_view_nested_ui", Span::call_site());
                    let nested_flow = Ident::new("__ui_view_nested_flow", Span::call_site());
                    let mount = expand_for_internal(flow, &nested_ui, false, Some(&nested_flow))?;
                    let captures = capture_flow_roots(child);
                    let capture_bindings = captures.iter().map(|root| {
                        let captured =
                            Ident::new(&format!("__ui_nested_capture_{root}"), Span::call_site());
                        quote!(let #captured = #root.clone();)
                    });
                    let restore_bindings = captures.iter().map(|root| {
                        let captured =
                            Ident::new(&format!("__ui_nested_capture_{root}"), Span::call_site());
                        quote!(let #root = #captured.clone();)
                    });
                    let path = LitStr::new(&out.len().to_string(), Span::call_site());
                    out.push(quote! {{
                        #(#capture_bindings)*
                        (#path, ::std::rc::Rc::new(::std::cell::RefCell::new(::std::boxed::Box::new(move |#nested_ui: &mut ::ui::UiContext<'_>, #nested_flow: &::ui::hot::ViewChild| {
                            #(#restore_bindings)*
                            #mount
                        }) as ::std::boxed::Box<dyn for<'a, 'b> ::core::ops::FnMut(&mut ::ui::UiContext<'a>, &'b ::ui::hot::ViewChild) -> (::ui::__view::WidgetId, ::ui::hot::FlowHandle)>)) as ::ui::hot::FlowMount)
                    }});
                }
                ViewChild::Component { .. } => {}
            }
        }
        Ok(())
    }

    let mut out = Vec::new();
    visit(node, "", &mut out)?;
    Ok(out)
}

/// Montadores compilados para componentes ubicados en nodos de una plantilla
/// interpretada en debug. Los cierres conservan las expresiones Rust de props
/// (incluida la variable de fila) que no forman parte de la IR serializable.
fn expand_nested_component_mounts(
    node: &ViewNode,
    flow_owner: &Ident,
) -> Result<Vec<TokenStream>, syn::Error> {
    fn visit(
        node: &ViewNode,
        flow_owner: &Ident,
        out: &mut Vec<TokenStream>,
    ) -> Result<(), syn::Error> {
        for child in &node.children {
            match child {
                ViewChild::Node(child) => visit(child, flow_owner, out)?,
                ViewChild::Component {
                    name,
                    key,
                    props,
                    span,
                    prop_spans,
                } => {
                    let component_key = LitStr::new(key, Span::call_site());
                    let ui = Ident::new("__ui_view_component_ui", Span::call_site());
                    let captures = {
                        let mut roots = Vec::new();
                        for (_, value) in props {
                            if let Value::Expr(source) = value
                                && let Some(root) = source
                                    .trim()
                                    .split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                                    .find(|part| !part.is_empty())
                                && root != "ui"
                            {
                                let root = Ident::new(root, Span::call_site());
                                if !roots.contains(&root) {
                                    roots.push(root);
                                }
                            }
                        }
                        roots
                    };
                    let capture_bindings = captures.iter().map(|root| {
                        let captured = Ident::new(
                            &format!("__ui_component_capture_{root}"),
                            Span::call_site(),
                        );
                        quote!(let #captured = #root.clone();)
                    });
                    let restore_bindings = captures.iter().map(|root| {
                        let captured = Ident::new(
                            &format!("__ui_component_capture_{root}"),
                            Span::call_site(),
                        );
                        quote!(let #root = #captured.clone();)
                    });
                    let mount = expand_component_mount(
                        name,
                        key,
                        props,
                        Some(*span),
                        prop_spans,
                        &ui,
                        Some(flow_owner),
                    )?;
                    out.push(quote! {{
                        #(#capture_bindings)*
                        (#component_key.to_owned(), ::std::rc::Rc::new(::std::cell::RefCell::new(
                            ::std::boxed::Box::new(move |#ui: &mut ::ui::UiContext<'_>,
                                _component: &::ui::hot::ViewChild| {
                                    #(#restore_bindings)*
                                    #mount
                                }
                            ) as ::std::boxed::Box<dyn for<'a, 'b>
                                ::core::ops::FnMut(&mut ::ui::UiContext<'a>,
                                    &'b ::ui::hot::ViewChild) -> ::ui::__view::WidgetId>
                        )) as ::ui::hot::ComponentMount)
                    }});
                }
                ViewChild::If(_) | ViewChild::For(_) => {}
            }
        }
        Ok(())
    }

    let mut out = Vec::new();
    visit(node, flow_owner, &mut out)?;
    Ok(out)
}

fn invalid_prop(node: &ViewNode, prop: PropName) -> syn::Error {
    syn::Error::new(
        Span::call_site(),
        format!(
            "prop `{}` inesperada en {} ({:?})",
            prop.as_str(),
            node.kind.as_str(),
            node.key
        ),
    )
}

fn color_tokens(rgb: u32, alpha: f32) -> TokenStream {
    let alpha = LitFloat::new(&format!("{alpha:?}"), Span::call_site());
    quote!(::ui::__view::srgb_rgba_from_hex(#rgb, #alpha))
}

fn expression_tokens(source: &str) -> Result<TokenStream, syn::Error> {
    syn::parse_str::<syn::Expr>(source).map(|expression| quote!(#expression))
}

fn number_tokens(value: f64) -> TokenStream {
    if value.is_sign_negative() {
        let literal = LitFloat::new(&format!("{:?}", value.abs()), Span::call_site());
        quote!(-#literal)
    } else {
        let literal = LitFloat::new(&format!("{value:?}"), Span::call_site());
        quote!(#literal)
    }
}

fn path_tokens(path: &str) -> Result<TokenStream, syn::Error> {
    let mut segments = path.split('.');
    let first = segments.next().unwrap_or_default();
    if first.is_empty() {
        return Err(syn::Error::new(
            Span::call_site(),
            format!("ruta inválida `{path}`"),
        ));
    }
    let first = Ident::new(first, Span::call_site());
    let mut tokens = quote!(#first);
    for segment in segments {
        if segment.is_empty() {
            return Err(syn::Error::new(
                Span::call_site(),
                format!("ruta inválida `{path}`"),
            ));
        }
        let segment = Ident::new(segment, Span::call_site());
        tokens = quote!(#tokens.#segment);
    }
    Ok(tokens)
}

#[derive(Clone, Copy)]
enum ActionMode {
    Invoke,
    Enter,
    Backspace,
    Back,
}

fn action_closure(path: &str, mode: ActionMode) -> Result<TokenStream, syn::Error> {
    let expression = syn::parse_str::<syn::Expr>(path).map_err(|error| {
        syn::Error::new(
            Span::call_site(),
            format!("action inválida `{path}`: {error}"),
        )
    })?;
    let (target, method, function, arguments) = match expression {
        syn::Expr::Path(path_expr) if path_expr.qself.is_none() => {
            let mut segments = path_expr.path.segments.iter().collect::<Vec<_>>();
            let last = segments
                .pop()
                .ok_or_else(|| syn::Error::new(Span::call_site(), "ruta de action vacía"))?;
            if segments.is_empty() {
                let function = &last.ident;
                (None, None, Some(quote!(#function)), Vec::new())
            } else {
                let first = &segments[0].ident;
                let mut target = quote!(#first);
                for segment in segments.iter().skip(1) {
                    let next = &segment.ident;
                    target = quote!(#target.#next);
                }
                (Some(target), Some(last.ident.clone()), None, Vec::new())
            }
        }
        syn::Expr::Field(field) => {
            let syn::Member::Named(method) = field.member else {
                return Err(syn::Error::new(
                    Span::call_site(),
                    "action(...) requiere un nombre de método",
                ));
            };
            let receiver = field.base;
            (Some(quote!(#receiver)), Some(method), None, Vec::new())
        }
        syn::Expr::MethodCall(call) => {
            let receiver = call.receiver;
            (
                Some(quote!(#receiver)),
                Some(call.method),
                None,
                call.args.into_iter().collect(),
            )
        }
        syn::Expr::Call(call) => {
            let syn::Expr::Path(function) = *call.func else {
                return Err(syn::Error::new(
                    Span::call_site(),
                    "action(...) solo admite llamadas a una ruta",
                ));
            };
            (
                None,
                None,
                Some(quote!(#function)),
                call.args.into_iter().collect(),
            )
        }
        _ => {
            return Err(syn::Error::new(
                Span::call_site(),
                "action(...) debe ser una ruta o una llamada a método",
            ));
        }
    };
    let mut captured_args = Vec::with_capacity(arguments.len());
    let mut argument_names = Vec::with_capacity(arguments.len());
    for (index, argument) in arguments.iter().enumerate() {
        let name = Ident::new(&format!("__ui_view_action_arg_{index}"), Span::call_site());
        captured_args.push(quote!(let #name = (#argument).clone();));
        argument_names.push(name);
    }
    let method_call = if let Some(method) = method {
        match mode {
            ActionMode::Invoke => quote!(__ui_view_target.#method(#(#argument_names.clone()),*)),
            ActionMode::Enter => {
                quote!(__ui_view_target.#method(#(#argument_names.clone(),)* __snapshot))
            }
            ActionMode::Backspace => {
                quote!(__ui_view_target.#method(#(#argument_names.clone(),)* __snapshot))
            }
            ActionMode::Back => quote!(__ui_view_target.#method(#(#argument_names.clone()),*)),
        }
    } else {
        let function = function.expect("las llamadas libres tienen ruta");
        match mode {
            ActionMode::Invoke => quote!(#function(#(#argument_names.clone()),*)),
            ActionMode::Enter => quote!(#function(#(#argument_names.clone(),)* __snapshot)),
            ActionMode::Backspace => quote!(#function(#(#argument_names.clone(),)* __snapshot)),
            ActionMode::Back => quote!(#function(#(#argument_names.clone()),*)),
        }
    };
    let closure = match mode {
        ActionMode::Invoke => quote!({
            #(#captured_args)*
            move || #method_call
        }),
        ActionMode::Enter => quote!({
            #(#captured_args)*
            move |__snapshot: &::ui::TextEditSnapshot| #method_call
        }),
        ActionMode::Backspace => quote!({
            #(#captured_args)*
            move |__snapshot: &::ui::TextEditSnapshot| {
                let _ = #method_call;
            }
        }),
        ActionMode::Back => quote!({
            #(#captured_args)*
            move || -> bool { #method_call }
        }),
    };
    if let Some(target) = target {
        Ok(quote!({
            let __ui_view_target = (#target).clone();
            #closure
        }))
    } else {
        Ok(closure)
    }
}
