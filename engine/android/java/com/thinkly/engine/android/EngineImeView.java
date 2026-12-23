package com.thinkly.engine.android;

import android.content.Context;
import android.os.SystemClock;
import android.util.Log;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;

/**
 * Vista 1x1 transparente que sirve el {@code InputConnection} del motor.
 *
 * <p>NO es un {@code EditText}: no pinta, no intercepta toques (no es
 * clicable), no participa en accesibilidad ni autofill, no tiene padding y no
 * altera la {@code NativeContentView} de {@link ImeNativeActivity}. Su único
 * fin es ser el objetivo de foco/IME cuando Rust pide mostrar el teclado.
 *
 * <p><b>Foco:</b> nace NO focusable. {@link #showImeBestEffort()} lo hace
 * focusable y pide foco; {@link #hideImeBestEffort()} lo devuelve (best-effort)
 * a la vista nativa. Así la vista no puede robar foco espontáneamente.
 *
 * <p><b>Teclado hardware:</b> si el IME está visible y esta vista tiene foco,
 * el despacho normal de la ventana llega aquí. {@link #dispatchKeyEvent}
 * delega UNA vez en {@code View.super}; Enter con composición single-line se
 * confirma y despacha como acción de editor antes de llegar a la
 * {@code NativeContentView}. Los demás eventos se delegan UNA vez a esa vista.
 * No se vuelve a llamar a {@code super.dispatchKeyEvent} con el mismo evento.
 */
final class EngineImeView extends View {

    private static final String LOG_TAG = "EngineIme";

    private final ImeNativeActivity activity;
    private View nativeContentView;
    private EngineInputConnection connection;
    private boolean keyDispatchGuard;
    /** Pareja down/up del Enter físico convertido en acción de editor. */
    private long composingEnterDownTime = -1L;
    private int composingEnterAction = Integer.MIN_VALUE;
    private int editorActionEcho = Integer.MIN_VALUE;
    private long editorActionEchoExpiresAt;
    private boolean showPosted;
    /**
     * Sesión para la que ya se pidió {@code restartInput}; {@code 0} = ninguna.
     * Evita reiniciar el input en cada show de la misma sesión.
     */
    private long lastRestartedSession;
    /** Atributos vigentes del último {@code EditorInfo} entregado al IME. */
    private int lastInputType = Integer.MIN_VALUE;
    private int lastImeOptions = Integer.MIN_VALUE;
    /** Atributos de un {@code restartInput} todavía no confirmado. */
    private int pendingInputType = Integer.MIN_VALUE;
    private int pendingImeOptions = Integer.MIN_VALUE;

    private final Runnable showRunnable = new Runnable() {
        @Override
        public void run() {
            showPosted = false;
            if (!activity.shouldShowIme() || !isAttachedToWindow()) {
                return;
            }
            InputMethodManager imm = (InputMethodManager) getContext()
                    .getSystemService(Context.INPUT_METHOD_SERVICE);
            if (imm != null) {
                // Contingencia acotada: un `restartInput` por sesión para que
                // la plataforma vuelva a pedir `onCreateInputConnection` y
                // refresque `EditorInfo`. Sin SHOW_FORCED y sin reintentos.
                restartInputOncePerSession(imm);
                imm.showSoftInput(EngineImeView.this, 0);
            }
        }
    };

    EngineImeView(ImeNativeActivity activity) {
        super(activity);
        this.activity = activity;

        setFocusable(false);
        setFocusableInTouchMode(false);
        setClickable(false);
        setLongClickable(false);
        setBackground(null);
        setPadding(0, 0, 0, 0);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        setImportantForAutofill(IMPORTANT_FOR_AUTOFILL_NO);
        setContentDescription(null);
        setSoundEffectsEnabled(false);
        setHapticFeedbackEnabled(false);
        setSaveEnabled(false);
    }

    void setNativeContentView(View nativeContentView) {
        this.nativeContentView = nativeContentView;
    }

    boolean hasPendingComposingEnter() {
        return composingEnterDownTime != -1L;
    }

    boolean matchesPendingComposingEnter(long downTime) {
        return composingEnterDownTime == downTime;
    }

    void setPendingComposingEnter(long downTime, int action) {
        composingEnterDownTime = downTime;
        composingEnterAction = action;
    }

    void clearPendingComposingEnter() {
        composingEnterDownTime = -1L;
        composingEnterAction = Integer.MIN_VALUE;
    }

    boolean isPendingComposingEnterActionEcho(int action) {
        return hasPendingComposingEnter() && composingEnterAction == action;
    }

    void rememberEditorActionEcho(int action) {
        editorActionEcho = action;
        editorActionEchoExpiresAt = SystemClock.uptimeMillis() + 500L;
    }

    boolean consumeEditorActionEcho(int action) {
        if (editorActionEcho == Integer.MIN_VALUE) {
            return false;
        }
        boolean matches = action == editorActionEcho
                && SystemClock.uptimeMillis() <= editorActionEchoExpiresAt;
        clearEditorActionEcho();
        return matches;
    }

    void clearEditorActionEcho() {
        editorActionEcho = Integer.MIN_VALUE;
        editorActionEchoExpiresAt = 0L;
    }

    @Override
    public boolean onCheckIsTextEditor() {
        return activity.isBridgeReady() && activity.currentSessionId() != 0L;
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
        if (!activity.isBridgeReady() || activity.currentSessionId() == 0L) {
            return null;
        }
        ImeNativeActivity.EditorSnapshot seed = activity.currentEditorSnapshot();
        if (seed == null) {
            return null;
        }
        if (outAttrs != null) {
            activity.fillEditorInfo(outAttrs, seed);
            lastInputType = outAttrs.inputType;
            lastImeOptions = outAttrs.imeOptions;
            pendingInputType = Integer.MIN_VALUE;
            pendingImeOptions = Integer.MIN_VALUE;
        }
        EngineInputConnection newConnection =
                new EngineInputConnection(this, activity, seed);
        connection = newConnection;
        activity.onConnectionCreated(newConnection);
        return newConnection;
    }

    /**
     * Conexión que esta vista conserva y la plataforma puede seguir sirviendo.
     *
     * <p>La Activity la usa para re-asociarla tras un End+Begin sin crear otra
     * conexión. El único {@code restartInput} del puente es la contingencia
     * acotada de {@link #showRunnable} (una vez por sesión), no este rebind.
     * Devuelve {@code null} si aún no se creó ninguna o si la plataforma ya la
     * cerró.
     */
    EngineInputConnection currentConnection() {
        return connection;
    }

    /**
     * Olvida la conexión SOLO si sigue siendo la conservada por esta vista.
     *
     * <p>La invoca la Activity cuando la plataforma cierra la conexión: un
     * Begin posterior no debe revivirla. Un fin de sesión NO pasa por aquí,
     * porque esa conexión sigue siendo reutilizable.
     */
    void forgetConnection(EngineInputConnection oldConnection) {
        if (oldConnection != null && connection == oldConnection) {
            connection = null;
        }
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        if (Log.isLoggable(LOG_TAG, Log.DEBUG)) {
            Log.d(LOG_TAG, "dispatchKeyEvent keyCode=" + event.getKeyCode()
                    + " action=" + event.getAction()
                    + " repeat=" + event.getRepeatCount()
                    + " downTime=" + event.getDownTime());
        }
        if (keyDispatchGuard) {
            return super.dispatchKeyEvent(event);
        }
        keyDispatchGuard = true;
        try {
            // UNA llamada a super (listeners/onKeyDown de la vista).
            if (super.dispatchKeyEvent(event)) {
                return true;
            }
            // La tecla física entra por NativeActivity/winit, no por
            // InputConnection.sendKeyEvent. Si hay preedit single-line, usa la
            // conexión para publicar FinishComposing + la acción de Enter y
            // no reenvía el mismo down a Rust (evita doble submit).
            EngineInputConnection currentConnection = connection;
            if (currentConnection != null
                    && currentConnection.handleComposingEnterKeyEvent(event)) {
                if (Log.isLoggable(LOG_TAG, Log.DEBUG)) {
                    Log.d(LOG_TAG, "dispatchKeyEvent intercepted composing Enter");
                }
                return true;
            }
            // UNA delegación a la vista nativa capturada. Si no hay vista,
            // el routing es inválido y NO se inventa una entrega: se devuelve
            // false para que el sistema/Activity decida (p. ej. Back).
            View target = nativeContentView;
            if (target != null) {
                if (Log.isLoggable(LOG_TAG, Log.DEBUG)) {
                    Log.d(LOG_TAG, "dispatchKeyEvent delegated to NativeContentView");
                }
                return target.dispatchKeyEvent(event);
            }
            return false;
        } finally {
            keyDispatchGuard = false;
        }
    }

    /**
     * Android despachó insets nuevos. Solo avisa a Rust: no los consume ni
     * cambia el layout de esta vista.
     */
    @Override
    public WindowInsets onApplyWindowInsets(WindowInsets insets) {
        activity.onInsetsDispatched();
        return super.onApplyWindowInsets(insets);
    }

    @Override
    protected void onDetachedFromWindow() {
        // Vista reutilizada: el sentinel no debe consumir el restart de una
        // sesión futura. El id de sesión ya distingue sesiones nuevas; esto
        // cubre además el ciclo detach/attach.
        lastRestartedSession = 0L;
        lastInputType = Integer.MIN_VALUE;
        lastImeOptions = Integer.MIN_VALUE;
        pendingInputType = Integer.MIN_VALUE;
        pendingImeOptions = Integer.MIN_VALUE;
        clearPendingComposingEnter();
        clearEditorActionEcho();
        cancelPendingShow();
        if (connection != null) {
            connection.onViewDetached();
            connection = null;
        }
        super.onDetachedFromWindow();
    }

    /**
     * Pide foco y encola UNA sola petición de {@code showSoftInput}.
     * Si la vista aún no está adjunta, la petición queda posteada; no hay
     * bucles ni reintentos automáticos.
     */
    void showImeBestEffort() {
        if (!activity.shouldShowIme()) {
            return;
        }
        setFocusable(true);
        setFocusableInTouchMode(true);
        if (isAttachedToWindow()) {
            requestFocus();
        }
        postShowOnce();
    }

    /**
     * Cancela el show pendiente, oculta el IME y retira el foco de esta vista.
     * La devolución del foco a la vista nativa es best-effort: si no es
     * focusable, al menos el foco no queda en la vista IME.
     */
    void hideImeBestEffort() {
        cancelPendingShow();
        InputMethodManager imm = (InputMethodManager) getContext()
                .getSystemService(Context.INPUT_METHOD_SERVICE);
        if (imm != null && getWindowToken() != null) {
            imm.hideSoftInputFromWindow(getWindowToken(), 0);
        }
        clearFocus();
        setFocusable(false);
        setFocusableInTouchMode(false);
        View target = nativeContentView;
        if (target != null) {
            target.requestFocus();
        }
    }

    void cancelPendingShow() {
        if (showPosted) {
            removeCallbacks(showRunnable);
            showPosted = false;
        }
    }

    private void postShowOnce() {
        if (showPosted) {
            return;
        }
        showPosted = true;
        post(showRunnable);
    }

    /**
     * Refresca {@code EditorInfo} si cambió el tipo o la acción efectiva.
     *
     * <p>Se invoca al sembrar un campo y al aplicar un snapshot. Si el tipo de
     * teclado o la tecla Done/Next cambia con el IME visible, la plataforma
     * conserva el {@code EditorInfo} de la conexión anterior:
     * {@code restartInput} fuerza un {@code onCreateInputConnection} nuevo. No
     * reinicia en cada frame: solo cuando los atributos difieren del último
     * publicado/pedido.
     */
    void ensureEditorInfo(int inputType, int imeOptions) {
        if (!activity.shouldShowIme()) {
            return;
        }
        if ((inputType == lastInputType && imeOptions == lastImeOptions)
                || (inputType == pendingInputType && imeOptions == pendingImeOptions)) {
            return;
        }
        InputMethodManager imm = (InputMethodManager) getContext()
                .getSystemService(Context.INPUT_METHOD_SERVICE);
        if (imm == null) {
            return;
        }
        pendingInputType = inputType;
        pendingImeOptions = imeOptions;
        try {
            imm.restartInput(this);
        } catch (RuntimeException ignored) {
            // La vista/sesión pudo morir entre el guard y la llamada.
            pendingInputType = Integer.MIN_VALUE;
            pendingImeOptions = Integer.MIN_VALUE;
        }
    }

    /**
     * Pide {@code InputMethodManager.restartInput} como máximo una vez por
     * sesión, en el hilo UI, tras {@code requestFocus} y antes de
     * {@code showSoftInput}.
     *
     * <p>Motivo: QA runtime mostró la vista servida por el IME pero con una
     * {@code InputConnection} nula o de plataforma; entonces la plataforma no
     * vuelve a llamar a {@link #onCreateInputConnection} y
     * {@code requestCursorUpdates} cae en el fallback. {@code restartInput}
     * fuerza a IMMS a pedir una conexión nueva (la crea
     * {@link #onCreateInputConnection}, no este método) y a refrescar
     * {@code EditorInfo}.
     *
     * <p>Sin reintentos ni bucles. La sesión se marca solo si la llamada no
     * lanza; si lanza, el siguiente show de la misma sesión puede reintentar
     * (falla cerrada, sin logs de texto).
     */
    private void restartInputOncePerSession(InputMethodManager imm) {
        if (!activity.isBridgeReady()) {
            return;
        }
        long session = activity.currentSessionId();
        if (session == 0L || session == lastRestartedSession) {
            return;
        }
        try {
            imm.restartInput(this);
            lastRestartedSession = session;
        } catch (RuntimeException ignored) {
            // La vista/sesión pudo morir entre el guard y la llamada.
        }
    }
}
