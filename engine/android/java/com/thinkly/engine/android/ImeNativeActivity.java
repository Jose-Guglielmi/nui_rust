package com.thinkly.engine.android;

import android.app.Activity;
import android.app.NativeActivity;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.os.Looper;
import android.text.InputType;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.view.Window;
import android.view.inputmethod.CursorAnchorInfo;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;

/**
 * {@link NativeActivity} mínima que añade un puente Java de entrada de texto
 * para el motor.
 *
 * <p>Responsabilidades:
 *
 * <ul>
 *   <li>Conservar intacta la vista nativa que crea {@code NativeActivity}
 *       (Surface, {@code AInputQueue}, ciclo de vida). NO se llama a
 *       {@code setContentView}: se captura el primer hijo de
 *       {@code android.R.id.content} después de {@code super.onCreate}.</li>
 *   <li>Añadir una única {@link EngineImeView} de 1x1 px, transparente, sin
 *       {@code EditText}, no clicable, sin accesibilidad ni autofill, para
 *       servir un {@link android.view.inputmethod.InputConnection}.</li>
 *   <li>Mantener la política de sesión/revisión/secuencia/ack del protocolo
 *       neutral ({@code engine/src/text_input.rs}) y publicar cada operación
 *       con un shadow completo, o un {@code kind=10} de resync sin payload,
 *       mediante un ÚNICO método nativo estático.</li>
 *   <li>Exponer métodos públicos Java que Rust invocará por JNI tras
 *       {@code RegisterNatives}. No se implementa JNI aquí.</li>
 * </ul>
 *
 * <p><b>Hilo:</b> {@link #beginTextInput}, {@link #applyTextInputSnapshot},
 * {@link #endTextInput}, {@link #showTextInput} y {@link #hideTextInput}
 * deben ejecutarse en el hilo principal de Java (Rust los publica con
 * {@code AndroidApp::run_on_java_main_thread}). Si se invocan desde otro hilo
 * se descartan sin tocar la UI ni el puente. {@link #enableTextInputBridge} es
 * la excepción: solo cambia flags volátiles y puede llamarse desde cualquier
 * hilo.
 *
 * <p><b>Session 0:</b> el identificador de sesión 0 está reservado; un
 * {@code beginTextInput(0, ...)} desactiva la sesión actual y no publica
 * eventos. Ningún comando se publica sin una sesión distinta de 0.
 *
 * <p><b>Límites:</b> ningún texto de payload puede superar
 * {@link #MAX_TEXT_BYTES} bytes UTF-8. La comprobación de tamaño en Java es
 * sin asignaciones adicionales (no se convierten textos gigantes solo para
 * medirlos ni se escriben en logs). Un texto inválido o demasiado grande NO
 * se publica y NO se trunca: el motor debe hacer resync estricto.
 */
public class ImeNativeActivity extends NativeActivity {

    /** Etiqueta de logcat. Nunca se registra contenido de texto. */
    static final String TAG = "ThinklyIme";

    /** Versión del protocolo neutral que entiende este puente. */
    public static final int PROTOCOL_VERSION = 2;

    /** Límite del protocolo: 4 MiB de texto UTF-8 por payload. */
    static final int MAX_TEXT_BYTES = 4 * 1024 * 1024;

    /** Sentinela de composición ausente. */
    static final int NO_COMPOSING = -1;

    // Tipos de comando del protocolo (campo kind del método nativo).
    static final int CMD_SET_COMPOSING_TEXT = 1;
    static final int CMD_SET_COMPOSING_REGION = 2;
    static final int CMD_COMMIT_TEXT = 3;
    static final int CMD_FINISH_COMPOSING = 4;
    static final int CMD_DELETE_SURROUNDING_UTF16 = 5;
    static final int CMD_DELETE_SURROUNDING_CODE_POINTS = 6;
    static final int CMD_SET_SELECTION = 7;
    static final int CMD_EDITOR_ACTION = 8;
    static final int CMD_CLOSE_CONNECTION = 9;
    /**
     * Canal de error fuera de las operaciones normales: el shadow resultante
     * no se pudo publicar (UTF-16 inválido, límite, transmutación o
     * imposibilidad de representar la operación). Viaja por el MISMO método
     * nativo, con {@code argument}/{@code shadow} vacíos, anchor/caret 0 y
     * comp -1/-1. Rust debe cerrar la sesión y hacer un Begin nuevo con
     * snapshot; Java bloquea la conexión y toda publicación de esta sesión
     * hasta ese Begin.
     */
    static final int CMD_RESYNC_REQUIRED = 10;

    // TextInputKind del protocolo (campo kind de begin/apply snapshot).
    static final int KIND_SINGLE_LINE = 0;
    static final int KIND_MULTI_LINE = 1;

    // KeyboardType del protocolo (campo keyboard de begin/apply snapshot).
    static final int KEYBOARD_TEXT = 0;
    static final int KEYBOARD_NUMBER = 1;
    static final int KEYBOARD_DECIMAL = 2;
    static final int KEYBOARD_PHONE = 3;
    static final int KEYBOARD_EMAIL = 4;
    static final int KEYBOARD_URL = 5;

    // TextInputAction del protocolo (campo action de begin/apply snapshot).
    static final int ACTION_NONE = 0;
    static final int ACTION_DONE = 1;
    static final int ACTION_NEXT = 2;
    static final int ACTION_GO = 3;
    static final int ACTION_SEARCH = 4;
    static final int ACTION_SEND = 5;

    /**
     * ÚNICO callback nativo del puente de texto.
     *
     * <p>Firma JNI: {@code (JJJI[CII[CIIII)V}. Se registra con
     * {@code RegisterNatives}; este archivo NO llama a
     * {@code System.loadLibrary} ni define {@code JNI_OnLoad}.
     *
     * <p>{@code baseRevision} es la última revisión de Rust aplicada al emitir
     * el comando: Rust la compara con lo que publicó después para saber si el
     * comando se cruzó con una edición suya.
     *
     * <p>{@code argument} es {@code null} para los comandos que no llevan
     * texto. {@code shadow} nunca es {@code null} cuando se invoca.
     * {@code composingStart/composingEnd} valen {@code -1/-1} si no hay
     * composición. {@code anchor/caret} conservan la dirección de la
     * selección (pueden ir invertidos).
     */
    private static native void nativeTextInputCommand(
            long session,
            long seq,
            long baseRevision,
            int kind,
            char[] argument,
            int a,
            int b,
            char[] shadow,
            int anchor,
            int caret,
            int composingStart,
            int composingEnd);

    /**
     * {@code true} solo después de que Rust registre los nativos y llame a
     * {@link #enableTextInputBridge(int)}. Mientras sea {@code false} no se
     * publica ningún evento JNI (evita {@link UnsatisfiedLinkError}).
     */
    private volatile boolean bridgeRegistered;
    private volatile int bridgeProtocol;

    private ViewGroup contentRoot;
    private View nativeContentView;
    private EngineImeView imeView;
    private EngineInputConnection activeConnection;

    /** Sesión activa; 0 = ninguna. */
    private long sessionId;
    /** Última revisión de snapshot aplicada. */
    private long revision;
    /** Último seq publicado a Rust en esta sesión. */
    private long lastSentSeq;
    /** Último ack aplicado en esta sesión. */
    private long lastAckSeq;
    private boolean sessionValid;
    private boolean hasAppliedSnapshot;

    /** Snapshot con ack antiguo que no debe pisar ediciones en vuelo. */
    private EditorSnapshot pendingSnapshot;
    private long pendingRevision;
    private long pendingAck;

    /** Editor actualmente sembrado (fuente para nuevas conexiones). */
    private EditorSnapshot currentEditor;

    /** Visible solicitado explícitamente por Rust (no se reabre solo). */
    private boolean wantsImeVisible;
    private boolean imeShownForCurrentFocus;
    private boolean destroyed;
    /** La sesión quedó inválida para emitir hasta un Begin nuevo de Rust. */
    private boolean sessionPoisoned;
    private boolean warnedMissingHost;

    /**
     * Puente de intents hacia Rust (TAREA 012-B). Se crea con la Activity para
     * que un {@code enableIntentBridge} temprano no encuentre {@code null}.
     */
    private final EngineIntentBridge intentBridge = new EngineIntentBridge();

    /** BACK de Android 13+ hacia Rust. */
    private final EngineBackBridge backBridge = new EngineBackBridge();

    /** Avisos de insets (barras, recorte y teclado) hacia Rust. */
    private final EngineInsetsBridge insetsBridge = new EngineInsetsBridge();

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        // La NativeActivity ya ha creado su NativeContentView y ha arrancado
        // el hilo nativo. No se sustituye el content view.
        captureContentViews();
        ensureImeView();
        backBridge.onActivityCreated(this);
        // Solo serializa y guarda: Rust lo recibe al habilitar el puente.
        intentBridge.onActivityCreated(this, getIntent(), savedInstanceState);
    }

    /**
     * Intent nuevo con la Activity ya abierta (p. ej. {@code singleTop} y la
     * Activity arriba de su task). {@code setIntent} hace que
     * {@code getIntent()} y una recreación posterior vean el último intent.
     */
    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        intentBridge.onNewIntent(intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        intentBridge.onResumedChanged(true);
    }

    @Override
    protected void onPause() {
        intentBridge.onResumedChanged(false);
        super.onPause();
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        intentBridge.onSaveInstanceState(outState);
    }

    /**
     * Rust registró el nativo del puente de intents para {@code generation}:
     * se entregan los intents guardados. Hilo principal.
     */
    public void enableIntentBridge(long generation) {
        intentBridge.enable(generation);
    }

    /** Rust cerró {@code generation}: no se le envían más intents. */
    public void disableIntentBridge(long generation) {
        intentBridge.disable(generation);
    }

    /**
     * Otra Activity ({@code owner}) tiene el motor: reenvía los intents de esta
     * o prepara el relevo (TAREA 012-D). Lo llama Rust en el hilo principal.
     * Devuelve una constante {@code BUSY_*} de {@link EngineIntentBridge}.
     */
    public int resolveEngineBusy(Activity owner, boolean ownerUnusable) {
        return intentBridge.resolveBusy(this, owner, ownerUnusable);
    }

    /**
     * Clase que DECLARA los nativos del puente de intents. Rust registra los
     * métodos sobre ella, sin recorrer la jerarquía de la Activity.
     */
    public Class<?> intentBridgeClass() {
        return EngineIntentBridge.class;
    }

    @Override
    protected void onDestroy() {
        // El `finally` garantiza `super.onDestroy()` aunque la limpieza falle:
        // sin él, NativeActivity no descarga el código nativo y el hilo
        // principal de Android quedaría esperando a `android_main`.
        try {
            intentBridge.destroy(isFinishing());
            backBridge.destroy(this);
            insetsBridge.destroy();
            removeNativeLayoutListener();
            if (isUiThread()) {
                endSessionInternal();
            }
            if (imeView != null) {
                imeView.cancelPendingShow();
            }
            destroyed = true;
            activeConnection = null;
            imeView = null;
            contentRoot = null;
            nativeContentView = null;
        } finally {
            super.onDestroy();
        }
    }

    /**
     * Retira el {@code OnGlobalLayoutListener} que
     * {@code NativeActivity.onCreate} registra con la propia Activity y que el
     * framework nunca retira. Mientras siga registrado, el
     * {@code ViewTreeObserver} de una ventana que sobrevive a
     * {@code recreate()} retiene la Activity destruida.
     *
     * <p>Solo se llama desde {@code onDestroy} (destrucción definitiva, también
     * por recreación), nunca en {@code onPause}/{@code onStop}: la Activity
     * sigue viva y necesita el listener. Quita únicamente {@code this}, no los
     * listeners de otras Activities ni de otros componentes. Es idempotente:
     * quitar un listener que no está registrado no hace nada. Se ejecuta en el
     * hilo principal (donde corre {@code onDestroy}).
     */
    private void removeNativeLayoutListener() {
        try {
            View host = nativeContentView;
            if (host == null) {
                Window window = getWindow();
                host = window == null ? null : window.peekDecorView();
            }
            if (host == null) {
                return; // vista o ventana ausentes: no hay nada que retirar
            }
            ViewTreeObserver observer = host.getViewTreeObserver();
            if (observer != null && observer.isAlive()) {
                observer.removeOnGlobalLayoutListener(this);
            }
        } catch (RuntimeException e) {
            Log.w(TAG, "no se pudo retirar el listener de layout de NativeActivity", e);
        }
    }

    /** Clase que declara el nativo de BACK; Rust lo registra sobre ella. */
    public Class<?> platformBackClass() {
        return EngineBackBridge.class;
    }

    /** Rust atiende los BACK de esta Activity como {@code receiver}. */
    public void enablePlatformBack(long receiver) {
        backBridge.enable(receiver);
    }

    /** Clase que declara el nativo de insets; Rust lo registra sobre ella. */
    public Class<?> insetsBridgeClass() {
        return EngineInsetsBridge.class;
    }

    /** Rust atiende los cambios de insets de esta Activity como {@code receiver}. */
    public void enableInsetsBridge(long receiver) {
        insetsBridge.enable(receiver);
    }

    /** La vista IME recibió insets de Android. */
    void onInsetsDispatched() {
        insetsBridge.onInsetsDispatched();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (!hasFocus) {
            // No se resetea el flag: una solicitud explícita de show se
            // consume UNA vez. Así un Back que cierra el IME no lo reabre al
            // recuperar el foco de ventana.
            return;
        }
        if (destroyed || !sessionValid || !wantsImeVisible
                || imeShownForCurrentFocus) {
            return;
        }
        ensureImeView();
        if (imeView != null) {
            // Fallback acotado: solo si Rust pidió visible y todavía no se
            // había podido mostrar (p. ej. show llegó antes del foco).
            imeShownForCurrentFocus = true;
            imeView.showImeBestEffort();
        }
    }

    // ------------------------------------------------------------------
    // API pública invocada desde Rust por JNI.
    // ------------------------------------------------------------------

    /**
     * Activa el puente tras {@code RegisterNatives}.
     *
     * <p>Solo {@link #PROTOCOL_VERSION} activa el puente; cualquier otro
     * valor lo desactiva. Es intencionadamente tolerante a hilos para que el
     * handshake no dependa de que la Activity ya esté creada.
     */
    public void enableTextInputBridge(int protocol) {
        if (protocol == PROTOCOL_VERSION) {
            bridgeProtocol = protocol;
            bridgeRegistered = true;
        } else {
            bridgeRegistered = false;
            bridgeProtocol = 0;
            Log.w(TAG, "protocolo de entrada de texto no soportado: " + protocol);
        }
    }

    /**
     * Siembra una sesión nueva sin robar foco ni publicar eventos nativos.
     *
     * <p>Firma JNI: {@code (JI[CIIIIIII)V}. Orden de parámetros:
     * {@code session, protocol, text, anchor, caret, composingStart,
     * composingEnd, kind, action, keyboard}. Una sesión 0 desactiva el puente
     * actual. {@code protocol} distinto de {@link #PROTOCOL_VERSION} rechaza
     * el begin sin tocar la sesión.
     *
     * <p>Estado inicial del protocolo: {@code revision = 0},
     * {@code lastSentSeq = 0}, {@code ack = 0}. No se llama a
     * {@code requestFocus}. Si se reutiliza una conexión, el IME recibe una
     * notificación local de selección ({@code updateSelection}, sin JNI).
     *
     * <p>Si la vista IME conserva una conexión que la plataforma no cerró, se
     * re-asocia y resiembra en lugar de esperar un
     * {@code onCreateInputConnection} nuevo. El show puede pedir además un
     * {@code restartInput} único por sesión (contingencia de
     * {@link EngineImeView}), que sí provoca una conexión nueva.
     */
    public void beginTextInput(
            long session,
            int protocol,
            char[] text,
            int anchor,
            int caret,
            int composingStart,
            int composingEnd,
            int kind,
            int action,
            int keyboard) {
        if (!isUiThread() || destroyed) {
            return;
        }
        if (session == 0L) {
            endSessionInternal();
            return;
        }
        if (protocol != PROTOCOL_VERSION || !isBridgeReady()) {
            return;
        }
        EditorSnapshot seed = EditorSnapshot.create(
                text, anchor, caret, composingStart, composingEnd, kind, action,
                keyboard);
        if (seed == null) {
            // Entrada inválida: no se trunca ni se inicia a medias.
            return;
        }

        sessionId = session;
        sessionValid = true;
        sessionPoisoned = false;
        revision = 0L;
        lastSentSeq = 0L;
        lastAckSeq = 0L;
        hasAppliedSnapshot = false;
        pendingSnapshot = null;
        pendingRevision = 0L;
        pendingAck = 0L;
        wantsImeVisible = false;
        imeShownForCurrentFocus = false;
        currentEditor = seed;

        ensureImeView();
        if (activeConnection == null && imeView != null) {
            // La plataforma puede seguir sirviendo la conexión que la vista
            // conservó (End+Begin sin un onCreateInputConnection nuevo). Se
            // re-asocia sin crear aquí una segunda conexión. La contingencia
            // de EngineImeView puede pedir un `restartInput` una vez por
            // sesión al mostrar; si eso crea una conexión nueva, sustituye a
            // esta vía mediante onConnectionCreated.
            activeConnection = imeView.currentConnection();
        }
        if (activeConnection != null) {
            // Reutiliza la conexión conservada/activa sin publicar nada: el
            // Begin del motor la resiembra (texto, selección y composición).
            activeConnection.beginNewSession(session, seed);
        }
        if (imeView != null) {
            // Un campo nuevo puede cambiar el tipo o acción del teclado sin
            // cerrar la sesión anterior: se refresca EditorInfo si difiere.
            imeView.ensureEditorInfo(
                    inputTypeFor(seed), imeOptionForAction(seed.action));
        }
    }

    /**
     * Aplica un snapshot completo emitido por Rust.
     *
     * <p>Firma JNI: {@code (JJJ[CIIIIIII)V}. Orden:
     * {@code session, revision, ackSeq, text, anchor, caret, composingStart,
     * composingEnd, kind, action, keyboard}.
     *
     * <p>Política:
     * <ul>
     *   <li>Sesión distinta, sesión 0 o sesión invalidada por resync: se
     *       ignora (stale) hasta que Rust haga un Begin nuevo.</li>
     *   <li>{@code ackSeq > lastSentSeq}: ack imposible; se ignora.</li>
     *   <li>{@code ackSeq < lastAckSeq}: ack retrocede; se ignora.</li>
     *   <li>Revisión aplicada stale: {@code revisionIn < revision} se ignora;
     *       misma revisión con {@code ackSeq <= lastAckSeq} es duplicado.</li>
     *   <li>Pending se ordena por la tupla (revisión, ack): una misma
     *       revisión con ack mayor no se ignora solo por la revisión.</li>
     *   <li>{@code ackSeq < lastSentSeq}: el snapshot no cubre comandos en
     *       vuelo. Se guarda como ÚLTIMO pending por (revisión, ack) y NO se
     *       aplica: pisaría la edición local que Rust todavía no confirmó.</li>
     *   <li>{@code ackSeq >= lastSentSeq}: cubre lo enviado; se aplica y se
     *       descarta el pending. Si el mismo snapshot estaba pending y ahora
     *       cubre, se permite aplicarlo.</li>
     * </ul>
     *
     * <p>El primer snapshot de una sesión puede tener revisión 0.
     */
    public void applyTextInputSnapshot(
            long session,
            long revisionIn,
            long ackSeq,
            char[] text,
            int anchor,
            int caret,
            int composingStart,
            int composingEnd,
            int kind,
            int action,
            int keyboard) {
        if (!isUiThread() || destroyed) {
            return;
        }
        if (!isSessionCurrent(session)) {
            return;
        }
        if (ackSeq > lastSentSeq) {
            // Rust no puede confirmar un comando que Java no ha enviado.
            return;
        }
        if (ackSeq < lastAckSeq) {
            return;
        }

        boolean covering = ackSeq >= lastSentSeq;

        // Stale respecto a lo ya aplicado. Misma revisión con ack mayor no es
        // stale: puede confirmar más comandos sobre el mismo estado.
        if (hasAppliedSnapshot) {
            if (revisionIn < revision) {
                return;
            }
            if (revisionIn == revision && ackSeq <= lastAckSeq) {
                return;
            }
        }

        // Pending se ordena por (revisión, ack). Una misma revisión con ack
        // mayor no se ignora; si el mismo (revisión, ack) ahora cubre, se
        // permite reaplicarlo porque antes no se había aplicado.
        if (pendingSnapshot != null) {
            if (revisionIn < pendingRevision) {
                return;
            }
            if (revisionIn == pendingRevision) {
                if (ackSeq < pendingAck) {
                    return;
                }
                if (ackSeq == pendingAck && !covering) {
                    return;
                }
            }
        }

        EditorSnapshot snapshot = EditorSnapshot.create(
                text, anchor, caret, composingStart, composingEnd, kind, action,
                keyboard);
        if (snapshot == null) {
            // Sin truncado silencioso: se rechaza el snapshot completo.
            return;
        }

        if (!covering) {
            pendingSnapshot = snapshot;
            pendingRevision = revisionIn;
            pendingAck = ackSeq;
            return;
        }

        pendingSnapshot = null;
        pendingRevision = 0L;
        pendingAck = 0L;
        revision = revisionIn;
        lastAckSeq = ackSeq;
        hasAppliedSnapshot = true;
        currentEditor = snapshot;
        applyCurrentEditor();
    }

    /** Lleva {@code currentEditor}, con su texto, a la conexión y a la vista. */
    private void applyCurrentEditor() {
        EditorSnapshot snapshot = currentEditor;
        if (activeConnection != null) {
            activeConnection.applyServerSnapshot(snapshot);
        }
        if (imeView != null) {
            // Cambiar el tipo o la acción con el IME visible exige un
            // InputConnection nuevo solo si EditorInfo cambió.
            imeView.ensureEditorInfo(
                    inputTypeFor(snapshot), imeOptionForAction(snapshot.action));
        }
    }

    /**
     * Aplica un cambio SOLO de selección/composición sobre el snapshot base
     * aceptado de la sesión, sin recrear ni reemplazar el texto.
     *
     * <p>Firma JNI: {@code (JJJIIII)V}. Replica el filtro de sesión/ack/
     * revisión de {@link #applyTextInputSnapshot} y exige un snapshot base ya
     * aceptado ({@code currentEditor}). Si hay un snapshot completo aparcado,
     * su texto es el vigente: llegó antes y nada lo reemplazó, así que se
     * aplica con esta selección. Ignorarlo dejaría a Java con el cursor viejo.
     * {@code selStart}/{@code selEnd} son anchor/caret en UTF-16, sin
     * reordenar.
     */
    public void applyTextInputSelectionOnly(
            long session,
            long revisionIn,
            long ackSeq,
            int selStart,
            int selEnd,
            int composingStart,
            int composingEnd) {
        if (!isUiThread() || destroyed) {
            return;
        }
        if (!isSessionCurrent(session)) {
            return;
        }
        if (ackSeq > lastSentSeq) {
            return;
        }
        if (ackSeq < lastAckSeq) {
            return;
        }
        boolean covering = ackSeq >= lastSentSeq;
        if (hasAppliedSnapshot) {
            if (revisionIn < revision) {
                return;
            }
            if (revisionIn == revision && ackSeq <= lastAckSeq) {
                return;
            }
        }
        if (pendingSnapshot != null && revisionIn < pendingRevision) {
            return;
        }
        if (!covering) {
            // Se descarta: Rust responde con el estado vigente al comando en
            // vuelo que lo cruzó.
            return;
        }
        boolean withText = pendingSnapshot != null;
        EditorSnapshot base = withText ? pendingSnapshot : currentEditor;
        if (base == null) {
            return;
        }
        int normalizedStart = composingStart;
        int normalizedEnd = composingEnd;
        if (normalizedStart >= 0 && normalizedStart == normalizedEnd) {
            normalizedStart = NO_COMPOSING;
            normalizedEnd = NO_COMPOSING;
        }
        if (!EditorSnapshot.isValidShadow(
                base.text, selStart, selEnd, normalizedStart, normalizedEnd)) {
            return;
        }
        pendingSnapshot = null;
        pendingRevision = 0L;
        pendingAck = 0L;
        revision = revisionIn;
        lastAckSeq = ackSeq;
        hasAppliedSnapshot = true;
        currentEditor = new EditorSnapshot(
                base.text,
                selStart,
                selEnd,
                normalizedStart,
                normalizedEnd,
                base.kind,
                base.keyboard,
                base.action);
        if (withText) {
            applyCurrentEditor();
        } else if (activeConnection != null) {
            activeConnection.applyServerSelectionOnly(
                    selStart, selEnd, normalizedStart, normalizedEnd);
        }
    }

    /**
     * Invalida la sesión indicada. Un end de una sesión anterior se ignora y
     * NUNCA cierra ni confirma la sesión actual.
     *
     * <p>Firma JNI: {@code (J)V}. No publica un comando de commit: solo retira
     * la conexión y oculta el IME de forma best-effort.
     */
    public void endTextInput(long session) {
        if (!isUiThread() || destroyed) {
            return;
        }
        if (!matchesSession(session)) {
            return;
        }
        endSessionInternal();
    }

    /**
     * Solicita mostrar el IME de forma explícita y best-effort.
     *
     * <p>Firma JNI: {@code (J)V}. Solo actúa si la sesión coincide. Marca
     * {@code wantsImeVisible} para que una ganancia de foco posterior pueda
     * mostrar UNA vez; no hay bucles ni {@code SHOW_FORCED}.
     */
    public void showTextInput(long session) {
        if (!isUiThread() || destroyed) {
            return;
        }
        if (!isSessionCurrent(session)) {
            return;
        }
        wantsImeVisible = true;
        ensureImeView();
        if (imeView != null) {
            if (hasWindowFocus()) {
                // Consume la solicitud: un show explícito no se repite solo
                // en cada ganancia de foco posterior.
                imeShownForCurrentFocus = true;
            }
            imeView.showImeBestEffort();
        }
    }

    /**
     * Oculta el IME y devuelve el foco (best-effort) a la vista nativa, sin
     * recrear la Activity.
     *
     * <p>Firma JNI: {@code (J)V}. Una sesión vieja no oculta la actual.
     */
    public void hideTextInput(long session) {
        if (!isUiThread() || destroyed) {
            return;
        }
        if (!isSessionCurrent(session)) {
            return;
        }
        wantsImeVisible = false;
        imeShownForCurrentFocus = false;
        if (imeView != null) {
            imeView.hideImeBestEffort();
        } else {
            restoreNativeFocus();
        }
    }

    // ------------------------------------------------------------------
    // Interno: ciclo de sesión y publicación nativa.
    // ------------------------------------------------------------------

    private void endSessionInternal() {
        wantsImeVisible = false;
        imeShownForCurrentFocus = false;
        if (activeConnection != null) {
            // No publica kind 9: el fin de sesión es otra cosa que el cierre
            // de una conexión concreta.
            activeConnection.onSessionEnded();
            activeConnection = null;
        }
        sessionValid = false;
        sessionPoisoned = false;
        sessionId = 0L;
        revision = 0L;
        lastSentSeq = 0L;
        lastAckSeq = 0L;
        hasAppliedSnapshot = false;
        pendingSnapshot = null;
        pendingRevision = 0L;
        pendingAck = 0L;
        currentEditor = null;
        if (imeView != null) {
            imeView.hideImeBestEffort();
        } else {
            restoreNativeFocus();
        }
    }

    private void captureContentViews() {
        View content = findViewById(android.R.id.content);
        if (content instanceof ViewGroup) {
            contentRoot = (ViewGroup) content;
            if (contentRoot.getChildCount() > 0) {
                // Primer hijo tras super.onCreate: NativeActivity$NativeContentView.
                nativeContentView = contentRoot.getChildAt(0);
            }
        } else {
            warnMissingHost("android.R.id.content no es ViewGroup");
        }
    }

    private boolean ensureCaptured() {
        if (contentRoot == null) {
            captureContentViews();
        } else if (nativeContentView == null && contentRoot.getChildCount() > 0) {
            nativeContentView = contentRoot.getChildAt(0);
        }
        return contentRoot != null && nativeContentView != null;
    }

    private void ensureImeView() {
        if (destroyed || imeView != null) {
            return;
        }
        if (!ensureCaptured()) {
            // Carrera de readiness: se reintenta en begin/show/foco. No se
            // añade la vista antes de capturar el NativeContentView para no
            // convertirnos en el primer hijo.
            warnMissingHost("sin NativeContentView; puente IME diferido");
            return;
        }
        EngineImeView view = new EngineImeView(this);
        view.setNativeContentView(nativeContentView);
        // 1x1 px, sin tocar el layout de la vista nativa.
        contentRoot.addView(view, 1, 1);
        imeView = view;
    }

    private void warnMissingHost(String message) {
        if (!warnedMissingHost) {
            warnedMissingHost = true;
            Log.w(TAG, message);
        }
    }

    private void restoreNativeFocus() {
        if (nativeContentView != null) {
            // Best-effort: si la vista nativa no es focusable, al menos el
            // foco se ha retirado de la vista IME. No se recrea la Activity.
            nativeContentView.requestFocus();
        }
    }

    // ------------------------------------------------------------------
    // Interno: contrato con EngineImeView / EngineInputConnection.
    // ------------------------------------------------------------------

    boolean isBridgeReady() {
        return bridgeRegistered && bridgeProtocol == PROTOCOL_VERSION;
    }

    boolean isSessionCurrent(long session) {
        return !sessionPoisoned && matchesSession(session);
    }

    private boolean matchesSession(long session) {
        return sessionValid && session != 0L && session == sessionId;
    }

    long currentSessionId() {
        return (sessionValid && !sessionPoisoned) ? sessionId : 0L;
    }

    EditorSnapshot currentEditorSnapshot() {
        return currentEditor;
    }

    boolean shouldShowIme() {
        return wantsImeVisible && sessionValid && !sessionPoisoned && !destroyed;
    }

    void onConnectionCreated(EngineInputConnection connection) {
        if (activeConnection != null && activeConnection != connection) {
            // La plataforma reemplazó la conexión: la anterior queda inerte y
            // sin emitir (el cierre explícito es closeConnection -> kind 9).
            activeConnection.onSessionEnded();
        }
        activeConnection = connection;
    }

    void onConnectionClosed(EngineInputConnection connection) {
        if (activeConnection == connection) {
            activeConnection = null;
        }
        if (imeView != null) {
            // La plataforma cerró esta conexión: no debe revivirse en un
            // Begin posterior. El fin de sesión (onSessionEnded) no la olvida.
            imeView.forgetConnection(connection);
        }
    }

    // ------------------------------------------------------------------
    // Notificación de estado al IME (updateSelection / cursor anchor).
    // Sin API pública ni JNI: solo InputMethodManager sobre la vista IME.
    // ------------------------------------------------------------------

    /**
     * Notifica la selección/composición vigentes al IME.
     *
     * <p>Solo actúa en el hilo UI, con la Activity viva, la vista adjunta y
     * una sesión vigente. Devuelve {@code true} si la plataforma recibió la
     * llamada; falla cerrado (sin logs de texto) si algo no cuadra.
     */
    boolean updateSelection(
            View view,
            int selectionStart,
            int selectionEnd,
            int composingStart,
            int composingEnd) {
        if (!canNotifyIme(view)) {
            return false;
        }
        InputMethodManager imm = inputMethodManager();
        if (imm == null) {
            return false;
        }
        try {
            imm.updateSelection(
                    view, selectionStart, selectionEnd, composingStart, composingEnd);
            return true;
        } catch (RuntimeException error) {
            // La vista/sesión pudo morir entre el guard y la llamada.
            return false;
        }
    }

    /**
     * Envía un {@link CursorAnchorInfo} ya validado por la conexión. Mismos
     * guards que {@link #updateSelection}; falla cerrado sin logs.
     */
    boolean updateCursorAnchorInfo(View view, CursorAnchorInfo info) {
        if (info == null || !canNotifyIme(view)) {
            return false;
        }
        InputMethodManager imm = inputMethodManager();
        if (imm == null) {
            return false;
        }
        try {
            imm.updateCursorAnchorInfo(view, info);
            return true;
        } catch (RuntimeException error) {
            return false;
        }
    }

    private boolean canNotifyIme(View view) {
        return isUiThread()
                && !destroyed
                && view != null
                && view.isAttachedToWindow()
                && isSessionCurrent(sessionId);
    }

    private InputMethodManager inputMethodManager() {
        return (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
    }

    /**
     * La conexión no pudo construir un shadow válido. No se descarta en
     * silencio: se invalida la sesión y se emite kind 10 (si el puente está
     * listo y hay seq disponible).
     */
    void onUnpublishableShadow(long connectionSession) {
        if (!isUiThread() || destroyed) {
            return;
        }
        if (!matchesSession(connectionSession)) {
            return;
        }
        requestResync();
    }

    void fillEditorInfo(EditorInfo outAttrs, EditorSnapshot snapshot) {
        outAttrs.inputType = inputTypeFor(snapshot);
        outAttrs.imeOptions = imeOptionForAction(snapshot.action);
        // EditorInfo no expone dirección: se publica el rango ordenado. El
        // shadow del protocolo sí conserva anchor/caret.
        outAttrs.initialSelStart = Math.min(snapshot.anchor, snapshot.caret);
        outAttrs.initialSelEnd = Math.max(snapshot.anchor, snapshot.caret);
        outAttrs.initialCapsMode = 0;
        outAttrs.hintText = null;
    }

    /**
     * Traduce el snapshot a un {@code InputType} Android.
     *
     * <p>{@code MULTI_LINE} solo se aplica con teclado de texto; el resto de
     * teclados son de una línea por definición. Email/URL desactivan
     * sugerencias para evitar que el IME sustituya el valor.
     */
    static int inputTypeFor(EditorSnapshot snapshot) {
        switch (snapshot.keyboard) {
            case KEYBOARD_NUMBER:
                return InputType.TYPE_CLASS_NUMBER;
            case KEYBOARD_DECIMAL:
                return InputType.TYPE_CLASS_NUMBER
                        | InputType.TYPE_NUMBER_FLAG_DECIMAL
                        | InputType.TYPE_NUMBER_FLAG_SIGNED;
            case KEYBOARD_PHONE:
                return InputType.TYPE_CLASS_PHONE;
            case KEYBOARD_EMAIL:
                return InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS
                        | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            case KEYBOARD_URL:
                return InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_VARIATION_URI
                        | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            case KEYBOARD_TEXT:
            default:
                int inputType = InputType.TYPE_CLASS_TEXT;
                if (snapshot.kind == KIND_MULTI_LINE) {
                    inputType |= InputType.TYPE_TEXT_FLAG_MULTI_LINE;
                }
                return inputType;
        }
    }

    /**
     * Publica UN comando nativo con shadow completo.
     *
     * <p>Se ejecuta en el hilo UI. Valida SOLO integridad UTF-16, límites de
     * texto y enum/índices: NO exige igualdad entre el argumento del request y
     * el estado resultante (Android puede normalizar; un SetComposingText
     * vacío puede dejar composición None). {@code kind=2/7} envían los valores
     * resultantes clamped.
     *
     * <p>Un shadow que no se puede publicar no se descarta en silencio: se
     * emite {@link #CMD_RESYNC_REQUIRED} (mismo método nativo) y se invalida
     * la conexión/sesión hasta un Begin nuevo de Rust.
     *
     * <p>{@code lastSentSeq} avanza ANTES de la llamada nativa. Si JNI falla,
     * la sesión se detiene de forma explícita sin reintentar el mismo seq.
     */
    void publishTextInputCommand(
            long connectionSession,
            int kind,
            String argument,
            int a,
            int b,
            String shadowText,
            int anchor,
            int caret,
            int composingStart,
            int composingEnd) {
        if (!isUiThread() || destroyed) {
            return;
        }
        if (!isSessionCurrent(connectionSession)) {
            return;
        }
        if (!isBridgeReady()) {
            // Sin enable/RegisterNatives no se llama jamás al método nativo.
            return;
        }
        if (shadowText == null) {
            requestResync();
            return;
        }
        if (argument != null
                && EditorSnapshot.utf8ExceedsOrInvalid(argument, MAX_TEXT_BYTES)) {
            requestResync();
            return;
        }
        if (!EditorSnapshot.isValidShadow(
                shadowText, anchor, caret, composingStart, composingEnd)) {
            requestResync();
            return;
        }

        int opA = a;
        int opB = b;
        int outComposingStart = composingStart;
        int outComposingEnd = composingEnd;
        switch (kind) {
            case CMD_SET_COMPOSING_TEXT:
                if (argument == null) {
                    requestResync();
                    return;
                }
                // Argumento RAW del request. El shadow puede diferir si
                // Android normaliza y la composición puede ser None (p. ej.
                // texto vacío): no se valida igualdad request/post.
                break;
            case CMD_SET_COMPOSING_REGION:
                if (composingStart < 0) {
                    requestResync();
                    return;
                }
                // Rango RESULTANTE, ordenado (puede ser vacío).
                opA = composingStart;
                opB = composingEnd;
                break;
            case CMD_COMMIT_TEXT:
                if (argument == null) {
                    requestResync();
                    return;
                }
                break;
            case CMD_FINISH_COMPOSING:
                if (composingStart >= 0 && composingStart != composingEnd) {
                    requestResync();
                    return;
                }
                // Composición vacía = None semántico.
                outComposingStart = NO_COMPOSING;
                outComposingEnd = NO_COMPOSING;
                break;
            case CMD_DELETE_SURROUNDING_UTF16:
            case CMD_DELETE_SURROUNDING_CODE_POINTS:
                opA = Math.max(0, a);
                opB = Math.max(0, b);
                break;
            case CMD_SET_SELECTION:
                // Direccional: a=anchor, b=caret RESULTANTES.
                opA = anchor;
                opB = caret;
                break;
            case CMD_EDITOR_ACTION:
                if (!isPublishableEditorAction(opA)) {
                    requestResync();
                    return;
                }
                opB = 0;
                break;
            case CMD_CLOSE_CONNECTION:
                if (composingStart >= 0 && composingStart != composingEnd) {
                    requestResync();
                    return;
                }
                outComposingStart = NO_COMPOSING;
                outComposingEnd = NO_COMPOSING;
                opB = 0;
                break;
            default:
                requestResync();
                return;
        }

        char[] shadowChars = shadowText.toCharArray();
        char[] argChars = argument == null ? null : argument.toCharArray();
        if (lastSentSeq == Long.MAX_VALUE) {
            // Sin wrap ni bucle: la sesión queda inválida de forma explícita.
            poisonSession();
            Log.w(TAG, "seq de entrada agotado; sesión invalidada");
            return;
        }
        long seq = lastSentSeq + 1L;
        lastSentSeq = seq;
        try {
            nativeTextInputCommand(sessionId, seq, revision, kind, argChars, opA, opB,
                    shadowChars, anchor, caret, outComposingStart, outComposingEnd);
        } catch (UnsatisfiedLinkError | RuntimeException error) {
            // Falla explícita: sin reintento y sin reutilizar el seq.
            haltBridge();
        }
    }

    /**
     * Emite kind 10 con payload vacío y bloquea la sesión hasta un Begin
     * nuevo. Si no hay bridge listo o no queda seq, solo invalida: nunca se
     * llama al nativo sin enable.
     */
    private void requestResync() {
        if (!sessionValid || sessionPoisoned) {
            return;
        }
        poisonSession();
        if (!isBridgeReady() || !matchesSession(sessionId)) {
            return;
        }
        if (lastSentSeq == Long.MAX_VALUE) {
            return;
        }
        long seq = lastSentSeq + 1L;
        lastSentSeq = seq;
        char[] emptyArgument = new char[0];
        char[] emptyShadow = new char[0];
        try {
            nativeTextInputCommand(sessionId, seq, revision, CMD_RESYNC_REQUIRED,
                    emptyArgument, 0, 0, emptyShadow, 0, 0,
                    NO_COMPOSING, NO_COMPOSING);
        } catch (UnsatisfiedLinkError | RuntimeException error) {
            haltBridge();
        }
    }

    /**
     * Invalida la sesión para publicar, retira la conexión y oculta el IME.
     * No borra sessionId: Rust aún debe poder llamar a endTextInput y luego a
     * un Begin nuevo con snapshot.
     */
    private void poisonSession() {
        if (sessionPoisoned) {
            return;
        }
        sessionPoisoned = true;
        wantsImeVisible = false;
        imeShownForCurrentFocus = false;
        if (activeConnection != null) {
            activeConnection.onSessionEnded();
            activeConnection = null;
        }
        if (imeView != null) {
            imeView.hideImeBestEffort();
        } else {
            restoreNativeFocus();
        }
    }

    /** Falla JNI explícita: desactiva el puente y detiene la sesión. */
    private void haltBridge() {
        bridgeRegistered = false;
        bridgeProtocol = 0;
        poisonSession();
        Log.w(TAG, "fallo JNI de entrada de texto; sesión invalidada");
    }

    static int imeOptionForAction(int action) {
        switch (action) {
            case ACTION_DONE:
                return EditorInfo.IME_ACTION_DONE;
            case ACTION_NEXT:
                return EditorInfo.IME_ACTION_NEXT;
            case ACTION_GO:
                return EditorInfo.IME_ACTION_GO;
            case ACTION_SEARCH:
                return EditorInfo.IME_ACTION_SEARCH;
            case ACTION_SEND:
                return EditorInfo.IME_ACTION_SEND;
            case ACTION_NONE:
            default:
                return EditorInfo.IME_ACTION_NONE;
        }
    }

    /**
     * Normaliza la acción Android que viaja en kind 8. Las acciones no
     * representables (UNSPECIFIED, PREVIOUS, etc.) se publican como
     * {@code IME_ACTION_NONE}; nunca se inventa una acción del protocolo.
     */
    static int normalizeEditorActionCode(int editorAction) {
        switch (editorAction) {
            case EditorInfo.IME_ACTION_NONE:
            case EditorInfo.IME_ACTION_DONE:
            case EditorInfo.IME_ACTION_NEXT:
            case EditorInfo.IME_ACTION_GO:
            case EditorInfo.IME_ACTION_SEARCH:
            case EditorInfo.IME_ACTION_SEND:
                return editorAction;
            default:
                return EditorInfo.IME_ACTION_NONE;
        }
    }

    static boolean isPublishableEditorAction(int editorAction) {
        return normalizeEditorActionCode(editorAction) == editorAction;
    }

    static boolean isUiThread() {
        Looper main = Looper.getMainLooper();
        return main != null && Looper.myLooper() == main;
    }

    // ------------------------------------------------------------------
    // Snapshot validado del editor (inmutable).
    // ------------------------------------------------------------------

    static final class EditorSnapshot {
        final String text;
        final int anchor;
        final int caret;
        final int composingStart;
        final int composingEnd;
        final int kind;
        final int keyboard;
        final int action;

        private EditorSnapshot(
                String text,
                int anchor,
                int caret,
                int composingStart,
                int composingEnd,
                int kind,
                int keyboard,
                int action) {
            this.text = text;
            this.anchor = anchor;
            this.caret = caret;
            this.composingStart = composingStart;
            this.composingEnd = composingEnd;
            this.kind = kind;
            this.keyboard = keyboard;
            this.action = action;
        }

        static EditorSnapshot create(
                char[] chars,
                int anchor,
                int caret,
                int composingStart,
                int composingEnd,
                int kind,
                int action,
                int keyboard) {
            if (chars == null || chars.length > MAX_TEXT_BYTES) {
                // Evita materializar un String gigante antes del preflight.
                return null;
            }
            if (kind != KIND_SINGLE_LINE && kind != KIND_MULTI_LINE) {
                return null;
            }
            if (keyboard < KEYBOARD_TEXT || keyboard > KEYBOARD_URL) {
                return null;
            }
            if (action < ACTION_NONE || action > ACTION_SEND) {
                return null;
            }
            String text = new String(chars);
            if (!isValidShadow(text, anchor, caret, composingStart, composingEnd)) {
                return null;
            }
            // Semántica clara para snapshots de ENTRADA: una región de
            // composición vacía equivale a None.
            int normalizedStart = composingStart;
            int normalizedEnd = composingEnd;
            if (normalizedStart >= 0 && normalizedStart == normalizedEnd) {
                normalizedStart = NO_COMPOSING;
                normalizedEnd = NO_COMPOSING;
            }
            return new EditorSnapshot(text, anchor, caret, normalizedStart,
                    normalizedEnd, kind, keyboard, action);
        }

        /**
         * Valida texto, límite UTF-8, pares sustitutos y fronteras UTF-16.
         * No modifica ni trunca nada.
         */
        static boolean isValidShadow(
                String text,
                int anchor,
                int caret,
                int composingStart,
                int composingEnd) {
            if (text == null || text.length() > MAX_TEXT_BYTES) {
                return false;
            }
            if (utf8ExceedsOrInvalid(text, MAX_TEXT_BYTES)) {
                return false;
            }
            if (!isUtf16Boundary(text, anchor) || !isUtf16Boundary(text, caret)) {
                return false;
            }
            if (composingStart == NO_COMPOSING && composingEnd == NO_COMPOSING) {
                return true;
            }
            if (composingStart < 0 || composingEnd < composingStart) {
                return false;
            }
            return isUtf16Boundary(text, composingStart)
                    && isUtf16Boundary(text, composingEnd);
        }

        private static boolean isUtf16Boundary(String text, int index) {
            if (index < 0 || index > text.length()) {
                return false;
            }
            if (index == 0 || index == text.length()) {
                return true;
            }
            return !(Character.isLowSurrogate(text.charAt(index))
                    && Character.isHighSurrogate(text.charAt(index - 1)));
        }

        /**
         * {@code true} si el texto supera {@code limit} bytes UTF-8 o contiene
         * un par sustituto incompleto. No asigna memoria ni escribe logs.
         *
         * <p>El rechazo rápido {@code text.length() > limit} es correcto
         * porque un char UTF-16 nunca produce menos de un byte UTF-8.
         */
        static boolean utf8ExceedsOrInvalid(String text, int limit) {
            if (text == null) {
                return true;
            }
            if (text.length() > limit) {
                return true;
            }
            int bytes = 0;
            for (int index = 0; index < text.length(); ) {
                char unit = text.charAt(index);
                int codePoint;
                if (Character.isHighSurrogate(unit)) {
                    if (index + 1 >= text.length()
                            || !Character.isLowSurrogate(text.charAt(index + 1))) {
                        return true;
                    }
                    codePoint = Character.toCodePoint(unit, text.charAt(index + 1));
                    index += 2;
                } else if (Character.isLowSurrogate(unit)) {
                    return true;
                } else {
                    codePoint = unit;
                    index += 1;
                }
                if (codePoint < 0x80) {
                    bytes += 1;
                } else if (codePoint < 0x800) {
                    bytes += 2;
                } else if (codePoint < 0x10000) {
                    bytes += 3;
                } else {
                    bytes += 4;
                }
                if (bytes > limit) {
                    return true;
                }
            }
            return false;
        }
    }

}
