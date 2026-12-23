package com.thinkly.engine.android;

import android.app.Activity;
import android.os.Build;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

/** BACK de Android 13+: entrega, espera y cierre del lado Java. */
public final class EngineBackBridgeTest {
    /** Receptores vivos en Rust y lo que recibió cada uno. */
    private static final Set<Long> LIVE = new HashSet<>();
    private static final List<Long> RECEIVED = new ArrayList<>();

    /** Sustituye a {@code nativePlatformBack} (ver {@code run.sh}). */
    static boolean rust(long receiver) {
        if (!LIVE.contains(receiver)) {
            return false;
        }
        RECEIVED.add(receiver);
        return true;
    }

    /** Activity con un dispatcher que registra lo que le piden. */
    private static final class FakeActivity extends Activity implements OnBackInvokedDispatcher {
        final List<OnBackInvokedCallback> callbacks = new ArrayList<>();
        int priority = -1;

        @Override
        public OnBackInvokedDispatcher getOnBackInvokedDispatcher() {
            return this;
        }

        @Override
        public void registerOnBackInvokedCallback(int priority, OnBackInvokedCallback callback) {
            this.priority = priority;
            callbacks.add(callback);
        }

        @Override
        public void unregisterOnBackInvokedCallback(OnBackInvokedCallback callback) {
            callbacks.remove(callback);
        }

        void back() {
            callbacks.get(callbacks.size() - 1).onBackInvoked();
        }
    }

    private static void received(Long... expected) {
        if (!RECEIVED.equals(List.of(expected))) {
            throw new AssertionError("recibido " + RECEIVED + ", esperado " + List.of(expected));
        }
    }

    private static void check(boolean condition, String message) {
        if (!condition) {
            throw new AssertionError(message);
        }
    }

    static void testCadaBackSeEntregaUnaVez() {
        FakeActivity activity = new FakeActivity();
        EngineBackBridge bridge = new EngineBackBridge();
        bridge.onActivityCreated(activity);
        LIVE.add(1L);
        bridge.enable(1);
        activity.back();
        received(1L);
        activity.back();
        activity.back();
        received(1L, 1L, 1L);
    }

    static void testPrioridadNoTapaAlTeclado() {
        FakeActivity activity = new FakeActivity();
        new EngineBackBridge().onActivityCreated(activity);
        check(activity.priority == OnBackInvokedDispatcher.PRIORITY_DEFAULT, "prioridad");
    }

    static void testAntesDeQueRustArranqueSeGuarda() {
        EngineBackBridge bridge = new EngineBackBridge();
        bridge.onBack();
        bridge.onBack();
        received();
        LIVE.add(7L);
        bridge.enable(7);
        received(7L, 7L);
        bridge.enable(7);
        received(7L, 7L);
    }

    /** El arranque falla: el siguiente receptor (sin EventLoop) lo recibe. */
    static void testRechazadoPasaAlReceptorSiguiente() {
        EngineBackBridge bridge = new EngineBackBridge();
        LIVE.add(1L);
        bridge.enable(1);
        LIVE.clear();
        bridge.onBack();
        received();
        LIVE.add(2L);
        bridge.enable(2);
        received(2L);
    }

    static void testUnAltaAtrasadaNoSustituyeALaNueva() {
        EngineBackBridge bridge = new EngineBackBridge();
        LIVE.add(1L);
        LIVE.add(2L);
        bridge.enable(2);
        bridge.enable(1);
        bridge.onBack();
        received(2L);
    }

    static void testTrasDestroyNoSeEntregaNiSeGuarda() {
        FakeActivity activity = new FakeActivity();
        EngineBackBridge bridge = new EngineBackBridge();
        bridge.onActivityCreated(activity);
        OnBackInvokedCallback late = activity.callbacks.get(0);
        LIVE.add(1L);
        bridge.enable(1);
        bridge.destroy(activity);
        check(activity.callbacks.isEmpty(), "el callback sigue registrado");
        late.onBackInvoked();
        LIVE.add(2L);
        bridge.enable(2);
        bridge.destroy(activity);
        received();
    }

    static void testDosActivitiesSonIndependientes() {
        EngineBackBridge first = new EngineBackBridge();
        EngineBackBridge second = new EngineBackBridge();
        LIVE.add(1L);
        LIVE.add(2L);
        first.enable(1);
        second.enable(2);
        second.onBack();
        first.onBack();
        received(2L, 1L);
    }

    static void testAntesDeApi33NoRegistraNada() {
        Build.VERSION.SDK_INT = 32;
        FakeActivity activity = new FakeActivity();
        EngineBackBridge bridge = new EngineBackBridge();
        bridge.onActivityCreated(activity);
        check(activity.callbacks.isEmpty(), "registró un callback");
        bridge.destroy(activity);
    }

    public static void main(String[] args) throws Exception {
        int passed = 0;
        int failed = 0;
        for (Method method : EngineBackBridgeTest.class.getDeclaredMethods()) {
            if (!method.getName().startsWith("test") || !Modifier.isStatic(method.getModifiers())) {
                continue;
            }
            LIVE.clear();
            RECEIVED.clear();
            Build.VERSION.SDK_INT = 33;
            try {
                method.invoke(null);
                passed++;
                System.out.println("ok   " + method.getName());
            } catch (java.lang.reflect.InvocationTargetException error) {
                failed++;
                System.out.println("FAIL " + method.getName() + ": " + error.getCause());
            }
        }
        System.out.println(passed + " pasaron, " + failed + " fallaron");
        if (failed > 0) {
            System.exit(1);
        }
    }
}
