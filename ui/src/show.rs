//! F-03 — `Show`: condicional que MONTA y DESMONTA contenido.
//!
//! Un [`Show`] es el equivalente retained-mode de un `if` en la vista: su
//! contenido existe en el árbol visual SOLO mientras la condición es `true`.
//! A diferencia de "ocultar" (paint transparente, tamaño cero), aquí el
//! subárbol se **crea** al pasar a visible y se **destruye** al ocultar: los
//! nodos, sus suscripciones y sus cleanups viven y mueren con el scope de
//! contenido del `Show`.
//!
//! # Contrato
//!
//! 1. **Montaje único por transición**: `set_visible(tree, true, mount)` corre
//!    la closure `mount` EXACTAMENTE una vez por cada transición `false→true`.
//!    Llamarlo de nuevo con `true` (ya visible) es **no-op idempotente**: la
//!    closure recibida se descarta sin ejecutarse. Un bucle de frame que llame
//!    `set_visible(true)` en cada tick NO re-ejecuta el constructor: el
//!    contenido se monta una sola vez.
//! 2. **Desmontaje al ocultar**: `set_visible(tree, false, _)` destruye todo
//!    lo montado por el `Show` —nodos, suscripciones y cleanups— vía
//!    [`Scope::dismount`] sobre su scope de contenido. Llamarlo ya oculto es
//!    no-op. La closure `mount` NO se corre al ocultar.
//! 3. **Remount = estado fresco**: tras `false→true` el contenido se
//!    reconstruye desde cero con un scope NUEVO. El estado local del contenido
//!    anterior (signals propios, handlers, foco, caches de layout, texto
//!    editado por el usuario…) se PIERDE, exactamente como la spec exige.
//! 4. **Sin keep-alive en v1**: no hay variante "ocultar pero conservar
//!    estado". Si se necesita, será una API explícita aparte (pendiente); este
//!    módulo no la simula con paints ni con subárboles descolgados.
//!
//! # Jerarquía de ownership
//!
//! [`Show::new`] toma un subscope del scope que le pasa el llamador
//! (`parent_scope.child()`); ese subscope es el dueño de TODO lo que monte la
//! closure (la closure recibe ese `&Scope` y debe registrar ahí sus nodos con
//! `scope.own_in(tree, id)`). El `Show` registra además, por su cuenta
//! (`self.scope.own_in(tree, root)`),
//! el [`WidgetId`] raíz que retorna `mount`, de modo que el desmonte no
//! depende de la buena voluntad de la closure.
//!
//! Consecuencias:
//!
//! * Desmontar el `parent_scope` desmonta también el scope vigente del `Show`
//!   y, con él, su contenido (post-orden: hijos antes que el padre).
//! * Cada ciclo `true→false→true` crea un subscope NUEVO colgado del
//!   `parent_scope`, porque un [`Scope`] desmontado es terminal (su
//!   `dismount` es idempotente y no se "reabre").
//! * Al ocultar, el `Show` retira del padre el registro del subscope recién
//!   desmontado con [`Scope::prune_disposed_children`]: el
//!   [`ScopeStats::children`](crate::scope::ScopeStats::children) del
//!   `parent_scope` no acumula un registro por cada ciclo de montaje. Es una
//!   poda EXPLÍCITA de este módulo (el [`Scope`] no poda automáticamente):
//!   solo descarta registros ya `disposed`, no desmonta, no corre cleanups
//!   extra y no afecta a otros hijos vivos del padre. Otros subscopes
//!   desmontados que el padre tuviera de antes también se retiran en esa
//!   misma pasada, porque la poda actúa sobre TODOS los hijos directos
//!   disposed.
//! * Si el `Show` se DROPEA sin desmontar, su scope de contenido sigue
//!   registrado en el padre (enlace fuerte padre→hijo): el dismount del padre
//!   lo alcanzará igualmente. Lo que NO ocurre es que el `Drop` del `Show`
//!   remueva nodos por sí solo — el mismo contrato de [`Scope`]: el desmonte
//!   es explícito.
//! * Si el `parent_scope` ya está desmontado cuando se pide montar, el
//!   `Show` NO monta (no-op defensivo): registrar un hijo en un scope
//!   disposed crearía un huérfano que nadie desmontaría. [`Show::new`] sobre
//!   un padre desmontado recibe un subscope ya desmontado (`Scope::child` no
//!   crea huérfanos operativos) y el `Show` queda inerte.
//! * **Desmonte externo**: si el scope de contenido se desmontó por fuera
//!   (p. ej. alguien desmontó el clon de `show.scope()`), la bandera lógica
//!   `visible` queda obsoleta. [`Show::set_visible`] la RECONCILIA antes de
//!   aplicar la transición: limpia `content`, pasa a oculto y poda el
//!   registro; un `true` posterior remonta con estado fresco.
//!
//! # El parámetro `parent` de `mount`
//!
//! `mount` recibe `Option<WidgetId>` como ancla visual. El `Show` **no posee
//! nodo host** (no crea un contenedor artificial), así que en v1 ese
//! parámetro vale SIEMPRE `None`. Si el contenido necesita colgar de un
//! contenedor concreto, la closure captura el [`WidgetId`] del padre en su
//! entorno y lo usa en `create_widget(Some(parent), …)`.
//!
//! # Hilos
//!
//! Igual que [`Scope`] y el `WidgetTree`, el `Show` es de hilo UI (no `Send`):
//! todas sus operaciones mutan el árbol en el hilo que lo posee. Las closures
//! de `mount` corren de forma SÍNCRONA dentro de `set_visible`; no hay
//! reentrancia posible porque el `Show` no retiene ningún borrow del árbol
//! mientras las ejecuta.

use engine::tree::{WidgetId, WidgetTree};
use engine::unwind::FirstPanic;

use crate::scope::{Scope, ensure_tree};

/// Condicional con contenido propio: monta al ponerse visible y desmonta al
/// ocultarse (contrato completo en la doc del módulo).
///
/// El estado lo forman el scope de contenido vigente, el id raíz de lo montado
/// y la bandera de visibilidad lógica. Ver [`Show::set_visible`] para las
/// transiciones y [`Show::is_visible`] para la consulta.
pub struct Show {
    /// Scope del llamador: fuente de los subscopes de contenido (uno por
    /// ciclo de montaje, porque un scope desmontado es terminal).
    parent_scope: Scope,
    /// Scope de contenido VIGENTE: dueño de los nodos del montaje actual.
    /// Tras `set_visible(false)` queda `disposed` y se reemplaza en el
    /// siguiente montaje.
    scope: Scope,
    /// Id raíz que retornó la última `mount` (registrado como owned en
    /// `scope`). `None` mientras está desmontado.
    content: Option<WidgetId>,
    /// Visibilidad pedida por el llamador. `is_visible` la combina con el
    /// estado real del scope para no mentir si el padre desmontó por fuera.
    visible: bool,
}

impl Show {
    /// Crea un `Show` DESMONTADO dentro de `parent_scope`.
    ///
    /// Ya reserva el primer subscope de contenido (`parent_scope.child()`),
    /// que se usará en el primer `false→true`; hasta entonces está vacío y no
    /// hay ningún nodo en el árbol. Si el ciclo de vida termina sin montar,
    /// ese subscope vacío es inerte (y lo desmontará el padre si se desmonta).
    #[must_use]
    pub fn new(parent_scope: &Scope) -> Self {
        let parent_scope = parent_scope.clone();
        let scope = parent_scope.child();
        Self {
            parent_scope,
            scope,
            content: None,
            visible: false,
        }
    }

    /// Aplica la transición de visibilidad.
    ///
    /// * `true` y ya visible → **no-op**: `mount` NO se ejecuta (se descarta).
    /// * `false→true` → corre `mount(tree, &scope, None)` exactamente UNA vez,
    ///   registra el [`WidgetId`] retornado como owned del scope de contenido
    ///   y lo expone en [`Show::content`]. Si el scope del ciclo anterior está
    ///   desmontado, se crea un subscope nuevo (estado fresco garantizado).
    /// * `true→false` → desmonta el scope de contenido: nodos, suscripciones y
    ///   cleanups del contenido se liberan ([`Scope::dismount`]); después
    ///   retira del `parent_scope` el registro de ese subscope ya desmontado
    ///   ([`Scope::prune_disposed_children`]), de modo que
    ///   `parent_scope.stats().children` no acumule historial de ciclos.
    /// * `false` y ya oculto → **no-op**.
    ///
    /// Antes de decidir la transición se reconcilia un desmonte EXTERNO del
    /// scope de contenido: si la bandera lógica era `true` pero el scope está
    /// `disposed`, se limpia `content`, se pasa a oculto y se poda el registro
    /// del padre. Así un `true` posterior remonta (estado fresco) en vez de
    /// quedar atrapado en el early-return de idempotencia, y un `false`
    /// posterior no miente sobre el contenido.
    ///
    /// Recuperación 2D (§3): si el scope de contenido NO está desmontado pero
    /// su raíz ya no está en el árbol (borrado externo), primero se desmonta
    /// ese scope —listeners, suscripciones y cleanups liberados— y se poda su
    /// registro del padre; recién entonces se evalúa la transición pedida. Un
    /// `true` monta contenido fresco en un subscope nuevo; un `false` deja el
    /// `Show` oculto. La identidad del árbol se valida antes de estos efectos
    /// (árbol ajeno: no-op, sin cambios en el componente).
    ///
    /// Excepciones de §3 (no cubiertas por la recuperación): handles que el
    /// llamador conserva (p. ej. el editor guarda su instantánea), trabajos
    /// asíncronos cuyo interés se canceló pero siguen corriendo, un
    /// [`BindingHandle`](engine::state::binding::BindingHandle) de un nodo ya
    /// borrado (inerte, `cancel` devuelve `false`) e ids crudos guardados por
    /// el llamador.
    ///
    /// La closure `mount` DEBE registrar en `scope` cada nodo que cree (o al
    /// menos el subárbol que retorna): el `Show` solo se hace responsable del
    /// id raíz. Debe ser `FnOnce` porque el montaje es único por transición;
    /// no se guarda ni se re-ejecuta en frames posteriores.
    ///
    /// # Panics
    ///
    /// La closure puede paniquear si crea un widget bajo un padre obsoleto
    /// (contrato del [`WidgetTree`]); el `Show` no lo evita.
    pub fn set_visible<F>(&mut self, tree: &mut WidgetTree, visible: bool, mount: F)
    where
        F: FnOnce(&mut WidgetTree, &Scope, Option<WidgetId>) -> WidgetId,
    {
        // Procedencia primero (2D.0 §5.2-5.5): un `Show` de otro árbol no
        // ejecuta la closure, no crea subscopes ni nodos ni cambia estado.
        if !ensure_tree(&self.parent_scope, tree, "Show::set_visible") {
            return;
        }

        // Reconciliación de desmonte EXTERNO: si el scope de contenido murió
        // por fuera mientras la bandera lógica era `true`, el estado está
        // obsoleto. Se limpia SIN tocar el árbol (los nodos ya no están) y se
        // poda el registro del padre; después la transición pedida se evalúa
        // sobre el estado real.
        if self.visible && self.scope.disposed() {
            self.content = None;
            self.visible = false;
            self.parent_scope.prune_disposed_children();
        }

        // Recuperación 2D §3: el contenido lógico sigue montado (el scope no
        // está disposed) pero su raíz ya no está en el árbol (borrado
        // externo). Antes de decidir la transición, desmontar el scope
        // anterior para liberar listeners, suscripciones y cleanups, y podar
        // su registro del padre. El estado lógico pasa a oculto; un `true`
        // posterior monta contenido fresco por el camino normal.
        if !self.scope.disposed() && self.content.is_some_and(|root| !tree.contains(root)) {
            let mut panics = FirstPanic::new();
            panics.run(|| self.scope.dismount(tree));
            self.parent_scope.prune_disposed_children();
            self.content = None;
            self.visible = false;
            panics.resume();
        }

        // Idempotencia en ambos sentidos: sin transición no hay trabajo.
        if visible == self.visible {
            return;
        }

        if visible {
            // Montar sin padre vivo dejaría un subscope huérfano que el
            // dismount del padre nunca alcanzaría: no-op defensivo.
            if self.parent_scope.disposed() {
                return;
            }
            // Un scope desmontado no se reabre: el remount estrena subscope
            // (y con él, estado fresco para el contenido).
            if self.scope.disposed() {
                self.scope = self.parent_scope.child();
            }
            // `None`: el `Show` no tiene nodo host; la closure captura su
            // ancla visual si la necesita (ver la doc del módulo).
            let root = mount(tree, &self.scope, None);
            // Ownership del `Show`: no dependemos de que la closure registre
            // el id raíz para poder desmontar. La procedencia ya se validó:
            // un error aquí es una invariante rota, no un caso silencioso.
            match self.scope.own_in(tree, root) {
                Ok(owned) => {
                    debug_assert_eq!(owned, root, "Scope::own_in devuelve el mismo id");
                    self.content = Some(owned);
                    self.visible = true;
                }
                Err(error) => {
                    debug_assert!(
                        false,
                        "Show::set_visible: own_in falló tras validar procedencia ({error})"
                    );
                    if tree.contains(root) {
                        tree.remove(root);
                    }
                    self.content = None;
                    self.visible = false;
                }
            }
        } else {
            // Desmonte completo del contenido (nodos + subs + cleanups).
            // Idempotente por contrato de `Scope`, aunque aquí ya esté vivo.
            let mut panics = FirstPanic::new();
            panics.run(|| self.scope.dismount(tree));
            // El scope de contenido es terminal; retirar su registro del
            // padre evita que `ScopeStats::children` acumule un hijo por
            // ciclo. Es una poda EXPLÍCITA (el `Scope` no poda solo): no
            // desmonta, no corre cleanups extra y no toca a los hijos vivos.
            // `self.scope` conserva su `Rc`: sigue consultable (`disposed`)
            // y la decisión de remount no cambia.
            self.parent_scope.prune_disposed_children();
            self.content = None;
            self.visible = false;
            // Con el contenido ya cerrado también para `Show`.
            panics.resume();
        }
    }

    /// ¿Hay contenido montado? Combina la bandera lógica con el estado real
    /// del scope de contenido: si el padre desmontó el contenido por fuera,
    /// retorna `false` (no miente sobre lo que hay en el árbol).
    ///
    /// Consulta LÓGICA (2D §3): no recibe el árbol, así que no reconcilia un
    /// borrado externo del nodo raíz. Puede devolver `true` (y [`Show::content`]
    /// un id ausente) hasta la próxima operación con árbol
    /// ([`Show::set_visible`]), que ejecuta la recuperación.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.visible && self.scope.is_mounted()
    }

    /// Id raíz del contenido montado, o `None` si está oculto.
    ///
    /// El id es válido mientras `is_visible()` sea `true`; tras el desmonte
    /// queda obsoleto (slotmap generacional: no colisiona con ids futuros).
    ///
    /// Consulta LÓGICA (2D §3): no recibe el árbol, así que puede conservar un
    /// id ya ausente del árbol hasta la próxima operación con árbol.
    #[must_use]
    pub fn content(&self) -> Option<WidgetId> {
        self.content
    }

    /// Vista de solo lectura del scope de contenido VIGENTE.
    ///
    /// Es el dueño de lo montado en el ciclo actual; tras `set_visible(false)`
    /// está `disposed`. Útil para inspección y para los tests; el ciclo de
    /// vida no se gestiona desde fuera.
    #[must_use]
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use engine::taffy::Style;

    use crate::compose::text_paint;
    use crate::scope::ScopeStats;

    use super::*;

    /// Widget contenedor de prueba (Paint::None: no toca texto ni GPU).
    fn node(tree: &mut WidgetTree, parent: Option<WidgetId>) -> WidgetId {
        tree.create_widget(parent, Style::default(), engine::tree::Paint::None)
    }

    /// Contenido de un `Paint::Text`; paniquea si el paint es de otra
    /// variante (aserción de los tests).
    fn text_content(tree: &WidgetTree, id: WidgetId) -> String {
        match tree.paint(id) {
            engine::tree::Paint::Text { content, .. } => content.clone(),
            other => panic!("se esperaba Paint::Text, obtuve {other:?}"),
        }
    }

    /// 1. `true` monta (el nodo está en el árbol y el scope vivo) y `false`
    ///    desmonta (nodo fuera, scope disposed). La closure NO corre al
    ///    ocultar.
    #[test]
    fn show_mounts_on_true_dismounts_on_false() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let parent_scope = Scope::new();
        let mut show = Show::new(&parent_scope);

        assert!(!show.is_visible(), "nace desmontado");
        assert!(show.content().is_none());

        show.set_visible(&mut tree, true, |tree, scope, parent| {
            assert!(
                parent.is_none(),
                "el Show no tiene nodo host: parent = None"
            );
            let id = node(tree, Some(root));
            scope
                .own_in(tree, id)
                .expect("scope de contenido vinculado")
        });

        let content = match show.content() {
            Some(id) => id,
            None => panic!("tras montar debe haber id raíz"),
        };
        assert!(tree.contains(content), "el contenido está en el árbol");
        assert!(show.is_visible());
        assert!(
            show.scope().is_mounted(),
            "el scope de contenido sigue vivo"
        );

        // Al ocultar, `mount` no debe ejecutarse: si lo hiciera, paniquearía.
        show.set_visible(&mut tree, false, |_, _, _| {
            panic!("mount no debe correr al desmontar")
        });

        assert!(!tree.contains(content), "el contenido salió del árbol");
        assert!(!show.is_visible());
        assert!(
            !show.scope().is_mounted(),
            "el scope de contenido quedó desmontado"
        );
        assert!(show.content().is_none());
    }

    /// 2. `mount` corre UNA vez por transición `false→true`: tres `true`
    ///    seguidos = 1 invocación; `false` + `true` = 2.
    #[test]
    fn mount_closure_runs_once_per_transition() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let parent_scope = Scope::new();
        let mut show = Show::new(&parent_scope);
        let calls = Arc::new(Mutex::new(0_usize));

        /// Pide montar con una closure que cuenta invocaciones y crea un
        /// nodo bajo `root`.
        fn mount_counted(
            show: &mut Show,
            tree: &mut WidgetTree,
            root: WidgetId,
            calls: &Arc<Mutex<usize>>,
        ) {
            let counter = Arc::clone(calls);
            show.set_visible(tree, true, move |tree, scope, _| {
                *counter.lock().unwrap_or_else(|e| e.into_inner()) += 1;
                let id = node(tree, Some(root));
                scope
                    .own_in(tree, id)
                    .expect("scope de contenido vinculado")
            });
        }

        mount_counted(&mut show, &mut tree, root, &calls);
        mount_counted(&mut show, &mut tree, root, &calls);
        mount_counted(&mut show, &mut tree, root, &calls);
        assert_eq!(
            *calls.lock().unwrap_or_else(|e| e.into_inner()),
            1,
            "tres `true` seguidos = un solo montaje (idempotente)"
        );

        show.set_visible(&mut tree, false, |_, _, _| {
            panic!("mount no debe correr al desmontar")
        });
        mount_counted(&mut show, &mut tree, root, &calls);
        assert_eq!(
            *calls.lock().unwrap_or_else(|e| e.into_inner()),
            2,
            "la transición false→true vuelve a montar una sola vez"
        );
    }

    /// 3. Remount = estado fresco: el segundo montaje reconstruye el
    ///    contenido desde cero (otro id, texto del SEGUNDO montaje). El primer
    ///    subárbol queda muerto.
    #[test]
    fn state_resets_on_remount() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let parent_scope = Scope::new();
        let mut show = Show::new(&parent_scope);

        // Contador de montajes: el contenido estampa el número de llamada,
        // como haría un estado local que se reinicia.
        let mounts = Arc::new(Mutex::new(0_usize));

        let counter = Arc::clone(&mounts);
        show.set_visible(&mut tree, true, move |tree, scope, _| {
            let n = {
                let mut guard = counter.lock().unwrap_or_else(|e| e.into_inner());
                *guard += 1;
                *guard
            };
            let id = tree.create_widget(
                Some(root),
                Style::default(),
                text_paint(format!("montaje-{n}"), 14.0, [0.1, 0.1, 0.12, 1.0]),
            );
            scope
                .own_in(tree, id)
                .expect("scope de contenido vinculado")
        });

        let first = match show.content() {
            Some(id) => id,
            None => panic!("primer montaje sin id"),
        };
        assert_eq!(text_content(&tree, first), "montaje-1");

        show.set_visible(&mut tree, false, |_, _, _| unreachable!());
        assert!(!tree.contains(first));

        let counter = Arc::clone(&mounts);
        show.set_visible(&mut tree, true, move |tree, scope, _| {
            let n = {
                let mut guard = counter.lock().unwrap_or_else(|e| e.into_inner());
                *guard += 1;
                *guard
            };
            let id = tree.create_widget(
                Some(root),
                Style::default(),
                text_paint(format!("montaje-{n}"), 14.0, [0.1, 0.1, 0.12, 1.0]),
            );
            scope
                .own_in(tree, id)
                .expect("scope de contenido vinculado")
        });

        let second = match show.content() {
            Some(id) => id,
            None => panic!("segundo montaje sin id"),
        };
        assert_ne!(first, second, "el remount crea nodos nuevos");
        assert!(!tree.contains(first), "el subárbol viejo quedó desmontado");
        assert_eq!(
            text_content(&tree, second),
            "montaje-2",
            "estado fresco: el contenido refleja el SEGUNDO montaje, no el primero"
        );
    }

    /// 4. Ocultar un `Show` que nunca se montó es no-op: sin panic, sin
    ///    nodos y con el scope de contenido virgen (nada que desmontar).
    #[test]
    fn show_false_when_never_mounted_is_noop() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let parent_scope = Scope::new();
        let mut show = Show::new(&parent_scope);

        let before = tree.len();
        show.set_visible(&mut tree, false, |_, _, _| {
            panic!("mount no debe correr al ocultar un Show nunca montado")
        });

        assert!(!show.is_visible());
        assert!(show.content().is_none());
        assert_eq!(tree.len(), before, "no se creó ningún nodo");
        assert!(tree.contains(root), "la raíz intacta");
        assert!(
            show.scope().is_mounted(),
            "sin transición no hay desmonte: el scope sigue virgen"
        );
    }

    /// 5. `Show` anidado: el contenido de un `Show` puede contener otro. Al
    ///    desmontar el PADRE, el dismount recursivo del scope arrastra el
    ///    subscope del hijo (su contenido y sus cleanups) y también el nodo
    ///    host que el padre registró.
    #[test]
    fn show_inside_show() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let outer_scope = Scope::new();
        let mut outer = Show::new(&outer_scope);

        // El `Show` interno sobrevive al final de la closure para poder
        // inspeccionar su scope después.
        let inner: Rc<RefCell<Option<Show>>> = Rc::new(RefCell::new(None));
        let inner_slot = Rc::clone(&inner);

        outer.set_visible(&mut tree, true, move |tree, scope, _| {
            // Nodo host del padre: lo registra el scope de contenido externo.
            let host = node(tree, Some(root));
            let host = scope
                .own_in(tree, host)
                .expect("scope de contenido vinculado");

            // El hijo se cuelga del scope del padre: su subscope queda
            // registrado en la misma jerarquía lógica.
            let mut child = Show::new(scope);
            child.set_visible(tree, true, move |tree, child_scope, _| {
                let text = tree.create_widget(
                    Some(host),
                    Style::default(),
                    text_paint("anidado", 14.0, [0.1, 0.1, 0.12, 1.0]),
                );
                child_scope
                    .own_in(tree, text)
                    .expect("scope de contenido vinculado")
            });

            *inner_slot.borrow_mut() = Some(child);
            host
        });

        let host = match outer.content() {
            Some(id) => id,
            None => panic!("el padre debe tener contenido montado"),
        };
        let (text, inner_scope) = {
            let guard = inner.borrow();
            let child = match guard.as_ref() {
                Some(show) => show,
                None => panic!("el Show interno debe haberse guardado"),
            };
            let text = match child.content() {
                Some(id) => id,
                None => panic!("el Show interno debe tener contenido montado"),
            };
            (text, child.scope().clone())
        };
        assert!(tree.contains(host) && tree.contains(text));
        assert!(inner_scope.is_mounted());

        // Ocultar al padre desmonta en cascada: subscope del hijo primero.
        outer.set_visible(&mut tree, false, |_, _, _| unreachable!());

        assert!(!tree.contains(host), "el host del padre salió del árbol");
        assert!(
            !tree.contains(text),
            "el contenido del hijo murió con el dismount del padre"
        );
        assert!(
            inner_scope.disposed(),
            "el subscope del hijo se desmontó en cascada"
        );
        assert!(!outer.is_visible());
    }

    /// 6. 100 ciclos `true→false`: cada ocultar desmonta el contenido y poda
    ///    su registro del padre. Tras el último ocultar, el padre no acumula
    ///    hijos (0 registros), el árbol vuelve a la raíz de baseline, el scope
    ///    de contenido desmontado no retiene recursos y los 100 cleanups
    ///    corrieron exactamente una vez.
    #[test]
    fn hide_prunes_disposed_content_scope_across_cycles() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let baseline_tree = tree.len();
        let parent_scope = Scope::new();
        let mut show = Show::new(&parent_scope);

        let cleanups = Rc::new(RefCell::new(0_usize));
        let cleanup_counter = Rc::clone(&cleanups);

        for cycle in 0..100 {
            let counter = Rc::clone(&cleanup_counter);
            show.set_visible(&mut tree, true, move |tree, scope, _| {
                scope.on_cleanup(move || *counter.borrow_mut() += 1);
                let content = node(tree, Some(root));
                scope
                    .own_in(tree, content)
                    .expect("scope de contenido vinculado")
            });
            assert!(show.is_visible(), "ciclo {cycle}: contenido montado");
            assert_eq!(
                parent_scope.stats().children,
                1,
                "ciclo {cycle}: el scope de contenido vigente está registrado"
            );

            show.set_visible(&mut tree, false, |_, _, _| unreachable!());
            assert!(!show.is_visible(), "ciclo {cycle}: contenido desmontado");
            assert_eq!(
                parent_scope.stats().children,
                0,
                "ciclo {cycle}: ocultar poda el registro del contenido desmontado"
            );
            assert_eq!(
                tree.len(),
                baseline_tree,
                "ciclo {cycle}: el árbol vuelve a la raíz de baseline"
            );
        }

        assert_eq!(
            *cleanups.borrow(),
            100,
            "100 montajes → 100 cleanups, ni uno más"
        );
        assert_eq!(
            show.scope().stats(),
            ScopeStats {
                disposed: true,
                ..ScopeStats::default()
            },
            "el scope de contenido desmontado no retiene recursos"
        );
        assert_eq!(parent_scope.stats().children, 0);
        assert_eq!(parent_scope.stats().live_children, 0);
        assert_eq!(tree.len(), baseline_tree, "solo la raíz de baseline");
        assert!(tree.contains(root));
    }

    /// 7. H4: si el scope de contenido se desmonta POR FUERA, `set_visible`
    ///    reconcilia el estado obsoleto (no early-return): `false` no miente y
    ///    `true` posterior remonta con estado fresco.
    #[test]
    fn lifecycle_1f_set_visible_reconciles_external_content_dismount() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let parent_scope = Scope::new();
        let mut show = Show::new(&parent_scope);

        show.set_visible(&mut tree, true, |tree, scope, _| {
            let content = node(tree, Some(root));
            scope
                .own_in(tree, content)
                .expect("scope de contenido vinculado")
        });
        let first = match show.content() {
            Some(id) => id,
            None => panic!("montaje inicial sin contenido"),
        };

        // Desmonte EXTERNO del scope de contenido (clon retenido).
        let mut external = show.scope().clone();
        external.dismount(&mut tree);

        assert!(!show.is_visible(), "is_visible ya no miente");
        assert!(!tree.contains(first), "el nodo externo ya no está");

        // `false` reconcilia en vez de early-return: limpia content y poda.
        show.set_visible(&mut tree, false, |_, _, _| {
            panic!("mount no corre al ocultar")
        });
        assert!(!show.is_visible());
        assert!(show.content().is_none(), "content obsoleto limpiado");
        assert_eq!(
            parent_scope.stats().children,
            0,
            "el registro del scope desmontado se podó"
        );

        // `true` posterior remonta desde cero (estado fresco).
        show.set_visible(&mut tree, true, |tree, scope, _| {
            let content = node(tree, Some(root));
            scope
                .own_in(tree, content)
                .expect("scope de contenido vinculado")
        });
        let second = match show.content() {
            Some(id) => id,
            None => panic!("el remount debe tener contenido"),
        };
        assert_ne!(first, second, "nodos nuevos tras reconciliar");
        assert!(show.is_visible());
        assert!(tree.contains(second));
        assert_eq!(
            parent_scope.stats().children,
            1,
            "solo el scope de contenido vigente está registrado"
        );
    }

    /// 8. H4: con el `parent_scope` desmontado por fuera, `set_visible(true)`
    ///    NO ejecuta `mount` (no hay dónde colgar) y deja el `Show` oculto e
    ///    inerte, sin panic.
    #[test]
    fn lifecycle_1f_set_visible_with_disposed_parent_is_inert() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let parent_scope = Scope::new();
        let mut show = Show::new(&parent_scope);

        show.set_visible(&mut tree, true, |tree, scope, _| {
            let content = node(tree, Some(root));
            scope
                .own_in(tree, content)
                .expect("scope de contenido vinculado")
        });
        let first = show.content().expect("contenido inicial");

        let mut parent_mut = parent_scope.clone();
        parent_mut.dismount(&mut tree);
        assert!(!show.is_visible());
        assert!(!tree.contains(first));

        show.set_visible(&mut tree, true, |_, _, _| {
            panic!("no debe montar con el padre desmontado")
        });
        assert!(!show.is_visible(), "sigue oculto");
        assert!(show.content().is_none(), "sin contenido obsoleto");
        assert!(tree.contains(root), "el árbol ajeno al Show no se toca");

        // Repetir `false` es no-op silencioso.
        show.set_visible(&mut tree, false, |_, _, _| unreachable!());
        assert!(!show.is_visible());
    }
}
