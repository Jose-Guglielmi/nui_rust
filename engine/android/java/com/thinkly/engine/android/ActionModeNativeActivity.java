package com.thinkly.engine.android;

import android.annotation.TargetApi;
import android.content.ComponentCallbacks2;
import android.os.Build;
import android.os.Looper;
import android.util.Log;

/**
 * Activity que extiende {@link ImeNativeActivity} y añade un <i>action mode</i>
 * flotante de selección para el motor.
 *
 * <p>Responsabilidades:
 *
 * <ul>
 *   <li>Conservar intacta la vista nativa que crea
 *       {@link android.app.NativeActivity} (Surface, {@code AInputQueue},
 *       ciclo de vida). NO se llama a {@code setContentView} ni se añade una
 *       {@code View} propia.</li>
 *   <li>Heredar de {@link ImeNativeActivity} el puente de entrada de texto
 *       ({@link EngineImeView}, {@link EngineInputConnection} y protocolo
 *       neutral, cuyo nativo {@code nativeTextInputCommand} sigue declarado en
 *       la superclase), incluido su {@code onCreate} y su ciclo de vida.</li>
 *   <li>Poseer un {@link EngineSelectionActionMode} que extiende
 *       {@link android.view.ActionMode.Callback2} (e implementa
 *       {@link android.view.ActionMode.Callback}) y gestiona el ciclo de vida
 *       del action mode ({@code TYPE_FLOATING}).</li>
 *   <li>Exponer los métodos públicos que Rust invocará por JNI tras
 *       {@code RegisterNatives}. No se implementa JNI aquí y no se llama a
 *       {@code System.loadLibrary}.</li>
 * </ul>
 *
 * <p><b>Alcance:</b> esta Activity COMBINA los dos puentes Java del motor:
 * hereda el puente IME de {@link ImeNativeActivity} y añade el action mode de
 * selección. No crea {@code EditText} ni una vista visual superpuesta: la
 * {@link EngineImeView} heredada sigue siendo 1×1 px y no clicable. Una app
 * que solo necesite entrada de texto puede declarar {@link ImeNativeActivity};
 * para ambos puentes se declara esta Activity. Java no permite heredar de dos
 * Activities, pero aquí ya están integrados y no hay que elegir entre uno u
 * otro.
 *
 * <p><b>Hilo:</b> Rust debe invocar los métodos públicos en el hilo principal
 * de Java. Como red de seguridad, si llegan desde otro hilo se postean al
 * {@code Handler} principal y se serializan; una petición antigua queda
 * descartada por token/secuencia. La ruta normal prevista es el hilo UI.
 *
 * <p><b>Token:</b> {@code 0} está reservado y todos los métodos con token lo
 * ignoran. Un token viejo nunca actualiza ni cierra el action mode vigente.
 */
public class ActionModeNativeActivity extends ImeNativeActivity {

    private static final String TAG = "ThinklyActionMode";

    /** Etiqueta R03-B7: eventos de lifecycle observables por `logcat -s R03-B7`. */
    private static final String TAG_R03B7 = "R03-B7";

    /** El usuario pulsó una acción del menú; {@code action} lleva el bit. */
    static final int EVENT_ACTION = 1;

    /** El action mode se cerró por Back/toque fuera (no programático). */
    static final int EVENT_DISMISS = 2;

    /** {@code startActionMode} no pudo crear el action mode. */
    static final int EVENT_SHOW_FAILED = 3;

    /**
     * Controlador del action mode. Se inicializa con la Activity para que una
     * llamada JNI temprana (antes de {@code onCreate}) no encuentre {@code
     * null}; el constructor del controlador solo guarda referencias y crea el
     * {@code Handler} principal, sin tocar la UI.
     */
    private final EngineSelectionActionMode selectionActionMode =
            new EngineSelectionActionMode(this);

    /**
     * ÚNICO callback nativo PROPIO del action mode. Además, el puente IME
     * conserva el nativo estático declarado en {@link ImeNativeActivity}, que
     * Rust resuelve por jerarquía.
     *
     * <p>Descriptor JNI: {@code (JII)V}. Es un método de INSTANCIA (no
     * {@code static}) y se registra con {@code RegisterNatives} sobre
     * {@code com/thinkly/engine/android/ActionModeNativeActivity}.
     *
     * @param token token de la petición que originó el evento
     * @param event {@link #EVENT_ACTION}, {@link #EVENT_DISMISS} o
     *              {@link #EVENT_SHOW_FAILED}
     * @param action bit de acción para {@link #EVENT_ACTION}; {@code 0} en el
     *               resto de eventos
     */
    private native void nativeSelectionActionMode(long token, int event, int action);

    /**
     * Activa o desactiva el puente de eventos nativos.
     *
     * <p>{@code enabled == 1} marca el puente como registrado. Cualquier otro
     * valor lo desactiva, cierra el action mode vigente y suprime sus
     * callbacks (sin notificar {@code Dismiss}). Rust debe llamar a este método
     * después de {@code RegisterNatives} y antes de esperar eventos.
     */
    public void enableSelectionActionMode(int enabled) {
        selectionActionMode.enable(enabled);
    }

    /**
     * Muestra o reutiliza el action mode flotante para {@code token}.
     *
     * <p>Si el token es el vigente, actualiza máscara/rect. Si es distinto,
     * finaliza el anterior sin notificar {@code Dismiss} y arranca el nuevo.
     * Si {@code actions} no contiene ningún bit válido, cierra el vigente sin
     * arrancar un menú vacío.
     *
     * @param token identificador opaco distinto de {@code 0}
     * @param x posición lógica X (se multiplica por {@code density})
     * @param y posición lógica Y (se multiplica por {@code density})
     * @param width ancho lógico (mínimo 1)
     * @param height alto lógico (mínimo 1)
     * @param actions máscara de bits Copy=1, Cut=2, Paste=4, SelectAll=8
     */
    public void showSelectionActionMode(
            long token,
            float x,
            float y,
            float width,
            float height,
            int actions) {
        selectionActionMode.show(token, x, y, width, height, actions);
    }

    /**
     * Actualiza máscara y rect del action mode SOLO si {@code token} sigue
     * vigente. Un token viejo se ignora. No crea un action mode nuevo; para
     * eso está {@link #showSelectionActionMode}.
     */
    public void updateSelectionActionMode(
            long token,
            float x,
            float y,
            float width,
            float height,
            int actions) {
        selectionActionMode.update(token, x, y, width, height, actions);
    }

    /**
     * Cierra el action mode si {@code token} es el vigente. Es un cierre
     * programático: no notifica {@code Dismiss}. Un token viejo se ignora.
     */
    public void hideSelectionActionMode(long token) {
        selectionActionMode.hide(token);
    }

    /**
     * Invoca el callback nativo desde el hilo UI. Devuelve {@code false} si el
     * nativo no está disponible o falla; el controlador desactiva el puente
     * para no repetir el fallo.
     */
    boolean dispatchSelectionAction(long token, int event, int action) {
        if (!isUiThread()) {
            return false;
        }
        try {
            nativeSelectionActionMode(token, event, action);
            return true;
        } catch (UnsatisfiedLinkError | RuntimeException error) {
            Log.w(TAG, "fallo al invocar nativeSelectionActionMode", error);
            return false;
        }
    }

    static boolean isUiThread() {
        Looper main = Looper.getMainLooper();
        return main != null && Looper.myLooper() == main;
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        // El foco de ventana se registra para distinguir un cierre TRANSITORIO
        // del framework (el IME puede quitarlo al abrirse) de un Dismiss real
        // del usuario. Perder foco NO cierra la selección: si el framework
        // destruye el action mode, su cierre se clasifica en el siguiente turno
        // del hilo UI y, al recuperar foco, se recrea directamente en Java con
        // el mismo token. Solo Back/toque fuera con foco, `onPause`, `onStop`,
        // la salida del usuario (`onUserLeaveHint`), la UI oculta
        // (`TRIM_MEMORY_UI_HIDDEN`) o destroy cierran de verdad.
        if (hasFocus) {
            selectionActionMode.onWindowFocusGained();
        } else {
            selectionActionMode.onWindowFocusLost();
        }
        super.onWindowFocusChanged(hasFocus);
    }

    @Override
    protected void onPause() {
        // R03-B7: solo se registra el evento; el comportamiento no cambia.
        Log.i(TAG_R03B7, "onPause");
        // Pausa REAL: marca paused, invalida peticiones pendientes, cierra el
        // action mode y emite como máximo un Dismiss para que Rust limpie la
        // sesión.
        selectionActionMode.onActivityPaused();
        super.onPause();
    }

    @Override
    protected void onUserLeaveHint() {
        // Home/Recents/otra app: el usuario sale de la Activity. Se pide el
        // cierre del action mode ANTES de depender de onPause/onStop; el
        // controlador aplica la misma transición fail-closed e idempotente, de
        // modo que un onPause/onStop posterior no duplica el Dismiss.
        selectionActionMode.onActivityLeaving();
        super.onUserLeaveHint();
    }

    @Override
    protected void onStop() {
        // R03-B7: solo se registra el evento; el comportamiento no cambia.
        Log.i(TAG_R03B7, "onStop");
        // Background/Recents: onStop es la señal de "ya no está en primer
        // plano". El controlador aplica el mismo cierre fail-closed que
        // onPause y es idempotente: si onPause ya cerró y emitió su Dismiss, no
        // repite el evento ni resucita el action mode; además marca la
        // Activity como no reanudada hasta el próximo onResume, de modo que una
        // clasificación diferida no pueda recrear el menú en segundo plano.
        selectionActionMode.onActivityStopped();
        super.onStop();
    }

    @Override
    public void onTrimMemory(int level) {
        super.onTrimMemory(level);
        if (level >= ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN) {
            // Red de seguridad cuando onPause/onStop no se entregan
            // (multiventana, OEM): TRIM_MEMORY_UI_HIDDEN y niveles posteriores
            // implican que la UI ya no es visible. Idempotente con el resto de
            // cierres de foreground; no usa heurísticas de foco.
            selectionActionMode.onUiHidden();
        }
    }

    @Override
    protected void onResume() {
        // Limpia `paused`, marca reanudado y refresca el foco; no resucita la
        // sesión cerrada en onPause/onStop.
        super.onResume();
        selectionActionMode.onActivityResumed();
    }

    /**
     * Callback de API 29+ que sí se entrega al entrar/salir de la Activity
     * superior (p. ej. Recents) aunque no haya {@code onPause}/{@code onStop}.
     * En API &lt; 29 nunca se invoca: el presenter mantiene {@code topResumed}
     * en {@code true} por defecto.
     */
    @TargetApi(Build.VERSION_CODES.Q)
    @Override
    public void onTopResumedActivityChanged(boolean isTopResumedActivity) {
        super.onTopResumedActivityChanged(isTopResumedActivity);
        selectionActionMode.onTopResumedChanged(isTopResumedActivity);
    }

    @Override
    protected void onDestroy() {
        // R03-B7: solo se registra el evento; el comportamiento no cambia.
        Log.i(TAG_R03B7, "onDestroy");
        // destroy() marca destroyed antes de cerrar: ningún callback tardío
        // del action mode puede invocar al nativo.
        try {
            selectionActionMode.destroy();
        } finally {
            super.onDestroy();
        }
    }
}
