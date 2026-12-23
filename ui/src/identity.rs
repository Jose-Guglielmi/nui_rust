//! Identidad jerárquica de las instancias vivas.
//!
//! Cada [`Scope`](crate::Scope) hereda la identidad de su padre. Cinco
//! fronteras agregan un segmento:
//!
//! | Frontera | Segmento |
//! |---|---|
//! | Página del `Navigator` | número de instancia, nunca el nombre ni los parámetros |
//! | Componente dentro de `view!` | su `key` |
//! | Lista `for` de `view!` o `KeyedList` | la declaración del `for`, o el `with_key` que la rodea |
//! | Fila de una lista | la clave del elemento |
//! | [`UiContext::with_key`](crate::UiContext::with_key) | la clave que escribe la app |
//!
//! La misma ruta tiene dos usos con requisitos distintos:
//!
//! * **Dentro del proceso** ([`Identity::same`]) se comparan los segmentos por
//!   igualdad de tipo y valor, incluidas las claves de fila que no tienen una
//!   forma textual estable.
//! * **Entre recompilaciones** ([`Identity::stable_path`]) solo sirve el texto.
//!   Una fila aporta su clave si es un entero o una
//!   [`StableKey`](crate::restore::StableKey); con otro tipo la ruta no es
//!   estable (podría ser un dato del usuario) y no se guarda nada bajo ella,
//!   salvo que la app la nombre con `with_key`.
//!
//! Una lista sin nombre (una `KeyedList` a mano sin `with_key`, o dos `for` que
//! no se pueden distinguir) solo es igual a sí misma y no da ruta: la misma
//! clave de fila existe en sus hermanas, y ningún `with_key` interior lo arregla.
//!
//! El registro de restauración es más estricto ([`Identity::restorable_path`]):
//! no acepta ninguna fila sin texto en la ruta, aunque después haya un
//! `with_key`, porque la misma clave dentro de otra fila daría la misma ruta.
//!
//! En release solo se construyen identidades si la app activó la restauración.

use std::any::Any;
use std::cell::{Cell, OnceCell};
use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use crate::restore::StableKey;

/// Clave de fila comparable sin conocer su tipo.
trait RowKey {
    fn same(&self, other: &dyn RowKey) -> bool;
    fn as_any(&self) -> &dyn Any;
}

impl<K: Eq + 'static> RowKey for K {
    fn same(&self, other: &dyn RowKey) -> bool {
        other.as_any().downcast_ref::<K>() == Some(self)
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

enum Segment {
    Page(u64),
    Component(Rc<str>),
    Explicit(Rc<str>),
    /// `None`: lista sin nombre.
    List(Option<Rc<str>>),
    Row(Box<dyn RowKey>),
}

impl Segment {
    /// Añade el texto del segmento a `path`. Una fila sin forma estable no
    /// añade nada.
    fn push_to(&self, path: &mut String) {
        let before = path.len();
        if before > 0 {
            path.push('/');
        }
        match self {
            Self::Page(instance) => path.push_str(&page_segment(*instance)),
            Self::Component(key) => push_key(path, "c:", key),
            Self::Explicit(key) => push_key(path, "k:", key),
            Self::List(Some(name)) => push_key(path, "l:", name),
            Self::List(None) => path.truncate(before),
            Self::Row(key) => {
                if !push_row(path, key.as_any()) {
                    path.truncate(before);
                }
            }
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Page(left), Self::Page(right)) => left == right,
            (Self::Component(left), Self::Component(right))
            | (Self::Explicit(left), Self::Explicit(right)) => left == right,
            (Self::List(Some(left)), Self::List(Some(right))) => left == right,
            (Self::Row(left), Self::Row(right)) => left.same(&**right),
            // Incluye dos listas sin nombre: solo el mismo nodo es igual, y eso
            // ya lo resolvió `Identity::same`.
            _ => false,
        }
    }
}

/// Nodo de la ruta de identidad de un scope.
pub(crate) struct Identity {
    parent: Option<Rc<Identity>>,
    segment: Segment,
    /// Hash de la ruta completa. Solo acelera búsquedas: la igualdad la decide
    /// siempre [`Identity::same`].
    hash: u64,
    /// Texto de los segmentos estables. Se construye al pedirlo: un nivel que
    /// no registra nada no paga una copia de la ruta de sus ancestros.
    path: OnceCell<Rc<str>>,
    stable: bool,
    /// Algún segmento es una fila sin texto estable o una lista sin nombre.
    opaque: bool,
    /// Algún segmento es una lista sin nombre. A diferencia de una fila sin
    /// texto, `with_key` no lo compensa.
    unlisted: bool,
    /// Listas montadas con esta misma identidad. Lo asigna el scope de la lista.
    mounted: OnceCell<Rc<Cell<usize>>>,
}

impl Identity {
    fn child(parent: Option<&Rc<Identity>>, segment: Segment, hashed: impl Hash) -> Rc<Self> {
        let mut hasher = DefaultHasher::new();
        hash(parent).hash(&mut hasher);
        std::mem::discriminant(&segment).hash(&mut hasher);
        hashed.hash(&mut hasher);
        let unnamed = matches!(&segment, Segment::Row(key) if !has_row_text(key.as_any()));
        let unlisted =
            matches!(segment, Segment::List(None)) || parent.is_some_and(|parent| parent.unlisted);
        let stable = match segment {
            _ if unlisted => false,
            Segment::Explicit(_) => true,
            _ => !unnamed && parent.is_none_or(|parent| parent.stable),
        };
        Rc::new(Self {
            parent: parent.cloned(),
            segment,
            hash: hasher.finish(),
            path: OnceCell::new(),
            stable,
            opaque: unnamed || unlisted || parent.is_some_and(|parent| parent.opaque),
            unlisted,
            mounted: OnceCell::new(),
        })
    }

    fn path(&self) -> &Rc<str> {
        self.path.get_or_init(|| {
            let (mut base, mut nodes) = ("", vec![self]);
            // Ancestro más cercano con varios descendientes: guardar también su
            // texto evita recorrer toda la ruta en cada hermano.
            let mut shared: Option<&Self> = None;
            let mut current = self.parent.as_ref();
            while let Some(node) = current {
                if let Some(path) = node.path.get() {
                    base = path;
                    break;
                }
                if shared.is_none() && Rc::strong_count(node) > 3 {
                    shared = Some(node);
                }
                nodes.push(node);
                current = node.parent.as_ref();
            }
            let mut path = String::from(base);
            for node in nodes.into_iter().rev() {
                node.segment.push_to(&mut path);
                if shared.is_some_and(|shared| std::ptr::eq(shared, node)) {
                    let _ = node.path.set(path.as_str().into());
                }
            }
            path.into()
        })
    }

    pub(crate) fn page(parent: Option<&Rc<Identity>>, instance: u64) -> Rc<Self> {
        Self::child(parent, Segment::Page(instance), instance)
    }

    pub(crate) fn component(parent: Option<&Rc<Identity>>, key: &str) -> Rc<Self> {
        Self::child(parent, Segment::Component(key.into()), key)
    }

    pub(crate) fn explicit(parent: Option<&Rc<Identity>>, key: &str) -> Rc<Self> {
        Self::child(parent, Segment::Explicit(key.into()), key)
    }

    /// Una lista. `name` sale de la declaración del `for`; sin él vale el
    /// `with_key` que la rodea, que la app escribió para distinguirla.
    pub(crate) fn list(parent: Option<&Rc<Identity>>, name: Option<&str>) -> Rc<Self> {
        let keyed = parent.is_some_and(|parent| matches!(parent.segment, Segment::Explicit(_)));
        let name = name.or(keyed.then_some(""));
        Self::child(parent, Segment::List(name.map(Into::into)), name)
    }

    /// `false` para una lista sin nombre, que solo es igual a sí misma.
    /// ¿Es una fila de lista?
    pub(crate) fn is_row(&self) -> bool {
        matches!(self.segment, Segment::Row(_))
    }

    /// ¿Es una página del navegador?
    pub(crate) fn is_page(&self) -> bool {
        matches!(self.segment, Segment::Page(_))
    }

    pub(crate) fn is_named(&self) -> bool {
        !matches!(self.segment, Segment::List(None))
    }

    /// Asocia el contador de listas montadas con esta identidad.
    pub(crate) fn count_mounted(&self, mounted: Rc<Cell<usize>>) {
        let _ = self.mounted.set(mounted);
    }

    pub(crate) fn mounted(&self) -> Option<&Rc<Cell<usize>>> {
        self.mounted.get()
    }

    /// ¿Está dentro de una lista que comparte identidad con otra montada? No se
    /// puede saber a cuál pertenece su estado.
    #[cfg(debug_assertions)]
    pub(crate) fn in_repeated_list(identity: Option<&Rc<Self>>) -> bool {
        std::iter::successors(identity, |identity| identity.parent.as_ref())
            .any(|identity| identity.mounted().is_some_and(|mounted| mounted.get() > 1))
    }

    /// `hashed` reparte las filas de la lista; dos claves distintas pueden
    /// coincidir en él, porque la igualdad la decide la clave.
    pub(crate) fn row<K: Eq + Clone + 'static>(
        parent: Option<&Rc<Identity>>,
        key: &K,
        hashed: impl Hash,
    ) -> Rc<Self> {
        Self::child(parent, Segment::Row(Box::new(key.clone())), hashed)
    }

    /// Ruta válida entre recompilaciones, o `None` si algún segmento no lo es.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    pub(crate) fn stable_path(&self) -> Option<&str> {
        self.stable.then(|| &**self.path())
    }

    /// Ruta bajo la que se puede restaurar estado, o `None` si contiene una
    /// fila sin texto estable o una lista sin nombre.
    pub(crate) fn restorable_path(&self) -> Option<Rc<str>> {
        (!self.opaque).then(|| Rc::clone(self.path()))
    }

    /// ¿Es la misma ruta, segmento a segmento?
    pub(crate) fn same(left: Option<&Rc<Self>>, right: Option<&Rc<Self>>) -> bool {
        let (mut left, mut right) = (left, right);
        loop {
            match (left, right) {
                (None, None) => return true,
                (Some(a), Some(b)) => {
                    if Rc::ptr_eq(a, b) {
                        return true;
                    }
                    if a.hash != b.hash || !a.segment.same(&b.segment) {
                        return false;
                    }
                    (left, right) = (a.parent.as_ref(), b.parent.as_ref());
                }
                _ => return false,
            }
        }
    }
}

/// Hash de una ruta; la raíz sin segmentos vale 0.
pub(crate) fn hash(identity: Option<&Rc<Identity>>) -> u64 {
    identity.map_or(0, |identity| identity.hash)
}

/// Primer segmento de las claves que pertenecen a una página.
pub(crate) fn page_segment(instance: u64) -> String {
    format!("p:{instance}")
}

/// Evita que una clave de la app se confunda con los separadores de la ruta.
fn push_key(path: &mut String, kind: &str, key: &str) {
    path.push_str(kind);
    for ch in key.chars() {
        if matches!(ch, '%' | '/' | '|') || ch.is_control() {
            let _ = write!(path, "%{:02x}", ch as u32);
        } else {
            path.push(ch);
        }
    }
}

/// Añade una clave entera o declarada estable por la app. El texto de un entero
/// es su valor, sin el tipo: cambiar `u32` por `u64`, o pasar de 32 a 64 bits,
/// no cambia de qué elemento se habla. Las demás pueden
/// contener datos del usuario y no se escriben nunca en un snapshot: `false`.
fn push_row(path: &mut String, key: &dyn Any) -> bool {
    macro_rules! integers {
        ($($ty:ty),*) => {$(
            if let Some(number) = key.downcast_ref::<$ty>() {
                let _ = write!(path, "r:{number}");
                return true;
            }
        )*};
    }
    if let Some(key) = key.downcast_ref::<StableKey>() {
        push_key(path, "s:", key.as_str());
        return true;
    }
    integers!(
        u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize
    );
    false
}

/// ¿Escribiría algo [`push_row`]?
/// Segmento de ruta de una fila con clave `key`, o `None` si esa clave no es
/// restaurable (solo enteros y [`StableKey`]). Es el mismo texto que usa la ruta
/// de la fila montada.
pub(crate) fn row_segment(key: &dyn Any) -> Option<String> {
    let mut segment = String::new();
    push_row(&mut segment, key).then_some(segment)
}

fn has_row_text(key: &dyn Any) -> bool {
    macro_rules! any_of {
        ($($ty:ty),*) => { false $(|| key.is::<$ty>())* };
    }
    any_of!(
        u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize, StableKey
    )
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::Identity;
    use crate::restore::StableKey;

    #[test]
    fn la_ruta_distingue_pagina_componente_fila_y_clave() {
        let a = Identity::page(None, 1);
        let b = Identity::page(None, 2);
        let a_envio = Identity::component(Some(&a), "envio");
        let b_envio = Identity::component(Some(&b), "envio");
        assert_eq!(a_envio.stable_path(), Some("p:1/c:envio"));
        assert!(!Identity::same(Some(&a_envio), Some(&b_envio)));
        assert!(Identity::same(
            Some(&a_envio),
            Some(&Identity::component(Some(&a), "envio"))
        ));
        assert!(!Identity::same(
            Some(&a_envio),
            Some(&Identity::explicit(Some(&a), "envio"))
        ));
        assert!(!Identity::same(Some(&a), None));
        // Una clave de la app no puede imitar otra ruta.
        let imitada = Identity::component(Some(&a), "x/c:envio|y");
        assert_eq!(imitada.stable_path(), Some("p:1/c:x%2fc:envio%7cy"));
    }

    #[test]
    fn una_fila_con_clave_no_entera_solo_vale_dentro_del_proceso() {
        let numero = Identity::row(None, &7_u32, 7);
        assert_eq!(numero.stable_path(), Some("r:7"));
        let dato = Identity::row(None, &"persona@ejemplo.test".to_string(), 1);
        let campo = Identity::component(Some(&dato), "campo");
        assert_eq!(dato.stable_path(), None);
        assert_eq!(campo.stable_path(), None);
        assert!(Identity::same(
            Some(&dato),
            Some(&Identity::row(None, &"persona@ejemplo.test".to_string(), 1))
        ));
        let nombrada = Identity::explicit(Some(&campo), "cliente-1");
        assert_eq!(nombrada.stable_path(), Some("c:campo/k:cliente-1"));
    }

    #[test]
    fn la_ruta_restaurable_no_admite_filas_sin_texto() {
        let fila = Identity::row(None, &"persona@ejemplo.test".to_string(), 1);
        let nombrada = Identity::explicit(Some(&fila), "total");
        assert!(nombrada.stable_path().is_some());
        assert_eq!(nombrada.restorable_path(), None);

        let pedido = Identity::row(None, &StableKey::new("a/b|ñ"), 1);
        assert_eq!(pedido.restorable_path().as_deref(), Some("s:a%2fb%7cñ"));
        // La misma representación con otro tipo es otra ruta.
        assert_eq!(
            Identity::row(None, &7_u64, 0).restorable_path().as_deref(),
            Some("r:7")
        );
        assert_eq!(
            Identity::row(None, &StableKey::new("7"), 0)
                .restorable_path()
                .as_deref(),
            Some("s:7")
        );
        assert_eq!(
            Identity::component(None, "7").restorable_path().as_deref(),
            Some("c:7")
        );
    }

    #[test]
    fn la_ruta_se_construye_igual_en_cualquier_orden() {
        let niveles = |previos: bool| {
            let mut nodo = Identity::page(None, 1);
            for nivel in 0..200 {
                if previos {
                    let _ = nodo.stable_path();
                }
                nodo = Identity::component(Some(&nodo), &format!("n{nivel}"));
            }
            // Hermanos del último nivel: fuerzan el texto compartido.
            let hermanos: Vec<_> = (0..6).map(|n| Identity::row(Some(&nodo), &n, 0)).collect();
            let rutas: Vec<_> = hermanos
                .iter()
                .map(|hermano| hermano.stable_path().unwrap().to_owned())
                .collect();
            assert!(rutas[5].starts_with("p:1/c:n0/c:n1/") && rutas[5].ends_with("/c:n199/r:5"));
            rutas
        };
        assert_eq!(niveles(true), niveles(false));
        // Segmentos vacíos y repetidos siguen siendo niveles distintos.
        let vacio = Identity::component(None, "");
        let doble = Identity::component(Some(&vacio), "");
        assert_eq!(vacio.stable_path(), Some("c:"));
        assert_eq!(doble.stable_path(), Some("c:/c:"));
    }

    #[test]
    fn claves_con_el_mismo_hash_no_se_confunden() {
        #[derive(Clone, PartialEq, Eq)]
        struct Oculta(u8);
        let (a, b) = (
            Identity::row(None, &Oculta(1), 0),
            Identity::row(None, &Oculta(2), 0),
        );
        assert!(!Identity::same(Some(&a), Some(&b)));
        assert!(!Identity::same(
            Some(&Identity::row(None, &1_u32, 0)),
            Some(&Identity::row(None, &1_i32, 0))
        ));
    }

    /// Contrato de las claves enteras: el texto es el valor en decimal.
    #[test]
    fn una_clave_entera_vale_por_su_valor_y_no_por_su_tipo() {
        fn texto<K: Eq + Clone + 'static>(key: K) -> Option<String> {
            let fila = Identity::row(None, &key, 0);
            let path = fila.restorable_path().map(|path| path.to_string());
            assert_eq!(fila.stable_path(), path.as_deref());
            path
        }
        for texto in [
            texto(7_u8),
            texto(7_u16),
            texto(7_u32),
            texto(7_u64),
            texto(7_u128),
            texto(7_usize),
            texto(7_i8),
            texto(7_i16),
            texto(7_i32),
            texto(7_i64),
            texto(7_i128),
            texto(7_isize),
        ] {
            assert_eq!(texto.as_deref(), Some("r:7"));
        }
        assert_eq!(texto(0_i32).unwrap(), "r:0");
        assert_eq!(texto(-0_i64).unwrap(), "r:0");
        assert_eq!(texto(-7_i8).unwrap(), "r:-7");
        assert_eq!(texto(i8::MIN).unwrap(), "r:-128");
        assert_eq!(texto(u64::MAX).unwrap(), format!("r:{}", u64::MAX));
        assert_eq!(texto(i64::MIN).unwrap(), format!("r:{}", i64::MIN));
        assert_eq!(texto(u128::MAX).unwrap(), format!("r:{}", u128::MAX));
        assert_eq!(texto(i128::MIN).unwrap(), format!("r:{}", i128::MIN));
        // El mismo patrón de bits con otro signo es otro número.
        assert_ne!(texto(u8::MAX), texto(-1_i8));
        // Dentro del proceso el tipo sí cuenta.
        let (corta, larga) = (
            Identity::row(None, &7_u32, 0),
            Identity::row(None, &7_u64, 0),
        );
        assert!(!Identity::same(Some(&corta), Some(&larga)));
    }

    #[test]
    fn el_texto_y_los_tipos_propios_no_se_confunden_con_un_entero() {
        #[derive(Clone, PartialEq, Eq)]
        struct Propio(u32);
        assert_eq!(
            Identity::row(None, &StableKey::new("7"), 0).stable_path(),
            Some("s:7")
        );
        for opaca in [
            Identity::row(None, &"7".to_string(), 0),
            Identity::row(None, &"7", 0),
            Identity::row(None, &Propio(7), 0),
            Identity::row(None, &'7', 0),
            Identity::row(None, &true, 0),
            Identity::row(None, &(7, 7), 0),
            Identity::row(None, &Some(7), 0),
        ] {
            assert_eq!(opaca.stable_path(), None);
            assert!(opaca.restorable_path().is_none());
        }
    }

    #[test]
    fn dos_claves_textuales_distintas_dan_rutas_distintas() {
        let larga = "x".repeat(5000);
        let claves = [
            "",
            "7",
            " 7",
            "r:7",
            "s:7",
            "a/r:7",
            "a%2fr:7",
            "a|b",
            "a%7cb",
            "a%",
            "a%25",
            "a\nb",
            "a%0ab",
            "a\0b",
            "ñ",
            "n\u{303}",
            "acción",
            "accion",
            "日本語",
            "🔑",
            "pref",
            "prefijo",
            "8c1f0f7e-5d1c-4f0e-9a57-0d5f6f0f2b11",
            "8c1f0f7e-5d1c-4f0e-9a57-0d5f6f0f2b12",
            &larga,
        ];
        let lista = Identity::list(None, Some("l"));
        let rutas: std::collections::HashSet<_> = claves
            .iter()
            .map(|clave| {
                let fila = Identity::row(Some(&lista), &StableKey::new(*clave), 0);
                let valor = Identity::component(Some(&fila), "c");
                let ruta = valor.restorable_path().unwrap().to_string();
                // Ninguna clave añade niveles.
                assert_eq!(ruta.matches('/').count(), 2, "{clave:?}");
                assert!(!ruta.chars().any(|c| c == '|' || c.is_control()));
                ruta
            })
            .collect();
        assert_eq!(rutas.len(), claves.len());
    }

    #[test]
    fn cada_lista_es_un_nivel() {
        let pagina = Identity::page(None, 12);
        let lista = |name| Identity::list(Some(&pagina), name);
        let fila = |lista: &_| Identity::row(Some(lista), &125, 0);
        let (d, r) = (lista(Some("d")), lista(Some("r")));
        assert_eq!(fila(&d).stable_path(), Some("p:12/l:d/r:125"));
        assert!(!Identity::same(Some(&fila(&d)), Some(&fila(&r))));
        assert!(Identity::same(
            Some(&fila(&d)),
            Some(&fila(&lista(Some("d"))))
        ));
        // El nombre tampoco puede imitar otros niveles.
        assert_eq!(
            lista(Some("d/r:125")).stable_path(),
            Some("p:12/l:d%2fr:125")
        );

        // Sin nombre solo es igual a sí misma, y nada interior la identifica.
        let (una, otra) = (lista(None), lista(None));
        assert!(Identity::same(Some(&fila(&una)), Some(&fila(&una))));
        assert!(!Identity::same(Some(&fila(&una)), Some(&fila(&otra))));
        let campo = Identity::explicit(Some(&fila(&una)), "campo");
        assert_eq!(campo.stable_path(), None);
        assert!(campo.restorable_path().is_none());

        // `with_key` justo alrededor sí la nombra; más afuera, no.
        let clave = Identity::explicit(Some(&pagina), "d");
        let nombrada = Identity::list(Some(&clave), None);
        assert_eq!(fila(&nombrada).stable_path(), Some("p:12/k:d/l:/r:125"));
        let componente = Identity::component(Some(&clave), "c");
        assert!(!Identity::list(Some(&componente), None).is_named());
    }

    #[test]
    fn una_colision_de_hash_no_iguala_dos_listas() {
        let (d, mut r) = (
            Identity::list(None, Some("d")),
            Identity::list(None, Some("r")),
        );
        Rc::get_mut(&mut r).unwrap().hash = d.hash;
        assert!(!Identity::same(Some(&d), Some(&r)));
    }
}
