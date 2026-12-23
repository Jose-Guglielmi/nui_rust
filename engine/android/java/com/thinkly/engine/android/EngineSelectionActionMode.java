package com.thinkly.engine.android;

import android.graphics.Rect;
import android.os.Handler;
import android.os.Looper;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.ActionMode;
import android.view.Menu;
import android.view.MenuItem;
import android.view.View;

import java.util.concurrent.atomic.AtomicLong;

/**
 * Controlador del action mode flotante de selección del motor.
 *
 * <p>Extiende {@link ActionMode.Callback2} (clase abstracta del framework que
 * añade el callback {@code onGetContentRect}) y se pasa a
 * {@code Activity.startActionMode(callback, int)} de la Activity con
 * {@link ActionMode#TYPE_FLOATING}.
 *
 * <p><b>Coordenadas:</b> Rust envía un rect LÓGICO. Se multiplica únicamente
 * por {@code Resources.getDisplayMetrics().density} (nunca por
 * {@code scaledDensity}/escala de fuente), se sanean NaN/infinitos y anchos o
 * altos menores que 1, y se recorta a los límites razonables del decor. El
 * rect resultante está en píxeles de ventana/decor, que es lo que espera
 * {@link ActionMode.Callback2#onGetContentRect}.
 *
 * <p><b>Hilos:</b> todos los métodos públicos del controlador se ejecutan en
 * el hilo UI. Si una llamada llega desde otro hilo se postea al
 * {@code Handler} principal con un número de secuencia; una petición antigua
 * que llegue después de una más nueva se descarta. En {@link #destroy()} se
 * eliminan los callbacks pendientes para no retener la Activity.
 *
 * <p><b>Ciclo de vida:</b> solo un cierre real del usuario emite
 * {@code Dismiss}. Una acción de menú emite {@code Action} una vez y después
 * finaliza. {@code hide}, desactivar el puente, un re-show con otro token o la
 * destrucción final de la Activity cierran de forma programática y NO emiten
 * {@code Dismiss}. La pérdida transitoria de foco de ventana (p. ej. al abrir
 * el IME) NO cierra la sesión: si el framework destruye el {@code ActionMode}
 * flotante, el cierre se clasifica de forma diferida en el siguiente turno del
 * hilo UI. El foco capturado al cerrar es autoritativo: si el cierre ocurrió
 * sin foco se conservan token/rect/mask como cierre transitorio y, al
 * recuperarlo, se recrea DIRECTAMENTE en Java con el mismo token (un intento
 * por token/cierre, sin pasar por Rust). Si había foco, el cierre no solicitado
 * es un Dismiss de usuario aunque el foco se pierda antes del runnable.
 * {@code onPause}, {@code onStop}, la salida del usuario
 * ({@code onUserLeaveHint}) y la UI oculta ({@code TRIM_MEMORY_UI_HIDDEN})
 * cierran de verdad, finalizan TODOS los modos rastreados y emiten como máximo
 * un único {@code Dismiss} para que Rust limpie la sesión; esas transiciones son
 * idempotentes entre sí. Además, la recreación en Java exige un flag explícito
 * {@code resumed} (verdadero solo entre {@code onResume} y
 * {@code onPause}/{@code onStop}/{@code destroy}), de modo que ningún cierre
 * clasificado tarde puede resucitar el action mode tras Recents o background.
 */
final class EngineSelectionActionMode extends ActionMode.Callback2 {

    private static final String TAG = "ThinklyActionMode";

    // IDs de menú = bits de la máscara del protocolo.
    static final int ACTION_COPY = 1;
    static final int ACTION_CUT = 2;
    static final int ACTION_PASTE = 4;
    static final int ACTION_SELECT_ALL = 8;

    private static final int ACTION_MASK =
            ACTION_COPY | ACTION_CUT | ACTION_PASTE | ACTION_SELECT_ALL;

    /**
     * Título de Seleccionar todo sin recurso XML. {@code android.R.string.copy},
     * {@code cut} y {@code paste} son públicos; no se asume que
     * {@code android.R.string.selectAll} lo sea. Se usa texto en español para
     * acompañar el resto del menú de la app.
     */
    private static final String SELECT_ALL_TITLE = "Seleccionar todo";

    /** Cota de respaldo si el display/decor aún no tiene tamaño. */
    private static final int MAX_FALLBACK_PX = 1_000_000;

    private final ActionModeNativeActivity activity;
    private final Handler mainHandler;
    private final Rect contentRectPx = new Rect();
    private final AtomicLong requestSerial = new AtomicLong();

    /** Se escribe antes de cerrar; suprime todos los callbacks nativos. */
    private volatile boolean destroyed;

    /** Solo se consulta/modifica en el hilo UI. */
    private boolean bridgeRegistered;
    private long appliedSerial;
    private long currentToken;
    private int currentActions;
    private ActionMode actionMode;

    /**
     * Referencia independiente al último {@code ActionMode} no nulo que
     * arrancó este controlador (devuelto por {@code startActionMode}) o que el
     * framework creó ({@code onCreateActionMode}). Sirve para cerrar un modo
     * que ya no es {@code actionMode} (callback perdido, arranque cancelado o
     * reemplazo) y que, sin esta referencia, quedaría visible mientras la
     * Activity entra en segundo plano.
     *
     * <p>Invariante: no se olvida ninguna referencia sin intentar antes
     * {@code finish()}. Solo se limpia tras un intento sin excepción o cuando
     * llega {@code onDestroyActionMode}. Solo se usa en el hilo UI.
     */
    private ActionMode lastStartedMode;
    private boolean suppressDismiss;
    private boolean starting;
    private boolean actionDispatched;
    private boolean finishingSuppressed;

    /**
     * {@code true} entre {@code onPause}/{@code onStop} y {@code onResume}.
     * Solo se consulta/modifica en el hilo UI.
     */
    private boolean paused;

    /**
     * Evidencia explícita de reanudación: {@code true} SOLO entre
     * {@code onResume} y el siguiente {@code onPause}, {@code onStop} o
     * {@code destroy}. Arranca en {@code false}: antes del primer
     * {@code onResume} no hay reanudación demostrada.
     *
     * <p>No es redundante con {@link #paused}: la recreación en Java de un
     * cierre transitorio exige REANUDADO además de primer plano y foco, de modo
     * que un cierre clasificado tarde no pueda resucitar el action mode tras
     * Recents/background. Solo se consulta/modifica en el hilo UI.
     */
    private boolean resumed;

    /**
     * Evidencia de "Activity superior reanudada" (API 29+,
     * {@code onTopResumedActivityChanged}). Arranca en {@code true} para que en
     * API &lt; 29 el comportamiento sea idéntico a R1b: el callback no se
     * invoca y este flag nunca cambia. Solo se consulta/modifica en el hilo UI.
     */
    private boolean topResumed = true;

    /**
     * Último token para el que Java ya emitió (o intentó emitir) un
     * {@code Dismiss}. Un {@code show} del mismo token que llegue mientras la
     * Activity sigue pausada ya recibió su cierre; no se le añade un
     * {@code ShowFailed} duplicado.
     */
    private long dismissedToken;

    /**
     * Generación del estado de sesión. Se incrementa al adoptar una sesión
     * nueva y al resetearla; un callback diferido con otra generación no puede
     * tocar la sesión actual (en particular, el cierre diferido de token1
     * nunca cierra token2).
     */
    private long stateGeneration;

    /** Cierre de {@code ActionMode} pendiente de clasificar al siguiente turno. */
    private boolean destroyPending;
    private long destroyPendingSequence;
    private long destroyPendingToken;
    private long destroyPendingGeneration;
    private boolean destroyPendingProgrammatic;
    private boolean destroyPendingFocusedAtClose;

    /**
     * Cierre transitorio conservado para una recreación one-shot en Java. Solo
     * se marca cuando el cierre ocurrió sin foco; token/rect/mask permanecen.
     */
    private boolean transientClosed;
    private long transientToken;
    private boolean transientRecreateAllowed;

    /**
     * Token para el que ya se consumió el único intento de recreación. Si ese
     * mismo token vuelve a cerrarse de forma transitoria, se falla cerrado con
     * un {@code Dismiss} en lugar de recrear en bucle.
     */
    private long transientRecreateAttemptedToken;

    /**
     * Último estado de foco de ventana. Se inicializa en {@code true} para no
     * clasificar como transitorio un cierre de usuario anterior al primer
     * callback de foco. Perder foco solo se registra: nunca finaliza el modo.
     */
    private boolean windowFocused = true;

    EngineSelectionActionMode(ActionModeNativeActivity activity) {
        this.activity = activity;
        Looper main = Looper.getMainLooper();
        this.mainHandler = main == null ? null : new Handler(main);
    }

    // ------------------------------------------------------------------
    // Entradas públicas (JNI); pueden llegar desde cualquier hilo.
    // ------------------------------------------------------------------

    void enable(final int enabled) {
        final long serial = allocateSerial();
        runOnMain(serial, new Runnable() {
            @Override
            public void run() {
                if (enabled == 1) {
                    bridgeRegistered = true;
                    return;
                }
                // Desactivar cierra el modo vigente y suprime su callback.
                bridgeRegistered = false;
                finishCurrentSuppressed();
            }
        });
    }

    void show(
            final long token,
            final float x,
            final float y,
            final float width,
            final float height,
            final int actions) {
        if (token == 0L) {
            return;
        }
        final long serial = allocateSerial();
        runOnMain(serial, new Runnable() {
            @Override
            public void run() {
                applyShow(serial, token, x, y, width, height, actions);
            }
        });
    }

    void update(
            final long token,
            final float x,
            final float y,
            final float width,
            final float height,
            final int actions) {
        if (token == 0L) {
            return;
        }
        final long serial = allocateSerial();
        runOnMain(serial, new Runnable() {
            @Override
            public void run() {
                applyUpdate(token, x, y, width, height, actions);
            }
        });
    }

    void hide(final long token) {
        if (token == 0L) {
            return;
        }
        final long serial = allocateSerial();
        runOnMain(serial, new Runnable() {
            @Override
            public void run() {
                if (token != currentToken) {
                    return;
                }
                finishCurrentSuppressed();
            }
        });
    }

    /**
     * Cierre REAL por pausa de la Activity. Reutiliza la transición común de
     * salida de primer plano: marca no reanudado/pausado, invalida las
     * peticiones encoladas y cualquier clasificación diferida pendiente, cierra
     * TODOS los modos rastreados, resetea token/rect/mask y emite como máximo
     * un {@code Dismiss} para que Rust limpie la sesión. {@code onResume} no
     * resucita la sesión. Idempotente con {@code onStop}, {@code onUserLeaveHint}
     * y {@code TRIM_MEMORY_UI_HIDDEN}: no repite el evento.
     */
    void onActivityPaused() {
        leaveForeground();
    }

    /**
     * Activity detenida ({@code onStop}): ya no está en primer plano aunque
     * {@code onPause} no se haya observado (o se haya observado antes). Aplica
     * la MISMA transición fail-closed e idempotente que {@link
     * #onActivityPaused()} mediante {@link #leaveForeground()}, de modo que la
     * cadena {@code onPause}+{@code onStop} emite exactamente un
     * {@code Dismiss} y conserva el dedup de {@code ShowFailed}.
     */
    void onActivityStopped() {
        leaveForeground();
    }

    /**
     * El usuario está saliendo de la Activity por su propia elección
     * ({@code onUserLeaveHint}: Home, Recents, otra app...). Se aplica la
     * transición de salida de primer plano ANTES de depender de
     * {@code onPause}/{@code onStop}, para cerrar el action mode lo antes
     * posible. Idempotente con los demás cierres de ciclo de vida.
     */
    void onActivityLeaving() {
        leaveForeground();
    }

    /**
     * La UI ya no es visible ({@code onTrimMemory(TRIM_MEMORY_UI_HIDDEN)}).
     * Sirve de red de seguridad cuando {@code onPause}/{@code onStop} no se
     * entregaron (multiventana, OEM): misma transición e idempotencia, sin
     * doble {@code Dismiss} ni heurísticas de foco.
     */
    void onUiHidden() {
        leaveForeground();
    }

    /**
     * Transición común de salida de primer plano, compartida por
     * {@link #onActivityPaused()}, {@link #onActivityStopped()},
     * {@link #onActivityLeaving()} y {@link #onUiHidden()}.
     *
     * <p>Marca {@code resumed = false} y {@code paused = true}, invalida
     * peticiones secuenciadas y clasificaciones diferidas, limpia el cierre
     * pendiente/transitorio y llama a {@link #closeFromLifecycle()}. Este último
     * exige que no quede token, {@code actionMode} ni {@code lastStartedMode},
     * así que una segunda invocación (onPause + onStop + user leave + trim) no
     * emite un segundo {@code Dismiss}. El flag de reanudación lo restablece
     * solo {@link #onActivityResumed()}.
     */
    private void leaveForeground() {
        if (destroyed) {
            return;
        }
        resumed = false;
        paused = true;
        windowFocused = false;
        // Un show/update/hide encolado antes de la salida tiene un serial <=
        // este y no se aplicará ni siquiera tras onResume. También invalida el
        // cierre diferido pendiente.
        appliedSerial = allocateSerial();
        stateGeneration++;
        clearPendingDestroy();
        clearTransient();
        closeFromLifecycle();
    }

    /**
     * Reanuda la Activity tras una pausa o un stop. Marca {@code resumed} y
     * limpia {@code paused}, refrescando {@code windowFocused} desde la
     * Activity, sin resucitar nada: la sesión ya se cerró y reseteó en
     * {@link #onActivityPaused()}/{@link #onActivityStopped()}. Un
     * {@code show} explícito posterior vuelve a abrir con normalidad.
     *
     * <p>Aquí NO se recrea el action mode: {@code onPause}/{@code onStop}
     * limpiaron el cierre pendiente y el transitorio, así que no hay contrato
     * vigente que recrear. La única vía de recreación sigue siendo
     * {@link #attemptTransientRecreate()} con un cierre transitorio vigente, la
     * Activity reanudada y foco de ventana.
     *
     * <p>Antes de marcar {@code resumed}, si no hay token vigente pero queda un
     * {@link #lastStartedMode} rastreado (un cierre anterior falló), se
     * reintenta {@link #closeAllModesForLifecycle()} sin emitir eventos. Nunca
     * se cierra un modo legítimo de una sesión con token vigente.
     *
     * <p>{@code topResumed} no se toca aquí: lo gobierna exclusivamente
     * {@code onTopResumedActivityChanged} (API 29+) y su valor por defecto
     * {@code true} cubre API &lt; 29. Una Activity reanudada pero no superior
     * (multiventana) no habilita el menú.
     */
    void onActivityResumed() {
        if (destroyed) {
            return;
        }
        // Fix aprobado: ANTES de marcar reanudado se reintenta el cierre de un
        // modo huérfano que no pudo finalizarse en la salida de foreground.
        // Solo sin token vigente: nunca se cierra un action mode legítimo de
        // una sesión viva.
        if (currentToken == 0L && lastStartedMode != null) {
            closeAllModesForLifecycle();
            if (actionMode == null && lastStartedMode == null) {
                // Ya no queda nada rastreado: se limpia la supresión usada por
                // el intento, el cierre pendiente que pudo dejar el callback y
                // el estado residual de modo, sin tocar el dedup de
                // dismissedToken.
                clearPendingDestroy();
                clearTransient();
                resetModeState();
            } else {
                // El finish del huérfano volvió a fallar: se conserva la
                // referencia para el siguiente cierre y se limpia la supresión
                // del intento.
                suppressDismiss = false;
            }
        }
        resumed = true;
        paused = false;
        windowFocused = activity.hasWindowFocus();
    }

    /**
     * Cambio de "Activity superior reanudada" (API 29+). Es la señal que
     * entrega Recents en algunos dispositivos aunque no lleguen
     * {@code onPause}/{@code onStop}/trim.
     *
     * <p>En {@code false}: cierre NO latching de Activity. NO se tocan
     * {@code paused}/{@code resumed} (sin pausa real, la Activity sigue
     * reanudada); se invalidan peticiones y clasificaciones diferidas, se
     * cierran todos los modos con {@link #closeFromLifecycle()} y se emite el
     * {@code Dismiss} lifecycle idempotente (la sesión se resetea, así que una
     * segunda señal de salida no repite evento).
     *
     * <p>En {@code true}: solo se marca {@code topResumed}; no se recrea ni se
     * resucita ninguna sesión. Una selección nueva de Rust debe abrir un modo
     * nuevo con {@code showSelectionActionMode}.
     */
    void onTopResumedChanged(boolean isTopResumedActivity) {
        if (destroyed) {
            return;
        }
        topResumed = isTopResumedActivity;
        if (topResumed) {
            // Limpieza segura: un cierre pendiente programático (de nuestro
            // propio cierre) ya no aporta nada; uno de usuario se conserva.
            if (destroyPending && destroyPendingProgrammatic) {
                clearPendingDestroy();
            }
            clearTransient();
            return;
        }
        // NO se toca paused/resumed: el cierre es por perder el top, no por
        // pausa. Un show posterior falla cerrado por !topResumed.
        appliedSerial = allocateSerial();
        stateGeneration++;
        clearPendingDestroy();
        clearTransient();
        closeFromLifecycle();
    }

    /**
     * Pérdida de foco de ventana: puede ser transitoria (el IME o un diálogo
     * del sistema). NO cierra el action mode ni emite {@code Dismiss}; solo se
     * registra para clasificar un cierre del framework en
     * {@link #onDestroyActionMode(ActionMode)}.
     */
    void onWindowFocusLost() {
        windowFocused = false;
    }

    /**
     * Recuperación del foco de ventana. Si había un cierre pendiente que ocurrió
     * sin foco, se resuelve como transitorio AHORA (en vez de dejar que el
     * runnable diferido lo trate como Dismiss al ver el foco recuperado) y se
     * intenta una recreación directa en Java con el mismo token. Si no había
     * cierre pendiente, solo se intenta recrear un cierre transitorio ya
     * marcado.
     *
     * <p>Marcar el cierre como transitorio no recrea por sí mismo: la
     * recreación exige además la Activity reanudada ({@code onResume}), en
     * primer plano y con foco.
     */
    void onWindowFocusGained() {
        windowFocused = true;
        if (destroyed || paused) {
            return;
        }
        if (destroyPending && !destroyPendingProgrammatic
                && !destroyPendingFocusedAtClose) {
            long token = destroyPendingToken;
            clearPendingDestroy();
            markTransientClose(token);
        }
        attemptTransientRecreate();
    }

    /**
     * Cierre definitivo de la Activity. Es idempotente. {@code destroyed} se
     * marca antes de finalizar el action mode, de modo que un callback
     * {@code onDestroyActionMode} tardío no invoca al nativo. Deja también
     * {@code resumed} y {@code paused} en el estado no reanudado, para que
     * ningún cierre transitorio pueda recrear el menú. No emite
     * {@code Dismiss}: el puente se desactiva antes de cerrar.
     */
    void destroy() {
        if (destroyed) {
            return;
        }
        destroyed = true;
        bridgeRegistered = false;
        resumed = false;
        paused = true;
        stateGeneration++;
        clearPendingDestroy();
        clearTransient();
        if (mainHandler != null) {
            mainHandler.removeCallbacksAndMessages(null);
        }
        suppressDismiss = true;
        finishCurrentSuppressed();
        resetSessionState();
        starting = false;
        if (mainHandler != null) {
            mainHandler.removeCallbacksAndMessages(null);
        }
    }

    // ------------------------------------------------------------------
    // Aplicación en el hilo UI.
    // ------------------------------------------------------------------

    private void applyShow(
            long serial,
            long token,
            float x,
            float y,
            float width,
            float height,
            int actions) {
        if (destroyed || !bridgeRegistered) {
            // Activity destruida o puente inválido: teardown seguro, sin
            // callback a una Activity muerta.
            return;
        }
        if (paused || !resumed || !topResumed) {
            // Activity pausada/detenida, aún no reanudada o no superior
            // (Recents/otra app): el contrato de "primer plano demostrado" no
            // está vigente. Rust ya recibió `Shown` para este token, pero el
            // lifecycle cerró la sesión o aún no la autorizó. Fail-closed por
            // token: no se adopta ni se toca la sesión actual, y un job
            // encolado no puede resucitar el menú. Si el lifecycle ya emitió
            // Dismiss para este MISMO token, no se duplica con ShowFailed.
            if (token != dismissedToken) {
                notifyNative(
                        token, ActionModeNativeActivity.EVENT_SHOW_FAILED, 0);
            }
            return;
        }
        int validMask = sanitizeActions(actions);
        if (validMask == 0) {
            // Sin bits válidos no se arranca un menú vacío. Un nuevo show
            // reemplaza al vigente sin emitir dismiss.
            finishCurrentSuppressed();
            return;
        }

        if (destroyPending) {
            if (token == destroyPendingToken || token == currentToken) {
                // La sesión está pendiente de clasificación (cierre de
                // usuario/transitorio): un show del mismo token no la
                // resucita antes de que el runnable decida.
                return;
            }
            // Otro token reemplaza la sesión: la clasificación diferida del
            // token anterior queda invalidada por token/generación.
            clearPendingDestroy();
        }

        if (token == currentToken && actionMode != null) {
            // Re-show del mismo token: actualización en sitio.
            applyGeometry(validMask, x, y, width, height);
            return;
        }

        if (actionMode != null) {
            // Token nuevo: el anterior se finaliza de forma programática.
            finishCurrentSuppressed();
        }

        currentToken = token;
        currentActions = validMask;
        actionDispatched = false;
        contentRectPx.set(computeContentRect(x, y, width, height));
        clearTransient();
        transientRecreateAttemptedToken = 0L;
        // Invalida cualquier cierre diferido de una sesión anterior.
        stateGeneration++;
        // Evidencia fresca de foco: si el callback de ganancia se perdió, no
        // se clasifica un cierre posterior del usuario como transitorio.
        if (activity.hasWindowFocus()) {
            windowFocused = true;
        }
        startActionMode(serial, token);
    }

    private void applyUpdate(
            long token,
            float x,
            float y,
            float width,
            float height,
            int actions) {
        if (destroyed || paused) {
            return;
        }
        if (token != currentToken) {
            // Token viejo: nunca actualiza el modo vigente.
            return;
        }
        int validMask = sanitizeActions(actions);
        if (validMask == 0) {
            finishCurrentSuppressed();
            return;
        }
        applyGeometry(validMask, x, y, width, height);
    }

    private void applyGeometry(
            int validMask,
            float x,
            float y,
            float width,
            float height) {
        currentActions = validMask;
        contentRectPx.set(computeContentRect(x, y, width, height));
        ActionMode mode = actionMode;
        if (mode == null) {
            return;
        }
        try {
            // API 26: refresca el menú (onPrepare) y el rect flotante.
            mode.invalidate();
            mode.invalidateContentRect();
        } catch (RuntimeException error) {
            Log.w(TAG, "no se pudo invalidar el action mode", error);
        }
    }

    private void startActionMode(long serial, long requestedToken) {
        long expectedGeneration = stateGeneration;
        starting = true;
        ActionMode started = null;
        try {
            started = activity.startActionMode(this, ActionMode.TYPE_FLOATING);
        } catch (RuntimeException error) {
            Log.w(TAG, "startActionMode falló", error);
        } finally {
            starting = false;
        }

        if (started != null) {
            // Se registra el handle ANTES de decidir adopción: un modo
            // arrancado que no se adopte (o cuyo callback se pierda) debe poder
            // cerrarse desde el lifecycle.
            if (!trackStartedMode(started)) {
                // No se pudo rastrear porque el huérfano previo no se pudo
                // cerrar: fail-closed. Se cancela el arranque nuevo de forma
                // suprimida y NO se adopta ni el modo ni la sesión; se reporta
                // ShowFailed igual que un fallo de arranque.
                closeCanceledStart(started);
            } else if (!startStillCurrent(requestedToken, expectedGeneration)
                    || actionMode != started) {
                // Un callback/reentrada cambió la sesión, cerró el lifecycle o
                // ya destruyó este modo: se termina sin tocarla y sin
                // readoptar un ActionMode muerto.
                closeCanceledStart(started);
                return;
            } else {
                actionMode = started;
                return;
            }
        }

        if (!startStillCurrent(requestedToken, expectedGeneration)) {
            // El fallo pertenece a una sesión que ya no es la vigente: no se
            // resetea ni se emite evento sobre la nueva.
            return;
        }

        // onCreateActionMode puede haber dejado un modo a medias o haber
        // devuelto false (onDestroy se ejecuta con starting=true y no emite
        // dismiss). Se limpia todo antes de reportar el fallo.
        finishCurrentSuppressed();
        resetSessionState();

        // Solo se reporta si esta petición sigue siendo la última y el puente
        // continúa activo.
        if (serial == appliedSerial && !destroyed && bridgeRegistered) {
            notifyNative(
                    requestedToken, ActionModeNativeActivity.EVENT_SHOW_FAILED, 0);
        }
    }

    /**
     * ¿El arranque que capturó {@code generation} sigue perteneciendo a la
     * sesión vigente {@code token}? Cualquier cambio de token/generación,
     * pausa, destroy o pérdida del puente invalida la adopción.
     */
    private boolean startStillCurrent(long token, long generation) {
        return !destroyed
                && !paused
                && bridgeRegistered
                && currentToken == token
                && stateGeneration == generation;
    }

    /**
     * Registra un {@code ActionMode} recién arrancado/creado como referencia
     * independiente del vigente y devuelve si el rastreo se completó.
     *
     * <p>Si ya había otra referencia rastreada distinta, se intenta finalizarla
     * ANTES de sustituirla. Si ese {@code finish()} lanza, NO se sobrescribe
     * {@link #lastStartedMode}: el huérfano se conserva para reintento y el
     * método devuelve {@code false}. El llamador debe entonces fail-closed:
     * cancelar de forma suprimida el arranque nuevo y no adoptarlo.
     */
    private boolean trackStartedMode(ActionMode mode) {
        if (mode == null) {
            return false;
        }
        if (mode == lastStartedMode) {
            return true;
        }
        ActionMode previous = lastStartedMode;
        if (previous != null && previous != actionMode) {
            boolean previousSuppress = suppressDismiss;
            boolean finished;
            try {
                finished = finishSuppressedMode(previous);
            } finally {
                suppressDismiss = previousSuppress;
            }
            if (!finished) {
                // Se conserva el huérfano rastreado: no se olvida sin éxito.
                return false;
            }
        }
        lastStartedMode = mode;
        return true;
    }

    /**
     * Cierra de forma suprimida un {@code ActionMode} recién arrancado que ya
     * no pertenece a la sesión vigente. No resetea ni emite eventos: una sesión
     * nueva (token2) no puede verse afectada por el arranque viejo (token1).
     * Si {@code finish()} lanza, {@code lastStartedMode} lo conserva para un
     * reintento posterior.
     */
    private void closeCanceledStart(ActionMode started) {
        boolean previousSuppress = suppressDismiss;
        suppressDismiss = true;
        try {
            finishSuppressedMode(started);
            if (actionMode == started) {
                actionMode = null;
            }
        } finally {
            suppressDismiss = previousSuppress;
        }
    }

    /**
     * Intento best-effort de {@code finish()} suprimido (programático).
     * Devuelve {@code true} si no quedaba nada que cerrar ({@code mode == null})
     * o si {@code finish()} no lanzó; en ese caso olvida las referencias que
     * apuntan a {@code mode}. Devuelve {@code false} si lanzó: las referencias
     * se conservan para reintentar en el siguiente cierre. No emite eventos por
     * sí mismo.
     */
    private boolean finishSuppressedMode(ActionMode mode) {
        if (mode == null) {
            return true;
        }
        suppressDismiss = true;
        try {
            mode.finish();
            forgetMode(mode);
            return true;
        } catch (RuntimeException error) {
            Log.w(TAG, "no se pudo finalizar el action mode", error);
            return false;
        }
    }

    /** Olvida las referencias de identidad a un modo ya finalizado. */
    private void forgetMode(ActionMode mode) {
        if (actionMode == mode) {
            actionMode = null;
        }
        if (lastStartedMode == mode) {
            lastStartedMode = null;
        }
    }

    /**
     * Finaliza el action mode vigente y cualquier referencia rastreada distinta
     * sin emitir {@code Dismiss} y resetea la sesión de forma SÍNCRONA. Así,
     * aunque {@code mode.finish()} entregue {@code onDestroyActionMode} más
     * tarde, el callback diferido encontrará otro token/generación y no tocará
     * una sesión nueva. Si un camino reentrante ya adoptó otro modo, no se pisa.
     */
    private void finishCurrentSuppressed() {
        if (finishingSuppressed) {
            // Un cierre reentrante durante mode.finish() no debe volver a
            // finalizar el mismo modo.
            return;
        }
        finishingSuppressed = true;
        try {
            ActionMode mode = actionMode;
            ActionMode tracked = lastStartedMode;
            suppressDismiss = true;
            finishSuppressedMode(mode);
            if (tracked != null && tracked != mode) {
                finishSuppressedMode(tracked);
            }
            if (actionMode == mode || actionMode == null) {
                actionMode = null;
                resetSessionState();
            } else {
                // Un callback reentrante adoptó un modo nuevo: no se pisa.
                suppressDismiss = false;
            }
        } finally {
            finishingSuppressed = false;
        }
    }

    /**
     * Cierre de ciclo de vida de TODOS los modos rastreados: el vigente y
     * {@link #lastStartedMode} si es distinto. Suprimido/programático, con
     * {@code try/catch} por modo y sin doble {@code finish()} gracias a la
     * comparación por identidad.
     *
     * <p>No resetea la sesión ni emite eventos: eso lo decide
     * {@link #closeFromLifecycle()} para conservar exactamente un
     * {@code Dismiss} y su dedup. Solo olvida una referencia cuando el intento
     * no lanza o cuando el callback {@code onDestroyActionMode} la limpia; si
     * {@code finish()} lanza, se conserva para reintento.
     */
    private void closeAllModesForLifecycle() {
        if (finishingSuppressed) {
            // Un cierre de ciclo de vida reentrante no vuelve a finalizar.
            return;
        }
        finishingSuppressed = true;
        try {
            suppressDismiss = true;
            ActionMode primary = actionMode;
            ActionMode tracked = lastStartedMode;
            finishSuppressedMode(primary);
            if (tracked != null && tracked != primary) {
                finishSuppressedMode(tracked);
            }
        } finally {
            finishingSuppressed = false;
        }
    }

    /**
     * Cierre REAL por ciclo de vida (pausa, stop, salida del usuario o UI
     * oculta). Finaliza TODOS los modos rastreados ({@link #actionMode} y
     * {@link #lastStartedMode} si es distinto), resetea token/rect/mask y emite
     * un único {@code Dismiss} (si el puente sigue activo) para que Rust limpie
     * la sesión. No se invoca al perder foco: ese cierre es transitorio y no
     * debe matar la selección.
     *
     * <p>Idempotente: solo actúa si queda token vigente, modo vigente o modo
     * rastreado. Si {@code onPause} ya cerró y después llegan {@code onStop},
     * {@code onUserLeaveHint} o {@code TRIM_MEMORY_UI_HIDDEN}, no emite nada ni
     * borra el {@code dismissedToken} que deduplica un {@code ShowFailed}
     * posterior.
     */
    private void closeFromLifecycle() {
        if (destroyed) {
            return;
        }
        if (currentToken == 0L && actionMode == null && lastStartedMode == null) {
            // Nada que cerrar: no hay Dismiss ni reset que pueda borrar el
            // dedup de un token ya cerrado por otra transición de lifecycle.
            return;
        }
        long closingToken = currentToken;
        boolean notifyDismiss = closingToken != 0L && bridgeRegistered;
        closeAllModesForLifecycle();
        if (currentToken != 0L) {
            // Reset completo (incluida generación) tras intentar cerrar.
            resetSessionState();
        } else {
            // Solo quedaba un modo huérfano rastreado: se olvida la referencia
            // del vigente y se limpia la supresión, sin tocar token ni el dedup
            // ya consumido. Si el finish falló, lastStartedMode lo conserva.
            actionMode = null;
            resetModeState();
        }
        if (notifyDismiss) {
            dismissedToken = closingToken;
            notifyNative(
                    closingToken, ActionModeNativeActivity.EVENT_DISMISS, 0);
        }
    }

    // ------------------------------------------------------------------
    // ActionMode.Callback2.
    // ------------------------------------------------------------------

    @Override
    public boolean onCreateActionMode(ActionMode mode, Menu menu) {
        if (mode == null || menu == null || destroyed || paused
                || !bridgeRegistered || currentToken == 0L) {
            return false;
        }
        // Se rastrea también cuando el framework crea el modo, aunque después
        // no se adopte como vigente.
        if (!trackStartedMode(mode)) {
            // No se puede rastrear el modo nuevo porque el huérfano previo no
            // se pudo cerrar: se cancela el arranque devolviendo false (el
            // framework lo destruye de forma suprimida) y no se adopta ni el
            // modo ni la sesión.
            return false;
        }
        actionMode = mode;
        actionDispatched = false;
        int validMask = sanitizeActions(currentActions);
        if (validMask == 0) {
            return false;
        }
        menu.clear();
        populateMenu(menu, validMask);
        transientClosed = false;
        transientToken = 0L;
        transientRecreateAllowed = false;
        return true;
    }

    @Override
    public boolean onPrepareActionMode(ActionMode mode, Menu menu) {
        if (mode == null || menu == null || mode != actionMode || destroyed || paused) {
            return false;
        }
        int validMask = sanitizeActions(currentActions);
        menu.clear();
        if (validMask != 0) {
            populateMenu(menu, validMask);
        }
        return true;
    }

    @Override
    public boolean onActionItemClicked(ActionMode mode, MenuItem item) {
        if (mode == null || item == null || mode != actionMode || destroyed || paused) {
            return false;
        }
        int id = item.getItemId();
        if (!isSingleActionBit(id) || (currentActions & id) == 0) {
            return false;
        }
        if (actionDispatched) {
            // Nunca se emite dos veces la misma acción.
            return true;
        }
        actionDispatched = true;
        // Se marca ANTES de notificar: si el cierre es síncrono, onDestroy ya
        // sabe que no debe emitir Dismiss.
        suppressDismiss = true;
        notifyNative(currentToken, ActionModeNativeActivity.EVENT_ACTION, id);
        // Cierre suprimido: si finish() falla, lastStartedMode conserva el
        // handle para un reintento de lifecycle.
        finishSuppressedMode(mode);
        if (actionMode == mode || actionMode == null) {
            actionMode = null;
            resetSessionState();
        } else {
            suppressDismiss = false;
        }
        return true;
    }

    @Override
    public void onDestroyActionMode(ActionMode mode) {
        if (mode == null) {
            return;
        }
        if (mode != actionMode) {
            if (mode != lastStartedMode) {
                // Callback de un modo ya reemplazado y no rastreado: no toca
                // el vigente ni invoca al nativo.
                return;
            }
            // Modo huérfano rastreado (ya no es el vigente): el framework lo
            // destruyó, así que solo se olvida la referencia. NO se clasifica
            // ni se toca la sesión/token actuales, que pueden ser otros y no
            // deben cerrarse por este callback.
            lastStartedMode = null;
            return;
        }
        long closingToken = currentToken;
        long generation = stateGeneration;
        boolean programmatic = suppressDismiss || starting || destroyed;
        // Se captura el foco EN EL MOMENTO del cierre y es AUTORITATIVO: si no
        // había foco el cierre es transitorio aunque se recupere antes del
        // runnable; si había foco es un Dismiss de usuario aunque se pierda
        // antes del runnable. El foco actual solo decide la recreación
        // inmediata. No se consulta la Activity en cierres programáticos ni
        // tras destroy.
        boolean focusedAtClose = !programmatic
                && !destroyed
                && windowFocused
                && activity.hasWindowFocus();

        actionMode = null;
        if (lastStartedMode == mode) {
            lastStartedMode = null;
        }
        // El estado de sesión se conserva hasta clasificar; una sesión nueva no
        // debe heredar el flag de supresión.
        suppressDismiss = false;

        if (destroyed) {
            return;
        }
        if (mainHandler == null) {
            // Sin main looper (no ocurre en Android) no se puede diferir:
            // clasificación inmediata y fail-closed.
            if (!programmatic) {
                classifyDestroy(
                        closingToken, generation, focusedAtClose);
            }
            return;
        }

        destroyPending = true;
        destroyPendingSequence++;
        destroyPendingToken = closingToken;
        destroyPendingGeneration = generation;
        destroyPendingProgrammatic = programmatic;
        destroyPendingFocusedAtClose = focusedAtClose;
        final long sequence = destroyPendingSequence;
        mainHandler.post(new Runnable() {
            @Override
            public void run() {
                reconcileDestroy(sequence);
            }
        });
    }

    @Override
    public void onGetContentRect(ActionMode mode, View view, Rect outRect) {
        if (outRect == null) {
            return;
        }
        if (destroyed || mode == null) {
            outRect.set(0, 0, 1, 1);
            return;
        }
        if (actionMode != null && mode != actionMode) {
            // Modo viejo: no se le devuelve la geometría del vigente.
            outRect.set(0, 0, 1, 1);
            return;
        }
        // Modo vigente (o aún en arranque, antes de onCreateActionMode): el
        // rect ya está en píxeles de ventana/decor. Nunca degenerado.
        outRect.set(contentRectPx);
        if (outRect.width() < 1) {
            outRect.right = outRect.left + 1;
        }
        if (outRect.height() < 1) {
            outRect.bottom = outRect.top + 1;
        }
    }

    // ------------------------------------------------------------------
    // Reconciliación diferida del cierre (hilo UI).
    // ------------------------------------------------------------------

    /**
     * Clasifica un cierre de {@code ActionMode} en el siguiente turno del main
     * looper. No hay temporizador ni retardo: solo se da un turno para que
     * {@code onWindowFocusChanged} pueda observarse.
     */
    private void reconcileDestroy(long sequence) {
        if (destroyed || paused) {
            // El lifecycle ya cerró y reseteó la sesión; no hay Dismiss doble.
            return;
        }
        if (!destroyPending || sequence != destroyPendingSequence) {
            // Un cierre nuevo reemplazó a este, o ya se resolvió al recuperar
            // el foco.
            return;
        }
        long token = destroyPendingToken;
        long generation = destroyPendingGeneration;
        boolean programmatic = destroyPendingProgrammatic;
        boolean focusedAtClose = destroyPendingFocusedAtClose;
        clearPendingDestroy();

        if (programmatic) {
            // hide/re-show/disable/acción ya resetearon token/estado; el
            // callback diferido solo confirma que no debe emitir nada.
            return;
        }
        classifyDestroy(token, generation, focusedAtClose);
    }

    /**
     * Decide si el cierre no programático fue transitorio o un Dismiss real.
     * {@code focusedAtClose} (capturado en {@code onDestroyActionMode}) es
     * AUTORITATIVO: solo un cierre sin foco es transitorio. El foco actual solo
     * decide si se intenta recrear de inmediato; si había foco al cerrar, es un
     * Dismiss de usuario aunque el foco se pierda antes de este runnable. El
     * token/generación deben seguir vigentes (token1 nunca cierra token2).
     */
    private void classifyDestroy(
            long token, long generation, boolean focusedAtClose) {
        if (token == 0L || token != currentToken
                || generation != stateGeneration) {
            return;
        }
        if (!focusedAtClose) {
            // Cierre sin foco: el framework/IME destruyó el modo flotante. Se
            // conserva token/rect/mask y NO se emite Dismiss.
            markTransientClose(token);
            if (windowFocusNow()) {
                // El foco ya volvió (p. ej. el callback de ganancia se perdió):
                // se recrea directamente sin esperar otro evento.
                attemptTransientRecreate();
            }
            return;
        }
        // Back/toque fuera con foco al cerrar: Dismiss definitivo. Un focus
        // loss posterior no convierte el cierre en transitorio.
        dismissAsUser(token);
    }

    /**
     * Marca un cierre transitorio preservando la sesión. Si el token ya
     * consumió su único intento de recreación, falla cerrado con un Dismiss
     * para no entrar en bucle.
     */
    private void markTransientClose(long token) {
        if (destroyed || paused || token == 0L || token != currentToken) {
            return;
        }
        if (token == transientRecreateAttemptedToken) {
            dismissAsUser(token);
            return;
        }
        transientClosed = true;
        transientToken = token;
        transientRecreateAllowed = true;
    }

    /**
     * Recrea directamente en Java el {@code ActionMode} de un cierre
     * transitorio. No pasa por {@code showSelectionActionMode} ni por Rust: usa
     * el token/rect/mask guardados. Un solo intento por token/cierre; un fallo
     * de arranque falla cerrado con un único {@code Dismiss}.
     *
     * <p>Fail-closed: exige la Activity REANUDADA ({@code resumed}), superior
     * ({@code topResumed}), no pausada/detenida, puente activo, cierre
     * transitorio vigente para el token actual y foco de ventana. Sin
     * {@code resumed} o sin {@code topResumed} (background/Recents, antes del
     * primer {@code onResume} o tras {@code onStop}) no se recrea nada.
     */
    private void attemptTransientRecreate() {
        if (destroyed || paused || !resumed || !topResumed || !bridgeRegistered) {
            return;
        }
        if (!transientClosed || !transientRecreateAllowed) {
            return;
        }
        long token = transientToken;
        if (token == 0L || token != currentToken || actionMode != null) {
            return;
        }
        if (!windowFocusNow()) {
            return;
        }
        if (sanitizeActions(currentActions) == 0) {
            clearTransient();
            return;
        }
        if (token == transientRecreateAttemptedToken) {
            dismissAsUser(token);
            return;
        }

        // El intento se consume ANTES de arrancar: un fallo no se reintenta ni
        // entra en bucle.
        transientRecreateAllowed = false;
        transientRecreateAttemptedToken = token;
        long expectedGeneration = stateGeneration;

        starting = true;
        ActionMode started = null;
        try {
            started = activity.startActionMode(this, ActionMode.TYPE_FLOATING);
        } catch (RuntimeException error) {
            Log.w(TAG, "recreación del action mode falló", error);
        } finally {
            starting = false;
        }

        if (started != null) {
            // Igual que en startActionMode: el handle existe antes de decidir
            // la adopción y debe poder cerrarse desde el lifecycle.
            if (!trackStartedMode(started)) {
                // No se pudo rastrear el modo recreado porque el huérfano
                // previo no se pudo cerrar: fail-closed. Se cancela de forma
                // suprimida y se cae al cierre con un único Dismiss.
                closeCanceledStart(started);
            } else if (!startStillCurrent(token, expectedGeneration)
                    || actionMode != started) {
                // La sesión/foco/lifecycle cambió durante el arranque o un
                // callback ya destruyó este modo: se termina sin tocar la
                // sesión nueva y sin readoptar un ActionMode muerto.
                closeCanceledStart(started);
                return;
            } else {
                actionMode = started;
                clearTransient();
                return;
            }
        }

        // Fallo de recreación: fail-closed. No se inventa fallback nativo; se
        // resetea la sesión y se emite un único Dismiss. Si mientras tanto otra
        // sesión ya reemplazó a este token, el fallo es stale y no la toca.
        if (!startStillCurrent(token, expectedGeneration)) {
            return;
        }
        dismissAsUser(token);
    }

    /** Cierre real de usuario: reset + un único {@code Dismiss}. */
    private void dismissAsUser(long token) {
        long closingToken = token != 0L ? token : currentToken;
        if (actionMode != null && (token == 0L || token == currentToken)) {
            // Un arranque fallido puede haber dejado un ActionMode parcial:
            // se cierra de forma programática antes de resetear.
            suppressDismiss = true;
            finishCurrentSuppressed();
        }
        clearTransient();
        resetSessionState();
        // Un show/update encolado antes de este cierre no debe resucitarlo.
        appliedSerial = allocateSerial();
        if (closingToken != 0L) {
            if (bridgeRegistered) {
                dismissedToken = closingToken;
            }
            notifyNative(
                    closingToken, ActionModeNativeActivity.EVENT_DISMISS, 0);
        }
    }

    private boolean windowFocusNow() {
        return !destroyed && windowFocused && activity.hasWindowFocus();
    }

    private void clearPendingDestroy() {
        destroyPending = false;
        destroyPendingToken = 0L;
        destroyPendingGeneration = 0L;
        destroyPendingProgrammatic = false;
        destroyPendingFocusedAtClose = false;
    }

    private void clearTransient() {
        transientClosed = false;
        transientToken = 0L;
        transientRecreateAllowed = false;
    }

    // ------------------------------------------------------------------
    // Menú.
    // ------------------------------------------------------------------

    private static void populateMenu(Menu menu, int mask) {
        if ((mask & ACTION_COPY) != 0) {
            addItem(menu, ACTION_COPY, 0, android.R.string.copy,
                    MenuItem.SHOW_AS_ACTION_ALWAYS);
        }
        if ((mask & ACTION_CUT) != 0) {
            addItem(menu, ACTION_CUT, 1, android.R.string.cut,
                    MenuItem.SHOW_AS_ACTION_ALWAYS);
        }
        if ((mask & ACTION_PASTE) != 0) {
            addItem(menu, ACTION_PASTE, 2, android.R.string.paste,
                    MenuItem.SHOW_AS_ACTION_ALWAYS);
        }
        if ((mask & ACTION_SELECT_ALL) != 0) {
            addItem(menu, ACTION_SELECT_ALL, 3, SELECT_ALL_TITLE,
                    MenuItem.SHOW_AS_ACTION_IF_ROOM);
        }
    }

    private static void addItem(
            Menu menu, int id, int order, int titleRes, int showAsAction) {
        MenuItem item = menu.add(Menu.NONE, id, order, titleRes);
        item.setShowAsAction(showAsAction);
    }

    private static void addItem(
            Menu menu, int id, int order, CharSequence title, int showAsAction) {
        MenuItem item = menu.add(Menu.NONE, id, order, title);
        item.setShowAsAction(showAsAction);
    }

    private static boolean isSingleActionBit(int id) {
        return id == ACTION_COPY
                || id == ACTION_CUT
                || id == ACTION_PASTE
                || id == ACTION_SELECT_ALL;
    }

    private static int sanitizeActions(int actions) {
        return actions & ACTION_MASK;
    }

    // ------------------------------------------------------------------
    // Geometría y estado.
    // ------------------------------------------------------------------

    private Rect computeContentRect(float x, float y, float width, float height) {
        DisplayMetrics metrics = activity.getResources().getDisplayMetrics();
        float density = metrics == null ? 1f : metrics.density;
        if (!isFinite(density) || density <= 0f) {
            density = 1f;
        }

        float logicalX = sanitizeFinite(x);
        float logicalY = sanitizeFinite(y);
        float logicalWidth = sanitizeFinite(width);
        float logicalHeight = sanitizeFinite(height);
        if (logicalWidth < 1f) {
            logicalWidth = 1f;
        }
        if (logicalHeight < 1f) {
            logicalHeight = 1f;
        }

        // Límites razonables: decor si ya tiene tamaño; si no, display o una
        // cota fija. Así el rect nunca es gigante ni negativo.
        int maxWidth = metrics == null ? MAX_FALLBACK_PX : metrics.widthPixels;
        int maxHeight = metrics == null ? MAX_FALLBACK_PX : metrics.heightPixels;
        if (maxWidth <= 0) {
            maxWidth = MAX_FALLBACK_PX;
        }
        if (maxHeight <= 0) {
            maxHeight = MAX_FALLBACK_PX;
        }
        View decor = decorView();
        if (decor != null) {
            if (decor.getWidth() > 0) {
                maxWidth = decor.getWidth();
            }
            if (decor.getHeight() > 0) {
                maxHeight = decor.getHeight();
            }
        }

        float leftPx = logicalX * density;
        float topPx = logicalY * density;
        float rightPx = leftPx + logicalWidth * density;
        float bottomPx = topPx + logicalHeight * density;
        if (!isFinite(leftPx)) {
            leftPx = 0f;
        }
        if (!isFinite(topPx)) {
            topPx = 0f;
        }
        if (!isFinite(rightPx)) {
            rightPx = maxWidth;
        }
        if (!isFinite(bottomPx)) {
            bottomPx = maxHeight;
        }

        int left = clamp(Math.round(leftPx), 0, maxWidth - 1);
        int top = clamp(Math.round(topPx), 0, maxHeight - 1);
        // Math.round satura a Integer.MAX_VALUE/MIN_VALUE; maxWidth/height
        // son > 0 y left/top <= max-1, así que estas sumas no desbordan.
        int right = Math.max(left + 1, Math.min(maxWidth, Math.round(rightPx)));
        int bottom = Math.max(top + 1, Math.min(maxHeight, Math.round(bottomPx)));
        return new Rect(left, top, right, bottom);
    }

    private View decorView() {
        if (activity.getWindow() == null) {
            return null;
        }
        return activity.getWindow().getDecorView();
    }

    private void notifyNative(long token, int event, int action) {
        if (destroyed || !bridgeRegistered || token == 0L) {
            return;
        }
        // event: 1=Action, 2=Dismiss, 3=ShowFailed.
        if (!activity.dispatchSelectionAction(token, event, action)) {
            // Sin nativo registrado o con fallo JNI: se detiene el puente para
            // no repetir errores. Un enable(1) posterior puede reactivarlo.
            bridgeRegistered = false;
        }
    }

    /**
     * Reset completo de la sesión: token/rect/mask, cierre pendiente,
     * transitorio, intento de recreación y generación. Cualquier runnable
     * diferido con la generación anterior queda inerte.
     */
    private void resetSessionState() {
        actionMode = null;
        resetModeState();
        clearPendingDestroy();
        clearTransient();
        transientRecreateAttemptedToken = 0L;
        dismissedToken = 0L;
        stateGeneration++;
    }

    private void resetModeState() {
        currentToken = 0L;
        currentActions = 0;
        contentRectPx.setEmpty();
        suppressDismiss = false;
        actionDispatched = false;
    }

    // ------------------------------------------------------------------
    // Serialización y hilo.
    // ------------------------------------------------------------------

    private long allocateSerial() {
        return requestSerial.incrementAndGet();
    }

    /**
     * Ejecuta la petición ahora si estamos en el hilo UI; si no, la postea al
     * {@code Handler} principal. El número de secuencia descarta peticiones
     * antiguas que se ejecuten después de otra más nueva.
     */
    private void runOnMain(final long serial, final Runnable action) {
        if (ActionModeNativeActivity.isUiThread()) {
            runIfCurrent(serial, action);
            return;
        }
        if (destroyed || mainHandler == null) {
            return;
        }
        mainHandler.post(new Runnable() {
            @Override
            public void run() {
                runIfCurrent(serial, action);
            }
        });
    }

    private void runIfCurrent(long serial, Runnable action) {
        if (destroyed || serial <= appliedSerial) {
            return;
        }
        appliedSerial = serial;
        action.run();
    }

    private static boolean isFinite(float value) {
        return !Float.isNaN(value) && !Float.isInfinite(value);
    }

    private static float sanitizeFinite(float value) {
        return isFinite(value) ? value : 0f;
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
}
