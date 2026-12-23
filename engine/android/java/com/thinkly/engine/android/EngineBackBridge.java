package com.thinkly.engine.android;

import android.annotation.TargetApi;
import android.app.Activity;
import android.os.Build;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

/**
 * BACK de Android 13+ ({@code OnBackInvokedCallback}) hacia Rust.
 *
 * <p>Con {@code enableOnBackInvokedCallback} activo (por defecto en Android 16
 * con {@code targetSdk} 36) el sistema atiende BACK antes de la cola de entrada
 * nativa y solo llama al callback. Sin él, Android ignora el registro y BACK
 * llega como tecla. Nunca cuentan los dos: si además llega la tecla, su
 * {@code ACTION_UP} viene cancelado y Rust la descarta.
 *
 * <p>{@code onBackInvoked} es la confirmación del gesto; su inicio, progreso y
 * cancelación no llegan aquí. Esta clase solo avisa: qué cierra BACK lo decide
 * Rust en su hilo.
 *
 * <p>Todo corre en el hilo principal.
 */
final class EngineBackBridge {
    /** Receptor vigente en Rust, o 0 si no hay. Los identificadores crecen. */
    private long receiver;
    /** BACK sin receptor: el motor está arrancando o cambia de receptor. */
    private int pending;
    private boolean destroyed;
    private Object platformCallback;

    /**
     * Entrega un BACK. Rust registra el método sobre esta clase.
     *
     * @return {@code false} si {@code receiver} ya no existe.
     */
    private static native boolean nativePlatformBack(long receiver);

    void onActivityCreated(Activity activity) {
        if (Build.VERSION.SDK_INT >= 33) {
            platformCallback = Api33.register(activity, this);
        }
    }

    void destroy(Activity activity) {
        destroyed = true;
        receiver = 0;
        pending = 0;
        if (Build.VERSION.SDK_INT >= 33 && platformCallback != null) {
            Api33.unregister(activity, platformCallback);
            platformCallback = null;
        }
    }

    /** Rust ya atiende {@code id}: recibe lo que esperaba. */
    void enable(long id) {
        if (destroyed || id <= receiver) {
            return;
        }
        receiver = id;
        int waiting = pending;
        pending = 0;
        for (int i = 0; i < waiting; i++) {
            onBack();
        }
    }

    /** BACK confirmado. No espera a Rust. */
    void onBack() {
        if (destroyed) {
            return;
        }
        if (receiver == 0 || !nativePlatformBack(receiver)) {
            pending++;
        }
    }

    /** Tipos de API 33 aislados: la Activity debe cargar desde API 26. */
    @TargetApi(33)
    private static final class Api33 {
        private Api33() {}

        /**
         * {@code PRIORITY_DEFAULT}, la misma que usa el teclado: se atiende
         * antes el último registrado, así que con el teclado abierto BACK lo
         * cierra él, igual que con la tecla. {@code PRIORITY_OVERLAY} se lo
         * impediría.
         */
        static Object register(Activity activity, EngineBackBridge bridge) {
            OnBackInvokedCallback callback = bridge::onBack;
            activity.getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback);
            return callback;
        }

        static void unregister(Activity activity, Object callback) {
            activity.getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(
                    (OnBackInvokedCallback) callback);
        }
    }
}
