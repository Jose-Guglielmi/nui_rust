package com.thinkly.engine.android;

import java.util.ArrayList;
import java.util.List;

/** Avisos de insets: receptor, primer aviso y cierre del lado Java. */
public final class EngineInsetsBridgeTest {
    private static final List<Long> RECEIVED = new ArrayList<>();

    /** Sustituye a {@code nativeInsetsChanged} (ver {@code run.sh}). */
    static void rust(long receiver) {
        RECEIVED.add(receiver);
    }

    private static void received(Long... expected) {
        if (!RECEIVED.equals(List.of(expected))) {
            throw new AssertionError("recibido " + RECEIVED + ", esperado " + List.of(expected));
        }
        RECEIVED.clear();
    }

    static void testSinReceptorNoLlamaAlNativo() {
        EngineInsetsBridge bridge = new EngineInsetsBridge();
        bridge.onInsetsDispatched();
        received();
    }

    static void testElReceptorNuevoSeEnteraDeLosInsetsYaDespachados() {
        EngineInsetsBridge bridge = new EngineInsetsBridge();
        bridge.onInsetsDispatched();
        bridge.onInsetsDispatched();
        bridge.enable(3);
        received(3L);
        bridge.onInsetsDispatched();
        received(3L);
    }

    static void testSinDespachosElAltaNoFingeUno() {
        EngineInsetsBridge bridge = new EngineInsetsBridge();
        bridge.enable(3);
        received();
    }

    static void testUnReceptorAnteriorNoReemplazaAlVigente() {
        EngineInsetsBridge bridge = new EngineInsetsBridge();
        bridge.enable(5);
        bridge.enable(4);
        bridge.onInsetsDispatched();
        received(5L);
    }

    static void testTrasOnDestroyNoAvisaYEsIdempotente() {
        EngineInsetsBridge bridge = new EngineInsetsBridge();
        bridge.enable(3);
        bridge.destroy();
        bridge.destroy();
        bridge.onInsetsDispatched();
        bridge.enable(9);
        bridge.onInsetsDispatched();
        received();
    }

    public static void main(String[] args) {
        testSinReceptorNoLlamaAlNativo();
        testElReceptorNuevoSeEnteraDeLosInsetsYaDespachados();
        testSinDespachosElAltaNoFingeUno();
        testUnReceptorAnteriorNoReemplazaAlVigente();
        testTrasOnDestroyNoAvisaYEsIdempotente();
        System.out.println("EngineInsetsBridgeTest: 5 pruebas correctas");
    }
}
