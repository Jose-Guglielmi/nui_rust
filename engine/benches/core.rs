//! Benches BASE del core (layout + escena) — fase "medir antes de optimizar".
//!
//! NÚMEROS BASE, no optimización: miden el comportamiento ACTUAL del
//! [`WidgetTree`] para poder evaluar después dos optimizaciones planeadas:
//!
//! * **(a) early-return por igualdad en `set_style`**: hoy re-aplicar el
//!   MISMO estilo limpia la cache de taffy del nodo y su cadena y sube
//!   `layout_dirty`, forzando re-layout completo. Los benches
//!   `set_style_identical_then_layout` (caso idéntico) y
//!   `set_style_one_leaf_then_layout` (caso cambio real) dan el par que
//!   cuantifica cuánto ahorraría el early-return.
//! * **(b) eliminar re-alocación de spans de texto y el O(n²) de
//!   `push_clipped_text_spans`** (el `start` se calcula hoy sumando los
//!   glifos de TODOS los spans previos por llamada): los benches
//!   `build_scene_after_scroll` y `text_heavy_scene` dan la línea base de
//!   re-empaquetado de escena con texto.
//!
//! # Qué mide cada escenario
//!
//! * `layout_cold_1000_nodes` / `layout_warm_no_change`: el MODELO total
//!   (`NODE_COUNT` = 1 raíz + 10 secciones + 200 filas + 1000 hojas = 1211
//!   nodos) y el coste de layout frío / tibio. No construyen escena.
//! * `set_style_*`: el MISMO modelo total; coste del re-layout tras
//!   `set_style`.
//! * `build_scene_full`: modelo total → TODOS los rects pintables
//!   (`SOLID_NODE_COUNT` = 10 secciones + 1000 hojas = 1010; la raíz y las
//!   filas son `Paint::None`). Sin scroll no hay clip ⇒ sin culling.
//! * `build_scene_after_scroll`: mismo modelo con offset 50. El VIEWPORT
//!   (1200×800) deja visibles ~63 filas completas (315 hojas) y 4 secciones;
//!   los rects Solid fuera del clip del viewport — ampliado por
//!   `PAINT_CULL_MARGIN` — no se emiten. El total emitido se calcula en el
//!   propio bench como «rects Solid que intersectan ese clip + thumbs del
//!   indicador nativo» (ver aserción).
//! * `text_heavy_scene`: 200 labels en 4 columnas, con runs de texto no
//!   vacíos; mide el empaquetado de spans.
//!
//! Todo es headless/sin GPU: el texto se mide con el `TextSystem` del propio
//! árbol (fontique/parley escanean las fuentes del sistema, igual que en los
//! tests de `tree.rs`). Setup FUERA del bucle medido; `black_box` en inputs
//! y resultados para que el optimizador no elimine el trabajo.
//!
//! # Gate por target (Android)
//!
//! `criterion` solo es dev-dependency en `cfg(not(target_os = "android"))`
//! (ver `engine/Cargo.toml`), así que en Android este binario NO puede
//! referenciar criterion. Cargo exige, aún así, un `fn main` en todo target
//! binario, por lo que:
//!
//! * **Host**: `main` delega en `bench::benches()`, la función que genera
//!   `criterion_group!` (en criterion 0.5 ese macro expande a un
//!   `pub fn $(name)()` que construye `Criterion::default().configure_from_args()`
//!   y llama a cada bench — exactamente lo que hacía `criterion_main!`, que se
//!   limita a invocar esos fns de grupo desde el `main`). Llamamos a la
//!   función de grupo a mano porque `criterion_main!` definiría un `fn main`
//!   dentro del módulo, inaccesible desde fuera.
//! * **Android**: `main` es una función vacía y el `mod bench` entero
//!   desaparece con `#[cfg]`: no se compila nada de criterion.

#[cfg(not(target_os = "android"))]
fn main() {
    bench::benches();
}

/// Stub vacío para el binario de Android (sin criterion ni benches).
#[cfg(target_os = "android")]
fn main() {}

/// Todos los benches viven aquí para poder excluirlos por completo en Android
/// sin depender de un inner attribute de archivo (`#![cfg(...)]` cubriría el
/// `main` del stub y rompería el link del binario).
#[cfg(not(target_os = "android"))]
mod bench {
    use criterion::{Criterion, black_box, criterion_group};

    use engine::scene::{Scene, intersect_clips};
    use engine::taffy::style_helpers::{length, zero};
    use engine::taffy::{FlexDirection, LengthPercentageAuto, Rect, Size, Style};
    use engine::tree::{Paint, WidgetId, WidgetTree};

    /// Viewport lógica de los benches (la que consume `compute_layout`).
    const VIEWPORT: Size<f32> = Size {
        width: 1200.0,
        height: 800.0,
    };

    /// Forma del árbol de layout/escena (ver [`build_bench_tree`]): raíz →
    /// 10 secciones → 20 filas por sección → 5 hojas por fila.
    const SECTIONS: usize = 10;
    const ROWS_PER_SECTION: usize = 20;
    const LEAVES_PER_ROW: usize = 5;

    /// Modelo total: 1 raíz + 10 secciones + 200 filas + 1000 hojas = 1211.
    const NODE_COUNT: usize =
        1 + SECTIONS + SECTIONS * ROWS_PER_SECTION + SECTIONS * ROWS_PER_SECTION * LEAVES_PER_ROW;

    /// Rects pintables del árbol completo SIN scroll/culling: solo emiten
    /// rects los nodos `Paint::Solid` (secciones + hojas); raíz y filas son
    /// `Paint::None` y no tienen borde ⇒ 10 + 200·5 = 1010.
    const SOLID_NODE_COUNT: usize = SECTIONS + SECTIONS * ROWS_PER_SECTION * LEAVES_PER_ROW;

    /// Espejo del margen de culling de paint de `WidgetTree::PAINT_CULL_MARGIN`
    /// (`engine/src/tree.rs:11277`). Es privado del engine y este bench no
    /// puede importarlo: mantened ambos valores sincronizados junto con la
    /// poda de `emit_widget`. Riesgo aceptado: si divergen, la aserción de
    /// igualdad de `build_scene_after_scroll` falla.
    const PAINT_CULL_MARGIN: f32 = 2.0;

    /// Padding uniforme en px (`Rect<LengthPercentage>` directo: los helpers de
    /// `padding`/`margin` no existen como funciones en taffy 0.15).
    fn pad_px(all: f32) -> Rect<engine::taffy::LengthPercentage> {
        Rect {
            left: length(all),
            right: length(all),
            top: length(all),
            bottom: length(all),
        }
    }

    /// Margen uniforme en px: `margin` usa `Rect<LengthPercentageAuto>` en taffy
    /// 0.15, mientras que `pad_px` devuelve `Rect<LengthPercentage>` (válido solo
    /// para `padding`). `length` es genérico sobre `FromLength`, así que infiere
    /// el tipo correcto a partir del retorno.
    fn margin_px(all: f32) -> Rect<LengthPercentageAuto> {
        Rect {
            left: length(all),
            right: length(all),
            top: length(all),
            bottom: length(all),
        }
    }

    /// ¿El bounds `[x, y, ancho, alto]`, expandido por `margin`, intersecta
    /// `clip`? Misma comparación que
    /// `WidgetTree::clip_intersects_paint_bounds` para geometría finita y un
    /// clip no vacío.
    ///
    /// Refleja la poda de `emit_widget` de `engine/src/tree.rs` (mismo margen
    /// y misma comparación). Si cambia allí, actualizad este espejo y
    /// [`PAINT_CULL_MARGIN`] a la vez: el riesgo aceptado de divergir es que
    /// la aserción de igualdad de `build_scene_after_scroll` falle.
    fn paint_intersects_clip(bounds: [f32; 4], margin: f32, clip: [f32; 4]) -> bool {
        let [x, y, width, height] = bounds;
        let [clip_x, clip_y, clip_width, clip_height] = clip;
        let right = x + width;
        let bottom = y + height;
        let clip_right = clip_x + clip_width;
        let clip_bottom = clip_y + clip_height;
        x - margin < clip_right
            && right + margin > clip_x
            && y - margin < clip_bottom
            && bottom + margin > clip_y
    }

    /// DFS con la MISMA geometría de paint que `WidgetTree::build_scene`
    /// (origen acumulado + traslado por `scroll_offset` + clip del content box
    /// del scroller) para recoger los bounds de los nodos `Paint::Solid`, que
    /// son los únicos que emiten rect en estos árboles (raíz y filas son
    /// `Paint::None`). Se usa para derivar el número esperado de rects, no
    /// para medir.
    ///
    /// Es un espejo de la poda de `emit_widget` en `engine/src/tree.rs`; debe
    /// actualizarse junto con ella. Riesgo aceptado: una divergencia hace
    /// fallar la aserción de igualdad de `build_scene_after_scroll`.
    fn collect_solid_bounds(
        tree: &WidgetTree,
        id: WidgetId,
        origin: [f32; 2],
        clip: Option<[f32; 4]>,
        out: &mut Vec<[f32; 4]>,
    ) {
        if matches!(clip, Some([_, _, width, height]) if width <= 0.0 || height <= 0.0) {
            return;
        }
        let Some(layout) = tree.layout(id) else {
            return;
        };
        let absolute = [origin[0] + layout.location.x, origin[1] + layout.location.y];
        if matches!(tree.paint(id), Paint::Solid { .. }) {
            out.push([
                absolute[0],
                absolute[1],
                layout.size.width,
                layout.size.height,
            ]);
        }
        let (child_origin, child_clip) = if tree.scrollable(id) {
            let offset = tree.scroll_offset(id);
            let content_box = [
                absolute[0] + layout.border.left + layout.padding.left,
                absolute[1] + layout.border.top + layout.padding.top,
                layout.content_box_width().max(0.0),
                layout.content_box_height().max(0.0),
            ];
            (
                [absolute[0] - offset[0], absolute[1] - offset[1]],
                intersect_clips(clip, Some(content_box)),
            )
        } else {
            (absolute, clip)
        };
        for &child in tree.children(id) {
            collect_solid_bounds(tree, child, child_origin, child_clip, out);
        }
    }

    /// Árbol auxiliar con los ids que consumen los benches: raíz, un nodo MEDIO
    /// (para el bench de `set_style`) y una hoja (para el bench de cambio real).
    struct BenchTree {
        tree: WidgetTree,
        root: WidgetId,
        mid: WidgetId,
        leaf: WidgetId,
    }

    /// Árbol de `NODE_COUNT` (1211) nodos con estilos variados
    /// (padding/margin/flex): raíz columna → 10 secciones → 20 filas → 5 hojas.
    /// Estilo de hoja rota por índice para que taffy no sirva TODO desde una
    /// sola forma de cache. La versión scrolleable
    /// ([`build_scroll_tree`]) es EL MISMO árbol con la raíz marcada
    /// scrolleable: el bench de scroll debe medir un rebuild de escena del
    /// MISMO tamaño que el bench de layout, no un árbol diminuto.
    fn build_layout_tree() -> BenchTree {
        build_bench_tree(false)
    }

    /// Mismo árbol de `NODE_COUNT` nodos que [`build_layout_tree`] pero con la
    /// raíz SCROLLEABLE (`set_scrollable`): contenido total ≫ viewport
    /// (columna de 1000 hojas), así que un offset de 50 px se aplica sin
    /// clamp y cada `set_scroll_offset` es un cambio efectivo solo-de-paint.
    fn build_scroll_tree() -> BenchTree {
        build_bench_tree(true)
    }

    /// Constructor compartido de los dos árboles de `NODE_COUNT` nodos (ver
    /// [`build_layout_tree`]); `scrollable_root` marca la raíz como
    /// contenedor scrolleable ANTES del layout (el flag sube `layout_dirty`,
    /// que el `compute_layout` posterior consume de todos modos). Las
    /// constantes `SECTIONS`/`ROWS_PER_SECTION`/`LEAVES_PER_ROW` son la ÚNICA
    /// fuente de la forma, de modo que `NODE_COUNT` y `SOLID_NODE_COUNT` se
    /// derivan de la misma geometría que se construye aquí.
    fn build_bench_tree(scrollable_root: bool) -> BenchTree {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        if scrollable_root {
            tree.set_scrollable(root, true);
        }

        let mut mid = root;
        let mut leaf = root;
        let mut global_leaf = 0usize;
        let mut rows_seen = 0usize;

        for section in 0..SECTIONS {
            let sec = tree.create_widget(
                Some(root),
                Style {
                    flex_direction: FlexDirection::Column,
                    padding: pad_px(8.0 + (section % 4) as f32),
                    ..Style::default()
                },
                Paint::Solid {
                    color: [0.9, 0.9, 0.9, 1.0],
                },
            );
            tree.set_corner_radius(sec, 4.0);
            for _row in 0..ROWS_PER_SECTION {
                let r = tree.create_widget(
                    Some(sec),
                    Style {
                        flex_direction: FlexDirection::Row,
                        margin: margin_px(2.0),
                        gap: Size {
                            width: length(4.0),
                            height: zero(),
                        },
                        ..Style::default()
                    },
                    Paint::None,
                );
                rows_seen += 1;
                // Nodo MEDIO del árbol: la fila #100 de 200 (para el bench de
                // `set_style`).
                if rows_seen == (SECTIONS * ROWS_PER_SECTION) / 2 {
                    mid = r;
                }
                for col in 0..LEAVES_PER_ROW {
                    let style = match global_leaf % 3 {
                        0 => Style {
                            padding: pad_px(4.0),
                            ..Style::default()
                        },
                        1 => Style {
                            margin: margin_px(2.0),
                            flex_grow: 1.0,
                            ..Style::default()
                        },
                        _ => Style {
                            flex_grow: 1.0,
                            padding: Rect {
                                left: zero(),
                                right: zero(),
                                top: length(2.0),
                                bottom: length(2.0),
                            },
                            ..Style::default()
                        },
                    };
                    let l = tree.create_widget(
                        Some(r),
                        style,
                        Paint::Solid {
                            color: [0.2, 0.4, 0.8, 1.0],
                        },
                    );
                    tree.set_corner_radius(l, 2.0);
                    if rows_seen == 1 && col == 0 {
                        leaf = l;
                    }
                    global_leaf += 1;
                }
            }
        }

        BenchTree {
            tree,
            root,
            mid,
            leaf,
        }
    }

    /// Árbol con ~200 labels de texto: 4 columnas × 50 labels. Es la línea base
    /// del camino de spans de texto (`push_clipped_text_spans`): una escena con
    /// muchos runs intercalados con rects es justo el caso donde el O(n²) del
    /// `start` acumulado y las re-alocaciones de `Vec<SceneGlyph>` duelen.
    fn build_text_tree() -> BenchTree {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        for _ in 0..4 {
            let col = tree.create_widget(
                Some(root),
                Style {
                    flex_direction: FlexDirection::Column,
                    padding: pad_px(6.0),
                    gap: Size {
                        width: zero(),
                        height: length(4.0),
                    },
                    ..Style::default()
                },
                Paint::None,
            );
            for i in 0..50 {
                let label = tree.create_widget(
                    Some(col),
                    Style::default(),
                    Paint::Text {
                        content: format!(
                            "Etiqueta de prueba {i} con algo de contenido para el shaping."
                        ),
                        font_size: 16.0,
                        color: [0.1, 0.1, 0.1, 1.0],
                        family: None,
                        weight: None,
                    },
                );
                let _ = label;
            }
        }
        BenchTree {
            tree,
            root,
            mid: root,
            leaf: root,
        }
    }

    // ----------------------------------------------------------------------
    // 1. Layout FRÍO: árbol nuevo de `NODE_COUNT` (1211) nodos +
    //    `compute_layout` completo. Incluye la construcción del árbol dentro
    //    de la medición a propósito: "frío" es exactamente eso (no hay estado
    //    pre-construido que reutilizar sin contaminar la medición con un
    //    layout previo). La validación del modelo va FUERA del bucle.
    // ----------------------------------------------------------------------
    fn layout_cold_1000_nodes(c: &mut Criterion) {
        assert_eq!(
            build_layout_tree().tree.len(),
            NODE_COUNT,
            "el árbol de layout debe tener 1 raíz + {SECTIONS} secciones + \
             {ROWS_PER_SECTION} filas/sección + {LEAVES_PER_ROW} hojas/fila = {NODE_COUNT} nodos"
        );
        c.bench_function("layout_cold_1000_nodes", |b| {
            b.iter(|| {
                let mut bench = build_layout_tree();
                let ran = bench.tree.compute_layout(bench.root, black_box(VIEWPORT));
                black_box(ran);
                black_box(bench.tree.layout(bench.root).map(|l| l.size));
            })
        });
    }

    // ----------------------------------------------------------------------
    // 2. Layout TIBIO: re-llamar `compute_layout` con la MISMA viewport sin
    //    mutar nada (`needs_layout` sería false, pero el bench mide el camino
    //    completo del API, incluida la revisita de caches de taffy). La
    //    diferencia contra el frío es el coste de la cache.
    // ----------------------------------------------------------------------
    fn layout_warm_no_change(c: &mut Criterion) {
        let mut bench = build_layout_tree();
        assert_eq!(
            bench.tree.len(),
            NODE_COUNT,
            "el árbol de layout debe tener {NODE_COUNT} nodos"
        );
        bench.tree.compute_layout(bench.root, VIEWPORT);
        c.bench_function("layout_warm_no_change", |b| {
            b.iter(|| {
                black_box(bench.tree.compute_layout(bench.root, black_box(VIEWPORT)));
            })
        });
    }

    // ----------------------------------------------------------------------
    // 3. `set_style` IDÉNTICO + layout: re-aplicar el MISMO estilo (clon de la
    //    igualdad exacta) a un nodo medio del árbol y re-layoutar. Es EL número
    //    base de la optimización (a): hoy el `set_style` idéntico limpia la
    //    cache del nodo y su cadena y sube `layout_dirty` → re-layout casi
    //    completo; con early-return por igualdad debería caer al coste del
    //    warm.
    // ----------------------------------------------------------------------
    fn set_style_identical_then_layout(c: &mut Criterion) {
        let mut bench = build_layout_tree();
        bench.tree.compute_layout(bench.root, VIEWPORT);
        let identical = bench.tree.style(bench.mid).clone();
        c.bench_function("set_style_identical_then_layout", |b| {
            b.iter(|| {
                bench
                    .tree
                    .set_style(bench.mid, black_box(identical.clone()));
                black_box(bench.tree.compute_layout(bench.root, black_box(VIEWPORT)));
            })
        });
    }

    // ----------------------------------------------------------------------
    // 4. `set_style` REAL (un padding nuevo en UNA hoja) + layout: caso de
    //    cambio efectivo; muestra la LOCALIDAD de la invalidación actual (la
    //    cache de la hoja y su cadena se limpia, el resto del árbol puede
    //    servirse de cache). Es el piso que la optimización (a) NO debe tocar.
    // ----------------------------------------------------------------------
    fn set_style_one_leaf_then_layout(c: &mut Criterion) {
        let mut bench = build_layout_tree();
        bench.tree.compute_layout(bench.root, VIEWPORT);
        let original = bench.tree.style(bench.leaf).clone();
        let modified = Style {
            padding: pad_px(9.0),
            ..bench.tree.style(bench.leaf).clone()
        };
        let mut toggle = false;
        c.bench_function("set_style_one_leaf_then_layout", |b| {
            b.iter(|| {
                toggle = !toggle;
                let style = if toggle {
                    modified.clone()
                } else {
                    original.clone()
                };
                bench.tree.set_style(bench.leaf, black_box(style));
                black_box(bench.tree.compute_layout(bench.root, black_box(VIEWPORT)));
            })
        });
    }

    // ----------------------------------------------------------------------
    // 5. `build_scene` COMPLETO del árbol de `NODE_COUNT` (1211) nodos tras
    //    layout limpio: mide el DFS de emisión (rects) sin scroll ni texto.
    //    Referencia para comparar cuánto cuesta el empaquetado de escena
    //    contra el layout. Sin clip no se culla nada ⇒ se emite 1 rect por
    //    nodo `Paint::Solid` (`SOLID_NODE_COUNT` = 1010); la validación va
    //    FUERA del bucle medido.
    // ----------------------------------------------------------------------
    fn build_scene_full(c: &mut Criterion) {
        let mut bench = build_layout_tree();
        bench.tree.compute_layout(bench.root, VIEWPORT);
        let mut scene = Scene::new();
        bench.tree.build_scene(&mut scene);
        assert_eq!(
            scene.len(),
            SOLID_NODE_COUNT,
            "la escena completa debe emitir un rect por nodo Solid \
             ({SECTIONS} secciones + {SECTIONS}·{ROWS_PER_SECTION}·{LEAVES_PER_ROW} hojas = \
             {SOLID_NODE_COUNT}); raíz y filas son Paint::None"
        );
        c.bench_function("build_scene_full", |b| {
            b.iter(|| {
                bench.tree.build_scene(&mut scene);
                black_box(scene.revision());
                black_box(scene.len());
            })
        });
    }

    // ----------------------------------------------------------------------
    // 6. `build_scene` tras SCROLL: marcar SOLO paint-dirty (el offset con
    //    cambio efectivo sube `paint_dirty`, NO `layout_dirty` — mirar los
    //    tests de scroll de tree.rs) y re-empaquetar la escena COMPLETA.
    //
    //    QUÉ ESTABA MAL (baseline ⚠️ 342 ns): el árbol medido era DIMINUTO
    //    — raíz scrolleable + 40 hijos fijos = 41 nodos — así que el "DFS
    //    de escena" real eran ~41 visitas y 40 rects: 342 ns es de hecho lo
    //    que cuesta eso, y el número no decía nada sobre una escena de UI
    //    real (que hoy es ~1200 nodos). No era un early-out de `build_scene`
    //    (ese método SIEMPRE hace `clear` + DFS; el early-out vive en el
    //    llamador vía `needs_scene`) ni trabajo muerto del `black_box`
    //    (el offset alternado 0↔50 garantizaba cambio efectivo y
    //    `set_scroll_offset` devolvía el offset aplicado — este API devuelve
    //    `[f32; 2]` clamped, no bool). El FIX es medir el MISMO árbol de
    //    `NODE_COUNT` (1211) nodos que `build_layout_tree` con la raíz
    //    scrolleable. La raíz scrolleable ⇒ todos los tramos van con clip ⇒
    //    los tramos no se fusionan entre contenedores: línea base para la
    //    optimización (b) de spans.
    //
    //    La validación va UNA vez FUERA del bucle y se deriva de la geometría
    //    real del árbol (nunca de un 320 hardcodeado):
    //    * el offset pedido se aplica EXACTO (sin clamp),
    //    * emitidos == nodos Solid que intersectan el viewport ampliado por
    //      `PAINT_CULL_MARGIN` + thumbs del indicador nativo,
    //    * todo rect emitido intersecta ese viewport ampliado (el culling no
    //      deja rects completamente fuera),
    //    * emitidos < total Solid del árbol sin scroll/culling,
    //    * la escena con offset 0 difiere de la de offset 50.
    // ----------------------------------------------------------------------
    fn build_scene_after_scroll(c: &mut Criterion) {
        let mut bench = build_scroll_tree();
        bench.tree.compute_layout(bench.root, VIEWPORT);

        // Escena de referencia SIN scroll (offset inicial 0), para comprobar
        // que el resultado con offset 50 es distinto (clip/posición).
        let mut scene_zero = Scene::new();
        bench.tree.build_scene(&mut scene_zero);

        let applied = bench.tree.set_scroll_offset(bench.root, [0.0, 50.0]);
        assert_eq!(
            applied,
            [0.0, 50.0],
            "el scroll de 50 px debe aplicarse sin clamp (contenido ≫ viewport)"
        );
        let mut scene = Scene::new();
        bench.tree.build_scene(&mut scene);

        // Clip del viewport = content box de la raíz scrolleable (1200×800),
        // derivado del layout real (no hardcodeado).
        let root_layout = bench.tree.layout(bench.root).expect("layout de la raíz");
        let viewport_clip = [
            root_layout.location.x,
            root_layout.location.y,
            root_layout.content_box_width(),
            root_layout.content_box_height(),
        ];

        // Bounds de TODOS los nodos Solid del árbol (sin culling), con la
        // misma geometría de scroll/clip que `build_scene`.
        let mut solid_bounds = Vec::new();
        collect_solid_bounds(&bench.tree, bench.root, [0.0, 0.0], None, &mut solid_bounds);

        // Esperado = Solid que intersectan el viewport ampliado + un thumb por
        // eje desplazable (el indicador nativo se emite DESPUÉS del contenido
        // y no pasa por el culling de rects; ver tree.rs:11613-11630).
        let visible_solid = solid_bounds
            .iter()
            .filter(|bounds| paint_intersects_clip(**bounds, PAINT_CULL_MARGIN, viewport_clip))
            .count();
        let indicator_thumbs = bench
            .tree
            .scroll_max(bench.root)
            .iter()
            .filter(|max| max.is_finite() && **max > 0.0)
            .count();
        let expected_emitted = visible_solid + indicator_thumbs;
        assert_eq!(
            scene.len(),
            expected_emitted,
            "con offset 50 deben emitirse {visible_solid} rects Solid visibles + \
             {indicator_thumbs} thumb(s) del indicador = {expected_emitted}"
        );
        assert!(
            scene.len() < solid_bounds.len(),
            "el culling debe emitir menos rects que el árbol completo sin scroll \
             ({} < {})",
            scene.len(),
            solid_bounds.len()
        );
        for (index, rect) in scene.rects().iter().enumerate() {
            let bounds = [
                rect.position[0],
                rect.position[1],
                rect.size[0],
                rect.size[1],
            ];
            assert!(
                paint_intersects_clip(bounds, PAINT_CULL_MARGIN, viewport_clip),
                "el rect emitido #{index} {bounds:?} no intersecta el viewport \
                 {viewport_clip:?} ampliado por {PAINT_CULL_MARGIN}"
            );
        }
        assert!(
            scene_zero.rects() != scene.rects(),
            "la escena con offset 0 debe diferir de la de offset 50"
        );

        let mut scrolled_down = false;
        c.bench_function("build_scene_after_scroll", |b| {
            b.iter(|| {
                // Offset alternado 0 ↔ 50: garantiza cambio EFECTIVO en cada
                // iteración (el API es no-op si el offset no difiere) y una
                // escena resultante DISTINTA en cada frame (clip/posición).
                scrolled_down = !scrolled_down;
                let offset = if scrolled_down {
                    [0.0, 50.0]
                } else {
                    [0.0, 0.0]
                };
                black_box(bench.tree.set_scroll_offset(bench.root, offset));
                bench.tree.build_scene(&mut scene);
                black_box(scene.revision());
                // Mantener vivo el TRABAJO de la escena (rects + tramos),
                // no solo la revisión: es lo que el renderer consumiría.
                black_box(scene.len());
                black_box(scene.spans().len());
            })
        });
    }

    // ----------------------------------------------------------------------
    // 7. Escena TEXTO-PESADA (~200 labels): layout + `build_scene` del árbol de
    //    texto. La primera iteración shapea con parley; las siguientes sirven
    //    el layout de texto cacheado por fingerprint, así que el número de
    //    estado establ mide el EMPAQUETADO de spans de texto (emisión DFS +
    //    `push_clipped_text_spans`): línea base de la optimización (b).
    // ----------------------------------------------------------------------
    fn text_heavy_scene(c: &mut Criterion) {
        let mut bench = build_text_tree();
        bench.tree.compute_layout(bench.root, VIEWPORT);
        let mut scene = Scene::new();
        bench.tree.build_scene(&mut scene);
        assert!(
            scene
                .text_spans()
                .iter()
                .any(|span| !span.glyphs.is_empty()),
            "el árbol de texto debe producir al menos un span con glifos no vacíos \
             (spans={})",
            scene.text_spans().len()
        );
        c.bench_function("text_heavy_scene", |b| {
            b.iter(|| {
                black_box(bench.tree.compute_layout(bench.root, black_box(VIEWPORT)));
                bench.tree.build_scene(&mut scene);
                black_box(scene.revision());
                black_box(scene.text_spans().len());
            })
        });
    }

    // Genera `pub fn benches()`: en criterion 0.5 este macro expande a la
    // construcción de `Criterion::default().configure_from_args()` más la
    // llamada a cada bench — el equivalente exacto de lo que hacía
    // `criterion_main!(benches)`, pero invocable desde el `main` de fuera del
    // módulo (`mod bench` no expone el `main` que `criterion_main!` generaría).
    criterion_group!(
        benches,
        layout_cold_1000_nodes,
        layout_warm_no_change,
        set_style_identical_then_layout,
        set_style_one_leaf_then_layout,
        build_scene_full,
        build_scene_after_scroll,
        text_heavy_scene,
    );
}
