//! `AnchoredMenu` — menú emergente anclado a un widget (popover/select-style).
//!
//! # Qué hace
//!
//! Un [`AnchoredMenu`] nace **cerrado**. Al abrirlo ([`AnchoredMenu::open`]):
//!
//! 1. Monta el contenido en un [`Portal`] (la capa de overlay del framework).
//! 2. Registra la raíz del menú en el [`OverlayHost`] con
//!    [`Placement::Below`], anclada al widget `anchor`.
//! 3. La raíz montada es un contenedor **COLUMN** con fondo `surface`, radio y
//!    padding sobrios (fallback [`Theme::light`], ver "Limitaciones v1"):
//!    apila los ítems en vertical y tapa lo que quede detrás.
//!
//! Tras registrar, `open` reposiciona de inmediato con el último viewport
//! conocido por el host ([`OverlayHost::reposition_with_last`]) para no pintar
//! un primer frame en la esquina.
//!
//! Al cerrar ([`AnchoredMenu::close`]) desregistra del host y desmonta/detacha
//! el contenido del portal: cada reapertura monta un menú NUEVO (estado fresco,
//! sin keep-alive).
//!
//! La **reposición** por scroll/resize no vive aquí: la calcula el
//! [`OverlayHost`] tras el layout. La conexión prevista es el hook post-layout
//! del engine (`App::set_on_post_layout`, contrato en paralelo):
//!
//! ```text
//! app.set_on_post_layout(move |tree, viewport| {
//!     host.reposition(tree, viewport); // recalcula anclas vivas
//!     menu.sync(tree, &mut host);      // cierra si el ancla murió
//! });
//! ```
//!
//! Este módulo NO toca `app.rs`: solo documenta el cableado. Hasta que el hook
//! esté disponible, el llamador debe invocar `reposition` + [`AnchoredMenu::sync`]
//! en su propio bucle de frame.
//!
//! # Cierre por activación de ítem
//!
//! `mount_items` recibe un [`MenuCloser`] clonable. Para cerrar al activar un
//! ítem, instalá el cierre como listener en fase
//! [`engine::ListenerPhase::Observer`]
//! (no en el slot `set_on_click`):
//!
//! ```ignore
//! let closer_for_item = closer.clone();
//! let listener = tree.add_click_listener_with_phase(
//!     item,
//!     ListenerPhase::Observer,
//!     Box::new(move |tree, _| closer_for_item.close(tree)),
//! );
//! scope.own_listener(listener);
//! ```
//!
//! `Observer` corre DESPUÉS del slot primario: un `set_on_click` del usuario
//! en el mismo ítem queda libre y corre ANTES del cierre. `Component` no
//! serviría aquí: el cierre desmonta el ítem y el despacho corta el slot
//! primario antes de invocarlo.
//!
//! `MenuCloser::close(tree)` desmonta el contenido de inmediato y marca el menú
//! como cerrado. NO recibe el host (el handler de click del engine no lo
//! conoce), así que el **desregistro** de [`OverlayHost`] se completa en el
//! siguiente [`AnchoredMenu::sync`] o en el [`AnchoredMenu::close`] explícito.
//! Es una limpieza diferida y acotada: mientras tanto la entrada del host
//! apunta a un overlay ya muerto y `reposition` la descarta.
//!
//! # Contrato M-07: cerrar al desaparecer el ancla
//!
//! [`AnchoredMenu::sync`] consulta `OverlayHost::dead_anchors()` y, además,
//! comprueba `tree.contains(anchor)` (defensa en profundidad: el host puede no
//! haber corrido `reposition` todavía). Si el ancla murió —p. ej. una lista que
//! cambió de longitud y removió el ítem que abrió el menú— cierra sin pánico.
//!
//! # Teclado: flechas, `Escape` y `Enter`
//!
//! Al abrir, el menú enfoca el PRIMER ítem (si hay alguno) y registra un
//! handler de teclado en cada ítem. Como el routing entrega la tecla al widget
//! con foco, el handler vive en los propios ítems:
//!
//! * `ArrowDown`/`ArrowUp` mueven el foco entre los ítems con *wrap* circular y
//!   se consumen. La lista de ítems es la de los HIJOS DIRECTOS de la raíz del
//!   menú (el `WidgetId` que devuelve la closure de `mount_items` se ignora;
//!   los ítems son los hijos del contenedor del portal). Se guarda en el estado
//!   compartido al abrir.
//! * `Escape` cierra el menú por la misma ruta que [`MenuCloser::close`]
//!   (desmonta el contenido de inmediato y deja el desregistro del
//!   [`OverlayHost`] pendiente para el siguiente [`AnchoredMenu::sync`]).
//! * `Enter`/`Space` disparan `WidgetTree::try_invoke_on_click` sobre el
//!   ítem, es decir, el MISMO camino que el click: si el ítem es un `Button`
//!   con `on_activate`, su handler de click activa el botón; si es un ítem
//!   suelto con un click que cierra, cierra. La variante `try_` añade una
//!   defensa: si el foco y la lista compartida quedaran inconsistentes y el
//!   objetivo resuelto ya no existiera, no hay pánico y la tecla se consume
//!   igual (el contrato del menú es "Enter/Espacio = click"). No se depende
//!   del `on_key` previo del ítem (este módulo lo reemplaza).
//!
//! Al cerrar, si el ancla sigue viva, el foco vuelve a ella (el ítem enfocado
//! desaparece con el contenido).
//!
//! Borde: menú con CERO ítems. No hay destino natural de foco y, sin foco,
//! `Escape` no llegaría a ningún handler. En ese caso `open` hace ENFOCABLE la
//! raíz del menú (solo para este borde), le instala el handler de `Escape` y
//! le da el foco. Cualquier otro camino (flechas, `Enter`) es no-op porque no
//! hay ítems. Cubierto por `escape_closes_empty_menu`.
//!
//! # Limitaciones v1 (honestas)
//!
//! * La navegación por flechas asume que los ítems son hijos DIRECTOS de la
//!   raíz del menú. Listas anidadas o con wrappers intermedios requieren una
//!   API de registro explícita (trabajo futuro).
//! * El handler de teclado de cada ítem es un listener `Component`
//!   consumidor: el slot `set_on_key` del usuario queda libre, pero las teclas
//!   que el menú consume (flechas, `Escape`, `Enter`/`Espacio`) no llegan a
//!   ese slot. El contrato de activación por teclado es "Enter/Espacio =
//!   click".
//! * `Placement::Below` es fijo en v1 (el contrato del host admite más
//!   colocaciones; exponerlas en props es trabajo futuro).
//! * El fondo/radio/espaciado de la raíz usan [`Theme::light`] como fallback:
//!   `AnchoredMenu::new` no recibe un `ContextStore`, así que el menú no
//!   resuelve el tema del contexto (misma convención que `dialog.rs`).
//! * El cierre por click-fuera no está implementado aquí: requiere un handler
//!   en la capa de overlay del portal (fuera del contrato de `Portal` v1).
//! * `open`/`close`/`sync` reciben `&mut OverlayHost`; el control NO lo guarda
//!   (no puede prestarlo con `'static`), por eso el host viaja en cada método.
//!
//! # Accesibilidad (semántica declarativa, v1)
//!
//! [`AnchoredMenu::describe_semantics`] instala en el [`SemanticStore`] del
//! LLAMADOR, mientras el menú está ABIERTO, una [`SemanticInfo`] con rol
//! [`SemanticRole::Menu`] sobre la raíz montada. Cerrado es no-op. v1 no tiene
//! etiqueta propia: se describe con label vacío (el nombre accesible lo aporta
//! el control ancla o el llamador).
//!
//! Los ÍTEMS no los monta este módulo (los monta el llamador), así que su
//! semántica se describe desde fuera con el helper [`menu_item_semantics`]
//! (rol [`SemanticRole::MenuItem`]) e
//! `store.insert(item_id, menu_item_semantics("Copiar"))`.
//!
//! v1 sin auto-sync: `open`/`close` no escriben el store. El llamador describe
//! tras abrir y, por cada ítem, en el mismo momento en que lo crea.

use std::cell::RefCell;
use std::rc::Rc;

use engine::ListenerId;
use engine::keyboard::{EngineKey, KeyInfo};
use engine::semantics::{SemanticInfo, SemanticRole, SemanticStore};
use engine::taffy::Style;
use engine::taffy::prelude::{AlignItems, FlexDirection, Rect, Size, length};
use engine::tree::{Paint, WidgetId, WidgetTree};
use engine::unwind::FirstPanic;

use crate::overlay::{OverlayHost, Placement};
use crate::portal::Portal;
use crate::scope::{Scope, ensure_tree};
use crate::theme::Theme;

/// Padding interno de la raíz del menú (px lógicos).
const MENU_PADDING: f32 = 4.0;
/// Separación vertical entre ítems del menú (px lógicos).
const MENU_GAP: f32 = 2.0;

/// Callback que monta la lista de ítems. Recibe el padre que ofrece el portal
/// (`Option<WidgetId>`, igual que `Show::set_visible`), el scope dueño del
/// contenido y el closure de cierre para los ítems.
type ItemMount = Rc<dyn Fn(&mut WidgetTree, &Scope, Option<WidgetId>, MenuCloser) -> WidgetId>;

/// Estado compartido entre el menú y los ítems (para poder cerrar desde un
/// handler de click, que no tiene acceso al `AnchoredMenu`).
struct MenuShared {
    /// Scope del llamador: dueño de los subscopes de cada apertura. Se guarda
    /// aquí para poder podar los subscopes desmontados desde los handlers de
    /// cierre, que solo reciben este estado compartido.
    owner: Scope,
    /// Ancla visual del menú.
    anchor: WidgetId,
    /// Portal vigente, dueño del contenido montado.
    portal: Option<Portal>,
    /// Raíz del menú montada, mientras está abierto.
    menu: Option<WidgetId>,
    /// Overlay ya desmontado pendiente de desregistrar en el host (cierre por
    /// activación de ítem, ver la doc del módulo).
    pending_unregister: Option<WidgetId>,
    /// Ítems enfocables del menú abierto (hijos directos de la raíz), en orden
    /// de navegación con las flechas.
    items: Vec<WidgetId>,
    /// Estado lógico de apertura.
    open: bool,
}

/// Tipo compartido del estado.
type Shared = Rc<RefCell<MenuShared>>;

/// Handle clonable para que los ítems cierren el menú desde su handler de
/// click (que sí recibe el árbol).
#[derive(Clone)]
pub struct MenuCloser {
    /// Estado compartido del menú dueño.
    shared: Shared,
}

impl MenuCloser {
    /// Cierra el contenido del menú (desmonta el portal y marca cerrado).
    ///
    /// No desregistra del [`OverlayHost`] porque la firma no lo recibe: el
    /// desregistro ocurre en el siguiente [`AnchoredMenu::sync`] o en
    /// [`AnchoredMenu::close`]. Idempotente.
    pub fn close(&self, tree: &mut WidgetTree) {
        close_content(tree, &self.shared);
    }
}

/// Menú emergente anclado (contrato completo en la doc del módulo).
pub struct AnchoredMenu {
    /// Scope del llamador: owner del portal en cada apertura.
    owner_scope: Scope,
    /// Widget al que se ancla el menú.
    anchor: WidgetId,
    /// Constructor de la lista (se reutiliza en cada apertura).
    mount_items: ItemMount,
    /// Estado compartido con los ítems.
    shared: Shared,
    /// Listeners de teclado de la apertura vigente (uno por ítem o, en el
    /// borde vacío, uno sobre la raíz). Ya están registrados en el scope del
    /// portal, que los libera al desmontar; se retienen para que los tests
    /// verifiquen `has_listener`.
    #[cfg_attr(not(test), allow(dead_code))]
    listeners: Vec<ListenerId>,
}

impl AnchoredMenu {
    /// Crea el menú CERRADO, anclado a `anchor`.
    ///
    /// `tree` y `host` no se usan al construir (el menú no toca nada hasta
    /// [`AnchoredMenu::open`]); se mantienen en la firma para hacer explícito
    /// el contexto del control. `mount_items` corre en cada apertura.
    ///
    /// No-op defensivo si `anchor` ya está muerto al abrir.
    #[must_use]
    pub fn new<F>(
        owner_scope: &Scope,
        _tree: &mut WidgetTree,
        _host: &mut OverlayHost,
        anchor: WidgetId,
        mount_items: F,
    ) -> Self
    where
        F: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, MenuCloser) -> WidgetId + 'static,
    {
        let shared: Shared = Rc::new(RefCell::new(MenuShared {
            owner: owner_scope.clone(),
            anchor,
            portal: None,
            menu: None,
            pending_unregister: None,
            items: Vec::new(),
            open: false,
        }));
        Self {
            owner_scope: owner_scope.clone(),
            anchor,
            mount_items: Rc::new(mount_items),
            shared,
            listeners: Vec::new(),
        }
    }

    /// Abre el menú: monta el contenido en un portal y lo registra en el host
    /// como [`Placement::Below`] del ancla. No-op si ya está abierto, si el
    /// `owner_scope` murió o si el ancla ya no existe.
    pub fn open(&mut self, tree: &mut WidgetTree, host: &mut OverlayHost) {
        // Procedencia primero: antes de tocar host, estado, subscopes o nodos.
        if !ensure_tree(&self.owner_scope, tree, "AnchoredMenu::open") {
            return;
        }
        if self.shared.borrow().open || self.owner_scope.disposed() {
            return;
        }
        if !tree.contains(self.anchor) {
            return;
        }

        // Un cierre por activación de ítem deja el desregistro pendiente: se
        // drena antes de registrar el menú nuevo (si no, la entrada vieja del
        // host se quedaría huérfana).
        let stale = {
            let mut snapshot = self.shared.borrow_mut();
            snapshot.pending_unregister.take()
        };
        if let Some(menu) = stale {
            host.unregister(menu);
        }

        let items = Rc::clone(&self.mount_items);
        let closer = MenuCloser {
            shared: Rc::clone(&self.shared),
        };
        // Fallback de tema documentado (el menú no recibe `ContextStore` en
        // `new`): misma convención que `dialog.rs`. Solo se usa para el fondo,
        // el radio y el padding de la raíz (v1).
        let theme = Theme::light();
        // `Portal::new` no entrega un padre a la closure de montaje: el menú se
        // monta como un contenedor raíz propio (colgado de la capa root) y los
        // ítems cuelgan de ese contenedor, que es lo que devuelve el portal.
        //
        // La raíz es COLUMN explícita: el default de taffy es `row`, que
        // apilaba los ítems en fila (solapados, texto recortado). El fondo
        // `surface` tapa lo que quede detrás del menú.
        let portal = Portal::new(&self.owner_scope, tree, move |tree, scope| {
            let parent = tree.root();
            let menu_style = Style {
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::STRETCH,
                gap: Size {
                    width: length(0.0),
                    height: length(MENU_GAP),
                },
                padding: Rect {
                    left: length(MENU_PADDING),
                    right: length(MENU_PADDING),
                    top: length(MENU_PADDING),
                    bottom: length(MENU_PADDING),
                },
                ..Style::default()
            };
            let menu_paint = Paint::Solid {
                color: theme.surface.to_array(),
            };
            let menu_root = tree.create_widget(parent, menu_style, menu_paint);
            tree.set_corner_radius(menu_root, theme.radius_medium);
            // El contenedor nace `NONE`: los destinos de foco son los ítems.
            items(tree, scope, Some(menu_root), closer.clone());
            menu_root
        });
        let menu = portal.content();
        let portal_scope = portal.scope().clone();
        self.listeners.clear();

        // Los ítems son los hijos directos de la raíz del portal. Se memorizan
        // y se les instala el handler de flechas/Escape/Enter como listener
        // `Component` CONSUMIDOR (ver "Teclado" en la doc del módulo): el slot
        // `set_on_key` queda libre para el usuario y el mismo `bool` de consumo
        // se preserva exacto.
        let item_ids: Vec<WidgetId> = tree.children(menu).to_vec();
        {
            let mut snapshot = self.shared.borrow_mut();
            snapshot.items = item_ids.clone();
        }
        let mut listeners = Vec::with_capacity(item_ids.len() + 1);
        for &item in &item_ids {
            let item_shared = Rc::clone(&self.shared);
            let listener = tree.add_key_handler(
                item,
                Box::new(move |tree: &mut WidgetTree, info: &KeyInfo| -> bool {
                    menu_item_key(tree, &item_shared, item, info)
                }),
            );
            listeners.push(portal_scope.own_listener(listener));
        }

        host.register(self.anchor, menu, Placement::Below);
        // Reposiciona YA con el último viewport conocido por el host (si lo
        // hay): el hook post-layout solo corre en frames con layout, y sin
        // esto el menú se pintaba un frame en la esquina (0,0) al abrir.
        host.reposition_with_last(tree);

        {
            let mut snapshot = self.shared.borrow_mut();
            snapshot.open = true;
            snapshot.menu = Some(menu);
            snapshot.portal = Some(portal);
        }

        // Foco inicial en el primer ítem, para que las flechas funcionen sin
        // que el llamador tenga que enfocar nada.
        //
        // Un menú VACÍO (cero ítems) no tiene destino natural de foco: sin
        // widget enfocado, `Escape` no se entregaría a nadie y el menú quedaría
        // imposible de cerrar por teclado. En ese caso la raíz del menú pasa a
        // ser el destino: se vuelve ENFOCABLE solo para este borde y recibe el
        // handler de `Escape`, con el MISMO camino de cierre que un ítem
        // (`MenuCloser::close`: desmonta ya y deja el desregistro al `sync`).
        if let Some(&first) = item_ids.first() {
            tree.set_focus(Some(first));
        } else {
            tree.set_focusable(menu, true);
            let root_closer = MenuCloser {
                shared: Rc::clone(&self.shared),
            };
            let listener = tree.add_key_handler(
                menu,
                Box::new(move |tree: &mut WidgetTree, info: &KeyInfo| -> bool {
                    if info.key == EngineKey::Escape {
                        root_closer.close(tree);
                        true
                    } else {
                        false
                    }
                }),
            );
            listeners.push(portal_scope.own_listener(listener));
            tree.set_focus(Some(menu));
        }

        self.listeners = listeners;
    }

    /// Cierra el menú: desregistra del host y desmonta/detacha el contenido.
    ///
    /// Idempotente: cerrado es no-op. También drena un desregistro pendiente
    /// dejado por [`MenuCloser::close`].
    pub fn close(&mut self, tree: &mut WidgetTree, host: &mut OverlayHost) {
        // Procedencia primero: no desmontar ni tocar host/estado con otro árbol.
        if !ensure_tree(&self.owner_scope, tree, "AnchoredMenu::close") {
            return;
        }
        close_content(tree, &self.shared);
        let pending = {
            let mut snapshot = self.shared.borrow_mut();
            snapshot.pending_unregister.take()
        };
        if let Some(menu) = pending {
            host.unregister(menu);
        }
    }

    /// Reconcilia con el estado del árbol y del host (llamar tras
    /// `OverlayHost::reposition`):
    ///
    /// * Desregistra overlays ya desmontados por activación de ítem.
    /// * Cierra si el ancla murió (`dead_anchors()` o `!tree.contains(anchor)`)
    ///   o si el contenido del menú desapareció por fuera (p. ej. el owner se
    ///   desmontó). Contrato M-07.
    pub fn sync(&mut self, tree: &mut WidgetTree, host: &mut OverlayHost) {
        // Procedencia primero: no desregistrar, cerrar ni tocar estado con un
        // árbol ajeno.
        if !ensure_tree(&self.owner_scope, tree, "AnchoredMenu::sync") {
            return;
        }
        let pending = {
            let mut snapshot = self.shared.borrow_mut();
            snapshot.pending_unregister.take()
        };
        if let Some(menu) = pending {
            host.unregister(menu);
        }

        let (open, anchor) = {
            let snapshot = self.shared.borrow();
            (snapshot.open, snapshot.anchor)
        };
        if !open {
            return;
        }

        let menu_alive = {
            let snapshot = self.shared.borrow();
            snapshot.menu.is_some_and(|menu| tree.contains(menu))
        };
        let dead_anchor = !tree.contains(anchor) || host.dead_anchors().contains(&anchor);

        if dead_anchor || !menu_alive {
            self.close(tree, host);
        }
    }

    /// ¿Está abierto lógicamente? (El contenido puede haber muerto por fuera;
    /// [`AnchoredMenu::sync`] reconcilia ese caso.)
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.shared.borrow().open
    }

    /// Widget ancla del menú.
    #[must_use]
    pub fn anchor(&self) -> WidgetId {
        self.anchor
    }

    /// Raíz del menú montado, mientras está abierto.
    #[must_use]
    pub fn menu(&self) -> Option<WidgetId> {
        self.shared.borrow().menu
    }

    /// Instala/actualiza la descripción accesible del MENÚ en `store`.
    ///
    /// Solo si está abierto: rol [`SemanticRole::Menu`] sobre la raíz montada,
    /// con label vacío (v1 no tiene etiqueta propia). Cerrado es no-op.
    ///
    /// Los ítems se describen desde el llamador con [`menu_item_semantics`].
    ///
    /// v1 sin auto-sync: `open`/`close` no escriben el store; el llamador
    /// describe tras abrir y por cada ítem que monte (ver "Accesibilidad" en
    /// la doc del módulo).
    pub fn describe_semantics(&mut self, store: &mut SemanticStore) {
        let menu = {
            let shared = self.shared.borrow();
            match (shared.open, shared.menu) {
                (true, Some(menu)) => menu,
                _ => return,
            }
        };
        let info = SemanticInfo::new(SemanticRole::Menu, "");
        store.set_semantic(menu, info);
    }
}

/// Descripción accesible de un ÍTEM de menú.
///
/// El menú no monta los ítems (los monta el llamador), así que este helper
/// devuelve la [`SemanticInfo`] que el llamador instala con
/// `store.insert(item_id, menu_item_semantics("Copiar"))`. Rol
/// [`SemanticRole::MenuItem`] y el label visible del ítem como nombre
/// accesible.
#[must_use]
pub fn menu_item_semantics(label: &str) -> SemanticInfo {
    SemanticInfo::new(SemanticRole::MenuItem, label)
}

/// Desmonta el contenido y marca el menú cerrado, sin tocar el host.
///
/// Deja en `pending_unregister` el id del overlay que estaba registrado, para
/// que el siguiente `close`/`sync` lo retire del [`OverlayHost`].
fn close_content(tree: &mut WidgetTree, shared: &Shared) {
    // Procedencia primero: también cubre `MenuCloser::close` y los handlers de
    // los ítems, que llaman aquí sin pasar por `AnchoredMenu::close`.
    let owner_scope = { shared.borrow().owner.clone() };
    if !ensure_tree(&owner_scope, tree, "AnchoredMenu::close_content") {
        return;
    }
    let (portal, menu, anchor, owner) = {
        let mut snapshot = shared.borrow_mut();
        let anchor = snapshot.anchor;
        if snapshot.portal.is_none() && snapshot.menu.is_none() {
            snapshot.open = false;
            snapshot.items.clear();
            return;
        }
        snapshot.open = false;
        snapshot.items.clear();
        (
            snapshot.portal.take(),
            snapshot.menu.take(),
            anchor,
            snapshot.owner.clone(),
        )
    };

    // El cierre termina aunque falle una limpieza del contenido: si no, el
    // overlay quedaría registrado y taparía la pantalla.
    let mut panics = FirstPanic::new();
    let had_portal = portal.is_some();
    if let Some(mut portal) = portal {
        panics.run(|| portal.detach(tree));
        // El subscope de cada apertura es terminal: si no se desmonta, el
        // owner conserva su `Rc` y sus listeners/recursos quedan retenidos
        // (historial creciente en `ScopeStats::children` por ciclo).
        let mut portal_scope = portal.scope().clone();
        panics.run(|| portal_scope.dismount(tree));
    }
    if let Some(menu) = menu {
        // Defensa: si `detach`/`dismount` no desmontaron el contenido, lo
        // removemos aquí. Es no-op si el scope del portal ya lo removió.
        if tree.contains(menu) {
            panics.run(|| tree.remove(menu));
        }
        shared.borrow_mut().pending_unregister = Some(menu);
    }

    // Devolver el foco al ancla si sigue viva: el ítem enfocado murió con el
    // contenido y el foco no debe quedar en `None` sin motivo.
    if tree.contains(anchor) {
        panics.run(|| tree.set_focus(Some(anchor)));
    }

    // Poda de REGISTROS (no desmonte): retira del owner el subscope de esta
    // apertura, ya desmontado, para que los ciclos `open`/`close` no acumulen
    // historial. Un segundo `close` sin contenido no poda.
    if had_portal {
        owner.prune_disposed_children();
    }
    panics.resume();
}

/// Handler de teclado instalado en cada ítem del menú.
///
/// * Flechas: mueven el foco entre `shared.items` con wrap circular.
/// * `Enter`/`Space`: disparan el MISMO camino que el click del ítem.
/// * `Escape`: cierra el menú (contenido + desregistro diferido).
///
/// Solo actúa si el foco está en un ítem del menú: el handler puede invocarse
/// directamente (tests), y la condición de foco es parte del contrato.
fn menu_item_key(tree: &mut WidgetTree, shared: &Shared, item: WidgetId, info: &KeyInfo) -> bool {
    let focused = tree.focused();
    let focused_item = focused.filter(|&focused| shared.borrow().items.contains(&focused));
    let Some(focused_item) = focused_item else {
        return false;
    };

    match info.key {
        EngineKey::Escape => {
            close_content(tree, shared);
            true
        }
        EngineKey::ArrowDown | EngineKey::ArrowUp => {
            let next = {
                let snapshot = shared.borrow();
                if snapshot.items.is_empty() {
                    None
                } else {
                    let len = snapshot.items.len();
                    let index = snapshot.items.iter().position(|&id| id == focused_item);
                    let target = match info.key {
                        EngineKey::ArrowDown => index.map_or(0, |i| (i + 1) % len),
                        _ => index.map_or(len - 1, |i| (i + len - 1) % len),
                    };
                    Some(snapshot.items[target])
                }
            };
            if let Some(next) = next {
                tree.set_focus(Some(next));
            }
            true
        }
        EngineKey::Enter | EngineKey::Character(' ') => {
            // `item` puede haber muerto si el foco está en otro: se activa el
            // enfocado, que es el que recibió la tecla en producción.
            let target = if tree.contains(focused_item) {
                focused_item
            } else {
                item
            };
            // Despacho tolerante (defensa): si `target` ya no existiera por
            // un estado de foco/lista inconsistente, no hay pánico. El
            // contrato del menú es "Enter/Espacio se consumen"; el `bool`
            // del try_invoke no altera ese contrato.
            let _ = tree.try_invoke_on_click(target);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use engine::ListenerPhase;
    use engine::keyboard::{EngineKey, KeyModifiers, route_key};
    use engine::taffy::Style;
    use engine::tree::Paint;

    use super::*;

    /// Viewport lógica de los tests (px lógicos `[ancho, alto]`).
    fn viewport() -> [f32; 2] {
        [640.0, 480.0]
    }

    /// Pulsación neutralizada.
    fn key(key: EngineKey) -> KeyInfo {
        KeyInfo {
            key,
            text: None,
            modifiers: KeyModifiers::default(),
        }
    }

    /// Árbol + scope + host + ancla de prueba.
    fn setup() -> (WidgetTree, Scope, OverlayHost, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let anchor = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(anchor, true);
        (tree, Scope::new(), OverlayHost::new(), anchor)
    }

    /// Monta UN ítem con handler de click que cierra el menú vía `closer`.
    /// Registra el id del ítem en `record` para poder activarlo en el test.
    fn single_item(
        record: Rc<Cell<Option<WidgetId>>>,
    ) -> impl Fn(&mut WidgetTree, &Scope, Option<WidgetId>, MenuCloser) -> WidgetId {
        move |tree, scope, parent, closer| {
            let parent = match parent {
                Some(parent) => Some(parent),
                None => tree.root(),
            };
            let item = tree.create_widget(parent, Style::default(), Paint::None);
            let item = scope
                .own_in(tree, item)
                .expect("menu de test vinculado al árbol");
            tree.set_focusable(item, true);
            record.set(Some(item));
            tree.set_on_click(
                item,
                Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                    closer.close(tree);
                }),
            );
            item
        }
    }

    /// Monta TRES ítems hermanos bajo la raíz del menú y registra sus ids en
    /// `record`. Cada ítem cierra el menú al hacer click (mismo contrato que
    /// `single_item`).
    fn three_items(
        record: Rc<RefCell<Vec<WidgetId>>>,
    ) -> impl Fn(&mut WidgetTree, &Scope, Option<WidgetId>, MenuCloser) -> WidgetId {
        move |tree, scope, parent, closer| {
            let parent = match parent {
                Some(parent) => Some(parent),
                None => tree.root(),
            };
            let mut ids = Vec::new();
            for _ in 0..3 {
                let item_style = Style {
                    size: Size {
                        width: length(120.0),
                        height: length(20.0),
                    },
                    ..Style::default()
                };
                let item = tree.create_widget(parent, item_style, Paint::None);
                let item = scope
                    .own_in(tree, item)
                    .expect("menu de test vinculado al árbol");
                tree.set_focusable(item, true);
                let item_closer = closer.clone();
                tree.set_on_click(
                    item,
                    Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                        item_closer.close(tree);
                    }),
                );
                ids.push(item);
            }
            *record.borrow_mut() = ids.clone();
            ids[0]
        }
    }

    /// Monta DOS ítems con un handler de click que registra el id en
    /// `dispatched` y NO cierra el menú (deja el estado vivo para inspección).
    /// Registra los ids en `mounted`; devuelve el primero.
    fn two_recording_items(
        mounted: Rc<RefCell<Vec<WidgetId>>>,
        dispatched: Rc<RefCell<Vec<WidgetId>>>,
    ) -> impl Fn(&mut WidgetTree, &Scope, Option<WidgetId>, MenuCloser) -> WidgetId {
        move |tree, scope, parent, _closer| {
            let parent = match parent {
                Some(parent) => Some(parent),
                None => tree.root(),
            };
            let mut ids = Vec::new();
            for _ in 0..2 {
                let item = tree.create_widget(parent, Style::default(), Paint::None);
                let item = scope
                    .own_in(tree, item)
                    .expect("menu de test vinculado al árbol");
                tree.set_focusable(item, true);
                let dispatched_item = Rc::clone(&dispatched);
                tree.set_on_click(
                    item,
                    Box::new(move |_tree, id| {
                        dispatched_item.borrow_mut().push(id);
                    }),
                );
                ids.push(item);
            }
            *mounted.borrow_mut() = ids.clone();
            ids[0]
        }
    }

    /// Monta UN ítem cuyo cierre vive en un listener `Observer` (patrón
    /// recomendado por la doc): el slot `set_on_click` queda libre para el
    /// usuario y corre ANTES del cierre. Registra el id del ítem y el de su
    /// listener para poder inspeccionarlos.
    fn single_item_observer_closing(
        record: Rc<Cell<Option<WidgetId>>>,
        listeners: Rc<RefCell<Vec<ListenerId>>>,
    ) -> impl Fn(&mut WidgetTree, &Scope, Option<WidgetId>, MenuCloser) -> WidgetId {
        move |tree, scope, parent, closer| {
            let parent = match parent {
                Some(parent) => Some(parent),
                None => tree.root(),
            };
            let item = tree.create_widget(parent, Style::default(), Paint::None);
            let item = scope
                .own_in(tree, item)
                .expect("menu de test vinculado al árbol");
            tree.set_focusable(item, true);
            record.set(Some(item));
            let listener = tree.add_click_listener_with_phase(
                item,
                ListenerPhase::Observer,
                Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                    closer.close(tree);
                }),
            );
            listeners.borrow_mut().push(scope.own_listener(listener));
            item
        }
    }

    /// 1. Abrir monta y registra en el host; cerrar desregistra y desmonta.
    #[test]
    fn open_registers_in_host_close_unregisters() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(Cell::new(None));
        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            single_item(Rc::clone(&record)),
        );

        assert!(!menu.is_open(), "nace cerrado");
        menu.open(&mut tree, &mut host);
        assert!(menu.is_open());
        let mounted = match menu.menu() {
            Some(menu_id) => menu_id,
            None => panic!("abierto debe exponer la raíz del menú"),
        };
        assert!(
            tree.contains(mounted),
            "el contenido está montado en el árbol"
        );

        menu.close(&mut tree, &mut host);
        assert!(!menu.is_open());
        assert!(menu.menu().is_none());
        assert!(!tree.contains(mounted), "el contenido salió del árbol");
        // El ancla sigue viva y ya no es una entrada pendiente del host.
        assert!(tree.contains(anchor));
    }

    /// 2. Activar un ítem cierra el menú (y el `sync` completa el desregistro).
    #[test]
    fn item_activation_closes_menu() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(Cell::new(None));
        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            single_item(Rc::clone(&record)),
        );
        menu.open(&mut tree, &mut host);
        let mounted = match menu.menu() {
            Some(menu_id) => menu_id,
            None => panic!("menú sin raíz montada"),
        };

        let item = match record.get() {
            Some(item) => item,
            None => panic!("el ítem debió montarse"),
        };
        tree.invoke_on_click(item);

        assert!(!menu.is_open(), "la activación de un ítem cierra el menú");
        assert!(menu.menu().is_none());
        assert!(!tree.contains(mounted), "el contenido se desmontó");

        // El host se limpia en el siguiente sync (ver doc del módulo): sin
        // panic y con el menú ya cerrado.
        menu.sync(&mut tree, &mut host);
        assert!(!menu.is_open());
    }

    /// 3. Contrato M-07: si el ancla muere, `sync` cierra sin panic.
    #[test]
    fn dead_anchor_closes_menu() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(Cell::new(None));
        let mut menu = AnchoredMenu::new(&scope, &mut tree, &mut host, anchor, single_item(record));
        menu.open(&mut tree, &mut host);
        assert!(menu.is_open());

        tree.remove(anchor);
        menu.sync(&mut tree, &mut host);

        assert!(!menu.is_open(), "el ancla muerta cierra el menú");
        assert!(menu.menu().is_none());
        assert!(!tree.contains(anchor));
    }

    /// 4. `close` es idempotente: cerrar dos veces no panica ni toca el host
    ///    dos veces de forma observable.
    #[test]
    fn close_is_idempotent() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(Cell::new(None));
        let mut menu = AnchoredMenu::new(&scope, &mut tree, &mut host, anchor, single_item(record));
        menu.open(&mut tree, &mut host);
        menu.close(&mut tree, &mut host);
        menu.close(&mut tree, &mut host);

        assert!(!menu.is_open());
        assert!(menu.menu().is_none());
        // Un sync posterior tampoco reabre ni panica.
        menu.sync(&mut tree, &mut host);
        assert!(!menu.is_open());
    }

    /// 5. La reposición del host NO recrea el contenido: mismo `WidgetId`.
    #[test]
    fn menu_content_survives_scrollback() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(Cell::new(None));
        let mut menu = AnchoredMenu::new(&scope, &mut tree, &mut host, anchor, single_item(record));
        menu.open(&mut tree, &mut host);
        let before = match menu.menu() {
            Some(menu_id) => menu_id,
            None => panic!("menú sin raíz montada"),
        };

        // Simula el post-layout: el host recomputa posiciones (scroll/resize).
        host.reposition(&mut tree, viewport());
        menu.sync(&mut tree, &mut host);

        let after = match menu.menu() {
            Some(menu_id) => menu_id,
            None => panic!("el menú no debe cerrarse con el ancla viva"),
        };
        assert_eq!(after, before, "la reposición reutiliza el mismo WidgetId");
        assert!(tree.contains(after), "el contenido sigue en el árbol");
        assert!(menu.is_open());
    }

    /// 6. Las flechas navegan los ítems con wrap y mantienen el foco en el
    ///    ítem activo.
    #[test]
    fn arrows_navigate_menu_items() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(RefCell::new(Vec::new()));
        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            three_items(Rc::clone(&record)),
        );
        menu.open(&mut tree, &mut host);

        let items = record.borrow().clone();
        assert_eq!(items.len(), 3, "se montaron tres ítems");
        assert_eq!(
            tree.focused(),
            Some(items[0]),
            "al abrir, el foco va al primer ítem"
        );

        assert!(tree.invoke_on_key(items[0], &key(EngineKey::ArrowDown)));
        assert_eq!(tree.focused(), Some(items[1]), "ArrowDown avanza");

        assert!(tree.invoke_on_key(items[1], &key(EngineKey::ArrowDown)));
        assert_eq!(tree.focused(), Some(items[2]), "ArrowDown avanza al último");

        assert!(tree.invoke_on_key(items[2], &key(EngineKey::ArrowDown)));
        assert_eq!(tree.focused(), Some(items[0]), "ArrowDown hace wrap");

        assert!(tree.invoke_on_key(items[0], &key(EngineKey::ArrowUp)));
        assert_eq!(
            tree.focused(),
            Some(items[2]),
            "ArrowUp hace wrap al último"
        );

        assert!(tree.invoke_on_key(items[2], &key(EngineKey::ArrowUp)));
        assert_eq!(tree.focused(), Some(items[1]), "ArrowUp retrocede");

        assert!(menu.is_open(), "navegar no cierra el menú");
    }

    /// 7. `Escape` cierra el menú (mismo camino que la activación de ítem:
    ///    contenido fuera y desregistro diferido al `sync`).
    #[test]
    fn escape_closes_menu() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(RefCell::new(Vec::new()));
        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            three_items(Rc::clone(&record)),
        );
        menu.open(&mut tree, &mut host);
        let mounted = match menu.menu() {
            Some(menu_id) => menu_id,
            None => panic!("menú sin raíz montada"),
        };
        let items = record.borrow().clone();

        assert!(
            tree.invoke_on_key(items[0], &key(EngineKey::Escape)),
            "Escape se consume"
        );

        assert!(!menu.is_open(), "Escape cierra el menú");
        assert!(menu.menu().is_none());
        assert!(!tree.contains(mounted), "el contenido se desmontó");
        assert_eq!(tree.focused(), Some(anchor), "el foco vuelve al ancla viva");

        // El desregistro del host se completa en el siguiente sync.
        menu.sync(&mut tree, &mut host);
        assert!(!menu.is_open());
    }

    /// Monta CERO ítems (borde de menú vacío). Devuelve el propio contenedor
    /// del menú, que es lo que el portal espera como raíz del contenido: no
    /// crea hijos, así que `open` ve `children(menu).is_empty()`.
    fn no_items() -> impl Fn(&mut WidgetTree, &Scope, Option<WidgetId>, MenuCloser) -> WidgetId {
        |_tree, _scope, parent, _closer| match parent {
            Some(parent) => parent,
            None => panic!("el menú siempre monta bajo la raíz del portal"),
        }
    }

    /// 8. Borde: menú VACÍO. Sin ítems, `open` enfoca la RAÍZ del menú
    ///    (enfocable solo en este borde) y `Escape` — por la ruta real de
    ///    teclado (`route_key`) — cierra el menú en vez de dejarlo atrapado
    ///    abierto.
    #[test]
    fn escape_closes_empty_menu() {
        let (mut tree, scope, mut host, anchor) = setup();
        let mut menu = AnchoredMenu::new(&scope, &mut tree, &mut host, anchor, no_items());
        menu.open(&mut tree, &mut host);

        let mounted = match menu.menu() {
            Some(menu_id) => menu_id,
            None => panic!("menú sin raíz montada"),
        };
        assert_eq!(
            tree.focused(),
            Some(mounted),
            "sin ítems, el foco inicial va a la raíz del menú"
        );

        assert!(
            route_key(&mut tree, &key(EngineKey::Escape)),
            "Escape se consume (foco → raíz del menú)"
        );
        assert!(!menu.is_open(), "Escape cierra el menú vacío");
        assert!(!tree.contains(mounted), "el contenido se desmontó");
        assert_eq!(tree.focused(), Some(anchor), "el foco vuelve al ancla viva");

        // El desregistro del host se completa en el siguiente sync.
        menu.sync(&mut tree, &mut host);
        assert!(!menu.is_open());
    }

    /// 9. Semántica declarativa: menú abierto → rol Menu sobre su raíz; el
    ///    helper describe un ítem como MenuItem; cerrado es no-op.
    #[test]
    fn menu_semantics_role_and_item_helper() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(Cell::new(None));
        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            single_item(Rc::clone(&record)),
        );
        menu.open(&mut tree, &mut host);
        let mounted = match menu.menu() {
            Some(menu_id) => menu_id,
            None => panic!("menú sin raíz montada"),
        };

        let mut store = SemanticStore::default();
        menu.describe_semantics(&mut store);
        let info = match store.semantic(mounted) {
            Some(info) => info,
            None => panic!("describe_semantics debió insertar la info del menú"),
        };
        assert!(matches!(info.role, SemanticRole::Menu), "rol Menu");

        // El ítem lo describe el llamador con el helper público.
        let item = match record.get() {
            Some(item) => item,
            None => panic!("el ítem debió montarse"),
        };
        let item_info = menu_item_semantics("Copiar");
        assert!(
            matches!(item_info.role, SemanticRole::MenuItem),
            "rol MenuItem"
        );
        assert_eq!(item_info.label, "Copiar");
        store.set_semantic(item, item_info);
        let installed = match store.semantic(item) {
            Some(info) => info,
            None => panic!("el llamador pudo instalar la info del ítem"),
        };
        assert!(matches!(installed.role, SemanticRole::MenuItem));

        menu.close(&mut tree, &mut host);
        let mut closed_store = SemanticStore::default();
        menu.describe_semantics(&mut closed_store);
        assert!(
            closed_store.semantic(mounted).is_none(),
            "cerrado no describe nada"
        );
    }

    /// 10. La raíz del menú es una COLUMNA: con layout real los ítems
    ///     comparten x y su y CRECE en orden (antes el default `row` de taffy
    ///     los ponía en fila). El fondo de la raíz es un `Paint::Solid`
    ///     (surface) que tapa lo de atrás.
    #[test]
    fn menu_root_stacks_items_vertically() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(RefCell::new(Vec::new()));
        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            three_items(Rc::clone(&record)),
        );
        menu.open(&mut tree, &mut host);

        let root = tree.root().expect("raíz del árbol");
        assert!(tree.compute_layout(
            root,
            Size {
                width: 640.0,
                height: 480.0,
            },
        ));

        let mounted = match menu.menu() {
            Some(menu_id) => menu_id,
            None => panic!("menú sin raíz montada"),
        };
        assert!(
            matches!(tree.paint(mounted), Paint::Solid { .. }),
            "la raíz del menú debe tener fondo opaco (surface)"
        );

        let items = record.borrow().clone();
        assert_eq!(items.len(), 3, "se montaron tres ítems");
        let positions: Vec<(f32, f32)> = items
            .iter()
            .map(|&item| {
                tree.layout(item)
                    .map(|layout| (layout.location.x, layout.location.y))
                    .unwrap_or_else(|| panic!("el ítem {item:?} no tiene layout"))
            })
            .collect();

        // Columna: misma x en todos; y estrictamente creciente.
        for pair in positions.windows(2) {
            assert_eq!(
                pair[1].0, pair[0].0,
                "los ítems de una columna comparten x: {positions:?}"
            );
            assert!(
                pair[1].1 > pair[0].1,
                "la y de los ítems debe crecer (apilados en vertical): {positions:?}"
            );
        }
    }

    /// 11. `Enter` activa el ítem enfocado por la ruta REAL de teclado. Es un
    ///     smoke test de integración: se elimina un hermano (`items[2]`), pero
    ///     el foco sigue en `items[0]` VIVO, que es el target real. Por tanto
    ///     este test NO ejercita el guard de target muerto; solo verifica que
    ///     un id obsoleto en `shared.items` no impide activar al enfocado y
    ///     que el contrato de teclado se mantiene (se consume si hay foco).
    #[test]
    fn enter_activates_focused_item_and_is_safe_after_item_removal() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(RefCell::new(Vec::new()));
        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            three_items(Rc::clone(&record)),
        );
        menu.open(&mut tree, &mut host);

        let items = record.borrow().clone();
        assert_eq!(
            tree.focused(),
            Some(items[0]),
            "al abrir, el foco va al primer ítem"
        );

        // El hermano muere por fuera y `shared.items` conserva su id (la
        // reconciliación es `sync`, que no ha corrido). El target real sigue
        // siendo el foco VIVO `items[0]`; el id obsoleto no es el target.
        tree.remove(items[2]);
        assert!(!tree.contains(items[2]));

        assert!(
            route_key(&mut tree, &key(EngineKey::Enter)),
            "Enter se consume (ítem enfocado → click)"
        );
        assert!(
            !menu.is_open(),
            "Enter activa el ítem enfocado; su click cierra el menú"
        );
        assert!(menu.menu().is_none());

        // Contrato de teclado intacto: tras cerrar, el foco vuelve al ancla,
        // que no maneja Enter → la tecla NO se consume.
        assert!(!route_key(&mut tree, &key(EngineKey::Enter)));
    }

    /// 12. Invocación DIRECTA (sin `route_key`) de `menu_item_key` con un
    ///     `item` capturado YA eliminado, usando el `Shared` REAL del menú.
    ///
    ///     Límite honesto de la API actual: al eliminar el widget enfocado,
    ///     `WidgetTree::remove` limpia el foco, así que `menu_item_key` sale
    ///     por `focused_item = None` (false) ANTES de calcular `target`. Por
    ///     tanto el path `target = item` muerto y el
    ///     `tree.try_invoke_on_click(target)` con target muerto NO son
    ///     alcanzables con `focused()`/`remove` públicos: el segundo caso de
    ///     abajo fija ese guard real. En el primero, con foco VIVO en otro
    ///     ítem, el id obsoleto capturado tampoco se invoca: el target es el
    ///     foco vivo y la tecla se consume.
    ///
    ///     Revertir SOLO `try_invoke_on_click` a legacy NO hace fallar este
    ///     test, porque el target alcanzable es vivo. No se falsea el estado
    ///     ni se cambia producción para inventar el path (ver informe).
    #[test]
    fn menu_item_key_with_dead_captured_item_is_safe_and_does_not_dispatch_stale() {
        let (mut tree, scope, mut host, anchor) = setup();
        let mounted = Rc::new(RefCell::new(Vec::<WidgetId>::new()));
        let dispatched = Rc::new(RefCell::new(Vec::<WidgetId>::new()));

        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            two_recording_items(Rc::clone(&mounted), Rc::clone(&dispatched)),
        );
        menu.open(&mut tree, &mut host);

        let items = mounted.borrow().clone();
        assert_eq!(items.len(), 2);
        assert_eq!(
            tree.focused(),
            Some(items[0]),
            "al abrir, el foco va al primer ítem"
        );
        let shared = Rc::clone(&menu.shared);

        // Caso 1: el item capturado murió, pero el FOCO sigue vivo en otro.
        // El target es el foco vivo; el id obsoleto no se invoca.
        let dead_captured = items[1];
        tree.remove(dead_captured);
        assert!(!tree.contains(dead_captured));
        assert!(
            menu_item_key(&mut tree, &shared, dead_captured, &key(EngineKey::Enter)),
            "con foco vivo, Enter se consume"
        );
        assert!(
            menu_item_key(
                &mut tree,
                &shared,
                dead_captured,
                &key(EngineKey::Character(' '))
            ),
            "con foco vivo, Space se consume"
        );
        assert_eq!(
            dispatched.borrow().as_slice(),
            &[items[0], items[0]],
            "solo corre el callback del foco VIVO, nunca el id capturado muerto"
        );
        assert_eq!(tree.focused(), Some(items[0]), "el foco no cambió");
        assert!(menu.is_open(), "el handler de prueba no cierra el menú");

        // Caso 2: muere el ítem ENFOCADO. `remove` limpia el foco; el handler
        // de teclado invocado directamente con su id obsoleto sale por el
        // guard `focused_item = None` sin tocar `try_invoke_on_click`.
        let dead_focused = items[0];
        tree.remove(dead_focused);
        assert_eq!(tree.focused(), None, "remove limpia el foco");
        assert!(!tree.contains(dead_focused));

        let dispatched_before = dispatched.borrow().len();
        assert!(
            !menu_item_key(&mut tree, &shared, dead_focused, &key(EngineKey::Enter)),
            "sin foco, Enter no se consume"
        );
        assert!(
            !menu_item_key(
                &mut tree,
                &shared,
                dead_focused,
                &key(EngineKey::Character(' '))
            ),
            "sin foco, Space no se consume"
        );
        assert_eq!(
            dispatched.borrow().len(),
            dispatched_before,
            "ningún callback se invoca con el id muerto"
        );
        assert!(menu.is_open(), "el guard no cierra el menú");
    }

    /// U3b-3: con el cierre del ítem en un listener `Observer`, el
    /// `set_on_click` del usuario queda libre: ambos corren y el menú cierra
    /// (Observer se despacha después del slot primario).
    #[test]
    fn control_listener_menu_user_click_runs_and_observer_close_wins() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(Cell::new(None));
        let item_listeners = Rc::new(RefCell::new(Vec::<ListenerId>::new()));
        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            single_item_observer_closing(Rc::clone(&record), Rc::clone(&item_listeners)),
        );
        menu.open(&mut tree, &mut host);

        let item = match record.get() {
            Some(item) => item,
            None => panic!("el ítem debió montarse"),
        };
        let user_clicks = Rc::new(Cell::new(0_u32));
        {
            let clicks = Rc::clone(&user_clicks);
            tree.set_on_click(
                item,
                Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                    clicks.set(clicks.get() + 1);
                }),
            );
        }

        tree.invoke_on_click(item);

        assert_eq!(
            user_clicks.get(),
            1,
            "el slot on_click del usuario corre antes del cierre Observer"
        );
        assert!(!menu.is_open(), "el listener Observer cierra el menú");
        assert!(menu.menu().is_none());
        assert!(!tree.contains(item), "el cierre desmonta el ítem");
        assert!(
            item_listeners
                .borrow()
                .iter()
                .all(|listener| !tree.has_listener(*listener)),
            "el listener murió con el ítem al cerrar"
        );
    }

    /// U3b-3: con un `set_on_key` de usuario en los ítems, las teclas de
    /// navegación/activación siguen consumidas por el listener Component del
    /// menú y no llegan al slot del usuario.
    #[test]
    fn control_listener_menu_navigation_keys_stay_consumed_with_user_key_slot() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(RefCell::new(Vec::new()));
        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            three_items(Rc::clone(&record)),
        );
        menu.open(&mut tree, &mut host);

        let items = record.borrow().clone();
        let user_keys = Rc::new(Cell::new(0_u32));
        for &item in &items {
            let keys = Rc::clone(&user_keys);
            tree.set_on_key(
                item,
                Box::new(move |_tree: &mut WidgetTree, _info: &KeyInfo| -> bool {
                    keys.set(keys.get() + 1);
                    false
                }),
            );
        }

        assert!(
            tree.invoke_on_key(items[0], &key(EngineKey::ArrowDown)),
            "ArrowDown se consume con el slot on_key ocupado"
        );
        assert_eq!(tree.focused(), Some(items[1]), "la navegación sigue");
        assert_eq!(
            user_keys.get(),
            0,
            "las teclas consumidas no llegan al slot del usuario"
        );

        assert!(
            tree.invoke_on_key(items[1], &key(EngineKey::Enter)),
            "Enter se consume con el slot on_key ocupado"
        );
        assert_eq!(
            user_keys.get(),
            0,
            "Enter consumido por el menú no llega al slot del usuario"
        );
        assert!(!menu.is_open(), "Enter activa el ítem y su click cierra");
    }

    /// U3b-3: cerrar y desmontar el scope liberan los listeners de teclado del
    /// menú (`has_listener == false`).
    #[test]
    fn control_listener_menu_close_and_dismount_release_listeners() {
        let (mut tree, mut scope, mut host, anchor) = setup();
        let record = Rc::new(RefCell::new(Vec::new()));
        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            three_items(Rc::clone(&record)),
        );

        menu.open(&mut tree, &mut host);
        let first = menu.listeners.clone();
        assert_eq!(first.len(), 3, "un listener de teclado por ítem");
        assert!(
            first.iter().all(|listener| tree.has_listener(*listener)),
            "los listeners Component quedan registrados"
        );

        menu.close(&mut tree, &mut host);
        assert!(
            first.iter().all(|listener| !tree.has_listener(*listener)),
            "close libera los listeners de la apertura"
        );

        menu.open(&mut tree, &mut host);
        let second = menu.listeners.clone();
        assert_eq!(second.len(), 3);
        assert!(
            second.iter().all(|listener| tree.has_listener(*listener)),
            "la reapertura registra listeners nuevos"
        );

        scope.dismount(&mut tree);
        assert!(
            second.iter().all(|listener| !tree.has_listener(*listener)),
            "el dismount del owner libera los listeners del menú"
        );
    }

    /// Regresión: los ciclos `open`/`close` NO acumulan subscopes ni
    /// listeners en el owner. Cada apertura crea un subscope en `Portal::new`;
    /// `close_content` debe desmontarlo y podarlo, o `ScopeStats::children`
    /// crece con cada ciclo y los listeners quedan retenidos.
    #[test]
    fn control_listener_menu_open_close_cycles_do_not_grow_scope() {
        let (mut tree, scope, mut host, anchor) = setup();
        let record = Rc::new(RefCell::new(Vec::new()));
        let mut menu = AnchoredMenu::new(
            &scope,
            &mut tree,
            &mut host,
            anchor,
            three_items(Rc::clone(&record)),
        );

        assert_eq!(
            (scope.stats().children, scope.stats().live_children),
            (0, 0),
            "el owner nace sin subscopes"
        );

        for cycle in 0..5 {
            menu.open(&mut tree, &mut host);
            let listeners = menu.listeners.clone();
            assert_eq!(
                listeners.len(),
                3,
                "ciclo {cycle}: listeners de la apertura"
            );
            assert_eq!(
                (scope.stats().children, scope.stats().live_children),
                (1, 1),
                "ciclo {cycle}: un único subscope vivo por apertura"
            );
            assert!(
                listeners
                    .iter()
                    .all(|listener| tree.has_listener(*listener)),
                "ciclo {cycle}: los listeners están registrados"
            );

            menu.close(&mut tree, &mut host);
            assert_eq!(
                (scope.stats().children, scope.stats().live_children),
                (0, 0),
                "ciclo {cycle}: close desmonta y poda el subscope del portal"
            );
            assert!(
                listeners
                    .iter()
                    .all(|listener| !tree.has_listener(*listener)),
                "ciclo {cycle}: no quedan listeners vivos tras close"
            );
        }

        assert!(scope.is_mounted(), "la poda no desmonta al owner");
    }
}
