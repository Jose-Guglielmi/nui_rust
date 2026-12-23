//! Estado temporal entre rebuilds de `nui dev` (solo debug).
//!
//! Este estado es intencionalmente independiente de la persistencia de dominio:
//! está versionado y asociado a la sesión activa de `nui dev`; las apps
//! normales no lo restauran.
//!
//! ```ignore
//! let carrito = Signal::new(Vec::<u32>::new());
//! ui::hot::keep("tienda.carrito", &carrito);
//! // Para tipos propios: ui::hot::keep_with("key", &signal, encode, decode);
//! ```
//!
//! # Datos sensibles
//!
//! Una señal marcada con [`Signal::mark_sensitive`] no se guarda ni se
//! restaura, tanto si la registró `view!` como si la registró la app. La marca
//! llega por tres vías, siempre a la misma señal:
//!
//! 1. `view!` la aplica antes de cualquier autocaptura ([`protect_auto`]).
//! 2. Un editor protegido la propaga a sus señales enlazadas ([`protect`]).
//! 3. `nui dev` envía con cada SAVE, y la IR caliente con cada vista, las
//!    identidades `vista:bind` que los fuentes vigentes declaran sensibles
//!    ([`protect_identities`]): cubre rutas sin montar y fuentes que el proceso
//!    en ejecución todavía no compiló.
//!
//! Si `nui dev` no puede verificar parte de los fuentes, el SAVE trae además
//! alcances sin verificar (`*prefijo`, [`protect_save`]): el estado enlazado a
//! esas identidades queda fuera del snapshot sin marcar la señal, hasta que un
//! SAVE completo los reemplace.
//!
//! # Identidad
//!
//! La clave automática es la ruta de la instancia (página, componentes, filas;
//! ver `identity.rs`) más el sitio de `view!` y su `bind`. Dos instancias vivas
//! con la misma clave son ambiguas: no se guarda ni se restaura ninguna, y su
//! valor vivo no se toca. La ambigüedad dura mientras estén montadas las dos.

use engine::state::Signal;

#[cfg(debug_assertions)]
mod imp {
    use super::Signal;
    use crate::Scope;
    use engine::state::WeakSignal;
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};

    const SNAPSHOT_MAGIC: &str = "NUI-HOT-STATE";
    /// v3: cada fila lleva las identidades `vista:bind` de su señal y todo el
    /// contenido se escribió bajo la política de datos sensibles.
    const SNAPSHOT_VERSION: &str = "3";
    /// Formatos propios sin esa garantía: se descartan y se borran del disco.
    const UNPROTECTED_VERSIONS: [&str; 2] = ["1", "2"];

    /// `None`: la señal murió o es sensible; en ambos casos no hay valor.
    type SaveFn = Box<dyn Fn() -> Option<String> + Send + Sync>;

    #[derive(Clone)]
    struct SnapshotValue {
        type_name: String,
        value: String,
        /// Identidades `vista:bind` de la señal, separadas por `\n`. Permiten
        /// purgar la fila sin haber montado su vista.
        origins: String,
        /// La instancia que lo escribió ya no existe. No se restaura ni se
        /// vuelve a guardar; solo permite limpiar su fila del archivo si
        /// resulta ser sensible antes del próximo SAVE.
        stale: bool,
    }

    impl SnapshotValue {
        fn expire(&mut self) {
            self.stale = true;
            self.value = String::new();
        }
    }

    /// Vista type-erased de la señal de una entrada.
    struct SignalGuard {
        /// Dirección del estado vivo; `None` si la señal murió.
        address: Box<dyn Fn() -> Option<usize> + Send + Sync>,
        is_sensitive: Box<dyn Fn() -> bool + Send + Sync>,
        mark_sensitive: Box<dyn Fn() + Send + Sync>,
        /// Deshace una restauración que nadie modificó desde entonces.
        undo_restore: Option<Box<dyn FnOnce() + Send + Sync>>,
    }

    /// Prueba de que el valor vigente lo puso una restauración: el valor previo
    /// y la versión exacta que dejó la escritura.
    struct Restored<T> {
        previous: T,
        version: u64,
    }

    /// Escribe un valor restaurado. `None` si no cambió nada.
    fn restore<T>(signal: &Signal<T>, value: T) -> Option<Restored<T>>
    where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        let previous = signal.get();
        let version = signal.version().wrapping_add(1);
        signal.set(value).then_some(Restored { previous, version })
    }

    impl SignalGuard {
        fn new<T>(signal: &Signal<T>, restored: Option<Restored<T>>) -> Self
        where
            T: Clone + PartialEq + Send + Sync + 'static,
        {
            let (address, sensitive, mark) =
                (signal.downgrade(), signal.downgrade(), signal.downgrade());
            let undo_restore = restored.map(|restored| {
                let weak = signal.downgrade();
                Box::new(move || {
                    let Some(signal) = weak.upgrade() else { return };
                    // `update` serializa con las demás escrituras: nadie puede
                    // editar entre la comprobación y el cambio.
                    signal.update(|value| {
                        if signal.version() == restored.version {
                            *value = restored.previous;
                        }
                    });
                }) as Box<dyn FnOnce() + Send + Sync>
            });
            Self {
                address: Box::new(move || address.upgrade().map(|signal| signal.state_address())),
                is_sensitive: Box::new(move || {
                    sensitive
                        .upgrade()
                        .is_some_and(|signal| signal.is_sensitive())
                }),
                mark_sensitive: Box::new(move || {
                    if let Some(signal) = mark.upgrade() {
                        signal.mark_sensitive();
                    }
                }),
                undo_restore,
            }
        }
    }

    struct SignalEntry {
        type_name: String,
        save: SaveFn,
        guard: SignalGuard,
    }

    /// Una señal registrada bajo una clave automática.
    struct Registrant {
        type_name: String,
        save: SaveFn,
        guard: SignalGuard,
        /// Identidad `vista:bind` con la que la conoce `nui dev`.
        identity: Option<String>,
        /// Vistas montadas que la registraron. `None`: registro sin scope, que
        /// vale mientras viva la señal.
        mounts: Option<usize>,
    }

    impl Registrant {
        fn address(&self) -> Option<usize> {
            (self.guard.address)()
        }

        /// Señal viva con alguna vista montada.
        fn mounted(&self) -> bool {
            self.mounts != Some(0) && self.address().is_some()
        }

        fn in_any(&self, matches: impl Fn(&str) -> bool) -> bool {
            self.identity.as_deref().is_some_and(matches)
        }
    }

    /// Señales que reclaman una misma clave. Con más de una montada la clave es
    /// ambigua: no se guarda ni se restaura.
    #[derive(Default)]
    struct AutoEntry {
        registrants: Vec<Registrant>,
        /// También la reclamó una señal sensible, que no se registra.
        contested: bool,
    }

    impl AutoEntry {
        /// La señal que se puede guardar sin dudar de quién es.
        fn unambiguous(&self) -> Option<&Registrant> {
            if self.contested {
                return None;
            }
            let mut alive = self
                .registrants
                .iter()
                .filter(|registrant| registrant.address().is_some());
            alive.next().filter(|_| alive.next().is_none())
        }
    }

    #[derive(Default)]
    pub(super) struct Registry {
        loaded: bool,
        loaded_session: Option<String>,
        values: HashMap<String, SnapshotValue>,
        signals: HashMap<String, SignalEntry>,
        automatic: HashMap<String, AutoEntry>,
        /// Identidades declaradas sensibles por los fuentes vigentes. Solo
        /// crece durante la vida del proceso y la acota el número de vistas.
        protected: HashSet<String>,
        /// Prefijos de identidad que el último SAVE no pudo verificar. Cada SAVE
        /// los reemplaza: uno completo los vacía. Excluyen del snapshot sin
        /// marcar la señal, porque el fallo puede ser pasajero.
        unresolved: Vec<String>,
        /// Listas montadas, por ruta. Con dos en la misma no se sabe de cuál es
        /// el estado de una fila, aunque la otra esté vacía.
        lists: HashMap<String, usize>,
        /// Rutas que coincidieron desde la última comprobación. Se esperan
        /// coincidencias pasajeras: una reconstrucción monta la lista nueva
        /// antes de soltar la anterior.
        coinciding: Vec<String>,
        /// Tamaño de `automatic` a partir del cual conviene retirar muertas.
        sweep_at: usize,
        /// Segmentos de las páginas abiertas que no se restauran: sus valores
        /// no se escriben en el archivo.
        hidden_pages: HashSet<String>,
    }

    /// Por debajo de este tamaño no compensa recorrer el registro.
    const MIN_SWEEP: usize = 64;

    impl Registry {
        pub(super) fn automatic_len(&self) -> usize {
            self.automatic.len()
        }

        /// Retira una clave cuya instancia ya no existe.
        fn retire(&mut self, key: &str) -> Option<AutoEntry> {
            if let Some(saved) = self.values.get_mut(key) {
                saved.expire();
            }
            self.automatic.remove(key)
        }

        /// Retira las entradas sin señales vivas cuando el registro duplicó el
        /// tamaño que tenía tras la última limpieza: coste amortizado O(1).
        fn sweep_dead(&mut self) -> Vec<AutoEntry> {
            if self.automatic.len() < self.sweep_at.max(MIN_SWEEP) {
                return Vec::new();
            }
            let dead: Vec<String> = self
                .automatic
                .iter()
                .filter(|(_, entry)| entry.registrants.iter().all(|r| r.address().is_none()))
                .map(|(key, _)| key.clone())
                .collect();
            let retired = dead.iter().filter_map(|key| self.retire(key)).collect();
            self.sweep_at = self.automatic.len() * 2;
            retired
        }

        /// Olvida los valores cuyas identidades `vista:bind` cumplen `matches`.
        fn keys_of(&self, matches: impl Fn(&str) -> bool) -> Vec<String> {
            self.values
                .iter()
                .filter(|(key, saved)| matches(key) || saved.origins.split('\n').any(&matches))
                .map(|(key, _)| key.clone())
                .collect()
        }
    }

    /// Entradas retiradas. Se sueltan fuera del candado: contienen señales y
    /// closures con tipos de la aplicación.
    #[derive(Default)]
    struct Evicted {
        signals: Vec<SignalEntry>,
        automatic: Vec<Registrant>,
        keys: Vec<String>,
    }

    impl Evicted {
        /// Retira del registro todo lo asociado a señales sensibles.
        fn sweep(state: &mut Registry) -> Self {
            let mut evicted = Self::default();
            for (key, entry) in state
                .signals
                .extract_if(|_, entry| (entry.guard.is_sensitive)())
            {
                evicted.signals.push(entry);
                evicted.keys.push(key);
            }
            state.automatic.retain(|key, entry| {
                let before = evicted.automatic.len();
                evicted.automatic.extend(
                    entry
                        .registrants
                        .extract_if(.., |registrant| (registrant.guard.is_sensitive)()),
                );
                if evicted.automatic.len() > before {
                    evicted.keys.push(key.clone());
                }
                !entry.registrants.is_empty()
            });
            for key in &evicted.keys {
                state.values.remove(key);
            }
            evicted
        }

        /// Olvida una clave cuya señal actual es sensible.
        fn forget_key(&mut self, state: &mut Registry, key: &str) {
            if state.values.remove(key).is_some() {
                self.keys.push(key.to_string());
            }
        }

        /// Quita del archivo las claves retiradas. Llamar con el candado
        /// tomado: impide que un SAVE concurrente las vuelva a escribir.
        fn scrub_file(&self) {
            if self.keys.is_empty() {
                return;
            }
            for key in &self.keys {
                trace_state(format_args!("clave excluida por sensible: {key}"));
            }
            let Some(path) = file_path() else { return };
            let Ok(contents) = std::fs::read_to_string(&path) else {
                return;
            };
            if contents.split('\t').next() != Some(SNAPSHOT_MAGIC) {
                return;
            }
            let keys: HashSet<String> = self.keys.iter().map(|key| hex_encode(key)).collect();
            let kept: String = contents
                .split_inclusive('\n')
                .filter(|line| {
                    !line
                        .split('\t')
                        .next()
                        .is_some_and(|key| keys.contains(key))
                })
                .collect();
            if kept.len() != contents.len()
                && let Err(error) = engine::write_atomic(&path, kept.as_bytes())
            {
                eprintln!("[nui-hot] no se pudo limpiar el snapshot: {error}");
            }
        }

        /// Revierte restauraciones intactas. Llamar sin el candado.
        fn undo_restores(&mut self) {
            let guards = self
                .signals
                .iter_mut()
                .map(|entry| &mut entry.guard)
                .chain(self.automatic.iter_mut().map(|entry| &mut entry.guard));
            for guard in guards {
                if let Some(undo) = guard.undo_restore.take() {
                    undo();
                }
            }
        }
    }

    /// Marca la señal y retira cualquier captura suya, viva o pendiente.
    ///
    /// Con `undo_restore`, un valor que escribió un snapshot y nadie modificó
    /// vuelve al valor de construcción. Un valor tecleado nunca se toca.
    pub fn protect<T>(signal: &Signal<T>, undo_restore: bool)
    where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        signal.mark_sensitive();
        evict(undo_restore, |_, _| {});
    }

    /// ¿Escribió un snapshot de `nui dev` el valor de esta señal? El registro
    /// de restauración no la toca entonces: una señal tiene un solo dueño.
    pub fn restored(address: usize) -> bool {
        let state = lock();
        state.loaded_session.is_some()
            && state
                .signals
                .values()
                .map(|entry| &entry.guard)
                .chain(
                    (state.automatic.values())
                        .flat_map(|entry| &entry.registrants)
                        .map(|registrant| &registrant.guard),
                )
                .any(|guard| guard.undo_restore.is_some() && (guard.address)() == Some(address))
    }

    fn evict(undo_restore: bool, extra: impl FnOnce(&mut Registry, &mut Evicted)) {
        let mut evicted = {
            let mut state = lock();
            load_once(&mut state);
            let mut evicted = Evicted::sweep(&mut state);
            extra(&mut state, &mut evicted);
            evicted.scrub_file();
            evicted
        };
        if undo_restore {
            evicted.undo_restores();
        }
    }

    /// Registro interno de la macro para un editor `secure`/`sensitive`.
    /// Corre antes que las autocapturas y que el montaje de la vista.
    pub fn protect_auto<T: HotCodec>(key: &str, legacy_key: &str, signal: &Signal<T>) {
        signal.mark_sensitive();
        evict(true, |state, evicted| {
            evicted.forget_key(state, key);
            // El sitio es sensible en todas sus instancias, también en las que
            // guardó otra página u otra fila y todavía no se montaron.
            if state.protected.insert(legacy_key.to_owned()) {
                for key in state.keys_of(|identity| identity == legacy_key) {
                    evicted.forget_key(state, &key);
                }
            }
        });
    }

    /// [`protect_auto`] para la instancia dueña de `scope`.
    pub fn protect_auto_in<T: HotCodec>(
        scope: &Scope,
        key: &str,
        legacy_key: &str,
        signal: &Signal<T>,
    ) {
        match instance_key(scope, key) {
            Some((key, _)) => protect_auto(&key, legacy_key, signal),
            None => protect_auto(key, legacy_key, signal),
        }
    }

    /// Aplica las identidades `vista:bind` sensibles de los fuentes vigentes.
    pub fn protect_identities(identities: impl IntoIterator<Item = String>) {
        let identities: HashSet<String> = identities.into_iter().collect();
        if identities.is_empty() {
            return;
        }
        {
            let state = lock();
            for registrant in state.automatic.values().flat_map(|e| &e.registrants) {
                if registrant.in_any(|identity| identities.contains(identity)) {
                    (registrant.guard.mark_sensitive)();
                }
            }
        }
        evict(false, |state, evicted| {
            for key in state.keys_of(|identity| identities.contains(identity)) {
                evicted.forget_key(state, &key);
            }
            state.protected.extend(identities);
        });
    }

    /// Alcance de un SAVE: identidades sensibles confirmadas y prefijos que
    /// `nui dev` no pudo verificar (`*prefijo`, vacío = todas las vistas).
    ///
    /// Las identidades marcan señales de forma irreversible. Los prefijos solo
    /// excluyen del snapshot el estado enlazado a esas vistas, mientras dure
    /// la incertidumbre: nunca se interpreta como «no hay campos sensibles».
    pub fn protect_save(lines: impl IntoIterator<Item = String>) {
        let mut identities = Vec::new();
        let mut scopes = Vec::new();
        for line in lines {
            if let Some(prefix) = line.strip_prefix('*') {
                scopes.push(prefix.to_owned());
            } else if !line.is_empty() {
                identities.push(line);
            }
        }
        lock().unresolved = scopes.clone();
        protect_identities(identities);
        if scopes.is_empty() {
            return;
        }
        let mut excluded = 0usize;
        evict(false, |state, evicted| {
            let live: Vec<String> = state
                .automatic
                .iter()
                .filter(|(_, entry)| {
                    entry
                        .registrants
                        .iter()
                        .any(|r| r.in_any(|identity| in_scope(&scopes, identity)))
                })
                .map(|(key, _)| key.clone())
                .collect();
            let pending = state.keys_of(|identity| in_scope(&scopes, identity));
            for key in live.iter().chain(&pending) {
                if state.values.remove(key).is_some() || live.contains(key) {
                    evicted.keys.push(key.clone());
                }
            }
            excluded = live.len() + pending.len();
        });
        if excluded > 0 {
            eprintln!(
                "[nui-hot] {excluded} estados excluidos del snapshot: \
                 no se pudo verificar si son sensibles"
            );
        }
    }

    /// ¿La identidad (`vista:bind`) cae bajo algún prefijo sin verificar?
    fn in_scope(scopes: &[String], identity: &str) -> bool {
        !identity.is_empty() && scopes.iter().any(|prefix| identity.starts_with(prefix))
    }

    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

    fn trace_enabled() -> bool {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        *ENABLED.get_or_init(|| {
            if std::env::var_os("NUI_TRACE_STATE").as_deref() == Some(std::ffi::OsStr::new("1")) {
                return true;
            }
            #[cfg(target_os = "android")]
            {
                return getprop("debug.nui.hot_trace").as_deref() == Some("1");
            }
            #[cfg(not(target_os = "android"))]
            false
        })
    }

    fn trace_state(message: impl std::fmt::Display) {
        if trace_enabled() {
            eprintln!("[nui-hot-state] {message}");
        }
    }

    pub(super) fn registry() -> &'static Mutex<Registry> {
        REGISTRY.get_or_init(|| Mutex::new(Registry::default()))
    }

    pub(super) fn lock() -> std::sync::MutexGuard<'static, Registry> {
        registry()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn file_path() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("NUI_HOT_STATE_FILE") {
            return Some(PathBuf::from(path));
        }
        let app_id = std::env::var("NUI_HOT_STATE_APP_ID")
            .ok()
            .or_else(android_app_id)?;
        engine::storage_dir(&app_id)
            .ok()
            .map(|directory| directory.join("nui-hot-state"))
    }

    fn session() -> Option<String> {
        if let Ok(session) = std::env::var("NUI_DEV_SESSION")
            && !session.is_empty()
        {
            return Some(session);
        }
        #[cfg(target_os = "android")]
        {
            // Las propiedades pueden quedar definidas después de cerrar nui
            // dev. Solo son válidas mientras siga activa su dirección hot.
            getprop("debug.nui.hot_addr")?;
            return android_session();
        }
        #[cfg(not(target_os = "android"))]
        None
    }

    #[cfg(target_os = "android")]
    fn getprop(name: &str) -> Option<String> {
        std::process::Command::new("/system/bin/getprop")
            .arg(name)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|value| !value.is_empty())
    }
    #[cfg(not(target_os = "android"))]
    fn getprop(_name: &str) -> Option<String> {
        None
    }
    fn android_app_id() -> Option<String> {
        getprop("debug.nui.hot_app_id")
    }
    #[cfg(target_os = "android")]
    fn android_session() -> Option<String> {
        getprop("debug.nui.hot_session")
    }

    pub(super) fn hex_encode(value: &str) -> String {
        let mut output = String::with_capacity(value.len() * 2);
        for byte in value.bytes() {
            use std::fmt::Write as _;
            let _ = write!(output, "{byte:02x}");
        }
        output
    }

    fn hex_decode(value: &str) -> Option<String> {
        if !value.len().is_multiple_of(2) {
            return None;
        }
        let mut bytes = Vec::with_capacity(value.len() / 2);
        for pair in value.as_bytes().as_chunks::<2>().0 {
            let digit = |byte: u8| match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'a'..=b'f' => Some(byte - b'a' + 10),
                b'A'..=b'F' => Some(byte - b'A' + 10),
                _ => None,
            };
            bytes.push(digit(pair[0])? * 16 + digit(pair[1])?);
        }
        String::from_utf8(bytes).ok()
    }

    fn load_once(state: &mut Registry) {
        let current_session = session();
        if state.loaded && state.loaded_session == current_session {
            return;
        }
        state.loaded = true;
        state.loaded_session = current_session.clone();
        // No valor diferido puede sobrevivir a un cambio de sesión, incluso
        // si el proceso de la app siguió vivo entre dos ejecuciones de `nui`.
        state.values.clear();
        let Some(current_session) = current_session else {
            trace_state("sin sesión activa de nui dev; no se restaura snapshot");
            return;
        };
        let Some(path) = file_path() else {
            trace_state("sin ruta de snapshot; no se restaura estado");
            return;
        };
        let contents = match std::fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) => {
                trace_state(format_args!(
                    "snapshot nuevo/no disponible en {}: {error}",
                    path.display()
                ));
                return;
            }
        };
        let mut lines = contents.lines();
        let Some(header) = lines.next() else {
            trace_state(format_args!(
                "snapshot descartado: {} está vacío",
                path.display()
            ));
            eprintln!("[nui-hot] snapshot vacío o truncado; se descarta");
            return;
        };
        let mut fields = header.split('\t');
        if fields.next() != Some(SNAPSHOT_MAGIC) {
            trace_state(format_args!(
                "snapshot descartado: formato inválido en {}",
                path.display()
            ));
            eprintln!("[nui-hot] formato de snapshot desconocido; se descarta");
            return;
        }
        let version = fields.next();
        if version.is_some_and(|version| UNPROTECTED_VERSIONS.contains(&version)) {
            // Pudo guardar secretos y no permite distinguirlos.
            trace_state("snapshot anterior a la política de datos sensibles: se elimina");
            eprintln!(
                "[nui-hot] snapshot de una versión anterior; se descarta para no \
                 recuperar datos sensibles"
            );
            let _ = std::fs::remove_file(&path);
            return;
        }
        if version != Some(SNAPSHOT_VERSION) {
            trace_state(format_args!(
                "snapshot descartado: versión incompatible en {}",
                path.display()
            ));
            eprintln!("[nui-hot] versión de snapshot incompatible; se descarta");
            return;
        }
        let Some(saved_session) = fields.next().and_then(hex_decode) else {
            trace_state(format_args!(
                "snapshot descartado: sesión inválida en {}",
                path.display()
            ));
            eprintln!("[nui-hot] sesión de snapshot inválida; se descarta");
            return;
        };
        if fields.next().is_some() || saved_session != current_session {
            trace_state(format_args!(
                "snapshot descartado por sesión: guardada={saved_session:?}, activa={current_session:?}"
            ));
            return;
        }
        for (line_index, line) in lines.enumerate() {
            let mut fields = line.split('\t');
            let (Some(key), Some(type_name), Some(value), Some(origins)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                trace_state(format_args!(
                    "fila diferida descartada: formato inválido, línea {}",
                    line_index + 2
                ));
                continue;
            };
            if fields.next().is_some() {
                trace_state(format_args!(
                    "fila diferida descartada: campos extra, línea {}",
                    line_index + 2
                ));
                continue;
            }
            match (
                hex_decode(key),
                hex_decode(type_name),
                hex_decode(value),
                hex_decode(origins),
            ) {
                (Some(key), Some(type_name), Some(value), Some(origins)) => {
                    trace_state(format_args!(
                        "clave diferida desde snapshot: {key} ({type_name}, {} bytes)",
                        value.len()
                    ));
                    state.values.insert(
                        key,
                        SnapshotValue {
                            type_name,
                            value,
                            origins,
                            stale: false,
                        },
                    );
                }
                _ => trace_state(format_args!(
                    "fila diferida descartada: hex inválido, línea {}",
                    line_index + 2
                )),
            }
        }
        // Lo que el proceso ya sabe que es sensible no espera a su vista.
        let mut evicted = Evicted::default();
        for key in state.keys_of(|identity| state.protected.contains(identity)) {
            evicted.forget_key(state, &key);
        }
        evicted.scrub_file();
    }

    /// Codec incorporado para los tipos simples aceptados por [`super::keep`].
    pub trait HotCodec: Clone + PartialEq + Send + Sync + 'static {
        /// Serializa el valor a texto.
        fn encode_hot(&self) -> String;
        /// Decodifica el valor, o devuelve `None` si no es válido.
        fn decode_hot(value: &str) -> Option<Self>;
    }

    impl HotCodec for String {
        fn encode_hot(&self) -> String {
            self.clone()
        }
        fn decode_hot(value: &str) -> Option<Self> {
            Some(value.to_string())
        }
    }

    impl HotCodec for bool {
        fn encode_hot(&self) -> String {
            self.to_string()
        }
        fn decode_hot(value: &str) -> Option<Self> {
            value.parse().ok()
        }
    }

    macro_rules! number_codec {
        ($($ty:ty),* $(,)?) => {$(
            impl HotCodec for $ty {
                fn encode_hot(&self) -> String { self.to_string() }
                fn decode_hot(value: &str) -> Option<Self> { value.parse().ok() }
            }
        )*};
    }
    number_codec!(
        i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize, f32, f64
    );

    impl<T: HotCodec> HotCodec for Vec<T> {
        fn encode_hot(&self) -> String {
            self.iter()
                .map(|value| hex_encode(&value.encode_hot()))
                .collect::<Vec<_>>()
                .join(",")
        }
        fn decode_hot(value: &str) -> Option<Self> {
            if value.is_empty() {
                return Some(Vec::new());
            }
            value
                .split(',')
                .map(|part| T::decode_hot(&hex_decode(part)?))
                .collect()
        }
    }

    impl<T: HotCodec> HotCodec for Option<T> {
        fn encode_hot(&self) -> String {
            self.as_ref().map_or_else(
                || "N".into(),
                |value| format!("S{}", hex_encode(&value.encode_hot())),
            )
        }
        fn decode_hot(value: &str) -> Option<Self> {
            if value == "N" {
                Some(None)
            } else {
                Some(Some(T::decode_hot(&hex_decode(value.strip_prefix('S')?)?)?))
            }
        }
    }

    /// Registra una señal con codecs proporcionados por la aplicación.
    pub fn keep_with<T>(
        key: &str,
        signal: &Signal<T>,
        encode: fn(&T) -> String,
        decode: fn(&str) -> Option<T>,
    ) where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        if signal.is_sensitive() {
            exclude_key(key);
            return;
        }
        let type_name = std::any::type_name::<T>().to_string();
        let saved = {
            let mut state = lock();
            load_once(&mut state);
            if state
                .signals
                .get(key)
                .is_some_and(|entry| (entry.guard.address)() == Some(signal.state_address()))
            {
                // Ya está registrada: `values` solo tendría la copia del último
                // SAVE, más vieja que lo que contiene ahora.
                trace_state(format_args!("captura idempotente: {key}"));
                return;
            }
            state.values.remove(key).filter(|saved| !saved.stale)
        };
        let mut restored_over = None;
        if let Some(saved) = saved {
            if saved.type_name != type_name {
                trace_state(format_args!(
                    "clave descartada por tipo: {key} guardada={} actual={type_name}",
                    saved.type_name
                ));
                eprintln!("[nui-hot] estado {key} cambió de tipo; se descarta");
            } else if let Some(restored) = decode(&saved.value) {
                restored_over = restore(signal, restored);
                trace_state(format_args!(
                    "clave restaurada: {key} ({type_name}, {} bytes)",
                    saved.value.len()
                ));
            } else {
                trace_state(format_args!(
                    "clave descartada por codec: {key} ({type_name})"
                ));
                eprintln!("[nui-hot] estado {key} descartado");
            }
        } else {
            trace_state(format_args!(
                "clave capturada sin snapshot: {key} ({type_name})"
            ));
        }
        let guard = SignalGuard::new(signal, restored_over);
        let signal = signal.clone();
        let previous = lock().signals.insert(
            key.to_string(),
            SignalEntry {
                type_name,
                save: Box::new(move || encode_unless_sensitive(&signal, encode)),
                guard,
            },
        );
        drop(previous);
    }

    /// Codifica la señal salvo que sea sensible. Comprueba también después de
    /// leer: SAVE corre en otro hilo y la marca puede llegar entre medio.
    fn encode_unless_sensitive<T>(signal: &Signal<T>, encode: fn(&T) -> String) -> Option<String>
    where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        if signal.is_sensitive() {
            return None;
        }
        let value = encode(&signal.get());
        (!signal.is_sensitive()).then_some(value)
    }

    /// Un registro manual de una señal sensible no captura ni restaura nada.
    fn exclude_key(key: &str) {
        let mut replaced = None;
        evict(true, |state, evicted| {
            replaced = state.signals.remove(key);
            evicted.forget_key(state, key);
        });
        drop(replaced);
    }

    /// Restaura y registra una señal de tipo simple.
    pub fn keep<T: HotCodec>(key: &str, signal: &Signal<T>) {
        keep_with(key, signal, T::encode_hot, T::decode_hot);
    }

    /// Registro interno de la macro. Reinscripciones de la misma señal son
    /// idempotentes; una clave asociada a señales distintas queda ambigua.
    pub fn keep_auto<T: HotCodec>(key: &str, signal: &Signal<T>) {
        keep_auto_inner(key, None, None, signal, None);
    }

    /// Registro interno con fallback exacto para snapshots de versiones que
    /// todavía usaban una clave de autocaptura basada en ubicación de fuente.
    pub fn keep_auto_with_legacy_key<T: HotCodec>(key: &str, legacy_key: &str, signal: &Signal<T>) {
        keep_auto_inner(key, Some(legacy_key), Some(legacy_key), signal, None);
    }

    /// [`keep_auto_with_legacy_key`] para la instancia dueña de `scope`. El
    /// registro dura lo que dure el scope.
    pub fn keep_auto_with_legacy_key_in<T: HotCodec>(
        scope: &Scope,
        key: &str,
        legacy_key: &str,
        signal: &Signal<T>,
    ) {
        let Some((key, qualified)) = instance_key(scope, key) else {
            // Sin identidad estable no hay captura, pero la protección por
            // `vista:bind` sigue valiendo.
            if lock().protected.contains(legacy_key) {
                protect(signal, true);
            }
            trace_state(format_args!("instancia sin clave estable: {legacy_key}"));
            return;
        };
        // Una clave legacy no distingue instancias: solo sirve a quien tampoco
        // tiene una ruta propia.
        let fallback = (!qualified).then_some(legacy_key);
        keep_auto_inner(&key, Some(legacy_key), fallback, signal, Some(scope));
    }

    /// Antepone la ruta de la instancia. El segundo valor indica si la tiene;
    /// `None` si no es válida entre recompilaciones.
    fn instance_key(scope: &Scope, key: &str) -> Option<(String, bool)> {
        match scope.identity() {
            None => Some((key.to_owned(), false)),
            Some(identity) => identity
                .stable_path()
                .map(|path| (format!("@{path}|{key}"), true)),
        }
    }

    fn keep_auto_inner<T: HotCodec>(
        key: &str,
        identity: Option<&str>,
        fallback: Option<&str>,
        signal: &Signal<T>,
        scope: Option<&Scope>,
    ) {
        if identity.is_some_and(|identity| lock().protected.contains(identity)) {
            signal.mark_sensitive();
        }
        if signal.is_sensitive() {
            evict(true, |state, evicted| {
                // La misma clave ya identifica a otra señal: deja de ser
                // unívoca, pero el valor de esa otra señal no se toca.
                if let Some(entry) = state.automatic.get_mut(key) {
                    entry.contested = true;
                }
                evicted.forget_key(state, key);
                if let Some(fallback) = fallback {
                    evicted.forget_key(state, fallback);
                }
            });
            return;
        }
        let type_name = std::any::type_name::<T>().to_string();
        // Solo la primera señal de la clave puede consumir un valor diferido.
        // La fila sigue en `values` hasta registrar la señal: un SAVE que entre
        // en medio la conserva.
        let saved = {
            let mut state = lock();
            load_once(&mut state);
            let state = &mut *state;
            if state.automatic.contains_key(key) {
                None
            } else {
                let pending = |key: &str| state.values.get(key).filter(|saved| !saved.stale);
                pending(key).or_else(|| fallback.and_then(pending)).cloned()
            }
        };
        // Decodificar y escribir ejecutan código de la app y despiertan al
        // motor: sin el candado.
        let mut restored_over = None;
        match saved {
            Some(saved) if saved.type_name != type_name => {
                trace_state(format_args!(
                    "clave descartada por tipo: {key} guardada={} actual={type_name}",
                    saved.type_name
                ));
                eprintln!("[nui-hot] estado {key} cambió de tipo; se descarta");
            }
            Some(saved) => {
                if let Some(restored) = T::decode_hot(&saved.value) {
                    restored_over = restore(signal, restored);
                    trace_state(format_args!(
                        "clave restaurada: {key} ({type_name}, {} bytes)",
                        saved.value.len()
                    ));
                } else {
                    trace_state(format_args!(
                        "clave descartada por codec: {key} ({type_name})"
                    ));
                    eprintln!("[nui-hot] estado {key} descartado");
                }
            }
            None => trace_state(format_args!(
                "captura nueva sin snapshot: {key} ({type_name})"
            )),
        }
        let save_signal: WeakSignal<T> = signal.downgrade();
        let registrant = Registrant {
            type_name,
            save: Box::new(move || {
                save_signal
                    .upgrade()
                    .and_then(|signal| encode_unless_sensitive(&signal, T::encode_hot))
            }),
            guard: SignalGuard::new(signal, restored_over),
            identity: identity.map(str::to_owned),
            mounts: scope.map(|_| 1),
        };
        attach(key, fallback, registrant);
        if let Some(scope) = scope {
            let (key, address) = (key.to_owned(), signal.state_address());
            scope.on_release(move || detach(&key, address));
        }
    }

    /// Asocia una señal a su clave y resuelve los conflictos sin tocar ningún
    /// valor que no provenga de una restauración intacta.
    fn attach(key: &str, fallback: Option<&str>, registrant: Registrant) {
        let mut dropped = Vec::new();
        let mut undo = Vec::new();
        let retired = {
            let mut state = lock();
            let state = &mut *state;
            let retired = state.sweep_dead();
            state.values.remove(key);
            if let Some(fallback) = fallback {
                state.values.remove(fallback);
            }
            let entry = state.automatic.entry(key.to_owned()).or_default();
            let address = registrant.address();
            if let Some(known) = entry
                .registrants
                .iter_mut()
                .find(|known| known.address() == address)
            {
                known.mounts = match (known.mounts, registrant.mounts) {
                    (Some(left), Some(right)) => Some(left + right),
                    _ => None,
                };
                if known.guard.undo_restore.is_none() {
                    known.guard.undo_restore = registrant.guard.undo_restore;
                }
                trace_state(format_args!("captura idempotente: {key}"));
            } else {
                // Quien ya no está montado cede la clave a la instancia nueva.
                dropped.extend(entry.registrants.extract_if(.., |known| !known.mounted()));
                let was_unique = entry.registrants.len() == 1;
                entry.registrants.push(registrant);
                if entry.registrants.len() > 1 {
                    // Una de ellas pudo recibir el valor guardado de la otra.
                    for known in &mut entry.registrants {
                        undo.extend(known.guard.undo_restore.take());
                    }
                    if was_unique {
                        trace_state(format_args!("clave descartada por ambigüedad: {key}"));
                        eprintln!("[nui-hot] estado {key} ambiguo; no se restaura");
                    }
                } else {
                    trace_state(format_args!("señal autocapturada: {key}"));
                }
            }
            retired
        };
        // Sin el candado: escribir despierta al motor y soltar entradas ejecuta
        // `Drop` de la app.
        for undo in undo {
            undo();
        }
        drop((dropped, retired));
    }

    /// Una vista que registró la señal se desmontó.
    fn detach(key: &str, address: usize) {
        let mut removed = Vec::new();
        let retired = {
            let mut state = lock();
            let Some(entry) = state.automatic.get_mut(key) else {
                return;
            };
            for registrant in &mut entry.registrants {
                if registrant.address() == Some(address)
                    && let Some(mounts) = &mut registrant.mounts
                {
                    *mounts = mounts.saturating_sub(1);
                }
            }
            // Una señal de la app sobrevive a su vista y se sigue guardando,
            // salvo que otra instancia montada tenga la misma clave o que la
            // vista fuera de una página, que al cerrarse no vuelve. Una que ya
            // murió no deja rastro.
            let contested =
                page_of(key).is_some() || entry.registrants.iter().any(Registrant::mounted);
            removed.extend(entry.registrants.extract_if(.., |known| {
                !known.mounted() && (contested || known.address().is_none())
            }));
            entry
                .registrants
                .is_empty()
                .then(|| state.retire(key))
                .flatten()
        };
        drop((removed, retired));
    }

    /// La página `instance` se cerró y ese número no se vuelve a usar. Sus
    /// señales ya se retiraron con sus vistas ([`detach`]); falta lo que estaba
    /// pendiente para vistas que no llegó a montar.
    pub fn release_page(instance: u64) {
        let page = crate::identity::page_segment(instance);
        forget_pending(|key| page_of(key) == Some(page.as_str()));
        lock().hidden_pages.remove(&page);
    }

    /// La página `instance` sigue abierta pero no vuelve en la generación
    /// siguiente (`no_restore`, parámetros sin autorizar o encima de una así):
    /// lo que tenga pendiente se descarta y sus valores dejan de escribirse.
    pub fn hide_page(instance: u64) {
        let page = crate::identity::page_segment(instance);
        forget_pending(|key| page_of(key) == Some(page.as_str()));
        lock().hidden_pages.insert(page);
    }

    /// La app que registró `signal` con `key` terminó y otra puede ocupar su
    /// lugar dentro del mismo proceso, como al recrear la Activity: su último
    /// valor queda pendiente para la siguiente, como si viniera del archivo.
    ///
    /// Sin sesión de `nui dev` no hace nada. Si `key` ya pertenece a otra señal,
    /// tampoco: esa es la vigente.
    pub fn hand_over<T: HotCodec>(key: &str, signal: &Signal<T>) {
        let entry = {
            let mut state = lock();
            let own = (state.signals.get(key))
                .is_some_and(|entry| (entry.guard.address)() == Some(signal.state_address()));
            if !own || session().is_none() {
                return;
            }
            state.signals.remove(key)
        };
        let Some(entry) = entry else {
            return;
        };
        // Leer la señal y soltar la entrada, sin el candado.
        let value = (entry.save)();
        let type_name = entry.type_name.clone();
        drop(entry);
        if let Some(value) = value {
            let saved = SnapshotValue {
                type_name,
                value,
                origins: String::new(),
                stale: false,
            };
            let replaced = lock().values.insert(key.to_owned(), saved);
            drop(replaced);
        }
    }

    /// Descarta lo pendiente de páginas que la pila restaurada no contiene.
    pub fn retain_pages(instances: &[u64]) {
        let pages: HashSet<String> = instances
            .iter()
            .map(|instance| crate::identity::page_segment(*instance))
            .collect();
        load_once(&mut lock());
        forget_pending(|key| page_of(key).is_some_and(|page| !pages.contains(page)));
    }

    /// Se montó una lista con la ruta `path`.
    pub fn mount_list(path: &str) {
        let mut state = lock();
        let mounted = state.lists.entry(path.to_owned()).or_default();
        *mounted += 1;
        if *mounted > 1 {
            state.coinciding.push(path.to_owned());
        }
    }

    pub fn unmount_list(path: &str) {
        let mut state = lock();
        if let Some(mounted) = state.lists.get_mut(path) {
            *mounted -= 1;
            if *mounted == 0 {
                state.lists.remove(path);
            }
        }
    }

    /// Deshace lo restaurado en listas que siguen repetidas: pudo recibirlo la
    /// que no era. Se llama con el montaje terminado.
    pub fn settle_lists() {
        let mut undo = Vec::new();
        {
            let mut state = lock();
            if state.coinciding.is_empty() {
                return;
            }
            let state = &mut *state;
            for path in std::mem::take(&mut state.coinciding) {
                if state.lists.get(&path).is_none_or(|mounted| *mounted < 2) {
                    continue;
                }
                for (key, saved) in &mut state.values {
                    if in_list(key, &path) {
                        saved.expire();
                    }
                }
                for (key, entry) in &mut state.automatic {
                    if in_list(key, &path) {
                        for known in &mut entry.registrants {
                            undo.extend(known.guard.undo_restore.take());
                        }
                    }
                }
            }
        }
        // Sin el candado: escribir despierta al motor.
        for undo in undo {
            undo();
        }
    }

    /// ¿Pertenece la clave automática a una fila de la lista `path`?
    fn in_list(key: &str, path: &str) -> bool {
        key.strip_prefix('@')
            .and_then(|key| key.strip_prefix(path))
            .is_some_and(|rest| rest.starts_with(['/', '|']))
    }

    fn forget_pending(owned: impl Fn(&str) -> bool) {
        for (key, saved) in &mut lock().values {
            if owned(key) {
                saved.expire();
            }
        }
    }

    /// Segmento de página de una clave automática, si lo tiene.
    fn page_of(key: &str) -> Option<&str> {
        let path = key.strip_prefix('@')?;
        path.split(['/', '|'])
            .next()
            .filter(|segment| segment.starts_with("p:"))
    }

    pub fn save_snapshot() -> usize {
        // Retira primero las señales marcadas directamente con
        // `Signal::mark_sensitive`, que no avisa a este registro.
        evict(false, |_, _| {});
        settle_lists();
        let mut state = lock();
        load_once(&mut state);
        let Some(session) = session() else {
            trace_state("SAVE omitido: no hay sesión activa de nui dev");
            return 0;
        };
        // Una señal puede estar registrada por varias vistas y por la app:
        // cada fila guarda todas sus identidades.
        let mut origins: HashMap<usize, Vec<&str>> = HashMap::new();
        for entry in state.automatic.values().flat_map(|e| &e.registrants) {
            if let (Some(address), Some(identity)) = (entry.address(), &entry.identity) {
                origins.entry(address).or_default().push(identity);
            }
        }
        let origins: HashMap<usize, String> = origins
            .into_iter()
            .map(|(address, mut identities)| {
                identities.sort_unstable();
                (address, identities.join("\n"))
            })
            .collect();
        let origins_of = |guard: &SignalGuard| {
            (guard.address)()
                .and_then(|address| origins.get(&address).cloned())
                .unwrap_or_default()
        };
        let scopes = state.unresolved.clone();
        let scoped = |guard: &SignalGuard, identity: Option<&str>| {
            !scopes.is_empty()
                && (identity.is_some_and(|identity| in_scope(&scopes, identity))
                    || origins_of(guard)
                        .split('\n')
                        .any(|identity| in_scope(&scopes, identity)))
        };
        let hidden_pages = state.hidden_pages.clone();
        let hidden = |key: &str| page_of(key).is_some_and(|page| hidden_pages.contains(page));
        let mut values: HashMap<String, SnapshotValue> = HashMap::new();
        let mut excluded = Vec::new();
        for (key, entry) in &state.signals {
            if scoped(&entry.guard, None) || hidden(key) {
                continue;
            }
            let Some(value) = (entry.save)() else {
                excluded.push(key.clone());
                continue;
            };
            trace_state(format_args!(
                "SAVE captura señal: {key} ({}, {} bytes)",
                entry.type_name,
                value.len()
            ));
            values.insert(
                key.clone(),
                SnapshotValue {
                    type_name: entry.type_name.clone(),
                    value,
                    origins: origins_of(&entry.guard),
                    stale: false,
                },
            );
        }
        let mut dead_automatic = Vec::new();
        let repeated: Vec<&String> = (state.lists.iter())
            .filter_map(|(path, mounted)| (*mounted > 1).then_some(path))
            .collect();
        for (key, entry) in &state.automatic {
            if repeated.iter().any(|path| in_list(key, path)) {
                trace_state(format_args!("SAVE omite lista repetida: {key}"));
                continue;
            }
            if hidden(key) {
                trace_state(format_args!("SAVE omite página que no se restaura: {key}"));
                continue;
            }
            if entry.registrants.iter().all(|r| r.address().is_none()) {
                dead_automatic.push(key.clone());
                trace_state(format_args!("SAVE omite autocaptura muerta: {key}"));
                continue;
            }
            let Some(entry) = entry.unambiguous() else {
                continue;
            };
            if scoped(&entry.guard, entry.identity.as_deref()) {
                continue;
            }
            let Some(value) = (entry.save)() else {
                dead_automatic.push(key.clone());
                trace_state(format_args!(
                    "SAVE omite autocaptura muerta o sensible: {key} ({})",
                    entry.type_name
                ));
                continue;
            };
            trace_state(format_args!(
                "SAVE captura autocaptura: {key} ({}, {} bytes)",
                entry.type_name,
                value.len()
            ));
            values.insert(
                key.clone(),
                SnapshotValue {
                    type_name: entry.type_name.clone(),
                    value,
                    origins: origins_of(&entry.guard),
                    stale: false,
                },
            );
        }
        for key in excluded {
            state.signals.remove(&key);
            state.values.remove(&key);
        }
        for key in dead_automatic {
            state.automatic.remove(&key);
            // Un valor de un SAVE anterior no debe resucitar para una señal
            // distinta que reutilice la misma clave después de morir esta.
            state.values.remove(&key);
        }
        let Some(path) = file_path() else {
            trace_state("SAVE omitido: no hay ruta de snapshot configurada");
            return 0;
        };
        // Una señal de una vista que aún no se montó debe sobrevivir a este
        // SAVE. Se consumirá y validará por clave/tipo cuando esa vista se
        // registre; la cabecera limita la restauración a esta sesión de dev.
        for (key, pending) in &state.values {
            if pending.stale
                || hidden(key)
                || in_scope(&scopes, key)
                || pending.origins.split('\n').any(|id| in_scope(&scopes, id))
            {
                continue;
            }
            if !values.contains_key(key) {
                trace_state(format_args!(
                    "SAVE conserva clave diferida: {key} ({}, {} bytes)",
                    pending.type_name,
                    pending.value.len()
                ));
            }
            values.entry(key.clone()).or_insert_with(|| pending.clone());
        }
        let mut contents = format!(
            "{SNAPSHOT_MAGIC}\t{SNAPSHOT_VERSION}\t{}\n",
            hex_encode(&session)
        );
        let mut values: Vec<_> = values.drain().collect();
        values.sort_by(|left, right| left.0.cmp(&right.0));
        for (key, saved) in &values {
            contents.push_str(&hex_encode(key));
            contents.push('\t');
            contents.push_str(&hex_encode(&saved.type_name));
            contents.push('\t');
            contents.push_str(&hex_encode(&saved.value));
            contents.push('\t');
            contents.push_str(&hex_encode(&saved.origins));
            contents.push('\n');
        }
        let result = path
            .parent()
            .map(std::fs::create_dir_all)
            .transpose()
            .and_then(|_| engine::write_atomic(&path, contents.as_bytes()));
        if let Err(error) = result {
            eprintln!("[nui-hot] no se pudo guardar estado: {error}");
            0
        } else {
            let count = values.len();
            trace_state(format_args!(
                "snapshot guardado: {count} claves en {}",
                path.display()
            ));
            state.values.clear();
            state.values.extend(values);
            count
        }
    }
}

#[cfg(not(debug_assertions))]
mod imp {
    use super::Signal;
    /// Marker de compatibilidad; en release no se codifica ni restaura estado.
    pub trait HotCodec: Clone + PartialEq + Send + Sync + 'static {}
    impl<T: Clone + PartialEq + Send + Sync + 'static> HotCodec for T {}
    /// No-op de release.
    pub fn keep<T: HotCodec>(_key: &str, _signal: &Signal<T>) {}
    /// No-op de release.
    pub fn keep_auto<T: HotCodec>(_key: &str, _signal: &Signal<T>) {}
    /// No-op de release.
    pub fn keep_auto_with_legacy_key<T: HotCodec>(
        _key: &str,
        _legacy_key: &str,
        _signal: &Signal<T>,
    ) {
    }
    /// No-op de release.
    pub fn keep_with<T>(
        _key: &str,
        _signal: &Signal<T>,
        _encode: fn(&T) -> String,
        _decode: fn(&str) -> Option<T>,
    ) where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
    }
    /// En release no hay capturas que retirar: solo queda la marca, que es la
    /// política que consultará la restauración de producción.
    pub fn protect<T>(signal: &Signal<T>, _undo_restore: bool)
    where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        signal.mark_sensitive();
    }
    pub fn save_snapshot() -> usize {
        0
    }
}

pub use imp::{HotCodec, keep, keep_auto, keep_auto_with_legacy_key, keep_with, protect};
#[cfg(debug_assertions)]
pub use imp::{
    hand_over, hide_page, keep_auto_with_legacy_key_in, protect_auto, protect_auto_in,
    protect_identities, protect_save, release_page, restored, retain_pages,
};
#[cfg(debug_assertions)]
pub(crate) use imp::{mount_list, settle_lists, unmount_list};

#[doc(hidden)]
pub fn save_snapshot() -> usize {
    imp::save_snapshot()
}

#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn reset_for_test() {
    *imp::lock() = imp::Registry::default();
}

/// Claves automáticas registradas.
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn registered_for_test() -> usize {
    imp::lock().automatic_len()
}

#[doc(hidden)]
#[cfg(not(debug_assertions))]
pub fn reset_for_test() {}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::imp::{
        Registry, hex_encode, keep, keep_auto, keep_auto_with_legacy_key, keep_with, lock,
    };
    use engine::state::Signal;
    use std::sync::Mutex;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[derive(Clone, PartialEq)]
    struct OwnType(u32);

    fn own_encode(value: &OwnType) -> String {
        value.0.to_string()
    }
    fn own_decode(value: &str) -> Option<OwnType> {
        Some(OwnType(value.parse().ok()?))
    }

    fn row(key: &str, type_name: &str, value: &str) -> String {
        format!(
            "{}\t{}\t{}\t\n",
            hex_encode(key),
            hex_encode(type_name),
            hex_encode(value)
        )
    }

    fn header(version: &str, session: &str) -> String {
        format!("NUI-HOT-STATE\t{version}\t{}\n", hex_encode(session))
    }

    #[test]
    fn restores_builtin_and_custom_values_and_discards_invalid_codec_data() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        *lock() = Registry::default();
        let path = std::env::temp_dir().join(format!(
            "ui-hot-state-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let session = "hot-test-session";
        let contents = format!(
            "{}{}{}{}{}{}{}{}{}",
            header("3", session),
            row("text", std::any::type_name::<String>(), "restored"),
            row("enabled", std::any::type_name::<bool>(), "true"),
            row("items", std::any::type_name::<Vec<u32>>(), "3331,3332,3333"),
            row("custom", std::any::type_name::<OwnType>(), "42"),
            row("bad", std::any::type_name::<u32>(), "not-a-number"),
            row("changed", std::any::type_name::<i32>(), "42"),
            row("auto-changed", std::any::type_name::<i32>(), "42"),
            row("removed", std::any::type_name::<bool>(), "true"),
        );
        std::fs::write(&path, contents).unwrap();
        // This test is the only user of the singleton in this module.
        unsafe {
            std::env::set_var("NUI_HOT_STATE_FILE", &path);
            std::env::set_var("NUI_DEV_SESSION", session);
        }
        let text = Signal::new(String::from("initial"));
        let enabled = Signal::new(false);
        let items = Signal::new(Vec::<u32>::new());
        let custom = Signal::new(OwnType(0));
        let bad = Signal::new(7_u32);
        let changed = Signal::new(9_u32);
        let auto_changed = Signal::new(11_u32);
        keep("text", &text);
        keep("enabled", &enabled);
        keep("items", &items);
        keep_with("custom", &custom, own_encode, own_decode);
        keep_with("bad", &bad, |n| n.to_string(), |s| s.parse().ok());
        keep("changed", &changed);
        keep_auto("auto-changed", &auto_changed);
        assert_eq!(text.get(), "restored");
        assert!(enabled.get());
        assert_eq!(items.get(), [31, 32, 33]);
        assert_eq!(custom.get().0, 42);
        assert_eq!(bad.get(), 7, "invalid codec leaves initial value intact");
        assert_eq!(changed.get(), 9, "changed types leave initial value intact");
        assert_eq!(
            auto_changed.get(),
            11,
            "auto-keep also checks the saved type"
        );

        let saved = super::imp::save_snapshot();
        assert_eq!(saved, 8);
        let saved_contents = std::fs::read_to_string(&path).unwrap();
        assert!(saved_contents.starts_with(&header("3", session)));
        assert!(saved_contents.contains(&hex_encode("text")));
        assert!(
            saved_contents.contains(&hex_encode("removed")),
            "una señal aún no montada se conserva como valor diferido"
        );

        *lock() = Registry::default();
        let incompatible = format!(
            "{}{}",
            header("999", session),
            row("future", std::any::type_name::<String>(), "no restaurar")
        );
        std::fs::write(&path, incompatible).unwrap();
        let future = Signal::new(String::from("inicial"));
        keep("future", &future);
        assert_eq!(future.get(), "inicial", "una versión desconocida se ignora");

        std::fs::write(
            &path,
            format!(
                "{}{}",
                header("3", session),
                row("normal", std::any::type_name::<String>(), "no restaurar")
            ),
        )
        .unwrap();
        unsafe {
            std::env::remove_var("NUI_DEV_SESSION");
        }
        *lock() = Registry::default();
        let normal = Signal::new(String::from("inicio normal"));
        keep("normal", &normal);
        assert_eq!(
            normal.get(),
            "inicio normal",
            "sin sesión activa de nui dev no se restaura"
        );

        let _ = std::fs::remove_file(path);
        unsafe {
            std::env::remove_var("NUI_HOT_STATE_FILE");
        }
        *lock() = Registry::default();
    }

    #[test]
    fn una_clave_auto_ambigua_revierte_la_primera_restauracion() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        *lock() = Registry::default();
        let path = std::env::temp_dir().join(format!(
            "ui-hot-ambiguous-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let session = "hot-ambiguous-test";
        std::fs::write(
            &path,
            format!(
                "{}{}",
                header("3", session),
                row(
                    "vista:nota",
                    std::any::type_name::<String>(),
                    "valor guardado"
                )
            ),
        )
        .unwrap();
        unsafe {
            std::env::set_var("NUI_HOT_STATE_FILE", &path);
            std::env::set_var("NUI_DEV_SESSION", session);
        }

        let first = Signal::new(String::from("inicial A"));
        keep_auto("vista:nota", &first);
        assert_eq!(first.get(), "valor guardado");
        let second = Signal::new(String::from("inicial B"));
        keep_auto("vista:nota", &second);

        assert_eq!(first.get(), "inicial A");
        assert_eq!(second.get(), "inicial B");
        assert_eq!(super::imp::save_snapshot(), 0);

        let _ = std::fs::remove_file(path);
        unsafe {
            std::env::remove_var("NUI_HOT_STATE_FILE");
            std::env::remove_var("NUI_DEV_SESSION");
        }
        *lock() = Registry::default();
    }

    #[test]
    fn restaura_clave_estructural_aunque_cambie_la_ubicacion_legacy() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        *lock() = Registry::default();
        let path = std::env::temp_dir().join(format!(
            "ui-hot-structural-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let session = "hot-structural-test";
        let stable_key = "src/ui.rs#crate::ajustes::montar::{{closure}}/ajustes/nota.text=nav.nota";
        unsafe {
            std::env::set_var("NUI_HOT_STATE_FILE", &path);
            std::env::set_var("NUI_DEV_SESSION", session);
        }

        // El snapshot se toma antes del desplazamiento de líneas.
        let original = Signal::new(String::from("inicial"));
        keep_auto_with_legacy_key(stable_key, "src/ui.rs:176:18:nav.nota", &original);
        original.set("nota QA".to_owned());
        assert_eq!(super::imp::save_snapshot(), 1);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains(&hex_encode(stable_key)));
        // La identidad de vista viaja aparte, en la última columna; ninguna
        // fila la usa como clave.
        let legacy = hex_encode("src/ui.rs:176:18:nav.nota");
        assert!(saved.lines().all(|row| !row.starts_with(&legacy)));

        // Simula un proceso nuevo cuyo registro legacy habría quedado en otra
        // línea. La identidad estructural no cambia y recupera el valor.
        *lock() = Registry::default();
        let restored = Signal::new(String::from("nuevo"));
        keep_auto_with_legacy_key(stable_key, "src/ui.rs:241:18:nav.nota", &restored);
        assert_eq!(restored.get(), "nota QA");

        // Las snapshots viejas se aceptan cuando la clave de ubicación
        // coincide exactamente; después se reescriben con la clave estable.
        *lock() = Registry::default();
        std::fs::write(
            &path,
            format!(
                "{}{}",
                header("3", session),
                row(
                    "src/ui.rs:176:18:nav.nota",
                    std::any::type_name::<String>(),
                    "legacy QA"
                )
            ),
        )
        .unwrap();
        let legacy_restored = Signal::new(String::from("nuevo"));
        keep_auto_with_legacy_key(stable_key, "src/ui.rs:176:18:nav.nota", &legacy_restored);
        assert_eq!(legacy_restored.get(), "legacy QA");

        let _ = std::fs::remove_file(path);
        unsafe {
            std::env::remove_var("NUI_HOT_STATE_FILE");
            std::env::remove_var("NUI_DEV_SESSION");
        }
        *lock() = Registry::default();
    }

    #[test]
    fn autocaptura_debil_omite_senales_muertas_al_guardar() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        *lock() = Registry::default();
        let path = std::env::temp_dir().join(format!(
            "ui-hot-dead-auto-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        unsafe {
            std::env::set_var("NUI_HOT_STATE_FILE", &path);
            std::env::set_var("NUI_DEV_SESSION", "hot-dead-auto-test");
        }

        let signal = Signal::new(String::from("valor que no debe sobrevivir"));
        keep_auto("vista:nota", &signal);
        drop(signal);

        assert_eq!(super::imp::save_snapshot(), 0);
        let snapshot = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            snapshot.lines().count(),
            1,
            "solo queda la cabecera: una autocaptura muerta no se persiste"
        );

        let _ = std::fs::remove_file(path);
        unsafe {
            std::env::remove_var("NUI_HOT_STATE_FILE");
            std::env::remove_var("NUI_DEV_SESSION");
        }
        *lock() = Registry::default();
    }

    #[test]
    fn estado_diferido_expira_al_cambiar_la_sesion_sin_reiniciar_el_proceso() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        *lock() = Registry::default();
        let path = std::env::temp_dir().join(format!(
            "ui-hot-session-expiry-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        unsafe {
            std::env::set_var("NUI_HOT_STATE_FILE", &path);
            std::env::set_var("NUI_DEV_SESSION", "sesion-vieja");
        }
        std::fs::write(
            &path,
            format!(
                "{}{}",
                header("3", "sesion-vieja"),
                row(
                    "ajustes:nota",
                    std::any::type_name::<String>(),
                    "nota anterior"
                )
            ),
        )
        .unwrap();

        assert_eq!(super::imp::save_snapshot(), 1);
        unsafe {
            std::env::set_var("NUI_DEV_SESSION", "sesion-nueva");
        }
        assert_eq!(super::imp::save_snapshot(), 0);
        let fresh = Signal::new(String::from("inicial"));
        keep_auto("ajustes:nota", &fresh);
        assert_eq!(fresh.get(), "inicial");
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .starts_with(&header("3", "sesion-nueva"))
        );

        let _ = std::fs::remove_file(path);
        unsafe {
            std::env::remove_var("NUI_HOT_STATE_FILE");
            std::env::remove_var("NUI_DEV_SESSION");
        }
        *lock() = Registry::default();
    }
}
