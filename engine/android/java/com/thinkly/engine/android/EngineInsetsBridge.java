package com.thinkly.engine.android;

/**
 * Aviso a Rust de que Android despachó insets a la ventana (barras, recorte o
 * teclado).
 *
 * <p>El origen es {@link EngineImeView#onApplyWindowInsets}: una vista propia del
 * motor, así que no reemplaza listeners de la app, no consume insets y deja de
 * recibirlos al desprenderse. {@code View.getRootWindowInsets()} solo cambia en
 * esos despachos; por eso el aviso no lleva valores: Rust relee el estado
 * vigente y nunca aplica uno atrasado.
 *
 * <p>Todo corre en el hilo principal.
 */
final class EngineInsetsBridge {
    /** Receptor vigente en Rust, o 0 si no hay. Los identificadores crecen. */
    private long receiver;
    /** La vista ya recibió insets: un receptor nuevo debe releerlos. */
    private boolean dispatched;
    private boolean destroyed;

    /** Rust registra el método sobre esta clase. Ignora receptores retirados. */
    private static native void nativeInsetsChanged(long receiver);

    /** Rust ya atiende {@code id}. */
    void enable(long id) {
        if (destroyed || id <= receiver) {
            return;
        }
        receiver = id;
        if (dispatched) {
            nativeInsetsChanged(id);
        }
    }

    void onInsetsDispatched() {
        if (destroyed) {
            return;
        }
        dispatched = true;
        if (receiver != 0) {
            nativeInsetsChanged(receiver);
        }
    }

    void destroy() {
        destroyed = true;
        receiver = 0;
    }
}
