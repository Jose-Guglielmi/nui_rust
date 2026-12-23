package com.thinkly.engine.android;

import android.text.Editable;
import android.text.Selection;
import android.text.SpannableString;
import android.text.TextUtils;
import android.util.Log;
import android.view.KeyEvent;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.CursorAnchorInfo;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.ExtractedText;
import android.view.inputmethod.ExtractedTextRequest;
import android.view.inputmethod.InputConnection;

/**
 * {@link BaseInputConnection} editable en UTF-16 para el editor del motor.
 *
 * <p><b>Fuente de verdad</b>: tras cada mutación se llama PRIMERO a
 * {@code super} y DESPUÉS se leen el texto, la selección (anchor/caret) y los
 * spans de composición del {@link Editable} de {@code super}. No se calcula
 * {@code newCursorPosition} a mano. El shadow publicado es el estado
 * resultante completo.
 *
 * <p><b>Un comando por mutación</b>: {@link BaseInputConnection} puede
 * reentrar en métodos virtuales (por ejemplo, la variante de code points puede
 * llamar a la de unidades UTF-16, o {@code commitText} puede finalizar la
 * composición). Un contador de mutación hace que las llamadas anidadas solo
 * ejecuten {@code super} sin publicar: la operación externa emite exactamente
 * un comando.
 *
 * <p><b>Consultas</b>: texto, selección, caps y extracted text se sirven del
 * shadow local; nunca bloquean ni llaman a Rust. No se garantiza la
 * conservación de estilos (el extracted text es texto plano).
 *
 * <p><b>Cursor updates</b>: {@code requestCursorUpdates} acepta IMMEDIATE y
 * MONITOR. La vía garantizada es {@code InputMethodManager.updateSelection};
 * el cursor anchor se emite SOLO con la selección ordenada (sin composición,
 * matriz, insertion marker, bounds ni contenido). Si la plataforma rechaza un
 * {@link CursorAnchorInfo} sin geometría, la actualización se descarta: nunca
 * se inventan coordenadas.
 *
 * <p><b>Límites</b>: un shadow de más de 4 MiB UTF-8 o con surrogates UTF-16
 * incompletos no se publica ni se trunca; se emite `kind=10`
 * (`RESYNC_REQUIRED`) y la sesión queda bloqueada hasta un Begin nuevo.
 */
final class EngineInputConnection extends BaseInputConnection {

    private static final String LOG_TAG = "EngineIme";
    private static final int NO_COMPOSING = ImeNativeActivity.NO_COMPOSING;

    private final ImeNativeActivity activity;
    private final EngineImeView view;
    private long session;
    private boolean closed;
    private boolean detached;
    private int mutationDepth;
    private boolean applyingServerSnapshot;

    /** El IME pidió CURSOR_UPDATE_MONITOR en esta conexión. */
    private boolean monitorEnabled;
    /** Corta la reentrancia de la notificación al IME. */
    private boolean notifyingIme;
    /** Una notificación anidada pidió una pasada más (acotada). */
    private boolean pendingImeState;
    /** Dedupe de `updateSelection` (selección ordenada + composición). */
    private boolean hasLastEditorState;
    private int lastSelStart;
    private int lastSelEnd;
    private int lastCompStart = NO_COMPOSING;
    private int lastCompEnd = NO_COMPOSING;
    /** Dedupe del último `CursorAnchorInfo` (solo selección ordenada). */
    private boolean hasLastAnchorSelection;
    private int lastAnchorSelStart;
    private int lastAnchorSelEnd;

    EngineInputConnection(
            EngineImeView view,
            ImeNativeActivity activity,
            ImeNativeActivity.EditorSnapshot seed) {
        // fullEditor=true: el editable conserva el texto completo, no solo la
        // región de composición. Se mantiene durante toda la conexión.
        super(view, true);
        this.activity = activity;
        this.view = view;
        this.session = activity.currentSessionId();
        applySnapshotToEditable(seed);
    }

    // ------------------------------------------------------------------
    // Ciclo de vida de la conexión.
    // ------------------------------------------------------------------

    void beginNewSession(long newSession, ImeNativeActivity.EditorSnapshot seed) {
        if (detached) {
            return;
        }
        session = newSession;
        closed = false;
        resetImeEditorStateTracking();
        applySnapshotToEditable(seed);
        // Fuerza una notificación inicial de selección a la nueva sesión.
        publishImeEditorState(true, false);
    }

    void applyServerSnapshot(ImeNativeActivity.EditorSnapshot snapshot) {
        if (closed || detached || snapshot == null) {
            return;
        }
        if (!activity.isSessionCurrent(session)) {
            return;
        }
        applySnapshotToEditable(snapshot);
        publishImeEditorState();
    }

    /**
     * Aplica SOLO selección/composición sobre el {@link Editable} actual.
     * Nunca reemplaza texto: el Activity ya garantiza que el texto base es el
     * del último Snapshot completo aceptado.
     */
    void applyServerSelectionOnly(
            int selStart, int selEnd, int compStart, int compEnd) {
        if (closed || detached) {
            return;
        }
        if (!activity.isSessionCurrent(session)) {
            return;
        }
        Editable editable = getEditable();
        if (editable == null) {
            return;
        }
        int length = editable.length();
        int start = Math.max(0, Math.min(selStart, length));
        int end = Math.max(0, Math.min(selEnd, length));
        int compositionStart = NO_COMPOSING;
        int compositionEnd = NO_COMPOSING;
        if (compStart >= 0) {
            int clampedStart = Math.max(0, Math.min(compStart, length));
            int clampedEnd = Math.max(clampedStart, Math.min(compEnd, length));
            compositionStart = clampedStart;
            compositionEnd = clampedEnd;
        }
        applyingServerSnapshot = true;
        try {
            if (compositionStart < 0) {
                BaseInputConnection.removeComposingSpans(editable);
            } else {
                super.setComposingRegion(compositionStart, compositionEnd);
            }
            // setComposingRegion puede ajustar la selección: se aplica después
            // para conservar anchor/caret invertidos.
            Selection.setSelection(editable, start, end);
        } finally {
            applyingServerSnapshot = false;
        }
        publishImeEditorState();
    }

    void onSessionEnded() {
        closed = true;
        monitorEnabled = false;
        resetImeEditorStateTracking();
        session = 0L;
    }

    void onViewDetached() {
        closed = true;
        detached = true;
        monitorEnabled = false;
        resetImeEditorStateTracking();
        session = 0L;
    }

    /**
     * Reemplaza el estado local sin publicar. Se usa al sembrar una sesión y
     * cuando Rust aplica un snapshot que cubre los comandos en vuelo.
     *
     * <p>El texto completo se instala primero; la composición se marca con la
     * API pública {@link BaseInputConnection#setComposingRegion(int, int)}
     * (verificada en API 26+), no con spans privados ni workarounds de
     * substring. Al final se restaura la selección DIRECCIONAL. En snapshots
     * de entrada, una composición vacía ya llega normalizada a None.
     */
    private void applySnapshotToEditable(ImeNativeActivity.EditorSnapshot snapshot) {
        if (snapshot == null) {
            return;
        }
        Editable editable = getEditable();
        if (editable == null) {
            return;
        }
        applyingServerSnapshot = true;
        try {
            BaseInputConnection.removeComposingSpans(editable);
            editable.replace(0, editable.length(), snapshot.text);
            Selection.setSelection(editable, snapshot.anchor, snapshot.caret);
            if (snapshot.composingStart >= 0
                    && snapshot.composingEnd > snapshot.composingStart) {
                super.setComposingRegion(
                        snapshot.composingStart, snapshot.composingEnd);
            }
            // setComposingRegion puede ajustar la selección: se restaura al
            // final, conservando anchor/caret invertidos.
            Selection.setSelection(editable, snapshot.anchor, snapshot.caret);
        } finally {
            applyingServerSnapshot = false;
        }
    }

    // ------------------------------------------------------------------
    // Mutadores: super primero y después un único shadow resultante.
    // ------------------------------------------------------------------

    @Override
    public boolean setComposingText(CharSequence text, int newCursorPosition) {
        if (!beginMutation()) {
            return super.setComposingText(text, newCursorPosition);
        }
        boolean ok = false;
        try {
            CharSequence value = text == null ? "" : text;
            ok = super.setComposingText(value, newCursorPosition);
            if (ok) {
                publishFromEditable(
                        ImeNativeActivity.CMD_SET_COMPOSING_TEXT,
                        value.toString(), 0, 0);
            }
        } finally {
            endMutation();
        }
        publishImeEditorState();
        return ok;
    }

    @Override
    public boolean setComposingRegion(int start, int end) {
        if (!beginMutation()) {
            return super.setComposingRegion(start, end);
        }
        boolean ok = false;
        try {
            ok = super.setComposingRegion(start, end);
            if (ok) {
                // El rango que viaja en a/b es el RESULTANTE (ordenado).
                publishFromEditable(
                        ImeNativeActivity.CMD_SET_COMPOSING_REGION, null, 0, 0);
            }
        } finally {
            endMutation();
        }
        publishImeEditorState();
        return ok;
    }

    @Override
    public boolean commitText(CharSequence text, int newCursorPosition) {
        if (!beginMutation()) {
            return super.commitText(text, newCursorPosition);
        }
        boolean ok = false;
        try {
            CharSequence value = text == null ? "" : text;
            ok = super.commitText(value, newCursorPosition);
            if (ok) {
                // Cualquier finishComposing interno queda suprimido por
                // mutationDepth: se publica UN solo commit.
                publishFromEditable(
                        ImeNativeActivity.CMD_COMMIT_TEXT, value.toString(), 0, 0);
            }
        } finally {
            endMutation();
        }
        publishImeEditorState();
        return ok;
    }

    @Override
    public boolean finishComposingText() {
        if (!beginMutation()) {
            return super.finishComposingText();
        }
        boolean ok = false;
        try {
            ok = super.finishComposingText();
            if (ok) {
                publishFromEditable(
                        ImeNativeActivity.CMD_FINISH_COMPOSING, null, 0, 0);
            }
        } finally {
            endMutation();
        }
        publishImeEditorState();
        return ok;
    }

    @Override
    public boolean deleteSurroundingText(int beforeLength, int afterLength) {
        if (!beginMutation()) {
            return super.deleteSurroundingText(beforeLength, afterLength);
        }
        boolean ok = false;
        try {
            ok = super.deleteSurroundingText(beforeLength, afterLength);
            if (ok) {
                publishFromEditable(
                        ImeNativeActivity.CMD_DELETE_SURROUNDING_UTF16,
                        null, beforeLength, afterLength);
            }
        } finally {
            endMutation();
        }
        publishImeEditorState();
        return ok;
    }

    @Override
    public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
        if (!beginMutation()) {
            return super.deleteSurroundingTextInCodePoints(beforeLength, afterLength);
        }
        boolean ok = false;
        try {
            ok = super.deleteSurroundingTextInCodePoints(
                    beforeLength, afterLength);
            if (ok) {
                // Si la implementación de plataforma reentra en
                // deleteSurroundingText, la profundidad de mutación evita un
                // segundo comando: solo se publica el de code points.
                publishFromEditable(
                        ImeNativeActivity.CMD_DELETE_SURROUNDING_CODE_POINTS,
                        null, beforeLength, afterLength);
            }
        } finally {
            endMutation();
        }
        publishImeEditorState();
        return ok;
    }

    @Override
    public boolean setSelection(int start, int end) {
        if (!beginMutation()) {
            return super.setSelection(start, end);
        }
        boolean ok = false;
        try {
            ok = super.setSelection(start, end);
            if (ok) {
                // Activity sustituye a/b por anchor/caret resultantes del
                // shadow, conservando la dirección.
                publishFromEditable(
                        ImeNativeActivity.CMD_SET_SELECTION, null, start, end);
            }
        } finally {
            endMutation();
        }
        publishImeEditorState();
        return ok;
    }

    @Override
    public boolean performEditorAction(int editorAction) {
        if (closed || detached || applyingServerSnapshot || mutationDepth > 0) {
            return true;
        }
        int code = ImeNativeActivity.normalizeEditorActionCode(editorAction);
        // Si el IME refleja el Enter físico como acción, se consume su eco
        // durante la pareja down/up o en una ventana breve posterior. La marca
        // vive en EngineImeView para sobrevivir a un restartInput.
        if (view.isPendingComposingEnterActionEcho(code)) {
            view.clearEditorActionEcho();
            return true;
        }
        if (view.consumeEditorActionEcho(code)) {
            return true;
        }
        // Los IME no están obligados a enviar finishComposingText antes de la
        // acción. Las acciones de Enter que despacha TextField publican ambos
        // comandos en orden FIFO (FinishComposing antes de EditorAction).
        if (isTextFieldEnterAction(code) && hasActiveComposition()) {
            finishComposingText();
        }
        publishEditorAction(code);
        return true;
    }

    private void publishEditorAction(int code) {
        // Sin super: el IME ya entregó la acción y super podría insertar un
        // Enter o disparar una segunda acción. Se publica el código Android
        // normalizado (NONE/GO/SEARCH/SEND/NEXT/DONE).
        publishFromEditable(
                ImeNativeActivity.CMD_EDITOR_ACTION, null, code, 0);
    }

    @Override
    public boolean sendKeyEvent(KeyEvent event) {
        if (handleComposingEnterKeyEvent(event)) {
            return true;
        }
        return super.sendKeyEvent(event);
    }

    /**
     * Intercepta Enter con preedit tanto desde {@link #sendKeyEvent} como
     * desde la ruta de teclado físico que {@link EngineImeView} delegaría a
     * NativeActivity/winit. La composición se consulta en el snapshot canónico
     * de Rust; los spans del Editable local pueden no reflejarla.
     *
     * <p>Solo se aplica a snapshots single-line (TextField). TextArea y
     * cualquier editor multiline conservan intacta su ruta de tecla.
     */
    boolean handleComposingEnterKeyEvent(KeyEvent event) {
        if (event == null) {
            return false;
        }
        final boolean debug = Log.isLoggable(LOG_TAG, Log.DEBUG);
        if (debug) {
            Log.d(LOG_TAG, "handleComposingEnterKeyEvent keyCode=" + event.getKeyCode()
                    + " action=" + event.getAction()
                    + " repeat=" + event.getRepeatCount()
                    + " downTime=" + event.getDownTime()
                    + " session=" + session);
        }
        boolean enter = event.getKeyCode() == KeyEvent.KEYCODE_ENTER;
        if (enter && event.getAction() == KeyEvent.ACTION_UP) {
            if (view.matchesPendingComposingEnter(event.getDownTime())) {
                view.clearPendingComposingEnter();
                if (debug) {
                    Log.d(LOG_TAG, "handleComposingEnterKeyEvent consumed matching ACTION_UP");
                }
                return true;
            }
            view.clearPendingComposingEnter();
            if (debug) {
                Log.d(LOG_TAG, "handleComposingEnterKeyEvent did not own ACTION_UP");
            }
            return false;
        }
        if (enter
                && event.getAction() == KeyEvent.ACTION_DOWN
                && view.matchesPendingComposingEnter(event.getDownTime())) {
            // También consume repeticiones: una pulsación = una acción.
            if (debug) {
                Log.d(LOG_TAG, "handleComposingEnterKeyEvent consumed owned down/repeat");
            }
            return true;
        }
        if (event.getAction() == KeyEvent.ACTION_DOWN) {
            // Un down nuevo hace expirar cualquier pareja perdida.
            view.clearPendingComposingEnter();
            view.clearEditorActionEcho();
        }
        if (closed || detached || applyingServerSnapshot || mutationDepth > 0
                || !activity.isSessionCurrent(session)) {
            if (debug) {
                Log.d(LOG_TAG, "handleComposingEnterKeyEvent skipped: inactive connection");
            }
            return false;
        }
        if (!enter || event.getAction() != KeyEvent.ACTION_DOWN) {
            if (debug) {
                Log.d(LOG_TAG, "handleComposingEnterKeyEvent skipped: not Enter ACTION_DOWN");
            }
            return false;
        }
        ImeNativeActivity.EditorSnapshot snapshot = activity.currentEditorSnapshot();
        if (snapshot == null) {
            if (debug) {
                Log.d(LOG_TAG, "handleComposingEnterKeyEvent skipped: no Rust snapshot");
            }
            return false;
        }
        boolean editableComposing = debug && hasActiveComposition();
        boolean rustComposing = snapshot.composingStart >= 0
                && snapshot.composingEnd > snapshot.composingStart;
        if (debug) {
            Log.d(LOG_TAG, "handleComposingEnterKeyEvent composition rust="
                    + rustComposing + " editable=" + editableComposing
                    + " kind=" + snapshot.kind);
        }
        if (snapshot.kind != ImeNativeActivity.KIND_SINGLE_LINE) {
            if (debug) {
                Log.d(LOG_TAG, "handleComposingEnterKeyEvent skipped: multiline snapshot");
            }
            return false;
        }
        if (!rustComposing) {
            if (debug) {
                Log.d(LOG_TAG, "handleComposingEnterKeyEvent skipped: Rust has no preedit");
            }
            return false;
        }
        int action = ImeNativeActivity.imeOptionForAction(snapshot.action);
        if (!isTextFieldEnterAction(action)) {
            if (debug) {
                Log.d(LOG_TAG, "handleComposingEnterKeyEvent skipped: action=" + action);
            }
            return false;
        }
        view.setPendingComposingEnter(event.getDownTime(), action);
        // La acción propia se publica directamente abajo; esta marca solo
        // consume una eventual copia del IME en la misma pulsación.
        view.rememberEditorActionEcho(action);
        if (!finishComposingText()) {
            view.clearPendingComposingEnter();
            view.clearEditorActionEcho();
            if (debug) {
                Log.d(LOG_TAG, "handleComposingEnterKeyEvent finishComposingText failed");
            }
            return false;
        }
        // No llamar a performEditorAction: mientras esta pareja de tecla siga
        // activa esa API suprime ecos del IME.
        publishEditorAction(action);
        if (debug) {
            Log.d(LOG_TAG, "handleComposingEnterKeyEvent published FinishComposing + action="
                    + action + "; consuming physical down");
        }
        return true;
    }

    @Override
    public void closeConnection() {
        if (closed) {
            return;
        }
        // Se marca cerrada de inmediato para que cualquier reentrada desde
        // hide/IME no vuelva a publicar ni a cerrar dos veces.
        closed = true;
        // La conexión está muerta: no más updateSelection/cursor anchor.
        monitorEnabled = false;
        resetImeEditorStateTracking();
        if (applyingServerSnapshot || mutationDepth > 0) {
            super.closeConnection();
            activity.onConnectionClosed(this);
            return;
        }
        mutationDepth = 1;
        try {
            Editable editable = getEditable();
            if (editable != null) {
                // El fin de conexión publica como máximo un finish: el shadow
                // de kind 9 se envía sin composición.
                BaseInputConnection.removeComposingSpans(editable);
            }
            Shadow shadow = readShadow();
            super.closeConnection();
            if (shadow != null) {
                // Cierra la CONEXIÓN, no la sesión: la sesión sigue viva para
                // una reconexión mientras la Activity viva.
                activity.publishTextInputCommand(
                        session,
                        ImeNativeActivity.CMD_CLOSE_CONNECTION,
                        null,
                        0,
                        0,
                        shadow.text,
                        shadow.anchor,
                        shadow.caret,
                        ImeNativeActivity.NO_COMPOSING,
                        ImeNativeActivity.NO_COMPOSING);
            } else {
                // Sin shadow válido no hay kind 9: se pide resync explícito.
                activity.onUnpublishableShadow(session);
            }
        } finally {
            mutationDepth = 0;
            activity.onConnectionClosed(this);
        }
    }

    // ------------------------------------------------------------------
    // Consultas locales (shadow), sin JNI.
    // ------------------------------------------------------------------

    @Override
    public CharSequence getTextBeforeCursor(int length, int flags) {
        Editable editable = getEditable();
        if (editable == null || length <= 0) {
            return "";
        }
        int caret = clamp(Selection.getSelectionEnd(editable), 0, editable.length());
        int start = (int) Math.max(0L, (long) caret - length);
        return editable.subSequence(start, caret);
    }

    @Override
    public CharSequence getTextAfterCursor(int length, int flags) {
        Editable editable = getEditable();
        if (editable == null || length <= 0) {
            return "";
        }
        int caret = clamp(Selection.getSelectionEnd(editable), 0, editable.length());
        int end = (int) Math.min((long) editable.length(), (long) caret + length);
        return editable.subSequence(caret, end);
    }

    @Override
    public CharSequence getSelectedText(int flags) {
        Editable editable = getEditable();
        if (editable == null) {
            return "";
        }
        int start = Selection.getSelectionStart(editable);
        int end = Selection.getSelectionEnd(editable);
        if (start < 0) {
            start = 0;
        }
        if (end < 0) {
            end = 0;
        }
        if (start > end) {
            int swap = start;
            start = end;
            end = swap;
        }
        start = clamp(start, 0, editable.length());
        end = clamp(end, 0, editable.length());
        return editable.subSequence(start, end);
    }

    @Override
    public int getCursorCapsMode(int reqModes) {
        Editable editable = getEditable();
        if (editable == null) {
            return 0;
        }
        int start = Selection.getSelectionStart(editable);
        int end = Selection.getSelectionEnd(editable);
        if (start < 0) {
            start = 0;
        }
        if (end < 0) {
            end = 0;
        }
        // La plataforma usa el extremo ordenado mayor para caps mode.
        int cursor = clamp(Math.max(start, end), 0, editable.length());
        return TextUtils.getCapsMode(editable, cursor, reqModes);
    }

    /**
     * Extracted text coherente con el shadow local. Se devuelve el texto
     * completo (startOffset 0, partial offsets -1) y la selección ordenada.
     *
     * <p>No se implementa {@code GET_EXTRACTED_TEXT_MONITOR}: no hay pushes de
     * {@code updateExtractedText}. {@code hintMaxChars} se ignora a propósito
     * para no truncar en silencio; el IME puede pedir más tarde.
     */
    @Override
    public ExtractedText getExtractedText(ExtractedTextRequest request, int flags) {
        Editable editable = getEditable();
        if (editable == null) {
            return null;
        }
        String text = editable.toString();
        int start = Selection.getSelectionStart(editable);
        int end = Selection.getSelectionEnd(editable);
        if (start < 0) {
            start = 0;
        }
        if (end < 0) {
            end = 0;
        }
        if (start > end) {
            int swap = start;
            start = end;
            end = swap;
        }
        ExtractedText extracted = new ExtractedText();
        extracted.text = new SpannableString(text);
        extracted.startOffset = 0;
        extracted.partialStartOffset = -1;
        extracted.partialEndOffset = -1;
        extracted.selectionStart = clamp(start, 0, text.length());
        extracted.selectionEnd = clamp(end, 0, text.length());
        extracted.flags = 0;
        return extracted;
    }

    /**
     * Acepta {@link InputConnection#CURSOR_UPDATE_IMMEDIATE} y
     * {@link InputConnection#CURSOR_UPDATE_MONITOR}. {@code mode == 0} cancela
     * el monitor. La vía garantizada es {@code updateSelection}; el cursor
     * anchor se intenta solo con selección (sin geometría ni contenido).
     *
     * <p>Devuelve {@code false}, sin mutar el estado, si hay bits
     * desconocidos, la conexión está cerrada/detached, no hay {@code Editable},
     * no estamos en el hilo UI o la sesión no es la vigente.
     */
    @Override
    public boolean requestCursorUpdates(int cursorUpdateMode) {
        return requestCursorUpdatesInternal(cursorUpdateMode);
    }

    /**
     * Variante de dos argumentos de APIs nuevas (compileSdk 33+). {@code filter}
     * es advisory y se ignora. Sin {@code @Override} para que el archivo
     * compile también con un compileSdk que no declare la firma.
     */
    public boolean requestCursorUpdates(int cursorUpdateMode, int cursorUpdateFilter) {
        return requestCursorUpdatesInternal(cursorUpdateMode);
    }

    private boolean requestCursorUpdatesInternal(int cursorUpdateMode) {
        if (closed || detached || !ImeNativeActivity.isUiThread()) {
            return false;
        }
        if (!activity.isSessionCurrent(session)) {
            return false;
        }
        if (getEditable() == null) {
            return false;
        }
        int supported = InputConnection.CURSOR_UPDATE_IMMEDIATE
                | InputConnection.CURSOR_UPDATE_MONITOR;
        if ((cursorUpdateMode & ~supported) != 0) {
            // Bits desconocidos: se rechaza SIN mutar monitor ni dedupe.
            return false;
        }
        if (cursorUpdateMode == 0) {
            monitorEnabled = false;
            resetImeEditorStateTracking();
            return true;
        }
        boolean monitor = (cursorUpdateMode & InputConnection.CURSOR_UPDATE_MONITOR) != 0;
        boolean immediate = (cursorUpdateMode & InputConnection.CURSOR_UPDATE_IMMEDIATE) != 0;
        // MONITOR habilita; solo mode == 0 (o End/detach/close) lo apaga.
        // IMMEDIATE no desactiva un monitor ya concedido.
        if (monitor) {
            monitorEnabled = true;
            // Estado inicial: selección forzada + un cursor anchor.
            resetImeEditorStateTracking();
            publishImeEditorState(true, true);
        } else if (immediate) {
            resetImeEditorStateTracking();
            publishImeEditorState(false, true);
        }
        return true;
    }

    // ------------------------------------------------------------------
    // Helpers internos.
    // ------------------------------------------------------------------

    private boolean beginMutation() {
        if (closed || detached || applyingServerSnapshot) {
            return false;
        }
        if (mutationDepth > 0) {
            return false;
        }
        mutationDepth = 1;
        return true;
    }

    private boolean hasActiveComposition() {
        Editable editable = getEditable();
        if (editable == null) {
            return false;
        }
        int start = BaseInputConnection.getComposingSpanStart(editable);
        int end = BaseInputConnection.getComposingSpanEnd(editable);
        return start >= 0 && end > start;
    }

    private static boolean isTextFieldEnterAction(int action) {
        return action == EditorInfo.IME_ACTION_NONE
                || action == EditorInfo.IME_ACTION_DONE
                || action == EditorInfo.IME_ACTION_NEXT;
    }

    private void endMutation() {
        mutationDepth = 0;
    }

    // ------------------------------------------------------------------
    // Notificación de estado al IME (updateSelection / cursor anchor).
    // ------------------------------------------------------------------

    private void publishImeEditorState() {
        publishImeEditorState(false, false);
    }

    /**
     * Relee el estado final del {@code Editable} y notifica al IME.
     *
     * <p>{@code updateSelection} se emite cuando cambia la tupla (selección
     * ordenada + composición) y, si {@code forceSelection}, una vez más. El
     * cursor anchor solo se emite con MONITOR habilitado o
     * {@code forceCursorAnchor}, con dedupe de su propia selección.
     *
     * <p>{@code notifyingIme} corta la reentrancia: una notificación anidada
     * solo marca {@code pendingImeState} y el bucle exterior la consume como
     * máximo una vez (dos pasadas), sin bucles infinitos.
     */
    private void publishImeEditorState(boolean forceSelection, boolean forceCursorAnchor) {
        if (closed || detached) {
            return;
        }
        if (!activity.isSessionCurrent(session)) {
            return;
        }
        if (notifyingIme) {
            pendingImeState = true;
            return;
        }
        int passes = 0;
        do {
            pendingImeState = false;
            notifyingIme = true;
            try {
                notifyImeEditorState(forceSelection, forceCursorAnchor);
            } finally {
                notifyingIme = false;
            }
            passes++;
        } while (pendingImeState && passes < 2);
        pendingImeState = false;
    }

    private void notifyImeEditorState(boolean forceSelection, boolean forceCursorAnchor) {
        Editable editable = getEditable();
        if (editable == null) {
            return;
        }
        int length = editable.length();
        int selStart = Selection.getSelectionStart(editable);
        int selEnd = Selection.getSelectionEnd(editable);
        if (selStart < 0 || selEnd < 0 || selStart > length || selEnd > length) {
            // Estado no representable: falla cerrado en vez de inventar índices.
            return;
        }
        int orderedStart = Math.min(selStart, selEnd);
        int orderedEnd = Math.max(selStart, selEnd);
        int compStart = BaseInputConnection.getComposingSpanStart(editable);
        int compEnd = BaseInputConnection.getComposingSpanEnd(editable);
        if (compStart < 0 || compEnd <= compStart || compEnd > length) {
            // Composición ausente/vacía/fuera de rango: -1/-1.
            compStart = NO_COMPOSING;
            compEnd = NO_COMPOSING;
        }
        boolean selectionChanged = forceSelection
                || !hasLastEditorState
                || lastSelStart != orderedStart
                || lastSelEnd != orderedEnd
                || lastCompStart != compStart
                || lastCompEnd != compEnd;
        if (selectionChanged && activity.updateSelection(
                view, orderedStart, orderedEnd, compStart, compEnd)) {
            hasLastEditorState = true;
            lastSelStart = orderedStart;
            lastSelEnd = orderedEnd;
            lastCompStart = compStart;
            lastCompEnd = compEnd;
        }
        if (!monitorEnabled && !forceCursorAnchor) {
            return;
        }
        boolean anchorChanged = forceCursorAnchor
                || !hasLastAnchorSelection
                || lastAnchorSelStart != orderedStart
                || lastAnchorSelEnd != orderedEnd;
        if (!anchorChanged) {
            return;
        }
        // El intento se registra aunque el Builder/la plataforma lo rechacen:
        // el estado es determinista y no se reintenta en bucle.
        hasLastAnchorSelection = true;
        lastAnchorSelStart = orderedStart;
        lastAnchorSelEnd = orderedEnd;
        CursorAnchorInfo info = buildSelectionCursorAnchorInfo(
                editable, orderedStart, orderedEnd);
        if (info != null) {
            activity.updateCursorAnchorInfo(view, info);
        }
    }

    /**
     * {@link CursorAnchorInfo} mínimo y veraz: SOLO selección ordenada. Sin
     * composición, matriz, insertion marker, bounds de caracteres/editor ni
     * contenido. Devuelve {@code null} si los índices no son fronteras UTF-16
     * válidas o si el Builder los rechaza.
     */
    private static CursorAnchorInfo buildSelectionCursorAnchorInfo(
            Editable editable, int selStart, int selEnd) {
        int length = editable.length();
        if (selStart < 0 || selEnd < 0 || selStart > length || selEnd > length) {
            return null;
        }
        int start = Math.min(selStart, selEnd);
        int end = Math.max(selStart, selEnd);
        if (!isUtf16Boundary(editable, start) || !isUtf16Boundary(editable, end)) {
            return null;
        }
        try {
            CursorAnchorInfo.Builder builder = new CursorAnchorInfo.Builder();
            builder.setSelectionRange(start, end);
            return builder.build();
        } catch (RuntimeException error) {
            return null;
        }
    }

    private static boolean isUtf16Boundary(CharSequence text, int index) {
        if (index < 0 || index > text.length()) {
            return false;
        }
        if (index == 0 || index == text.length()) {
            return true;
        }
        return !(Character.isLowSurrogate(text.charAt(index))
                && Character.isHighSurrogate(text.charAt(index - 1)));
    }

    private void resetImeEditorStateTracking() {
        hasLastEditorState = false;
        lastSelStart = 0;
        lastSelEnd = 0;
        lastCompStart = NO_COMPOSING;
        lastCompEnd = NO_COMPOSING;
        hasLastAnchorSelection = false;
        lastAnchorSelStart = 0;
        lastAnchorSelEnd = 0;
        pendingImeState = false;
    }

    private void publishFromEditable(
            int kind, String argument, int a, int b) {
        if (closed || detached || applyingServerSnapshot) {
            return;
        }
        if (!activity.isSessionCurrent(session)) {
            return;
        }
        if (kind == ImeNativeActivity.CMD_SET_COMPOSING_TEXT
                || kind == ImeNativeActivity.CMD_SET_COMPOSING_REGION
                || kind == ImeNativeActivity.CMD_COMMIT_TEXT
                || kind == ImeNativeActivity.CMD_DELETE_SURROUNDING_UTF16
                || kind == ImeNativeActivity.CMD_DELETE_SURROUNDING_CODE_POINTS) {
            view.clearEditorActionEcho();
        }
        Shadow shadow = readShadow();
        if (shadow == null) {
            // Nunca descartar en silencio: la Activity emite kind 10 y
            // invalida la sesión para resync.
            activity.onUnpublishableShadow(session);
            return;
        }
        activity.publishTextInputCommand(
                session,
                kind,
                argument,
                a,
                b,
                shadow.text,
                shadow.anchor,
                shadow.caret,
                shadow.composingStart,
                shadow.composingEnd);
    }

    /**
     * Lee el estado resultante de {@code super}. Devuelve {@code null} si el
     * editable no existe, es demasiado grande o sus índices/spans no son
     * coherentes: en ese caso NO se publica ni se corrige en silencio.
     */
    private Shadow readShadow() {
        Editable editable = getEditable();
        if (editable == null) {
            return null;
        }
        if (editable.length() > ImeNativeActivity.MAX_TEXT_BYTES) {
            return null;
        }
        String text = editable.toString();
        int anchor = Selection.getSelectionStart(editable);
        int caret = Selection.getSelectionEnd(editable);
        int composingStart = BaseInputConnection.getComposingSpanStart(editable);
        int composingEnd = BaseInputConnection.getComposingSpanEnd(editable);
        if (!ImeNativeActivity.EditorSnapshot.isValidShadow(
                text, anchor, caret, composingStart, composingEnd)) {
            return null;
        }
        return new Shadow(text, anchor, caret, composingStart, composingEnd);
    }

    private static int clamp(int value, int min, int max) {
        if (value < min) {
            return min;
        }
        if (value > max) {
            return max;
        }
        return value;
    }

    private static final class Shadow {
        final String text;
        final int anchor;
        final int caret;
        final int composingStart;
        final int composingEnd;

        Shadow(String text, int anchor, int caret, int composingStart, int composingEnd) {
            this.text = text;
            this.anchor = anchor;
            this.caret = caret;
            this.composingStart = composingStart;
            this.composingEnd = composingEnd;
        }
    }
}
