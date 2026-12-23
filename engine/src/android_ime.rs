//! Puente JNI Android de entrada de texto (IME) sobre el protocolo neutral
//! [`crate::text_input`].
//!
//! Este módulo es el TRANSPORTE entre el `InputConnection` Java del puente
//! `com.thinkly.engine.android.ImeNativeActivity` y el protocolo neutral que
//! ya implementa [`crate::tree::WidgetTree`]. NO adapta widgets, NO completa
//! operaciones del modelo y NO afirma que el IME sea funcional por sí solo:
//! el consumidor del registro (`TextInputRegistration::apply`) y el cableado
//! de `app.rs`/`lib.rs` siguen siendo trabajo de integración.
//!
//! # Alcance y dependencias
//!
//! Sólo Android. Usa las dependencias YA presentes en el árbol:
//! `jni` 0.22 (target Android), `winit` 0.30 y el reexport
//! `winit::platform::android::activity::AndroidApp` de `android-activity`
//! 0.6.1. No añade features, crates ni `System.loadLibrary`/`JNI_OnLoad`.
//!
//! # Contrato Java aceptado (fuente de verdad)
//!
//! La clase Java es la ya compilada y verificada:
//! `engine/android/java/com/thinkly/engine/android/ImeNativeActivity.java`.
//! Sus descriptores son:
//!
//! * `enableTextInputBridge(I)V`
//! * `beginTextInput(JI[CIIIIIII)V`
//! * `applyTextInputSnapshot(JJJ[CIIIIIII)V`
//! * `endTextInput(J)V`, `showTextInput(J)V`, `hideTextInput(J)V`
//! * `nativeTextInputCommand(JJJI[CII[CIIII)V` (static, private, el ÚNICO
//!   callback Java → Rust; `session, seq, baseRevision, kind, argument, a, b,
//!   shadow, anchor, caret, composingStart, composingEnd`).
//!
//! Los valores del protocolo son los de Java: `kind` de editor `0`
//! (SingleLine) / `1` (MultiLine), `keyboard` `0..=5`
//! (Text/Number/Decimal/Phone/Email/Url), `action` `0..=5`
//! (None/Done/Next/Go/Search/Send) y los `kind` de comando `1..=10`. NO se
//! envían `InputType`/`EditorInfo` flags en Begin/Apply: Java
//! (`fillEditorInfo`) es la autoridad que traduce `kind`/`keyboard`/`action`
//! a `TYPE_CLASS_*` e `EditorInfo.IME_ACTION_*`. Enviar flags Android en esos
//! campos haría que `EditorSnapshot.create` rechazara el snapshot. Tampoco se
//! añaden `IME_FLAG_NO_FORCE`/`NO_EXTRACT_UI`: Java usa
//! `showSoftInput(view, 0)`. El flag `IME_FLAG_NO_ENTER_ACTION` para
//! MultiLine NO está implementado en el Java estable actual; si se necesita,
//! es un cambio Java fuera de este slice (el transporte no altera ese
//! contrato).
//!
//! # Direcciones
//!
//! * Rust → Java: SIEMPRE en el hilo Java de la UI mediante
//!   `AndroidApp::run_on_java_main_thread`. Este módulo nunca bloquea
//!   esperando a la UI ni guarda un `Env`/`AttachGuard`.
//! * Java → Rust: el callback nativo sólo valida el payload, lo copia a
//!   `String` UTF-16 estricto y lo encola en la mailbox acotada. NUNCA toca
//!   el árbol ni llama a Java. El `wake` enviado por integración se llama
//!   fuera de cualquier lock.
//! * La detección de la clase real usa `get_object_class(activity)` y
//!   `get_superclass` (nunca `FindClass` de la clase de la app); es la única
//!   introspección que corre en el hilo nativo. El registro de nativos y el
//!   `enable` se programan en el hilo Java.
//!
//! # Sessions, revisiones y framing
//!
//! * `Begin { session, revision }` es SOLO session start y SIEMPRE se consume
//!   junto al `Snapshot` seed que le sigue; el seed se publica con
//!   `beginTextInput` (una vez por sesión). Los cambios posteriores viajan
//!   como `applyTextInputSnapshot`, sin Begin/End por frame. `Begin.revision`
//!   sólo comprueba integridad de framing; NO autoriza escrituras.
//! * `End` es SOLO session end. Antes de un `Begin` nuevo se exige haber
//!   publicado el `End` anterior; si no, el puente falla cerrado.
//! * Defensa de framing: si tras un `Begin` llega un `End` de esa MISMA
//!   sesión sin haber entregado el seed (el árbol la cerró antes), el Begin
//!   pendiente se DESCARTA sin llamar a `beginTextInput` ni a
//!   `endTextInput`. Un `endTextInput` a Java sólo se publica si Java llegó a
//!   arrancar esa sesión (seed + begin publicados).
//! * Java fija `revision=0`/`ack=0`/`lastSentSeq=0` en `beginTextInput`. El
//!   seed del árbol puede traer `revision >= 0`; NO se reenvía como apply
//!   justo después del begin. El siguiente `Snapshot` de la sesión lleva la
//!   revisión real y Java lo acepta porque `hasAppliedSnapshot` sigue falso.
//!   El seed debe traer `ack_seq == 0` (Java begin fija ack 0); si no, el
//!   puente falla cerrado.
//! * `ack_seq` sale del árbol (sólo avanza en `Disposition::Applied`) y NO se
//!   recorta: Java ignora un ack futuro por su cuenta.
//!
//! # Comandos Java → Rust (`kind`)
//!
//! | kind | Operación neutral |
//! |-----:|-------------------|
//! | 1 | `SetComposingText { text: argument }` |
//! | 2 | `SetComposingRegion { range: a..b (resultante)}` |
//! | 3 | `CommitText { text: argument }` |
//! | 4 | `FinishComposing` |
//! | 5 | `DeleteSurrounding { before:a, after:b, code_points:false }` |
//! | 6 | `DeleteSurrounding { before:a, after:b, code_points:true }` |
//! | 7 | `SetSelection { anchor:a, caret:b }` (direccional) |
//! | 8 | `PerformEditorAction` (código Android real 1..=6) |
//! | 9 | `FinishComposing` SIN cerrar la sesión (CloseConnection) |
//! | 10 | Resync: NO es una operación; ver abajo |
//!
//! `kind=10` NO tiene payload. El callback sólo marca el resync; el hilo del
//! árbol hace `end_text_input(Cancelled)` + `refresh_text_input_session()` y
//! el siguiente `Begin` (ID NUEVO) reabre Java. Si el árbol ya no tiene esa
//! sesión, el aviso se descarta: un callback tardío NUNCA fuerza el resync de
//! la sesión actual.
//!
//! # Shadow, UTF-16 y límites
//!
//! * Composición ausente = `-1/-1`; una región vacía se normaliza a `None`
//!   (misma semántica que `EditorSnapshot.create`).
//! * La selección conserva `anchor`/`caret` (dirección inversa permitida).
//! * Todos los índices se validan en fronteras UTF-16. Un offset dentro de un
//!   par sustituto, un `shadow`/`argument` nulo donde se exige o un texto
//!   sobre [`crate::text_input::MAX_TEXT_BYTES`] piden resync; nunca se
//!   trunca ni se usa `from_utf16_lossy`.
//! * El tamaño del `char[]` se comprueba ANTES de asignar el buffer; un
//!   payload gigante no se materializa sólo para medirlo.
//! * Overflow de la mailbox o sesión invalidada: resync fail-closed. Un error
//!   NUNCA se traduce a un `CommitText` vacío.
//!
//! # Ownership, generaciones y Drop
//!
//! Hay como máximo UN puente activo por proceso. Un router global
//! (`Mutex<Option<RouterEntry>>`, sin `static mut`) guarda una `Weak` al
//! estado compartido y una generación monótona. `Drop`/`destroy` de un
//! puente viejo sólo retira la entrada si la generación coincide: no puede
//! destruir el puente actual ni resucitar sesiones retiradas. El callback
//! nativo resuelve la `Weak` bajo el lock, comprueba `active` y la suelta
//! antes de tocar la mailbox o el wake. El `Disable` Java también lleva su
//! generación: si el router ya contiene otra, NO ejecuta `endTextInput` ni
//! `enableTextInputBridge(0)` (no deshabilita al puente B).
//!
//! La `Activity` NO se posee: se guarda un clon de `AndroidApp` y, dentro de
//! cada frame JNI, se crea un `JObject::from_raw` PRESTADO desde
//! `activity_as_ptr()`. Nunca se envuelve en `Global`/`Auto` (doble free) ni
//! se guarda el `Env`. La validez del global ref la garantiza el clon de
//! `AndroidApp` capturado por cada callback/clausura.
//!
//! `Drop` sólo desactiva y limpia el router (no puede bloquear ni asumir que
//! la Activity sigue viva); la limpieza Java best-effort (`end` + `enable(0)`)
//! la hace `AndroidImeBridge::destroy`, que la integración debe llamar de
//! forma explícita.
//!
//! # Cursor rect y `scale_factor`
//!
//! El protocolo Rust actual NO transporta `cursor_rect` ni geometría del cursor:
//! `begin`/`apply` no tienen campos para él y el lado Rust no recibe bounds.
//! El Java actual SÍ implementa la vía de cursor updates:
//! `EngineInputConnection.requestCursorUpdates` acepta `CURSOR_UPDATE_IMMEDIATE`
//! y `CURSOR_UPDATE_MONITOR` (sólo rechaza bits desconocidos, conexión
//! cerrada/detached o sesión no vigente) y notifica al IME con
//! `InputMethodManager.updateSelection` (selección ordenada + composición) y,
//! con el monitor activo o un IMMEDIATE forzado, con un `CursorAnchorInfo`
//! mínimo. Ese `CursorAnchorInfo` es SOLO selección (`setSelectionRange`): no
//! lleva matriz, insertion marker, bounds de caracteres/editor ni contenido,
//! y Java lo descarta si la plataforma lo rechaza. Es una actualización de
//! selección, NO una geometría prometida. Por eso `AndroidImeBridge::poll`
//! acepta `scale_factor` por la firma de integración pero lo IGNORA; no se
//! inventa geometría en Rust. El snapshot sí se valida con
//! `TextInputSnapshot::validate()` (incluido `cursor_rect` finito), aunque el
//! rect no se envíe.
//!
//! # QA (honestidad)
//!
//! Los tests de host sólo cubren la parte pura: mapeo kind/action, sentinelas
//! de composición, validación UTF-16 y conversiones `u64`/`jlong`. NO
//! demuestran que el IME funcione: la cadena JNI real necesita un
//! emulador/dispositivo Android con la `ImeNativeActivity` y el
//! `InputConnection` vivos. Pendiente de integración: declarar el módulo en
//! `lib.rs`, instalar/llamar `poll`/`set_visible` desde `app.rs` en el ciclo
//! de vida Android, y completar el `TextInputRegistration` de los widgets.

// La parte pura (y sus tests) se compila en todos los sistemas; en builds
// no-Android sin `cfg(test)` no hay consumidor de esos helpers.
#![cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]

use crate::text_input::{
    KeyboardType, SessionId, TextInputAction, TextInputKind, TextInputOp, TextInputShadow,
    Utf16Range, Utf16Selection, text_within_limit, validate_utf16_range, validate_utf16_selection,
};

/// Versión del protocolo Java que este puente entiende (ver
/// [`crate::text_input::PROTOCOL_VERSION`]).
const PROTOCOL_VERSION_I32: i32 = 2;

/// Sentinela de composición ausente en el protocolo Java.
const NO_COMPOSING: i32 = -1;

// Tipos de comando del protocolo Java (campo `kind` del callback nativo).
const KIND_SET_COMPOSING_TEXT: i32 = 1;
const KIND_SET_COMPOSING_REGION: i32 = 2;
const KIND_COMMIT_TEXT: i32 = 3;
const KIND_FINISH_COMPOSING: i32 = 4;
const KIND_DELETE_SURROUNDING_UTF16: i32 = 5;
const KIND_DELETE_SURROUNDING_CODE_POINTS: i32 = 6;
const KIND_SET_SELECTION: i32 = 7;
const KIND_EDITOR_ACTION: i32 = 8;
const KIND_CLOSE_CONNECTION: i32 = 9;
const KIND_RESYNC_REQUIRED: i32 = 10;

/// Nombre del único nativo registrado.
const NATIVE_METHOD_NAME: &str = "nativeTextInputCommand";

/// Descriptor JNI EXACTO del callback nativo Java estable.
///
/// Orden real (sin `env`/`class`): `session:jlong`, `seq:jlong`,
/// `baseRevision:jlong` (última revisión que Java aplicó), `kind:jint`,
/// `argument:char[]`, `a:jint`, `b:jint`, `shadow:char[]`, `anchor:jint`,
/// `caret:jint`, `composingStart:jint`, `composingEnd:jint`.
///
/// Fuente verificada:
/// `engine/android/java/com/thinkly/engine/android/ImeNativeActivity.java`
/// (declaración `nativeTextInputCommand`, descriptor `(JJJI[CII[CIIII)V`).
const NATIVE_METHOD_SIG: &str = "(JJJI[CII[CIIII)V";

/// Violación del protocolo neutral (payload inválido o comando no
/// representable). El transporte la convierte en resync fail-closed; nunca en
/// un commit vacío.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProtocolViolation(&'static str);

/// Traduce el tipo de editor neutral al `kind` del protocolo Java.
///
/// Es un `match` explícito: NO se usa el ordinal del enum.
fn kind_to_protocol(kind: TextInputKind) -> i32 {
    match kind {
        TextInputKind::SingleLine => 0,
        TextInputKind::MultiLine => 1,
    }
}

/// Traduce el tipo de teclado neutral al `keyboard` del protocolo Java.
///
/// Es un `match` explícito: NO se usa el ordinal del enum.
fn keyboard_to_protocol(keyboard: KeyboardType) -> i32 {
    match keyboard {
        KeyboardType::Text => 0,
        KeyboardType::Number => 1,
        KeyboardType::Decimal => 2,
        KeyboardType::Phone => 3,
        KeyboardType::Email => 4,
        KeyboardType::Url => 5,
    }
}

/// Inverso de [`keyboard_to_protocol`] para tests de round-trip.
#[cfg(test)]
fn keyboard_from_protocol(value: i32) -> Option<KeyboardType> {
    match value {
        0 => Some(KeyboardType::Text),
        1 => Some(KeyboardType::Number),
        2 => Some(KeyboardType::Decimal),
        3 => Some(KeyboardType::Phone),
        4 => Some(KeyboardType::Email),
        5 => Some(KeyboardType::Url),
        _ => None,
    }
}

/// Traduce la acción neutral al `action` del protocolo Java.
///
/// Es un `match` explícito: NO se usa el ordinal del enum.
fn action_to_protocol(action: TextInputAction) -> i32 {
    match action {
        TextInputAction::None => 0,
        TextInputAction::Done => 1,
        TextInputAction::Next => 2,
        TextInputAction::Go => 3,
        TextInputAction::Search => 4,
        TextInputAction::Send => 5,
    }
}

/// Traduce el código Android REAL de `kind=8` a la acción neutral.
///
/// Los valores son los de `android.view.inputmethod.EditorInfo`:
/// `IME_ACTION_NONE=1`, `GO=2`, `SEARCH=3`, `SEND=4`, `NEXT=5`, `DONE=6`.
/// Cualquier otro código (incluido `UNSPECIFIED=0`) no es representable.
fn action_from_android(code: i32) -> Option<TextInputAction> {
    match code {
        1 => Some(TextInputAction::None),
        2 => Some(TextInputAction::Go),
        3 => Some(TextInputAction::Search),
        4 => Some(TextInputAction::Send),
        5 => Some(TextInputAction::Next),
        6 => Some(TextInputAction::Done),
        _ => None,
    }
}

/// Convierte la composición neutral a los dos `int` de Java.
///
/// `None` viaja como `-1/-1`; una región vacía viaja como `(start, start)` y
/// Java la normaliza a `None` al crear el snapshot.
fn composing_to_java(composing: Option<Utf16Range>) -> Option<(i32, i32)> {
    match composing {
        Some(range) => Some((to_jint(range.start)?, to_jint(range.end)?)),
        None => Some((NO_COMPOSING, NO_COMPOSING)),
    }
}

/// Convierte la selección neutral (ya en offsets UTF-16) a los dos `int` de
/// Java. No reordena: `anchor`/`caret` conservan la dirección.
#[cfg(target_os = "android")]
fn selection_to_java(selection: Utf16Selection) -> Option<(i32, i32)> {
    Some((to_jint(selection.anchor)?, to_jint(selection.caret)?))
}

/// Parsea la composición de Java SIN normalizar todavía la región vacía.
///
/// * `-1/-1` → `None`.
/// * `start >= 0` y `end >= start` → `Some(range)` (puede ser vacío).
/// * cualquier otra combinación → violación de protocolo.
fn composing_from_java(start: i32, end: i32) -> Result<Option<Utf16Range>, ProtocolViolation> {
    if start == NO_COMPOSING && end == NO_COMPOSING {
        return Ok(None);
    }
    if start < 0 || end < start {
        return Err(ProtocolViolation("región de composición inválida"));
    }
    let start = u32::try_from(start).map_err(|_| ProtocolViolation("composingStart negativo"))?;
    let end = u32::try_from(end).map_err(|_| ProtocolViolation("composingEnd negativo"))?;
    Ok(Some(Utf16Range::new(start, end)))
}

/// Convierte una sesión `jlong` positiva a [`SessionId`].
///
/// Java reserva la sesión 0 y el primer comando usa `seq=1`. Un valor no
/// positivo se rechaza; nunca se hace un cast que envuelva.
fn session_from_jlong(raw: i64) -> Option<SessionId> {
    let raw = u64::try_from(raw).ok()?;
    (raw != 0).then_some(SessionId::new(raw))
}

/// Convierte un `seq` `jlong` positivo a `u64`.
fn seq_from_jlong(raw: i64) -> Option<u64> {
    let raw = u64::try_from(raw).ok()?;
    (raw != 0).then_some(raw)
}

/// Convierte un `u64` a `jlong` sin envolver.
fn to_jlong(value: u64) -> Option<i64> {
    i64::try_from(value).ok()
}

/// Convierte un offset `u32` a `jint` sin envolver.
fn to_jint(value: u32) -> Option<i32> {
    i32::try_from(value).ok()
}

/// Convierte un `u64` atómico no nulo a [`SessionId`].
fn session_from_raw(raw: u64) -> Option<SessionId> {
    (raw != 0).then_some(SessionId::new(raw))
}

/// Estado de la compuerta central que protege el único consumidor de
/// `take_text_input_update`/publicación Java.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PumpGate {
    /// `poll`/`pump_outgoing` no debe tocar frames.
    Destroyed,
    /// Fallo del puente: `poll` hará fail-closed.
    Failed,
    /// Puente retirado/desactivado.
    Inactive,
    /// Registro/enable aún no completado: los frames se conservan.
    NotReady,
    /// Único estado que permite consumir frames y publicar en Java.
    Ready,
}

/// Decide si el bombeo puede consumir/publicar.
///
/// Precedencia explícita: Destroyed > Failed > Inactive > NotReady > Ready.
/// Sólo `Ready` autoriza `take_text_input_update`; el resto conserva la cola
/// del árbol hasta que el wake del registro habilite `poll`.
fn pump_gate(destroyed: bool, failed: bool, active: bool, ready: bool) -> PumpGate {
    if destroyed {
        PumpGate::Destroyed
    } else if failed {
        PumpGate::Failed
    } else if !active {
        PumpGate::Inactive
    } else if !ready {
        PumpGate::NotReady
    } else {
        PumpGate::Ready
    }
}

/// Política de `JavaJob::Disable`: un cleanup viejo sólo puede actuar si el
/// router está vacío (cleanup propio ya retirado) o sigue conteniendo SU
/// generación. Una generación distinta (puente B) no se toca.
fn disable_generation_allowed(current_generation: Option<u64>, generation: u64) -> bool {
    match current_generation {
        Some(current) => current == generation,
        None => true,
    }
}

/// Decisión de framing para el frame que sigue a un `Begin`.
#[derive(Debug, Clone, PartialEq)]
enum PendingBegin {
    /// Llegó el `Snapshot` seed de la MISMA sesión: se puede llamar a Java.
    Seed(crate::text_input::TextInputSnapshot),
    /// La sesión se cerró antes del seed: se descarta el Begin pendiente sin
    /// llamar a `beginTextInput` ni a `endTextInput`.
    Discard,
    /// Cualquier otro desajuste: invariante rota (fail-closed).
    Invalid,
}

/// Clasifica el frame que sigue a un `Begin` SIN mirar `Begin.revision` como
/// autorización de escritura.
///
/// Un `End` de la MISMA sesión sin seed es la defensa del contrato: el árbol
/// cerró la sesión antes de entregar el seed, así que Java nunca la arrancó y
/// no se debe publicar ni begin ni end. Un `Snapshot` de la misma sesión es
/// el único caso que autoriza el seed; el resto es una invariante rota.
fn classify_pending_begin(
    next: Option<crate::text_input::TextInputUpdate>,
    session: SessionId,
) -> PendingBegin {
    match next {
        Some(crate::text_input::TextInputUpdate::Snapshot(snapshot))
            if snapshot.session == session =>
        {
            PendingBegin::Seed(snapshot)
        }
        Some(crate::text_input::TextInputUpdate::End { session: ended, .. })
            if ended == session =>
        {
            PendingBegin::Discard
        }
        _ => PendingBegin::Invalid,
    }
}

/// ¿El cambio de sesión puede hacerse sin ocultar el teclado?
///
/// `next` y `after` son los frames que siguen a un `End`. Un `Begin` con su
/// seed válido significa que otro editor toma el relevo en este mismo lote: Java
/// reemplaza la sesión en `beginTextInput` (que ya invalida la anterior) y pide
/// un `InputConnection` y un `EditorInfo` nuevos al mostrar, así que cada campo
/// conserva su tipo de teclado y sus opciones. Publicar el `End` ocultaría el
/// teclado para volver a mostrarlo enseguida, con un inset 0 transitorio.
///
/// Solo si el teclado está pedido y ya se pidió a Java en la sesión que termina;
/// en cualquier otro caso el `End` se publica.
#[cfg(any(target_os = "android", test))]
fn session_handoff(
    visible_requested: bool,
    java_visible: Option<bool>,
    next: Option<&crate::text_input::TextInputUpdate>,
    after: Option<&crate::text_input::TextInputUpdate>,
) -> bool {
    use crate::text_input::TextInputUpdate;
    let (
        Some(TextInputUpdate::Begin { session, revision }),
        Some(TextInputUpdate::Snapshot(snapshot)),
    ) = (next, after)
    else {
        return false;
    };
    visible_requested
        && java_visible == Some(true)
        && seed_matches_begin(snapshot, *session, *revision)
        && snapshot.validate()
}

/// Coherencia del seed con el `Begin` que lo precede.
///
/// Es una comprobación de FRAMING/estado inicial, NO una autorización de
/// escritura: `session` debe coincidir, `revision` debe ser la del Begin (el
/// core la hace concordar) y el ack del seed debe ser 0 porque
/// `beginTextInput` inicializa Java con ack 0.
fn seed_matches_begin(
    snapshot: &crate::text_input::TextInputSnapshot,
    session: SessionId,
    revision: crate::text_input::Revision,
) -> bool {
    snapshot.session == session && snapshot.revision == revision && snapshot.ack_seq == 0
}

/// Construye y valida el shadow resultante a partir de los campos Java.
///
/// Valida texto, selección (dirección permitida) y composición en fronteras
/// UTF-16. Una región de composición vacía se normaliza a `None` después de
/// validarla en el texto (no se acepta un rango vacío fuera de límites).
fn decode_shadow(
    text: String,
    anchor: i32,
    caret: i32,
    composing_start: i32,
    composing_end: i32,
) -> Result<TextInputShadow, ProtocolViolation> {
    if !text_within_limit(&text) {
        return Err(ProtocolViolation("shadow supera MAX_TEXT_BYTES"));
    }
    let anchor = u32::try_from(anchor).map_err(|_| ProtocolViolation("anchor negativo"))?;
    let caret = u32::try_from(caret).map_err(|_| ProtocolViolation("caret negativo"))?;
    let selection = Utf16Selection::new(anchor, caret);
    if !validate_utf16_selection(&text, selection) {
        return Err(ProtocolViolation("selección fuera de frontera UTF-16"));
    }
    let composing = match composing_from_java(composing_start, composing_end)? {
        Some(range) => {
            if !validate_utf16_range(&text, range) {
                return Err(ProtocolViolation("composición fuera de frontera UTF-16"));
            }
            if range.start == range.end {
                None
            } else {
                Some(range)
            }
        }
        None => None,
    };
    Ok(TextInputShadow {
        text,
        selection,
        composing,
    })
}

/// Traduce el `kind` y sus argumentos a la operación neutral.
///
/// `shadow` es el RESULTADO de la operación (fuente para `kind=2/7`); los
/// campos `a`/`b` son los valores que Java ya normalizó/clampó.
fn decode_op(
    kind: i32,
    argument: Option<String>,
    a: i32,
    b: i32,
    shadow: &TextInputShadow,
) -> Result<TextInputOp, ProtocolViolation> {
    match kind {
        KIND_SET_COMPOSING_TEXT => {
            let text = argument.ok_or(ProtocolViolation("SetComposingText sin argumento"))?;
            if !text_within_limit(&text) {
                return Err(ProtocolViolation("SetComposingText supera MAX_TEXT_BYTES"));
            }
            Ok(TextInputOp::SetComposingText { text })
        }
        KIND_SET_COMPOSING_REGION => {
            let start =
                u32::try_from(a).map_err(|_| ProtocolViolation("composingStart negativo"))?;
            let end = u32::try_from(b).map_err(|_| ProtocolViolation("composingEnd negativo"))?;
            let range = Utf16Range::new(start, end);
            if !validate_utf16_range(&shadow.text, range) {
                return Err(ProtocolViolation("SetComposingRegion fuera de límites"));
            }
            Ok(TextInputOp::SetComposingRegion { range })
        }
        KIND_COMMIT_TEXT => {
            let text = argument.ok_or(ProtocolViolation("CommitText sin argumento"))?;
            if !text_within_limit(&text) {
                return Err(ProtocolViolation("CommitText supera MAX_TEXT_BYTES"));
            }
            Ok(TextInputOp::CommitText { text })
        }
        KIND_FINISH_COMPOSING => Ok(TextInputOp::FinishComposing),
        KIND_DELETE_SURROUNDING_UTF16 | KIND_DELETE_SURROUNDING_CODE_POINTS => {
            let before = u32::try_from(a).map_err(|_| ProtocolViolation("before negativo"))?;
            let after = u32::try_from(b).map_err(|_| ProtocolViolation("after negativo"))?;
            Ok(TextInputOp::DeleteSurrounding {
                before,
                after,
                code_points: kind == KIND_DELETE_SURROUNDING_CODE_POINTS,
            })
        }
        KIND_SET_SELECTION => Ok(TextInputOp::SetSelection {
            selection: shadow.selection,
        }),
        KIND_EDITOR_ACTION => {
            let action = action_from_android(a)
                .ok_or(ProtocolViolation("acción Android no representable"))?;
            Ok(TextInputOp::PerformEditorAction { action })
        }
        // Cerrar la CONEXIÓN no cierra la sesión: se publica como fin de
        // composición y Java conserva `sessionId` para una reconexión.
        KIND_CLOSE_CONNECTION => Ok(TextInputOp::FinishComposing),
        KIND_RESYNC_REQUIRED => Err(ProtocolViolation("kind 10 no es una operación")),
        _ => Err(ProtocolViolation("kind de comando desconocido")),
    }
}

#[cfg(target_os = "android")]
mod backend {
    use super::*;
    use crate::text_input::{
        Disposition, EndReason, MAX_TEXT_BYTES, Revision, TextInputEvent, TextInputMailbox,
        TextInputMailboxState, TextInputPush, TextInputSnapshot, TextInputUpdate,
    };
    use crate::text_input_rebase::BaseRevisions;
    use crate::tree::WidgetTree;
    use jni::errors::{Error, ErrorPolicy, JniError};
    use jni::objects::{JCharArray, JClass, JObject};
    use jni::signature::{JavaType, Primitive};
    use jni::sys::{jchar, jint, jlong, jobject};
    use jni::vm::{AttachConfig, AttachmentExceptionPolicy, JavaVM};
    use jni::{Env, EnvUnowned, JValue, NativeMethod, jni_sig, jni_sig_jstr, jni_str};
    use std::any::Any;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, Weak};
    use winit::platform::android::activity::AndroidApp;

    /// Nº máximo de comandos Java aplicados por `poll` antes de ceder.
    ///
    /// Evita que un burst acapare el hilo del árbol; si queda cola, `poll`
    /// rearma el wake para el siguiente turno.
    const MAX_INCOMING_PER_POLL: usize = 16;

    /// Nº máximo de frames [`TextInputUpdate`] publicados por `poll`.
    const MAX_OUTGOING_PER_POLL: usize = 64;

    /// Entrada del router global: `Weak` al estado + generación de propiedad.
    struct RouterEntry {
        generation: u64,
        shared: Weak<Shared>,
    }

    /// Router global. NO se usa `static mut`; el lock es la única puerta.
    static ROUTER: Mutex<Option<RouterEntry>> = Mutex::new(None);

    /// Generación monótona para impedir que un `Drop` viejo toque al actual.
    static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

    /// Avisos de proceso para no hacer spam desde rutas sin `Shared`.
    static WARNED_ROUTER_POISON: AtomicBool = AtomicBool::new(false);
    static WARNED_BAD_IDS: AtomicBool = AtomicBool::new(false);
    static WARNED_CALLBACK_JNI: AtomicBool = AtomicBool::new(false);
    static WARNED_CALLBACK_PANIC: AtomicBool = AtomicBool::new(false);
    static WARNED_WAKE_PANIC: AtomicBool = AtomicBool::new(false);
    static WARNED_DISABLE_END: AtomicBool = AtomicBool::new(false);

    /// Estado compartido entre el hilo del árbol y el callback nativo.
    struct Shared {
        incoming: Mutex<Incoming>,
        wake: Arc<dyn Fn() + Send + Sync + 'static>,
        active: AtomicBool,
        ready: AtomicBool,
        failed: AtomicBool,
        wake_armed: AtomicBool,
        resync_session: AtomicU64,
        current_session: AtomicU64,
        warned_invalid: AtomicBool,
        warned_jni: AtomicBool,
        warned_overflow: AtomicBool,
        warned_java_call: AtomicBool,
    }

    /// Datos protegidos por el mutex de entrada.
    struct Incoming {
        mailbox: TextInputMailbox,
        /// Revisión sobre la que Java emitió cada comando encolado.
        bases: BaseRevisions,
    }

    impl Shared {
        fn new(wake: Arc<dyn Fn() + Send + Sync + 'static>) -> Self {
            Self {
                incoming: Mutex::new(Incoming {
                    mailbox: TextInputMailbox::with_defaults(),
                    bases: BaseRevisions::default(),
                }),
                wake,
                active: AtomicBool::new(true),
                ready: AtomicBool::new(false),
                failed: AtomicBool::new(false),
                wake_armed: AtomicBool::new(false),
                resync_session: AtomicU64::new(0),
                current_session: AtomicU64::new(0),
                warned_invalid: AtomicBool::new(false),
                warned_jni: AtomicBool::new(false),
                warned_overflow: AtomicBool::new(false),
                warned_java_call: AtomicBool::new(false),
            }
        }
    }

    /// Emite un aviso UNA vez por bandera. El mensaje sólo se construye si
    /// toca emitirlo.
    fn warn_once(flag: &AtomicBool, message: impl FnOnce() -> String) {
        if flag.swap(true, Ordering::Relaxed) {
            return;
        }
        // `engine` no declara `tracing`; `stderr` aparece en logcat.
        eprintln!("[engine/android_ime] {}", message());
    }

    /// Variante para banderas `static` sin `Shared`.
    fn warn_static_once(flag: &'static AtomicBool, message: &str) {
        if flag.swap(true, Ordering::Relaxed) {
            return;
        }
        eprintln!("[engine/android_ime] {message}");
    }

    /// Wake coalescido: sólo se llama al callback de integración si no había
    /// un wake armado. El llamador NO debe sostener locks.
    fn wake_coalesced(shared: &Shared) {
        if !shared.wake_armed.swap(true, Ordering::AcqRel) {
            // El closure pertenece a la integración. Se contiene cualquier
            // pánico: en el callback nativo `with_env` ya lo haría, pero en
            // el job del hilo Java este camino también debe impedir que un
            // pánico cruce a Java. Un pánico no se oculta: se registra una
            // vez.
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (shared.wake)()));
            if outcome.is_err() {
                // No se deja el wake "armado" tras un pánico: el siguiente
                // evento debe poder intentar despertar de nuevo.
                shared.wake_armed.store(false, Ordering::Release);
                warn_static_once(
                    &WARNED_WAKE_PANIC,
                    "el wake de integración entró en pánico; se ignora",
                );
            }
        }
    }

    /// Marca el puente como fallido de forma fail-closed y despierta al árbol
    /// para que haga el cleanup. No toca el árbol ni Java aquí.
    fn mark_bridge_failure(shared: &Shared) {
        shared.failed.store(true, Ordering::Release);
        shared.active.store(false, Ordering::Release);
        shared.ready.store(false, Ordering::Release);
        wake_coalesced(shared);
    }

    /// Resuelve el puente activo desde el router.
    ///
    /// Un mutex envenenado se trata como fallo cerrado: no se adivina el
    /// estado ni se hace `unwrap`.
    fn current_shared() -> Option<Arc<Shared>> {
        match ROUTER.lock() {
            Ok(guard) => guard.as_ref().and_then(|entry| entry.shared.upgrade()),
            Err(_) => {
                warn_static_once(
                    &WARNED_ROUTER_POISON,
                    "router de puentes envenenado; callback nativo descartado",
                );
                None
            }
        }
    }

    /// ¿El `Disable` de `generation` puede tocar Java?
    ///
    /// Router vacío = el cleanup propio ya retiró la entrada; se permite.
    /// Misma generación = cleanup propio; se permite.
    /// Generación distinta = hay un puente B; NO se llama end/enable(0).
    /// Lock envenenado = no se adivina el puente actual; se omite y se
    /// registra (fail-closed).
    fn router_allows_disable(generation: u64) -> bool {
        match ROUTER.lock() {
            Ok(guard) => {
                let current = guard.as_ref().map(|entry| entry.generation);
                disable_generation_allowed(current, generation)
            }
            Err(_) => {
                warn_static_once(
                    &WARNED_ROUTER_POISON,
                    "router envenenado; se omite el Disable del puente IME",
                );
                false
            }
        }
    }

    /// Pide un resync SOLO si `session` sigue siendo la sesión Java actual.
    ///
    /// Un callback tardío de una sesión vieja se descarta sin forzar el
    /// resync de la sesión vigente.
    fn request_resync(shared: &Shared, session: SessionId) {
        if shared.current_session.load(Ordering::Acquire) != session.get() {
            return;
        }
        if shared
            .resync_session
            .compare_exchange(0, session.get(), Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            wake_coalesced(shared);
        }
    }

    /// Encola un comando ya validado en la mailbox acotada.
    fn dispatch_command(shared: &Shared, event: TextInputEvent, base: Revision) {
        let session = event.session();
        if shared.current_session.load(Ordering::Acquire) != session.get() {
            // Late callback de sesión retirada: no resucita ni resincroniza.
            return;
        }
        let push = match shared.incoming.lock() {
            Ok(mut incoming) => {
                let seq = match &event {
                    TextInputEvent::Command { seq, .. } => Some(*seq),
                    TextInputEvent::EndSession { .. } => None,
                };
                let push = incoming.mailbox.push(event);
                if let Some(seq) = seq
                    && matches!(push, TextInputPush::Enqueued | TextInputPush::Coalesced)
                {
                    incoming.bases.note(seq, base);
                }
                push
            }
            Err(_) => {
                warn_once(&shared.warned_invalid, || {
                    "mutex de la mailbox del IME envenenado".to_owned()
                });
                mark_bridge_failure(shared);
                return;
            }
        };
        match push {
            TextInputPush::Enqueued | TextInputPush::Coalesced => wake_coalesced(shared),
            TextInputPush::Duplicate | TextInputPush::StaleSession => {}
            TextInputPush::ResyncRequired | TextInputPush::SessionInvalidated => {
                warn_once(&shared.warned_overflow, || {
                    format!(
                        "mailbox del IME inválida o sin presupuesto (sesión {}); se pedirá resync",
                        session.get()
                    )
                });
                request_resync(shared, session);
            }
        }
    }

    /// Acción decodificada de un callback Java.
    enum IncomingAction {
        Command(TextInputEvent),
        Resync(SessionId),
        Ignore,
    }

    /// Fallo de decodificación. `jni` distingue un error de la crate (hay que
    /// limpiar la excepción pendiente) de un payload inválido.
    struct DecodeFailure {
        session: SessionId,
        reason: &'static str,
        jni: Option<Error>,
    }

    impl DecodeFailure {
        fn protocol(session: SessionId, reason: &'static str) -> Self {
            Self {
                session,
                reason,
                jni: None,
            }
        }

        fn jni(session: SessionId, err: Error) -> Self {
            Self {
                session,
                reason: "error JNI leyendo el payload",
                jni: Some(err),
            }
        }
    }

    /// Copia un `char[]` Java a un `String` UTF-16 ESTRICTO.
    ///
    /// El límite se comprueba ANTES de asignar el buffer. `null` se devuelve
    /// como `None` para que el llamador decida si es legal. No usa
    /// `from_utf16_lossy` ni trunca.
    fn read_utf16(
        env: &Env<'_>,
        array: &JCharArray<'_>,
        session: SessionId,
    ) -> Result<Option<String>, DecodeFailure> {
        if array.as_raw().is_null() {
            return Ok(None);
        }
        let len = array
            .len(env)
            .map_err(|err| DecodeFailure::jni(session, err))?;
        if len > MAX_TEXT_BYTES {
            return Err(DecodeFailure::protocol(
                session,
                "payload supera MAX_TEXT_BYTES",
            ));
        }
        let mut units: Vec<jchar> = vec![0; len];
        array
            .get_region(env, 0, &mut units)
            .map_err(|err| DecodeFailure::jni(session, err))?;
        let text = String::from_utf16(&units)
            .map_err(|_| DecodeFailure::protocol(session, "payload no es UTF-16 válido"))?;
        Ok(Some(text))
    }

    /// Decodifica el callback nativo completo.
    #[allow(clippy::too_many_arguments)]
    fn decode_incoming(
        env: &Env<'_>,
        raw_session: jlong,
        raw_seq: jlong,
        kind: jint,
        argument: &JCharArray<'_>,
        a: jint,
        b: jint,
        shadow: &JCharArray<'_>,
        anchor: jint,
        caret: jint,
        composing_start: jint,
        composing_end: jint,
    ) -> Result<IncomingAction, DecodeFailure> {
        let Some(session) = session_from_jlong(raw_session) else {
            warn_static_once(
                &WARNED_BAD_IDS,
                "callback nativo con session no positiva; descartado",
            );
            return Ok(IncomingAction::Ignore);
        };

        // kind 10 no lleva payload: no se materializan arrays gigantes.
        if kind == KIND_RESYNC_REQUIRED {
            return Ok(IncomingAction::Resync(session));
        }

        let Some(seq) = seq_from_jlong(raw_seq) else {
            return Err(DecodeFailure::protocol(session, "seq no positivo"));
        };

        let Some(shadow_text) = read_utf16(env, shadow, session)? else {
            return Err(DecodeFailure::protocol(session, "shadow nulo"));
        };
        let shadow = decode_shadow(shadow_text, anchor, caret, composing_start, composing_end)
            .map_err(|violation| DecodeFailure::protocol(session, violation.0))?;

        let argument_text = if matches!(kind, KIND_SET_COMPOSING_TEXT | KIND_COMMIT_TEXT) {
            Some(
                read_utf16(env, argument, session)?
                    .ok_or_else(|| DecodeFailure::protocol(session, "argumento nulo"))?,
            )
        } else {
            None
        };

        let op = decode_op(kind, argument_text, a, b, &shadow)
            .map_err(|violation| DecodeFailure::protocol(session, violation.0))?;

        Ok(IncomingAction::Command(TextInputEvent::Command {
            session,
            seq,
            op,
            shadow,
        }))
    }

    /// Aplica el resultado de la decodificación, registrando el fallo con
    /// contexto y limpiando cualquier excepción Java pendiente.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_from_java(
        env: &mut Env<'_>,
        shared: &Shared,
        raw_session: jlong,
        raw_seq: jlong,
        raw_base: jlong,
        kind: jint,
        argument: &JCharArray<'_>,
        a: jint,
        b: jint,
        shadow: &JCharArray<'_>,
        anchor: jint,
        caret: jint,
        composing_start: jint,
        composing_end: jint,
    ) {
        // Una base imposible cuenta como la más vieja: nunca pisa lo local.
        let base = Revision::new(u64::try_from(raw_base).unwrap_or(0));
        match decode_incoming(
            env,
            raw_session,
            raw_seq,
            kind,
            argument,
            a,
            b,
            shadow,
            anchor,
            caret,
            composing_start,
            composing_end,
        ) {
            Ok(IncomingAction::Ignore) => {}
            Ok(IncomingAction::Resync(session)) => request_resync(shared, session),
            Ok(IncomingAction::Command(event)) => dispatch_command(shared, event, base),
            Err(failure) => {
                let DecodeFailure {
                    session,
                    reason,
                    jni,
                } = failure;
                if let Some(err) = jni {
                    // La excepción de la crate puede estar pendiente; se
                    // limpia para no intoxicar el looper Java. El error se
                    // registra (una vez).
                    if env.exception_check() {
                        env.exception_clear();
                    }
                    let critical = matches!(
                        &err,
                        Error::UninitializedJavaVM
                            | Error::JniCall(
                                JniError::NoMemory
                                    | JniError::ThreadDetached
                                    | JniError::WrongVersion
                            )
                    );
                    warn_once(&shared.warned_jni, || {
                        format!("fallo JNI en el callback nativo del IME: {err}")
                    });
                    if critical {
                        // Error no recuperable del puente: fail-closed
                        // (el poll cierra el editor y destruye el puente).
                        mark_bridge_failure(shared);
                        return;
                    }
                } else {
                    warn_once(&shared.warned_invalid, || {
                        format!("payload inválido del IME ({reason}); se pedirá resync")
                    });
                }
                request_resync(shared, session);
            }
        }
    }

    /// Política de último recurso para un pánico dentro del callback nativo.
    ///
    /// `EnvUnowned::with_env` ya envuelve la closure en `catch_unwind`; esta
    /// política impide que el pánico cruce a Java y limpia cualquier excepción
    /// pendiente. El error/pánico se registra una sola vez.
    struct QuietPolicy;

    impl<T: Default, E: std::error::Error> ErrorPolicy<T, E> for QuietPolicy {
        type Captures<'unowned_env_local: 'native_method, 'native_method> = ();

        fn on_error<'unowned_env_local: 'native_method, 'native_method>(
            env: &mut Env<'unowned_env_local>,
            _captures: &mut Self::Captures<'unowned_env_local, 'native_method>,
            err: E,
        ) -> jni::errors::Result<T> {
            if env.exception_check() {
                env.exception_clear();
            }
            warn_static_once(
                &WARNED_CALLBACK_JNI,
                &format!("error JNI en el callback nativo del IME: {err}"),
            );
            Ok(T::default())
        }

        fn on_panic<'unowned_env_local: 'native_method, 'native_method>(
            env: &mut Env<'unowned_env_local>,
            _captures: &mut Self::Captures<'unowned_env_local, 'native_method>,
            payload: Box<dyn Any + Send + 'static>,
        ) -> jni::errors::Result<T> {
            if env.exception_check() {
                env.exception_clear();
            }
            warn_static_once(
                &WARNED_CALLBACK_PANIC,
                &format!(
                    "pánico contenido en el callback nativo del IME: {}",
                    panic_message(&*payload)
                ),
            );
            drop(payload);
            Ok(T::default())
        }
    }

    /// Mensaje legible de un payload de pánico, sin consumirlo.
    fn panic_message(payload: &(dyn Any + Send)) -> &str {
        if let Some(message) = payload.downcast_ref::<&'static str>() {
            message
        } else if let Some(message) = payload.downcast_ref::<String>() {
            message.as_str()
        } else {
            "payload de pánico no textual"
        }
    }

    /// ÚNICO callback nativo del puente.
    ///
    /// # Seguridad FFI
    ///
    /// * La JVM llama con los argumentos que declara
    ///   `NATIVE_METHOD_SIG`; el registro lo verifica vía `RegisterNatives`.
    /// * `EnvUnowned` representa un attachment válido para este frame; se
    ///   consume con `with_env`, que contiene pánicos. No se guarda ni se
    ///   devuelve a Java.
    /// * Los `char[]` se leen con `JCharArray::len`/`get_region` dentro del
    ///   frame del callback; no se retienen referencias.
    /// * Aridad/orden EXACTOS (sin `env`/`class`): `session:jlong`,
    ///   `seq:jlong`, `baseRevision:jlong`, `kind:jint`, `argument:JCharArray`,
    ///   `a:jint`, `b:jint`, `shadow:JCharArray`, `anchor:jint`, `caret:jint`,
    ///   `composingStart:jint`, `composingEnd:jint`. Coincide con
    ///   `NATIVE_METHOD_SIG` = `(JJJI[CII[CIIII)V`.
    /// * El callback no toca el árbol ni hace llamadas Java: sólo valida,
    ///   encola y despierta.
    #[allow(clippy::too_many_arguments)]
    extern "system" fn native_text_input_command<'local>(
        mut unowned_env: EnvUnowned<'local>,
        _class: JClass<'local>,
        session: jlong,
        seq: jlong,
        base_revision: jlong,
        kind: jint,
        argument: JCharArray<'local>,
        a: jint,
        b: jint,
        shadow: JCharArray<'local>,
        anchor: jint,
        caret: jint,
        composing_start: jint,
        composing_end: jint,
    ) {
        let Some(shared) = current_shared() else {
            return;
        };
        if !shared.active.load(Ordering::Acquire) {
            return;
        }
        let outcome = unowned_env.with_env(|env| -> Result<(), Error> {
            dispatch_from_java(
                env,
                shared.as_ref(),
                session,
                seq,
                base_revision,
                kind,
                &argument,
                a,
                b,
                &shadow,
                anchor,
                caret,
                composing_start,
                composing_end,
            );
            Ok(())
        });
        outcome.resolve_with::<QuietPolicy, _>(|| ());
    }

    /// Comprueba que la clase REAL de la Activity expone los métodos públicos
    /// del puente y el nativo declarado.
    fn check_bridge_shape(env: &mut Env<'_>, activity: &JObject<'_>) -> Result<bool, Error> {
        let class = env.get_object_class(activity)?;
        env.get_method_id(&class, jni_str!("enableTextInputBridge"), jni_sig!("(I)V"))?;
        env.get_method_id(
            &class,
            jni_str!("beginTextInput"),
            jni_sig!("(JI[CIIIIIII)V"),
        )?;
        env.get_method_id(
            &class,
            jni_str!("applyTextInputSnapshot"),
            jni_sig!("(JJJ[CIIIIIII)V"),
        )?;
        env.get_method_id(&class, jni_str!("endTextInput"), jni_sig!("(J)V"))?;
        env.get_method_id(&class, jni_str!("showTextInput"), jni_sig!("(J)V"))?;
        env.get_method_id(&class, jni_str!("hideTextInput"), jni_sig!("(J)V"))?;

        // El nativo es privado static: hay que encontrar la clase que lo
        // DECLARA (normalmente ImeNativeActivity, no la subclase). Se camina
        // la cadena con `GetStaticMethodID`; nunca se usa `FindClass`.
        let mut cursor = env.get_object_class(activity)?;
        loop {
            match env.get_static_method_id(
                &cursor,
                jni_str!("nativeTextInputCommand"),
                jni_sig!("(JJJI[CII[CIIII)V"),
            ) {
                Ok(_) => break,
                Err(Error::MethodNotFound { .. }) => {
                    // `GetStaticMethodID` deja pendiente `NoSuchMethodError`
                    // cuando la firma no se resuelve; limpiarla ANTES de
                    // `GetSuperclass` y del siguiente intento para no
                    // contaminar esas llamadas JNI (mismo patrón que en
                    // `android_action_mode`).
                    if env.exception_check() {
                        env.exception_clear();
                    }
                    match env.get_superclass(&cursor)? {
                        Some(superclass) => cursor = superclass,
                        None => return Ok(false),
                    }
                }
                Err(err) => return Err(err),
            }
        }

        // Versión del protocolo que entiende la clase.
        let field = env.get_static_field_id(&class, jni_str!("PROTOCOL_VERSION"), jni_sig!("I"))?;
        // SAFETY: `field` se resolvió sobre la clase real con firma `I` y el
        // campo es `public static final int PROTOCOL_VERSION`.
        let value = unsafe {
            env.get_static_field_unchecked(&class, field, JavaType::Primitive(Primitive::Int))?
        };
        Ok(value.i()? == PROTOCOL_VERSION_I32)
    }

    /// Detección síncrona en el hilo nativo: sólo introspección JNI.
    ///
    /// Adjunta el hilo (patrón de `android_insets`) y limpia la excepción
    /// pendiente si la resolución falla. No llama métodos de UI.
    fn detect_support(app: &AndroidApp) -> Result<bool, Error> {
        let vm_ptr = app.vm_as_ptr();
        let activity_ptr = app.activity_as_ptr();
        if vm_ptr.is_null() || activity_ptr.is_null() {
            return Ok(false);
        }
        // SAFETY: `vm_ptr` es el `JavaVM*` del proceso que da `AndroidApp`;
        // `from_raw` no adjunta ni posee el hilo, sólo guarda el puntero.
        let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
        let result = vm.attach_current_thread(|env| -> Result<bool, Error> {
            if env.exception_check() {
                env.exception_clear();
            }
            // SAFETY: `activity_ptr` es la referencia global que posee
            // `android-activity`; `JObject::from_raw` NO la borra y vive
            // mientras vive `app`.
            let activity = unsafe { JObject::from_raw(env, activity_ptr as jobject) };
            let result = check_bridge_shape(env, &activity);
            if result.is_err() && env.exception_check() {
                env.exception_clear();
            }
            result
        });
        if result.is_err() {
            clear_pending_java_exception(&vm);
        }
        result
    }

    /// Registra el nativo en todas las clases de la cadena que lo declaren.
    ///
    /// El método Java es `private static` y vive en `ImeNativeActivity`, pero
    /// la Activity real puede ser una subclase. Registrar SÓLO en la subclase
    /// no garantiza que la invocación desde la clase declarante quede ligada;
    /// por eso se intenta `RegisterNatives` desde la clase real hasta la raíz
    /// y se conserva el éxito de cualquiera de ellas. `NoSuchMethod` en las
    /// clases intermedias es esperado y no se oculta: si NINGUNA lo declara,
    /// se devuelve el error al llamador.
    ///
    /// Es exclusivamente `RegisterNatives`; no hay `JNI_OnLoad` ni
    /// `System.loadLibrary`.
    fn register_native_methods(env: &mut Env<'_>, activity: &JObject<'_>) -> Result<(), Error> {
        // SAFETY: el puntero corresponde a `native_text_input_command`, cuya
        // firma coincide exactamente con `NATIVE_METHOD_SIG` (static: segundo
        // parámetro `JClass`). El descriptor está verificado contra el Java
        // estable.
        let native = unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("nativeTextInputCommand"),
                jni_sig_jstr!("(JJJI[CII[CIIII)V"),
                native_text_input_command as *mut c_void,
            )
        };
        let methods = [native];
        let mut class = env.get_object_class(activity)?;
        let mut registered = false;
        loop {
            // SAFETY: `class` es una clase real de la Activity y `methods`
            // contiene el descriptor/pointer verificado; `RegisterNatives`
            // falla con `NoSuchMethod` si la clase no declara el nativo.
            match unsafe { env.register_native_methods(&class, &methods) } {
                Ok(()) => registered = true,
                Err(Error::NoSuchMethod(_)) => {
                    // `RegisterNatives` puede dejar pendiente
                    // `NoSuchMethodError`; limpiarla ANTES de ascender y del
                    // siguiente intento para no contaminar esas llamadas JNI
                    // (mismo patrón que en `android_action_mode`).
                    if env.exception_check() {
                        env.exception_clear();
                    }
                }
                Err(err) => return Err(err),
            }
            let Some(superclass) = env.get_superclass(&class)? else {
                break;
            };
            class = superclass;
        }
        if registered {
            Ok(())
        } else {
            Err(Error::NoSuchMethod(format!(
                "no se encontró {NATIVE_METHOD_NAME} {NATIVE_METHOD_SIG}"
            )))
        }
    }

    /// Pide al hilo Java `enableTextInputBridge(protocol)`.
    fn enable_bridge(
        env: &mut Env<'_>,
        activity: &JObject<'_>,
        protocol: i32,
    ) -> Result<(), Error> {
        let _ = env.call_method(
            activity,
            jni_str!("enableTextInputBridge"),
            jni_sig!("(I)V"),
            &[JValue::Int(protocol)],
        )?;
        Ok(())
    }

    /// Job Java que se ejecuta SIEMPRE en el hilo principal.
    ///
    /// `Send + 'static`: sólo viaja datos copiados (String/ints), nunca un
    /// `Env`, una referencia local ni la `Activity` poseída.
    enum JavaJob {
        Begin {
            session: SessionId,
            snapshot: crate::text_input::TextInputEditorSnapshot,
            show: bool,
        },
        Snapshot(TextInputSnapshot),
        SelectionOnly {
            session: SessionId,
            revision: crate::text_input::Revision,
            ack_seq: u64,
            selection: Utf16Selection,
            composing: Option<Utf16Range>,
        },
        End(SessionId),
        Show(SessionId),
        Hide(SessionId),
        /// Cleanup best-effort de una generación; si el router ya contiene
        /// otra generación, `execute_job` no llama end/enable(0).
        Disable {
            session: Option<SessionId>,
            generation: u64,
        },
    }

    /// Error de una llamada Java del hilo principal.
    enum JavaJobError {
        Jni(Error),
        Invalid(&'static str),
    }

    impl From<Error> for JavaJobError {
        fn from(err: Error) -> Self {
            Self::Jni(err)
        }
    }

    impl std::fmt::Display for JavaJobError {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Jni(err) => write!(formatter, "{err}"),
                Self::Invalid(reason) => formatter.write_str(reason),
            }
        }
    }

    /// Copia un `String` a un `char[]` Java sin truncar.
    fn new_char_array<'local>(
        env: &mut Env<'local>,
        text: &str,
    ) -> Result<JCharArray<'local>, JavaJobError> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(JavaJobError::Invalid("texto supera MAX_TEXT_BYTES"));
        }
        let units: Vec<jchar> = text.encode_utf16().collect();
        if units.len() > MAX_TEXT_BYTES {
            return Err(JavaJobError::Invalid("texto UTF-16 supera MAX_TEXT_BYTES"));
        }
        let array = env.new_char_array(units.len())?;
        if !units.is_empty() {
            array.set_region(env, 0, &units)?;
        }
        Ok(array)
    }

    /// Ejecuta un job Java en el hilo principal.
    fn execute_job(
        env: &mut Env<'_>,
        activity: &JObject<'_>,
        job: JavaJob,
    ) -> Result<(), JavaJobError> {
        match job {
            JavaJob::Begin {
                session,
                snapshot,
                show,
            } => {
                let session = to_jlong(session.get())
                    .ok_or(JavaJobError::Invalid("session fuera de jlong"))?;
                let anchor = to_jint(snapshot.selection.anchor)
                    .ok_or(JavaJobError::Invalid("anchor fuera de jint"))?;
                let caret = to_jint(snapshot.selection.caret)
                    .ok_or(JavaJobError::Invalid("caret fuera de jint"))?;
                let (composing_start, composing_end) = composing_to_java(snapshot.composing)
                    .ok_or(JavaJobError::Invalid("composición fuera de jint"))?;
                let kind = kind_to_protocol(snapshot.kind);
                let keyboard = keyboard_to_protocol(snapshot.keyboard);
                let action = action_to_protocol(snapshot.action);
                let text = new_char_array(env, &snapshot.text)?;
                let text_object: &JObject<'_> = text.as_ref();
                let args = [
                    JValue::Long(session),
                    JValue::Int(PROTOCOL_VERSION_I32),
                    JValue::Object(text_object),
                    JValue::Int(anchor),
                    JValue::Int(caret),
                    JValue::Int(composing_start),
                    JValue::Int(composing_end),
                    JValue::Int(kind),
                    JValue::Int(action),
                    JValue::Int(keyboard),
                ];
                let _ = env.call_method(
                    activity,
                    jni_str!("beginTextInput"),
                    jni_sig!("(JI[CIIIIIII)V"),
                    &args,
                )?;
                if show {
                    let _ = env.call_method(
                        activity,
                        jni_str!("showTextInput"),
                        jni_sig!("(J)V"),
                        &[JValue::Long(session)],
                    )?;
                }
                Ok(())
            }
            JavaJob::Snapshot(snapshot) => {
                let session = to_jlong(snapshot.session.get())
                    .ok_or(JavaJobError::Invalid("session fuera de jlong"))?;
                let revision = to_jlong(snapshot.revision.get())
                    .ok_or(JavaJobError::Invalid("revision fuera de jlong"))?;
                let ack = to_jlong(snapshot.ack_seq)
                    .ok_or(JavaJobError::Invalid("ack fuera de jlong"))?;
                let anchor = to_jint(snapshot.editor.selection.anchor)
                    .ok_or(JavaJobError::Invalid("anchor fuera de jint"))?;
                let caret = to_jint(snapshot.editor.selection.caret)
                    .ok_or(JavaJobError::Invalid("caret fuera de jint"))?;
                let (composing_start, composing_end) = composing_to_java(snapshot.editor.composing)
                    .ok_or(JavaJobError::Invalid("composición fuera de jint"))?;
                let kind = kind_to_protocol(snapshot.editor.kind);
                let keyboard = keyboard_to_protocol(snapshot.editor.keyboard);
                let action = action_to_protocol(snapshot.editor.action);
                let text = new_char_array(env, &snapshot.editor.text)?;
                let text_object: &JObject<'_> = text.as_ref();
                let args = [
                    JValue::Long(session),
                    JValue::Long(revision),
                    JValue::Long(ack),
                    JValue::Object(text_object),
                    JValue::Int(anchor),
                    JValue::Int(caret),
                    JValue::Int(composing_start),
                    JValue::Int(composing_end),
                    JValue::Int(kind),
                    JValue::Int(action),
                    JValue::Int(keyboard),
                ];
                let _ = env.call_method(
                    activity,
                    jni_str!("applyTextInputSnapshot"),
                    jni_sig!("(JJJ[CIIIIIII)V"),
                    &args,
                )?;
                Ok(())
            }
            JavaJob::SelectionOnly {
                session,
                revision,
                ack_seq,
                selection,
                composing,
            } => {
                let session = to_jlong(session.get())
                    .ok_or(JavaJobError::Invalid("session fuera de jlong"))?;
                let revision = to_jlong(revision.get())
                    .ok_or(JavaJobError::Invalid("revision fuera de jlong"))?;
                let ack = to_jlong(ack_seq).ok_or(JavaJobError::Invalid("ack fuera de jlong"))?;
                let (sel_start, sel_end) = selection_to_java(selection)
                    .ok_or(JavaJobError::Invalid("selección fuera de jint"))?;
                let (composing_start, composing_end) = composing_to_java(composing)
                    .ok_or(JavaJobError::Invalid("composición fuera de jint"))?;
                let args = [
                    JValue::Long(session),
                    JValue::Long(revision),
                    JValue::Long(ack),
                    JValue::Int(sel_start),
                    JValue::Int(sel_end),
                    JValue::Int(composing_start),
                    JValue::Int(composing_end),
                ];
                let _ = env.call_method(
                    activity,
                    jni_str!("applyTextInputSelectionOnly"),
                    jni_sig!("(JJJIIII)V"),
                    &args,
                )?;
                Ok(())
            }
            JavaJob::End(session) => {
                let session = to_jlong(session.get())
                    .ok_or(JavaJobError::Invalid("session fuera de jlong"))?;
                let _ = env.call_method(
                    activity,
                    jni_str!("endTextInput"),
                    jni_sig!("(J)V"),
                    &[JValue::Long(session)],
                )?;
                Ok(())
            }
            JavaJob::Show(session) => {
                let session = to_jlong(session.get())
                    .ok_or(JavaJobError::Invalid("session fuera de jlong"))?;
                let _ = env.call_method(
                    activity,
                    jni_str!("showTextInput"),
                    jni_sig!("(J)V"),
                    &[JValue::Long(session)],
                )?;
                Ok(())
            }
            JavaJob::Hide(session) => {
                let session = to_jlong(session.get())
                    .ok_or(JavaJobError::Invalid("session fuera de jlong"))?;
                let _ = env.call_method(
                    activity,
                    jni_str!("hideTextInput"),
                    jni_sig!("(J)V"),
                    &[JValue::Long(session)],
                )?;
                Ok(())
            }
            JavaJob::Disable {
                session,
                generation,
            } => {
                // Un Disable de una generación vieja no puede end/disable(0)
                // el puente B actual. Router vacío/misma generación sí.
                if !router_allows_disable(generation) {
                    return Ok(());
                }
                if let Some(session) = session {
                    match to_jlong(session.get()) {
                        Some(raw) => {
                            let end_result = env.call_method(
                                activity,
                                jni_str!("endTextInput"),
                                jni_sig!("(J)V"),
                                &[JValue::Long(raw)],
                            );
                            if let Err(err) = end_result {
                                // Limpiar SIEMPRE: un end fallido no debe
                                // impedir el enable(0) por precheck de
                                // excepción pendiente.
                                if env.exception_check() {
                                    env.exception_clear();
                                }
                                warn_static_once(
                                    &WARNED_DISABLE_END,
                                    &format!(
                                        "endTextInput del Disable falló: {err}; \
                                         se intenta enable(0) igualmente"
                                    ),
                                );
                            }
                        }
                        None => {
                            warn_static_once(
                                &WARNED_DISABLE_END,
                                "session del Disable fuera de jlong; se intenta enable(0)",
                            );
                        }
                    }
                }
                // Ninguna excepción pendiente debe bloquear el disable.
                if env.exception_check() {
                    env.exception_clear();
                }
                enable_bridge(env, activity, 0)?;
                Ok(())
            }
        }
    }

    /// Programa un job en el hilo Java de la UI sin bloquear.
    ///
    /// La `Activity` se pasa PRESTADA: el `AndroidApp` capturado por la
    /// clausura mantiene vivo el global ref; `JObject::from_raw` no lo posee.
    fn run_java_job(app: AndroidApp, shared: Arc<Shared>, job: JavaJob) {
        // El receptor del método toma prestado `app`; la clausura recibe un
        // clon DISTINTO para mantener vivo el global ref de la Activity sin
        // chocar con ese préstamo (mismo patrón que `app.rs`).
        let callback_app = app.clone();
        app.run_on_java_main_thread(Box::new(move || {
            let vm_ptr = callback_app.vm_as_ptr();
            let activity_ptr = callback_app.activity_as_ptr();
            if vm_ptr.is_null() || activity_ptr.is_null() {
                mark_java_failure(&shared, "punteros JNI nulos en el hilo Java");
                return;
            }
            // SAFETY: `vm_ptr` es el `JavaVM*` del proceso; el hilo Java de
            // la UI ya está adjunto, `attach_current_thread` sólo lo detecta
            // en TLS.
            let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
            // Un pánico de Rust no debe cruzar al looper Java: se contiene y
            // se marca fail-closed (la excepción Java, si la hay, se limpia).
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                vm.attach_current_thread(|env| -> Result<(), JavaJobError> {
                    if env.exception_check() {
                        env.exception_clear();
                    }
                    // SAFETY: `activity_ptr` es un global ref PRESTADO por
                    // `AndroidApp`; el clon `callback_app` de esta clausura lo
                    // mantiene vivo. `JObject` no borra la referencia al
                    // soltar.
                    let activity = unsafe { JObject::from_raw(env, activity_ptr as jobject) };
                    execute_job(env, &activity, job)
                })
            }));
            match outcome {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    clear_pending_java_exception(&vm);
                    mark_java_failure(&shared, &format!("{err}"));
                }
                Err(_) => {
                    clear_pending_java_exception(&vm);
                    warn_static_once(
                        &WARNED_CALLBACK_PANIC,
                        "pánico contenido en un job Java del puente IME",
                    );
                    mark_java_failure(&shared, "pánico en job Java del puente IME");
                }
            }
        }));
    }

    /// Limpia una excepción Java pendiente en el hilo principal, best-effort.
    ///
    /// Usa `AttachmentExceptionPolicy::Ignore` para que el attach NO capture y
    /// re-lance una excepción previa: `PreReThrowPostCatch` restituiría justo
    /// la excepción que este helper quiere limpiar. Sin local frame
    /// (`capacity=None`) el callback sólo ejecuta check/clear; el detach de
    /// `Ignore` no hace catch/throw.
    fn clear_pending_java_exception(vm: &JavaVM) {
        let _ = vm.attach_current_thread_with_config(
            || AttachConfig::default().exceptions_policy(AttachmentExceptionPolicy::Ignore),
            None,
            |env| -> Result<(), Error> {
                if env.exception_check() {
                    env.exception_clear();
                }
                Ok(())
            },
        );
    }

    /// Registra el fallo de un job Java y despierta al árbol.
    fn mark_java_failure(shared: &Shared, reason: &str) {
        shared.failed.store(true, Ordering::Release);
        shared.active.store(false, Ordering::Release);
        shared.ready.store(false, Ordering::Release);
        warn_once(&shared.warned_java_call, || {
            format!("llamada Java del puente IME falló: {reason}")
        });
        wake_coalesced(shared);
    }

    /// Puente Android de entrada de texto.
    ///
    /// Se construye con [`AndroidImeBridge::install`]. Se usa desde el hilo
    /// del event loop/árbol; las llamadas a Java se programan en el hilo
    /// principal.
    pub(crate) struct AndroidImeBridge {
        /// Clon que mantiene viva la `Activity`; `None` tras `destroy`.
        app: Option<AndroidApp>,
        /// Estado compartido con el callback nativo.
        shared: Arc<Shared>,
        /// Generación de propiedad en el router global.
        generation: u64,
        /// Intención explícita de visibilidad (se aplica tras el seed).
        visible_requested: bool,
        /// Última visibilidad efectivamente pedida a Java en esta sesión.
        java_visible: Option<bool>,
        /// Sesión actualmente sembrada en Java (Begin publicado).
        current_java_session: Option<SessionId>,
        /// Se publicó un `show` con un `Begin` y nadie lo ha comprobado aún.
        show_published: bool,
        /// `destroy` ya ejecutado (idempotencia).
        destroyed: bool,
    }

    impl AndroidImeBridge {
        /// Instala el puente si la `Activity` real expone la clase
        /// `ImeNativeActivity` compatible.
        ///
        /// * La detección es SÍNCRONA y sólo hace introspección JNI
        ///   (`get_object_class`/`GetStaticMethodID`/campo
        ///   `PROTOCOL_VERSION`), sin `FindClass` de la clase de la app.
        /// * El `RegisterNatives` + `enableTextInputBridge(1)` se programan
        ///   ASÍNCRONAMENTE en el hilo Java; `install` no bloquea esperando a
        ///   la UI.
        /// * Devuelve `None` si la clase no es compatible (fallback legacy
        ///   controlado con el error registrado) o si ya hay un puente activo
        ///   (conflicto explícito).
        /// * Si el registro asíncrono falla, el puente queda fail-closed
        ///   (`failed`), lo registra y `poll` hace el cleanup; no hay
        ///   excepción silenciosa.
        pub(crate) fn install(
            app: AndroidApp,
            wake: Arc<dyn Fn() + Send + Sync + 'static>,
        ) -> Option<Self> {
            match detect_support(&app) {
                Ok(true) => {}
                Ok(false) => {
                    eprintln!(
                        "[engine/android_ime] la Activity no expone un puente \
                         ImeNativeActivity compatible (protocolo {PROTOCOL_VERSION_I32}); \
                         se usa el camino legacy"
                    );
                    return None;
                }
                Err(err) => {
                    if matches!(
                        &err,
                        Error::MethodNotFound { .. }
                            | Error::FieldNotFound { .. }
                            | Error::ClassNotFound { .. }
                            | Error::NoClassDefFound { .. }
                    ) {
                        eprintln!(
                            "[engine/android_ime] la Activity no expone el puente \
                             ImeNativeActivity (faltan métodos/campos): {err}; \
                             se usa el camino legacy"
                        );
                    } else {
                        eprintln!(
                            "[engine/android_ime] error JNI crítico detectando el \
                             puente IME: {err}; se usa el camino legacy"
                        );
                    }
                    return None;
                }
            }

            let shared = Arc::new(Shared::new(wake));
            let generation = next_generation();
            {
                let mut guard = match ROUTER.lock() {
                    Ok(guard) => guard,
                    Err(_) => {
                        eprintln!(
                            "[engine/android_ime] router de puentes envenenado; \
                             no se instala el puente IME"
                        );
                        return None;
                    }
                };
                if let Some(entry) = guard.as_ref()
                    && let Some(existing) = entry.shared.upgrade()
                    && existing.active.load(Ordering::Acquire)
                {
                    eprintln!(
                        "[engine/android_ime] ya hay un puente IME activo; \
                         se rechaza el segundo (máximo uno por proceso)"
                    );
                    return None;
                }
                *guard = Some(RouterEntry {
                    generation,
                    shared: Arc::downgrade(&shared),
                });
            }

            let app_for_register = app.clone();
            let shared_for_register = Arc::clone(&shared);
            app.run_on_java_main_thread(Box::new(move || {
                // Si el puente se destruyó/dropeó antes de que este job
                // llegue al hilo principal, no se registra ni se habilita
                // nada. El `destroy` explícito ya habrá programado su
                // `Disable` best-effort.
                if !shared_for_register.active.load(Ordering::Acquire) {
                    return;
                }
                let vm_ptr = app_for_register.vm_as_ptr();
                let activity_ptr = app_for_register.activity_as_ptr();
                if vm_ptr.is_null() || activity_ptr.is_null() {
                    shared_for_register.failed.store(true, Ordering::Release);
                    shared_for_register.active.store(false, Ordering::Release);
                    eprintln!(
                        "[engine/android_ime] registro del puente IME: \
                         punteros JNI nulos"
                    );
                    wake_coalesced(&shared_for_register);
                    return;
                }
                // SAFETY: `vm_ptr` es el VM del proceso; el hilo principal
                // ya está adjunto.
                let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
                // Un pánico de Rust no debe cruzar al looper Java.
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    vm.attach_current_thread(|env| -> Result<(), Error> {
                        if env.exception_check() {
                            env.exception_clear();
                        }
                        // SAFETY: global ref prestado por `AndroidApp`; el
                        // clon capturado lo mantiene vivo.
                        let activity = unsafe { JObject::from_raw(env, activity_ptr as jobject) };
                        register_native_methods(env, &activity)?;
                        enable_bridge(env, &activity, PROTOCOL_VERSION_I32)?;
                        Ok(())
                    })
                }));
                match outcome {
                    Ok(Ok(())) => {
                        shared_for_register.ready.store(true, Ordering::Release);
                    }
                    Ok(Err(err)) => {
                        clear_pending_java_exception(&vm);
                        shared_for_register.failed.store(true, Ordering::Release);
                        shared_for_register.active.store(false, Ordering::Release);
                        eprintln!(
                            "[engine/android_ime] registro/enable del puente \
                             IME falló: {err}"
                        );
                    }
                    Err(_) => {
                        clear_pending_java_exception(&vm);
                        shared_for_register.failed.store(true, Ordering::Release);
                        shared_for_register.active.store(false, Ordering::Release);
                        warn_static_once(
                            &WARNED_CALLBACK_PANIC,
                            "pánico contenido en el registro del puente IME",
                        );
                    }
                }
                wake_coalesced(&shared_for_register);
            }));

            Some(Self {
                app: Some(app),
                shared,
                generation,
                visible_requested: false,
                java_visible: None,
                current_java_session: None,
                show_published: false,
                destroyed: false,
            })
        }

        /// Drena la mailbox Java y bombea actualizaciones al lado Java.
        ///
        /// Devuelve `true` si alguna operación aplicada cambió texto o pidió
        /// repintar. `_scale_factor` se acepta por la firma de integración,
        /// pero v1 no transporta `cursor_rect` ni geometría entre Rust y Java
        /// (ver la documentación del módulo): se IGNORA. Java notifica por su
        /// cuenta `updateSelection` y un `CursorAnchorInfo` selection-only, sin
        /// bounds; el `scale_factor` de Rust no interviene en esa vía.
        pub(crate) fn poll(&mut self, tree: &mut WidgetTree, _scale_factor: f32) -> bool {
            if self.destroyed {
                return false;
            }
            if self.shared.failed.load(Ordering::Acquire) {
                self.fail_closed(tree, "fallo previo del puente IME");
                return false;
            }
            if !self.shared.active.load(Ordering::Acquire) {
                // Un puente retirado no debe seguir publicando en Java.
                return false;
            }
            // Consume el wake al entrar: cualquier evento que llegue después
            // vuelve a armar/wake (patrón sin lost-wake).
            let _ = self.shared.wake_armed.swap(false, Ordering::AcqRel);

            if !self.shared.ready.load(Ordering::Acquire) {
                // Registro/enable aún pendiente: no se publica nada y se
                // conservan los frames (bounded) del árbol.
                return false;
            }

            let resync = self.shared.resync_session.swap(0, Ordering::AcqRel);
            if resync != 0 {
                if let Some(session) = session_from_raw(resync) {
                    self.perform_resync(tree, session);
                }
                if self.destroyed {
                    return false;
                }
            }

            let repaint = self.drain_incoming(tree);
            if self.destroyed {
                return repaint;
            }
            let more = self.pump_outgoing(tree);
            if self.destroyed {
                return repaint;
            }
            if more || self.has_pending_work() {
                wake_coalesced(&self.shared);
            }
            repaint
        }

        /// Fija la visibilidad EXPLÍCITA del IME.
        ///
        /// No abre ni cierra la sesión: `false` sólo pide `hideTextInput`.
        /// Un `true` sin sesión se guarda como intención y se aplica DESPUÉS
        /// del seed de `Begin` (nunca antes de que Java tenga editor).
        pub(crate) fn set_visible(&mut self, visible: bool) {
            if self.destroyed {
                return;
            }
            self.visible_requested = visible;
            let Some(session) = self.current_java_session else {
                return;
            };
            if !self.shared.ready.load(Ordering::Acquire) {
                return;
            }
            if self.java_visible == Some(visible) {
                return;
            }
            let sent = if visible {
                self.send_show(session)
            } else {
                self.send_hide(session)
            };
            if sent {
                self.java_visible = Some(visible);
            }
        }

        /// El usuario cerró el teclado (o Android lo volvió a mostrar): cambia la
        /// intención sin llamar a Java. Una sesión nueva ya no lo abre sola.
        pub(crate) fn follow_visible(&mut self, visible: bool) {
            self.visible_requested = visible;
        }

        /// ¿Se pidió mostrar el teclado al abrir una sesión desde la última
        /// llamada? La integración arma con ello su comprobación acotada.
        pub(crate) fn take_show_published(&mut self) -> bool {
            std::mem::take(&mut self.show_published)
        }

        /// Termina la sesión del árbol con `reason` y publica el `End`.
        ///
        /// Limpia la intención de visibilidad. Un `End` de sesión vieja no
        /// cierra la sesión actual. Si el puente aún no está `ready` (registro
        /// asíncrono), el fin lógico del árbol se mantiene pero
        /// `pump_outgoing` NO consume/publica los frames hasta el wake del
        /// registro.
        pub(crate) fn end_session(&mut self, tree: &mut WidgetTree, reason: EndReason) {
            if self.destroyed {
                return;
            }
            tree.end_text_input(reason);
            self.visible_requested = false;
            self.java_visible = None;
            let _ = self.pump_outgoing(tree);
        }

        /// Reinicia la sesión (`Suspended`) y publica `End`/`Begin` nuevos.
        ///
        /// Mantiene la intención de visibilidad explícita: si el IME estaba
        /// pedido visible, el `Begin` nuevo vuelve a mostrar tras el seed. Si
        /// el puente aún no está `ready`, End/Begin+seed quedan conservados
        /// en el árbol y no se consumen hasta el wake del registro.
        pub(crate) fn refresh_session(&mut self, tree: &mut WidgetTree) {
            if self.destroyed {
                return;
            }
            let _ = tree.refresh_text_input_session();
            let _ = self.pump_outgoing(tree);
        }

        /// Desactiva el puente, lo retira del router y pide al lado Java
        /// `endTextInput` + `enableTextInputBridge(0)` best-effort.
        ///
        /// Es idempotente y no bloquea. No toca el árbol: la integración debe
        /// llamar antes a [`Self::end_session`] si necesita notificar al
        /// editor.
        pub(crate) fn destroy(&mut self) {
            if self.destroyed {
                return;
            }
            self.destroyed = true;
            // Se programa el `Disable` ANTES de publicar `active=false`: así
            // un `install` posterior (serializado o no) no puede adelantar su
            // `enable(1)` al `enable(0)` de este puente en el looper Java.
            let session = self.current_java_session.take();
            let generation = self.generation;
            if let Some(app) = self.app.clone() {
                let shared = Arc::clone(&self.shared);
                // Programar el job no debe poder dejar el router activo si el
                // looper/`AndroidApp` entra en pánico.
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    run_java_job(
                        app,
                        shared,
                        JavaJob::Disable {
                            session,
                            generation,
                        },
                    );
                }));
                if outcome.is_err() {
                    warn_static_once(
                        &WARNED_CALLBACK_PANIC,
                        "pánico contenido al programar el Disable del puente IME",
                    );
                }
            }
            self.shared.active.store(false, Ordering::Release);
            self.shared.ready.store(false, Ordering::Release);
            self.shared.current_session.store(0, Ordering::Release);
            self.shared.resync_session.store(0, Ordering::Release);
            match ROUTER.lock() {
                Ok(mut guard) => {
                    if guard
                        .as_ref()
                        .is_some_and(|entry| entry.generation == self.generation)
                    {
                        *guard = None;
                    }
                }
                Err(_) => {
                    warn_static_once(
                        &WARNED_ROUTER_POISON,
                        "no se pudo retirar el puente del router (mutex envenenado)",
                    );
                }
            }
            self.visible_requested = false;
            self.java_visible = None;
            self.app = None;
        }

        /// Fallo fail-closed: cierra el editor del árbol, marca el puente y
        /// programa el cleanup Java. No reintenta el snapshot inválido.
        fn fail_closed(&mut self, tree: &mut WidgetTree, reason: &'static str) {
            if self.destroyed {
                return;
            }
            self.shared.failed.store(true, Ordering::Release);
            self.shared.active.store(false, Ordering::Release);
            self.shared.ready.store(false, Ordering::Release);
            self.shared.current_session.store(0, Ordering::Release);
            self.shared.resync_session.store(0, Ordering::Release);
            self.visible_requested = false;
            self.java_visible = None;
            tree.end_text_input(EndReason::Cancelled);
            eprintln!("[engine/android_ime] fail-closed: {reason}");
            self.destroy();
        }

        /// Resync autoritativo: sólo si `session` sigue siendo la del árbol.
        ///
        /// Un callback tardío de una sesión ya reemplazada no toca la nueva.
        fn perform_resync(&mut self, tree: &mut WidgetTree, session: SessionId) {
            if tree.text_input_session() != Some(session) {
                return;
            }
            tree.end_text_input(EndReason::Cancelled);
            self.java_visible = None;
            let new_session = tree.refresh_text_input_session();
            if let Some(new_session) = new_session
                && !self.reset_mailbox(new_session)
            {
                self.fail_closed(tree, "no se pudo abrir la mailbox tras el resync");
            }
        }

        /// Abre la mailbox para una sesión nueva (frontera autoritativa).
        ///
        /// Si la misma sesión ya estaba abierta, conserva sus eventos. Si
        /// estaba invalidada con ese mismo ID, falla cerrado: el protocolo
        /// exige un ID NUEVO.
        fn reset_mailbox(&self, session: SessionId) -> bool {
            match self.shared.incoming.lock() {
                Ok(mut incoming) => match incoming.mailbox.state() {
                    TextInputMailboxState::Open(open) if open == session => true,
                    TextInputMailboxState::SessionInvalidated(invalidated)
                        if invalidated == session =>
                    {
                        false
                    }
                    _ => {
                        incoming.mailbox.reset(session);
                        incoming.bases.clear();
                        true
                    }
                },
                Err(_) => {
                    self.shared.failed.store(true, Ordering::Release);
                    self.shared.active.store(false, Ordering::Release);
                    wake_coalesced(&self.shared);
                    false
                }
            }
        }

        /// Aplica comandos Java en orden, con un tope por `poll`.
        fn drain_incoming(&mut self, tree: &mut WidgetTree) -> bool {
            let mut repaint = false;
            for _ in 0..MAX_INCOMING_PER_POLL {
                // El guard se suelta antes de tocar el árbol o `self`: el
                // callback Java puede estar esperando el mutex.
                let popped = match self.shared.incoming.lock() {
                    Ok(mut incoming) => {
                        let event = incoming.mailbox.pop();
                        let base = match &event {
                            Some(TextInputEvent::Command { seq, .. }) => incoming.bases.take(*seq),
                            _ => None,
                        };
                        Ok((event, base))
                    }
                    Err(_) => Err(()),
                };
                let (event, base) = match popped {
                    Ok(popped) => popped,
                    Err(()) => {
                        self.fail_closed(tree, "mutex de la mailbox envenenado");
                        return repaint;
                    }
                };
                let Some(event) = event else {
                    break;
                };
                let base = base.unwrap_or(Revision::new(0));
                match tree.apply_text_input_from(&event, base) {
                    Disposition::Applied {
                        repaint: wants_repaint,
                        text_changed,
                    } => {
                        if wants_repaint || text_changed {
                            repaint = true;
                        }
                    }
                    // Sesión vieja/duplicada: se descarta sin resync.
                    Disposition::StaleSession => {}
                    Disposition::ResyncRequired => {
                        self.perform_resync(tree, event.session());
                        break;
                    }
                }
            }
            repaint
        }

        /// Publica los frames del árbol en Java, con un tope por `poll`.
        ///
        /// Compuerta central: sólo consume/publica con `PumpGate::Ready`
        /// (no destroyed/failed/inactive/not-ready). `end_session` y
        /// `refresh_session` también pasan por aquí; si el registro asíncrono
        /// aún no terminó, conservan Begin+seed/End en el árbol.
        ///
        /// Devuelve `true` si quedaron frames pendientes (se rearma el wake).
        fn pump_outgoing(&mut self, tree: &mut WidgetTree) -> bool {
            // Compuerta CENTRAL: `end_session`/`refresh_session` también
            // llaman aquí. Si el registro/enable aún no está listo, o el
            // puente está fallido/inactivo, NO se consume ni un frame:
            // Begin+seed quedan en el árbol y el wake del registro habilita
            // el poll posterior.
            let gate = pump_gate(
                self.destroyed,
                self.shared.failed.load(Ordering::Acquire),
                self.shared.active.load(Ordering::Acquire),
                self.shared.ready.load(Ordering::Acquire),
            );
            if gate != PumpGate::Ready {
                return false;
            }
            // Frames ya retirados del árbol para mirar qué sigue a un `End`.
            let mut ahead = std::collections::VecDeque::new();
            for turn in 0.. {
                // El tope no corta un relevo a medias: `ahead` se vacía antes.
                if turn >= MAX_OUTGOING_PER_POLL && ahead.is_empty() {
                    return true;
                }
                let Some(update) = ahead.pop_front().or_else(|| tree.take_text_input_update())
                else {
                    return false;
                };
                match update {
                    TextInputUpdate::Begin { session, revision } => {
                        if self.current_java_session.is_some() {
                            self.fail_closed(tree, "Begin sin End previo");
                            return false;
                        }
                        // `Begin` es SÓLO metainformación: NO se llama a
                        // `beginTextInput` hasta tener el `Snapshot` seed.
                        // `Begin.revision` se comprueba como integridad de
                        // framing, NO como autorización de escritura.
                        let next = ahead.pop_front().or_else(|| tree.take_text_input_update());
                        let snapshot = match classify_pending_begin(next, session) {
                            PendingBegin::Seed(snapshot) => snapshot,
                            PendingBegin::Discard => {
                                // Defensa del contrato: el árbol cerró la
                                // sesión ANTES de entregar el seed. Java
                                // nunca arrancó esta sesión, así que se
                                // descarta el Begin pendiente SIN inventar
                                // `beginTextInput` ni `endTextInput`.
                                continue;
                            }
                            PendingBegin::Invalid => {
                                // Cualquier otro desajuste es una invariante
                                // rota; se falla cerrado sin publicar
                                // begin/end de una sesión que Java no conoce.
                                self.fail_closed(tree, "Begin sin Snapshot seed");
                                return false;
                            }
                        };
                        if !seed_matches_begin(&snapshot, session, revision) {
                            // Integridad de framing/estado inicial; NO se
                            // trata como autorización de escritura.
                            self.fail_closed(
                                tree,
                                "Begin y Snapshot seed incoherentes (session/revision/ack)",
                            );
                            return false;
                        }
                        if !snapshot.validate() {
                            self.fail_closed(tree, "Snapshot seed inválido");
                            return false;
                        }
                        if !self.reset_mailbox(session) {
                            self.fail_closed(tree, "mailbox de sesión nueva inválida");
                            return false;
                        }
                        self.current_java_session = Some(session);
                        self.shared
                            .current_session
                            .store(session.get(), Ordering::Release);
                        self.java_visible = Some(false);
                        let show = self.visible_requested;
                        if !self.send_begin(session, snapshot, show) {
                            self.fail_closed(tree, "no se pudo publicar el Begin");
                            return false;
                        }
                        if show {
                            self.java_visible = Some(true);
                            self.show_published = true;
                        }
                    }
                    TextInputUpdate::Snapshot(snapshot) => {
                        if Some(snapshot.session) != self.current_java_session {
                            self.fail_closed(tree, "Snapshot sin Begin vigente");
                            return false;
                        }
                        if !snapshot.validate() {
                            // Invariante interna rota: no se reintenta en
                            // bucle un snapshot inválido.
                            self.fail_closed(tree, "Snapshot inválido");
                            return false;
                        }
                        if !self.send_snapshot(snapshot) {
                            self.fail_closed(tree, "no se pudo publicar el Snapshot");
                            return false;
                        }
                    }
                    TextInputUpdate::SelectionOnly {
                        session,
                        revision,
                        ack_seq,
                        selection,
                        composing,
                    } => {
                        if Some(session) != self.current_java_session {
                            self.fail_closed(tree, "SelectionOnly sin Begin vigente");
                            return false;
                        }
                        if !self
                            .send_selection_only(session, revision, ack_seq, selection, composing)
                        {
                            self.fail_closed(tree, "no se pudo publicar SelectionOnly");
                            return false;
                        }
                    }
                    TextInputUpdate::End { session, .. } => {
                        if Some(session) == self.current_java_session {
                            while ahead.len() < 2
                                && let Some(update) = tree.take_text_input_update()
                            {
                                ahead.push_back(update);
                            }
                            let handoff = session_handoff(
                                self.visible_requested,
                                self.java_visible,
                                ahead.front(),
                                ahead.get(1),
                            );
                            if !handoff && !self.send_end(session) {
                                self.fail_closed(tree, "no se pudo publicar el End");
                                return false;
                            }
                            self.current_java_session = None;
                            self.shared.current_session.store(0, Ordering::Release);
                            // `visible_requested` es la intención EXPLÍCITA de
                            // la app y puede referirse ya a la sesión
                            // siguiente; no se borra aquí. `end_session`
                            // (lifecycle) sí la limpia.
                            self.java_visible = None;
                        }
                    }
                }
            }
            true
        }

        /// ¿Queda trabajo pendiente que justifique otro `poll`?
        fn has_pending_work(&self) -> bool {
            if self.shared.resync_session.load(Ordering::Acquire) != 0 {
                return true;
            }
            match self.shared.incoming.lock() {
                Ok(incoming) => !incoming.mailbox.is_empty(),
                Err(_) => {
                    self.shared.failed.store(true, Ordering::Release);
                    self.shared.active.store(false, Ordering::Release);
                    true
                }
            }
        }

        fn send_begin(&self, session: SessionId, snapshot: TextInputSnapshot, show: bool) -> bool {
            if !snapshot.validate() {
                return false;
            }
            self.queue_job(JavaJob::Begin {
                session,
                snapshot: snapshot.editor,
                show,
            })
        }

        fn send_snapshot(&self, snapshot: TextInputSnapshot) -> bool {
            if !snapshot.validate() {
                return false;
            }
            self.queue_job(JavaJob::Snapshot(snapshot))
        }

        fn send_selection_only(
            &self,
            session: SessionId,
            revision: crate::text_input::Revision,
            ack_seq: u64,
            selection: Utf16Selection,
            composing: Option<Utf16Range>,
        ) -> bool {
            self.queue_job(JavaJob::SelectionOnly {
                session,
                revision,
                ack_seq,
                selection,
                composing,
            })
        }

        fn send_end(&self, session: SessionId) -> bool {
            self.queue_job(JavaJob::End(session))
        }

        fn send_show(&self, session: SessionId) -> bool {
            self.queue_job(JavaJob::Show(session))
        }

        fn send_hide(&self, session: SessionId) -> bool {
            self.queue_job(JavaJob::Hide(session))
        }

        /// Programa un job Java si el puente aún posee la app.
        fn queue_job(&self, job: JavaJob) -> bool {
            let Some(app) = self.app.clone() else {
                return false;
            };
            run_java_job(app, Arc::clone(&self.shared), job);
            true
        }
    }

    impl Drop for AndroidImeBridge {
        /// Safety net de ownership: desactiva el estado y retira la entrada
        /// del router SI sigue siendo la generación propia.
        ///
        /// NO hace limpieza Java aquí: `Drop` puede correr con la Activity ya
        /// destruida y `run_on_java_main_thread` no garantiza entrega. La
        /// integración debe llamar a [`AndroidImeBridge::destroy`].
        fn drop(&mut self) {
            if self.destroyed {
                return;
            }
            self.shared.active.store(false, Ordering::Release);
            self.shared.ready.store(false, Ordering::Release);
            self.shared.current_session.store(0, Ordering::Release);
            self.shared.resync_session.store(0, Ordering::Release);
            if let Ok(mut guard) = ROUTER.lock()
                && guard
                    .as_ref()
                    .is_some_and(|entry| entry.generation == self.generation)
            {
                *guard = None;
            }
            self.app = None;
        }
    }

    /// Reserva una generación monótona (nunca 0).
    fn next_generation() -> u64 {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        if generation == 0 {
            NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
        } else {
            generation
        }
    }
}

/// Puente IME Android (ver la documentación del módulo).
#[cfg(target_os = "android")]
pub(crate) use backend::AndroidImeBridge;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_input::{
        PROTOCOL_VERSION, Revision, TextInputEditorSnapshot, TextInputSnapshot, TextInputUpdate,
    };

    fn minimal_snapshot(session: SessionId) -> TextInputSnapshot {
        TextInputSnapshot {
            protocol: PROTOCOL_VERSION,
            session,
            revision: Revision::new(1),
            ack_seq: 0,
            editor: TextInputEditorSnapshot {
                text: String::new(),
                selection: Utf16Selection::new(0, 0),
                composing: None,
                kind: TextInputKind::SingleLine,
                keyboard: KeyboardType::Text,
                action: TextInputAction::None,
                cursor_rect: None,
            },
        }
    }

    #[test]
    fn pump_gate_solo_ready_consume_frames() {
        // Precedencia: Destroyed > Failed > Inactive > NotReady > Ready.
        assert_eq!(pump_gate(true, true, false, false), PumpGate::Destroyed);
        assert_eq!(pump_gate(false, true, false, false), PumpGate::Failed);
        assert_eq!(pump_gate(false, false, false, false), PumpGate::Inactive);
        assert_eq!(pump_gate(false, false, true, false), PumpGate::NotReady);
        assert_eq!(pump_gate(false, false, true, true), PumpGate::Ready);
        // El único `take_text_input_update` de producción está detrás de
        // esta compuerta: NotReady conserva Begin+seed y el wake del registro
        // habilita el poll que los entrega.
    }

    #[test]
    fn disable_generation_solo_toca_su_generacion_o_router_vacio() {
        assert!(
            disable_generation_allowed(None, 11),
            "router vacío: cleanup propio permitido"
        );
        assert!(
            disable_generation_allowed(Some(11), 11),
            "misma generación: cleanup propio permitido"
        );
        assert!(
            !disable_generation_allowed(Some(12), 11),
            "generación distinta: no se toca el puente B"
        );
    }

    /// Frames que siguen a un `End` cuando otro editor toma el relevo.
    fn relevo() -> (TextInputUpdate, TextInputUpdate) {
        let session = session_from_raw(9).expect("sesión");
        let seed = minimal_snapshot(session);
        (
            TextInputUpdate::Begin {
                session,
                revision: seed.revision,
            },
            TextInputUpdate::Snapshot(seed),
        )
    }

    #[test]
    fn relevo_entre_editores_no_oculta_el_teclado() {
        let (begin, seed) = relevo();
        assert!(session_handoff(true, Some(true), Some(&begin), Some(&seed)));
    }

    #[test]
    fn editor_desmontado_sin_relevo_publica_el_end() {
        let (begin, _) = relevo();
        assert!(!session_handoff(true, Some(true), None, None));
        assert!(!session_handoff(true, Some(true), Some(&begin), None));
    }

    #[test]
    fn relevo_con_el_teclado_cerrado_u_oculto_publica_el_end() {
        let (begin, seed) = relevo();
        // Cierre manual o editor oculto: el motor ya no pide el teclado.
        assert!(!session_handoff(
            false,
            Some(true),
            Some(&begin),
            Some(&seed)
        ));
        // La sesión que termina no llegó a mostrarlo.
        assert!(!session_handoff(
            true,
            Some(false),
            Some(&begin),
            Some(&seed)
        ));
        assert!(!session_handoff(true, None, Some(&begin), Some(&seed)));
    }

    #[test]
    fn relevo_con_seed_de_otra_sesion_publica_el_end() {
        let (begin, _) = relevo();
        let ajeno =
            TextInputUpdate::Snapshot(minimal_snapshot(session_from_raw(10).expect("sesión")));
        assert!(!session_handoff(
            true,
            Some(true),
            Some(&begin),
            Some(&ajeno)
        ));
        let (_, seed) = relevo();
        assert!(!session_handoff(
            true,
            Some(true),
            Some(&seed),
            Some(&begin)
        ));
    }

    #[test]
    fn pending_begin_sin_seed_descarta_end_de_la_misma_sesion() {
        let session = SessionId::new(7);
        assert_eq!(classify_pending_begin(None, session), PendingBegin::Invalid);
        assert_eq!(
            classify_pending_begin(
                Some(TextInputUpdate::End {
                    session,
                    revision: Revision::new(1),
                }),
                session,
            ),
            PendingBegin::Discard
        );
        assert_eq!(
            classify_pending_begin(
                Some(TextInputUpdate::End {
                    session: SessionId::new(8),
                    revision: Revision::new(1),
                }),
                session,
            ),
            PendingBegin::Invalid
        );
        assert_eq!(
            classify_pending_begin(
                Some(TextInputUpdate::Begin {
                    session,
                    revision: Revision::new(1),
                }),
                session,
            ),
            PendingBegin::Invalid
        );
        let snapshot = minimal_snapshot(session);
        assert_eq!(
            classify_pending_begin(Some(TextInputUpdate::Snapshot(snapshot.clone())), session),
            PendingBegin::Seed(snapshot)
        );
        assert_eq!(
            classify_pending_begin(
                Some(TextInputUpdate::Snapshot(minimal_snapshot(SessionId::new(
                    8
                )))),
                session,
            ),
            PendingBegin::Invalid
        );
    }

    #[test]
    fn seed_debe_coincidir_session_revision_y_ack_cero() {
        let session = SessionId::new(7);
        let revision = Revision::new(3);
        let mut snapshot = minimal_snapshot(session);
        snapshot.revision = revision;
        assert!(seed_matches_begin(&snapshot, session, revision));

        snapshot.ack_seq = 1;
        assert!(
            !seed_matches_begin(&snapshot, session, revision),
            "el seed debe llevar ack 0 (Java begin fija ack 0)"
        );

        snapshot.ack_seq = 0;
        snapshot.session = SessionId::new(8);
        assert!(!seed_matches_begin(&snapshot, session, revision));

        snapshot.session = session;
        snapshot.revision = Revision::new(4);
        assert!(!seed_matches_begin(&snapshot, session, revision));
    }

    #[test]
    fn descriptor_nativo_coincide_con_java_estable() {
        assert_eq!(NATIVE_METHOD_NAME, "nativeTextInputCommand");
        assert_eq!(NATIVE_METHOD_SIG, "(JJJI[CII[CIIII)V");
        // Firma Java verificada: J J J I [C I I [C I I I I.
        assert_eq!(
            NATIVE_METHOD_SIG
                .strip_prefix('(')
                .and_then(|sig| sig.strip_suffix(")V")),
            Some("JJJI[CII[CIIII")
        );
    }

    #[test]
    fn protocol_version_i32_coincide_con_el_protocolo_neutral() {
        assert_eq!(
            PROTOCOL_VERSION_I32 as u32,
            crate::text_input::PROTOCOL_VERSION
        );
        assert_eq!(PROTOCOL_VERSION_I32, 2);
    }

    #[test]
    fn keyboard_se_traduce_por_valor_y_hace_round_trip() {
        let values = [
            (KeyboardType::Text, 0),
            (KeyboardType::Number, 1),
            (KeyboardType::Decimal, 2),
            (KeyboardType::Phone, 3),
            (KeyboardType::Email, 4),
            (KeyboardType::Url, 5),
        ];
        for (keyboard, protocol) in values {
            assert_eq!(keyboard_to_protocol(keyboard), protocol);
            assert_eq!(keyboard_from_protocol(protocol), Some(keyboard));
        }
        assert_eq!(keyboard_from_protocol(-1), None);
        assert_eq!(keyboard_from_protocol(6), None);
    }

    #[test]
    fn kind_y_action_se_traducen_por_valor_no_por_ordinal() {
        assert_eq!(kind_to_protocol(TextInputKind::SingleLine), 0);
        assert_eq!(kind_to_protocol(TextInputKind::MultiLine), 1);
        assert_eq!(action_to_protocol(TextInputAction::None), 0);
        assert_eq!(action_to_protocol(TextInputAction::Done), 1);
        assert_eq!(action_to_protocol(TextInputAction::Next), 2);
        assert_eq!(action_to_protocol(TextInputAction::Go), 3);
        assert_eq!(action_to_protocol(TextInputAction::Search), 4);
        assert_eq!(action_to_protocol(TextInputAction::Send), 5);
    }

    #[test]
    fn accion_android_real_se_mapea_solo_en_1_a_6() {
        assert_eq!(action_from_android(1), Some(TextInputAction::None));
        assert_eq!(action_from_android(2), Some(TextInputAction::Go));
        assert_eq!(action_from_android(3), Some(TextInputAction::Search));
        assert_eq!(action_from_android(4), Some(TextInputAction::Send));
        assert_eq!(action_from_android(5), Some(TextInputAction::Next));
        assert_eq!(action_from_android(6), Some(TextInputAction::Done));
        assert_eq!(action_from_android(0), None);
        assert_eq!(action_from_android(7), None);
        assert_eq!(action_from_android(-1), None);
    }

    #[test]
    fn composicion_ausente_es_menos_uno_menos_uno() {
        assert_eq!(composing_to_java(None), Some((-1, -1)));
        assert_eq!(composing_to_java(Some(Utf16Range::new(1, 3))), Some((1, 3)));
        assert_eq!(composing_to_java(Some(Utf16Range::new(0, 0))), Some((0, 0)));
    }

    #[test]
    fn composicion_de_java_acepta_sentinela_y_rechaza_mezclas() {
        assert_eq!(composing_from_java(-1, -1), Ok(None));
        assert_eq!(composing_from_java(1, 3), Ok(Some(Utf16Range::new(1, 3))));
        assert_eq!(composing_from_java(2, 2), Ok(Some(Utf16Range::new(2, 2))));
        assert!(composing_from_java(-1, 0).is_err());
        assert!(composing_from_java(0, -1).is_err());
        assert!(composing_from_java(3, 1).is_err());
        assert!(composing_from_java(-2, -2).is_err());
    }

    #[test]
    fn shadow_normaliza_composicion_vacia_a_none() {
        let shadow = decode_shadow("abc".to_owned(), 1, 1, 2, 2).expect("shadow válido");
        assert_eq!(shadow.selection, Utf16Selection::new(1, 1));
        assert_eq!(shadow.composing, None);

        let shadow = decode_shadow("abc".to_owned(), 1, 1, 0, 2).expect("shadow válido");
        assert_eq!(shadow.composing, Some(Utf16Range::new(0, 2)));
    }

    #[test]
    fn shadow_conserva_seleccion_inversa() {
        let shadow = decode_shadow("abc".to_owned(), 3, 1, -1, -1).expect("shadow válido");
        assert_eq!(shadow.selection, Utf16Selection::new(3, 1));
        assert!(shadow.selection.is_reverse());
        assert_eq!(shadow.composing, None);
    }

    #[test]
    fn shadow_rechaza_surrogates_y_limites() {
        assert!(decode_shadow("a😀b".to_owned(), 2, 2, -1, -1).is_err());
        assert!(decode_shadow("a😀b".to_owned(), 0, 5, -1, -1).is_err());
        assert!(decode_shadow("abc".to_owned(), 4, 4, -1, -1).is_err());
        assert!(decode_shadow("😀".to_owned(), 0, 2, 0, 1).is_err());
        assert!(decode_shadow("😀".to_owned(), 0, 2, 0, 2).is_ok());
    }

    #[test]
    fn shadow_rechaza_utf16_invalido_del_string_ya_decodificado() {
        // El texto ya viene de `String::from_utf16`; aquí sólo se comprueba
        // que un par sustituto interior no se acepta como frontera.
        let shadow = decode_shadow("a😀b".to_owned(), 1, 1, -1, -1).expect("frontera válida");
        assert_eq!(shadow.text, "a😀b");
        assert!(decode_shadow("a😀b".to_owned(), 2, 2, -1, -1).is_err());
    }

    #[test]
    fn operacion_set_composing_text_conserva_el_argumento() {
        let shadow = decode_shadow("hello".to_owned(), 5, 5, -1, -1).expect("shadow válido");
        let op = decode_op(KIND_SET_COMPOSING_TEXT, Some("ñ".to_owned()), 0, 0, &shadow)
            .expect("operación válida");
        assert_eq!(
            op,
            TextInputOp::SetComposingText {
                text: "ñ".to_owned()
            }
        );
        assert!(decode_op(KIND_SET_COMPOSING_TEXT, None, 0, 0, &shadow).is_err());
    }

    #[test]
    fn operacion_set_composing_region_valida_el_rango() {
        let shadow = decode_shadow("hello".to_owned(), 5, 5, -1, -1).expect("shadow válido");
        let op = decode_op(KIND_SET_COMPOSING_REGION, None, 1, 3, &shadow).expect("región válida");
        assert_eq!(
            op,
            TextInputOp::SetComposingRegion {
                range: Utf16Range::new(1, 3)
            }
        );
        assert!(decode_op(KIND_SET_COMPOSING_REGION, None, 3, 1, &shadow).is_err());
        assert!(decode_op(KIND_SET_COMPOSING_REGION, None, 0, 6, &shadow).is_err());
    }

    #[test]
    fn operaciones_de_borrado_distinguen_code_points() {
        let shadow = decode_shadow("hello".to_owned(), 5, 5, -1, -1).expect("shadow válido");
        let utf16 =
            decode_op(KIND_DELETE_SURROUNDING_UTF16, None, 2, 1, &shadow).expect("borrado válido");
        assert_eq!(
            utf16,
            TextInputOp::DeleteSurrounding {
                before: 2,
                after: 1,
                code_points: false
            }
        );
        let code_points = decode_op(KIND_DELETE_SURROUNDING_CODE_POINTS, None, 2, 1, &shadow)
            .expect("borrado válido");
        assert_eq!(
            code_points,
            TextInputOp::DeleteSurrounding {
                before: 2,
                after: 1,
                code_points: true
            }
        );
        assert!(decode_op(KIND_DELETE_SURROUNDING_UTF16, None, -1, 0, &shadow).is_err());
    }

    #[test]
    fn seleccion_usa_el_shadow_direccional() {
        let shadow = decode_shadow("hello".to_owned(), 4, 1, -1, -1).expect("shadow válido");
        let op = decode_op(KIND_SET_SELECTION, None, 4, 1, &shadow).expect("selección válida");
        assert_eq!(
            op,
            TextInputOp::SetSelection {
                selection: Utf16Selection::new(4, 1)
            }
        );
    }

    #[test]
    fn editor_action_y_close_connection_se_traducen() {
        let shadow = decode_shadow("hello".to_owned(), 5, 5, -1, -1).expect("shadow válido");
        let op = decode_op(KIND_EDITOR_ACTION, None, 6, 0, &shadow).expect("acción válida");
        assert_eq!(
            op,
            TextInputOp::PerformEditorAction {
                action: TextInputAction::Done
            }
        );
        assert!(decode_op(KIND_EDITOR_ACTION, None, 0, 0, &shadow).is_err());
        assert_eq!(
            decode_op(KIND_CLOSE_CONNECTION, None, 0, 0, &shadow),
            Ok(TextInputOp::FinishComposing)
        );
    }

    #[test]
    fn kind_desconocido_y_resync_no_son_operaciones() {
        let shadow = decode_shadow("x".to_owned(), 1, 1, -1, -1).expect("shadow válido");
        assert!(decode_op(0, None, 0, 0, &shadow).is_err());
        assert!(decode_op(11, None, 0, 0, &shadow).is_err());
        assert!(decode_op(KIND_RESYNC_REQUIRED, None, 0, 0, &shadow).is_err());
    }

    #[test]
    fn ids_jlong_se_validan_sin_envolver() {
        assert_eq!(session_from_jlong(0), None);
        assert_eq!(session_from_jlong(-1), None);
        assert_eq!(session_from_jlong(1), Some(SessionId::new(1)));
        assert_eq!(seq_from_jlong(0), None);
        assert_eq!(seq_from_jlong(-1), None);
        assert_eq!(seq_from_jlong(1), Some(1));
        assert_eq!(to_jlong(u64::MAX), None);
        assert_eq!(to_jlong(7), Some(7));
        assert_eq!(to_jint(u32::MAX), None);
        assert_eq!(to_jint(7), Some(7));
        assert_eq!(session_from_raw(0), None);
        assert_eq!(session_from_raw(5), Some(SessionId::new(5)));
    }
}
