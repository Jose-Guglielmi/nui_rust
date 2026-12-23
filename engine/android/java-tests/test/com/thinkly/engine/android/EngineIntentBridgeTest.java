package com.thinkly.engine.android;

import android.app.Activity;
import android.app.ActivityManager;
import android.content.ComponentName;
import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;

/**
 * Activity secundaria del motor (TAREA 012-D, P038). Todo corre en un hilo: cada
 * prueba elige el orden de los pasos de Android, sin esperas.
 */
public final class EngineIntentBridgeTest {
    private static final ComponentName ENGINE = new ComponentName("app", "Engine");
    private static final ComponentName OTHER = new ComponentName("app", "Other");
    private static final int OWN_TASK = 7;
    private static final int FOREIGN_TASK = 99;
    private static final int GRANT = Intent.FLAG_GRANT_READ_URI_PERMISSION;

    /** Task propia de la app; las demás no aparecen en getAppTasks(). */
    private static final ActivityManager SYSTEM = new ActivityManager();
    /** Orden de las llamadas a Android. */
    private static final List<String> CALLS = new ArrayList<>();

    private static final class Fake extends Activity {
        final String name;
        final ComponentName component;
        final int task;
        final EngineIntentBridge bridge = new EngineIntentBridge();
        final List<Intent> started = new ArrayList<>();
        Intent first;
        boolean finishing;
        boolean refusesFinish;
        RuntimeException startError;
        int startErrors;
        /** Activities que Android tiene apiladas debajo, sin crear. */
        final ArrayDeque<Fake> covered = new ArrayDeque<>();
        Fake above;

        Fake(String name, ComponentName component, int task) {
            this.name = name;
            this.component = component;
            this.task = task;
        }

        @Override public ComponentName getComponentName() { return component; }
        @Override public int getTaskId() { return task; }
        @Override public Object getSystemService(String service) { return SYSTEM; }
        @Override public boolean isFinishing() { return finishing; }
        @Override public void finish() {
            CALLS.add(name + ".finish");
            finishing = finishing || !refusesFinish;
            if (above != null) {
                above.revealNext();
            }
        }
        @Override public boolean isTaskRoot() { return covered.isEmpty() && above == null; }
        @Override public boolean setTranslucent(boolean translucent) {
            revealNext();
            return true;
        }
        /** Android crea la siguiente al quedar visible. */
        void revealNext() {
            Fake next = covered.pollFirst();
            if (next != null) {
                next.above = this;
                next.bridge.onActivityCreated(next, next.first, null);
            }
        }
        /** Apila debajo otra secundaria, aún sin crear. */
        Fake covers(String uri) {
            Fake lower = new Fake("L", component, task);
            lower.first = view(uri);
            covered.addLast(lower);
            return lower;
        }
        @Override public void startActivity(Intent intent) {
            if (startErrors > 0) {
                startErrors--;
                throw startError;
            }
            CALLS.add(name + ".start");
            started.add(new Intent(intent));
        }

        Fake create(Intent intent) {
            bridge.onActivityCreated(this, intent, null);
            bridge.onResumedChanged(true);
            return this;
        }
        Fake enable(long generation) {
            bridge.enable(generation);
            return this;
        }
        int resolve(Fake owner) {
            int code = EngineIntentBridge.BUSY_ASK_AGAIN;
            for (int i = 0; i < 50 && code == EngineIntentBridge.BUSY_ASK_AGAIN; i++) {
                code = bridge.resolveBusy(this, owner, false);
            }
            return code;
        }
        void destroy() { bridge.destroy(true); }
    }

    private static Intent view(String uri) {
        return new Intent("VIEW", uri);
    }

    private static Fake owner() {
        return new Fake("A", ENGINE, OWN_TASK).create(view("inicio")).enable(1);
    }

    private static Fake secondary(String uri) {
        return new Fake("B", ENGINE, FOREIGN_TASK).create(view(uri));
    }

    // ------------------------------------------------------------------

    /** Casos 1, 3 y 7: B ya registró su intent. */
    static void testReenviaAlMismoComponente() {
        Fake a = owner();
        Fake b = secondary("uno");
        BridgeSink.EVENTS.clear();
        eq(EngineIntentBridge.BUSY_FORWARDED, b.resolve(a));
        eq(Arrays.asList("B.start", "B.finish"), CALLS);
        Intent sent = b.started.get(0);
        eq(ENGINE, sent.getComponent());
        eq(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP
                | Intent.FLAG_ACTIVITY_SINGLE_TOP, sent.getFlags());
        eq(0, BridgeSink.EVENTS.size());
        a.bridge.onNewIntent(sent);
        eq(1, BridgeSink.EVENTS.size());
        BridgeSink.Event event = BridgeSink.EVENTS.get(0);
        eq(1L, event.generation);
        eq(EngineIntentBridge.ORIGIN_NEW, event.origin);
        // El contenido es el original: ni la marca ni los flags del reenvío.
        eq(new String(EngineIntentBridge.encode(view("uno"))), event.text);
        eq(null, sent.getCategories());
        b.destroy();
        eq(1, BridgeSink.EVENTS.size());
        counts(1, 1, 0, 0, 0, 0, 0);
    }

    /** Casos 5 y 6: la decisión llega antes de registrar el intent de B. */
    static void testRechazoAnteriorAlRegistro() {
        Fake a = owner();
        Fake b = new Fake("B", ENGINE, FOREIGN_TASK);
        eq(EngineIntentBridge.BUSY_FORWARDED, b.resolve(a));
        eq(0, b.started.size());
        b.create(view("tarde"));
        eq(1, b.started.size());
        a.bridge.onNewIntent(b.started.get(0));
        uris("inicio", "tarde");
        counts(1, 1, 0, 0, 0, 0, 0);
    }

    /** Caso 2. */
    static void testComponenteIncompatible() {
        Fake a = owner();
        Fake b = new Fake("B", OTHER, OWN_TASK).create(view("ajeno"));
        eq(EngineIntentBridge.BUSY_INCOMPATIBLE, b.resolve(a));
        eq(0, b.started.size());
        check(!a.finishing, "no cierra la Activity de otro consumidor");
        b.destroy();
        uris("inicio");
        counts(1, 0, 0, 0, 1, 0, 0);
    }

    /** Casos 8 y 9: idénticos y distintos, en orden. */
    static void testVariosIntentsConservanOrdenYCantidad() {
        Fake a = owner();
        Fake b = secondary("x");
        b.bridge.onNewIntent(view("x"));
        b.bridge.onNewIntent(view("y"));
        b.resolve(a);
        // Llega otro con B ya cerrándose.
        b.bridge.onNewIntent(view("z"));
        eq(4, b.started.size());
        for (Intent intent : b.started) {
            a.bridge.onNewIntent(intent);
        }
        uris("inicio", "x", "x", "y", "z");
        check(BridgeSink.EVENTS.get(1).seq != BridgeSink.EVENTS.get(2).seq, "ids distintos");
        counts(4, 4, 0, 0, 0, 0, 0);
    }

    /**
     * Ráfaga: Android apila una Activity por intent y solo crea la de arriba.
     * Se entregan todos, en el orden en que se enviaron.
     */
    static void testRafagaRecogeLasActivitiesTapadas() {
        Fake a = owner();
        Fake b = secondary("3");
        Fake two = b.covers("2");
        Fake one = b.covers("1");
        eq(EngineIntentBridge.BUSY_FORWARDED, b.resolve(a));
        check(two.finishing && one.finishing && b.finishing, "ninguna queda en la task");
        // El hilo Rust de cada una pregunta después: ya está resuelta.
        eq(EngineIntentBridge.BUSY_FORWARDED, two.resolve(a));
        eq(3, b.started.size());
        for (Intent intent : b.started) {
            a.bridge.onNewIntent(intent);
        }
        for (Fake gone : new Fake[] {b, two, one}) {
            gone.destroy();
        }
        uris("inicio", "1", "2", "3");
        counts(3, 3, 0, 0, 0, 0, 0);
    }

    /** La tapada pregunta antes de que la de arriba la recoja: espera. */
    static void testLaTapadaEsperaALaDeArriba() {
        Fake a = owner();
        Fake b = secondary("2");
        Fake one = b.covers("1");
        eq(EngineIntentBridge.BUSY_ASK_AGAIN, b.bridge.resolveBusy(b, a, false));
        eq(EngineIntentBridge.BUSY_ASK_AGAIN, one.bridge.resolveBusy(one, a, false));
        eq(0, one.started.size());
        // Si la de arriba desaparece, sigue por su cuenta.
        b.destroy();
        eq(EngineIntentBridge.BUSY_FORWARDED, one.resolve(a));
        eq(1, one.started.size());
        counts(1, 0, 0, 0, 0, 0, 1);
    }

    /** En el relevo también se conservan los de las tapadas. */
    static void testRafagaConRelevo() {
        Fake a = new Fake("A", ENGINE, 55).create(view("inicio")).enable(1);
        Fake b = secondary("2");
        b.covers("1");
        eq(EngineIntentBridge.BUSY_TAKE_OVER, b.resolve(a));
        a.destroy();
        recreate(b).enable(2);
        uris("inicio", "1", "2");
    }

    /** Sin setTranslucent público (API < 30) no se busca y no se bloquea. */
    static void testSinSondeoEnVersionesAntiguas() {
        Build.VERSION.SDK_INT = 29;
        try {
            Fake a = owner();
            Fake b = secondary("2");
            b.covers("1");
            eq(EngineIntentBridge.BUSY_FORWARDED, b.bridge.resolveBusy(b, a, false));
            eq(1, b.started.size());
        } finally {
            Build.VERSION.SDK_INT = 33;
        }
    }

    /** B está sobre A en su task: debe terminar antes de CLEAR_TOP. */
    static void testEnLaMismaTaskTerminaAntesDeReenviar() {
        Fake a = owner();
        Fake b = new Fake("B", ENGINE, OWN_TASK).create(view("uno"));
        b.resolve(a);
        eq(Arrays.asList("B.finish", "B.start"), CALLS);
    }

    /** Caso 25: sin intent que transferir, solo vuelve al frente. */
    static void testSinIntentSoloTraeAlFrente() {
        Fake a = owner();
        Fake b = new Fake("B", ENGINE, FOREIGN_TASK).create(null);
        eq(EngineIntentBridge.BUSY_FORWARDED, b.resolve(a));
        eq(1, SYSTEM.tasks.get(0).moved);
        eq(0, b.started.size());
        counts(0, 0, 0, 0, 0, 0, 0);
    }

    /** A está en la task de otra app: no se puede traer, B la releva. */
    static void testDuenaEnTaskAjenaCedeElMotor() {
        Fake a = new Fake("A", ENGINE, 55).create(view("inicio")).enable(1);
        Fake b = secondary("uno");
        eq(EngineIntentBridge.BUSY_TAKE_OVER, b.resolve(a));
        check(a.finishing, "A se cierra");
        check(!b.finishing, "B sigue");
        eq(0, b.started.size());
        a.destroy();
        Fake next = recreate(b);
        next.enable(2);
        uris("inicio", "uno");
        eq(2L, BridgeSink.EVENTS.get(1).generation);
        eq(EngineIntentBridge.ORIGIN_INITIAL, BridgeSink.EVENTS.get(1).origin);
        counts(1, 0, 0, 1, 0, 0, 0);
    }

    /**
     * Caso 23 (reapertura inmediata): la Activity con el motor está en otra
     * task y es la visible. La de atrás no se lo quita.
     */
    static void testLaActivityDeFondoNoQuitaElMotorALaVisible() {
        Fake a = new Fake("A", ENGINE, 55).create(view("enlace")).enable(2);
        Fake c = new Fake("C", ENGINE, OWN_TASK).create(view("launcher"));
        c.bridge.onResumedChanged(false);
        eq(EngineIntentBridge.BUSY_FORWARDED, c.resolve(a));
        check(!a.finishing, "la visible sigue");
        check(c.finishing, "la de fondo se cierra");
        uris("enlace", "launcher");
        c.destroy();
        uris("enlace", "launcher");
        counts(1, 0, 1, 0, 0, 0, 0);
    }

    /** El reenvío creó otra Activity en vez de llegar a A: no hay bucle. */
    static void testUnReenvioNoSeReenviaOtraVez() {
        Fake a = owner();
        Fake b = secondary("uno");
        b.resolve(a);
        Fake c = new Fake("C", ENGINE, OWN_TASK).create(b.started.get(0));
        eq(EngineIntentBridge.BUSY_TAKE_OVER, c.resolve(a));
        eq(0, c.started.size());
        check(a.finishing, "A se cierra");
        b.destroy();
        a.destroy();
        recreate(c).enable(2);
        uris("inicio", "uno");
    }

    /** Caso 14: la generación de A está en cuarentena. */
    static void testCuarentenaNoRecibe() {
        Fake a = owner();
        Fake b = secondary("uno");
        eq(EngineIntentBridge.BUSY_TAKE_OVER, b.bridge.resolveBusy(b, a, true));
        uris("inicio");
        Fake stuck = owner();
        stuck.refusesFinish = true;
        Fake c = secondary("dos");
        eq(EngineIntentBridge.BUSY_OWNER_STUCK, c.bridge.resolveBusy(c, stuck, true));
        eq(1, BridgeSink.COUNTS[EngineIntentBridge.COUNT_FAILED]);
    }

    /** Android no entregó el reenvío: se entrega dentro del proceso, una vez. */
    static void testReenvioNoEntregadoSeTransfiereEnElProceso() {
        Fake a = owner();
        Fake b = secondary("uno");
        b.resolve(a);
        b.destroy();
        uris("inicio", "uno");
        // Y si Android lo entrega tarde, no se duplica.
        a.bridge.onNewIntent(b.started.get(0));
        uris("inicio", "uno");
        b.destroy();
        uris("inicio", "uno");
        counts(1, 0, 1, 0, 0, 0, 0);
    }

    static void testStartActivityRechazado() {
        Fake a = owner();
        Fake b = secondary("uno");
        b.startError = new IllegalStateException("bloqueado");
        b.startErrors = 1;
        eq(EngineIntentBridge.BUSY_FORWARDED, b.resolve(a));
        check(b.finishing, "B se cierra igual");
        b.destroy();
        uris("inicio", "uno");
        counts(1, 0, 1, 0, 0, 0, 0);
    }

    /** Los permisos de URI se ceden; si Android no deja, se reenvía sin ellos. */
    static void testPermisosDeUri() {
        Fake a = owner();
        Fake b = new Fake("B", ENGINE, FOREIGN_TASK).create(view("c").setFlags(GRANT | 0x8));
        b.resolve(a);
        eq(GRANT, b.started.get(0).getFlags() & 0xFF);
        Fake c = new Fake("C", ENGINE, FOREIGN_TASK).create(view("d").setFlags(GRANT));
        c.startError = new SecurityException("sin permiso");
        c.startErrors = 1;
        c.resolve(a);
        eq(0, c.started.get(0).getFlags() & 0xFF);
    }

    /** Caso 11: A se destruye y Android crea otra con el reenvío. */
    static void testDuenaCerradaDuranteElReenvio() {
        Fake a = owner();
        Fake b = secondary("uno");
        b.resolve(a);
        a.destroy();
        Fake next = new Fake("A2", ENGINE, OWN_TASK).create(b.started.get(0));
        b.destroy();
        next.enable(2);
        uris("inicio", "uno");
        eq(2L, BridgeSink.EVENTS.get(1).generation);
        eq(EngineIntentBridge.ORIGIN_INITIAL, BridgeSink.EVENTS.get(1).origin);
        counts(1, 1, 0, 0, 0, 0, 0);
    }

    /** Casos 13 y 22: A se recrea mientras el reenvío está en camino. */
    static void testDuenaRecreadaDuranteElReenvio() {
        Fake a = owner();
        Fake b = secondary("uno");
        b.resolve(a);
        Fake next = recreate(a);
        b.destroy(); // Android todavía no entregó: pasa a la instancia nueva.
        next.bridge.onNewIntent(b.started.get(0));
        next.enable(2);
        uris("inicio", "uno");
        eq(2L, BridgeSink.EVENTS.get(1).generation);
    }

    /** Nadie puede recibirlo: queda contado. */
    static void testSinReceptorQuedaRegistrado() {
        Fake a = owner();
        Fake b = secondary("uno");
        b.resolve(a);
        a.destroy();
        b.destroy();
        uris("inicio");
        counts(1, 0, 0, 0, 0, 1, 0);
    }

    /** Caso 12: B se destruye antes de la decisión. */
    static void testSecundariaDestruidaAntesDeDecidir() {
        Fake a = owner();
        Fake b = secondary("uno");
        b.destroy();
        eq(EngineIntentBridge.BUSY_OWNER_STUCK, b.resolve(a));
        check(!a.finishing, "A no se toca");
        counts(0, 0, 0, 0, 0, 0, 1);
    }

    /** Casos 17 y 18. */
    static void testEventoTrasDestroyYCierreIdempotente() {
        Fake a = owner();
        a.destroy();
        a.destroy();
        a.bridge.onNewIntent(view("tarde"));
        a.bridge.enable(5);
        uris("inicio");
        counts(0, 0, 0, 0, 0, 0, 0);
    }

    /** Una recreación conserva TODOS los eventos sin enviar, en orden. */
    static void testRecreacionConservaTodosLosPendientes() {
        Fake a = new Fake("A", ENGINE, OWN_TASK).create(view("1"));
        a.bridge.onNewIntent(view("2"));
        a.bridge.onNewIntent(view("3"));
        Fake next = recreate(a);
        next.enable(1);
        uris("1", "2", "3");
        // Lo ya enviado no se repite en otra recreación.
        recreate(next).enable(2);
        uris("1", "2", "3");
    }

    /** Una marca falsa no vale nada: el intent se trata como cualquiera. */
    static void testMarcaDesconocida() {
        Fake a = owner();
        String forged = "com.thinkly.engine.intent.FORWARDED.inventada";
        a.bridge.onNewIntent(view("externo").addCategory(forged));
        uris("inicio", "externo");
        Fake b = new Fake("B", ENGINE, FOREIGN_TASK).create(view("otro").addCategory(forged));
        eq(EngineIntentBridge.BUSY_FORWARDED, b.resolve(a));
        check(!a.finishing, "una app externa no puede forzar el relevo");
    }

    /** Un evento restaurado no pasa por nuevo. */
    static void testOrigenRestauradoSeConserva() {
        Fake a = owner();
        Fake b = new Fake("B", ENGINE, FOREIGN_TASK);
        b.bridge.onActivityCreated(b, view("viejo"), new Bundle());
        b.resolve(a);
        a.bridge.onNewIntent(b.started.get(0));
        eq(EngineIntentBridge.ORIGIN_RESTORED, BridgeSink.EVENTS.get(1).origin);
    }

    /** Los contadores previos al registro del nativo no se pierden. */
    static void testContadoresAntesDeRegistrar() {
        Fake a = new Fake("A", ENGINE, OWN_TASK).create(view("inicio"));
        Fake b = secondary("uno");
        BridgeSink.linked = false;
        b.resolve(a);
        counts(0, 0, 0, 0, 0, 0, 0);
        BridgeSink.linked = true;
        a.enable(1);
        counts(1, 0, 0, 0, 0, 0, 0);
    }

    /** Caso 19: nada retiene a las Activities ni crece sin límite. */
    static void testNoRetieneReferencias() throws Exception {
        Fake a = owner();
        for (int i = 0; i < 500; i++) {
            Fake b = secondary("n" + i);
            b.resolve(a);
            if (i % 2 == 0) {
                a.bridge.onNewIntent(b.started.get(0));
            }
            b.destroy();
            eq(null, field("forwardingFrom").get(b.bridge));
        }
        eq(501, BridgeSink.EVENTS.size());
        eq(1, ((List<?>) field("LIVE").get(null)).size());
        check(((Map<?, ?>) field("FORWARDS").get(null)).size() <= 64, "marcas acotadas");
        a.destroy();
        eq(0, ((List<?>) field("LIVE").get(null)).size());
    }

    // ------------------------------------------------------------------

    /** Android destruye la instancia y crea otra con su estado. */
    private static Fake recreate(Fake old) {
        Bundle state = new Bundle();
        old.bridge.onSaveInstanceState(state);
        old.bridge.destroy(false);
        Fake next = new Fake(old.name + "'", old.component, old.task);
        next.bridge.onActivityCreated(next, view("repetido"), state);
        return next;
    }

    private static void uris(String... expected) {
        List<String> got = new ArrayList<>();
        for (BridgeSink.Event event : BridgeSink.EVENTS) {
            // 1 versión, 'A' + longitud(2) + "VIEW", 'D' + longitud(2) + uri.
            int length = event.text.charAt(10);
            got.add(event.text.substring(11, 11 + length));
        }
        eq(Arrays.asList(expected), got);
    }

    private static void counts(int... expected) {
        eq(Arrays.toString(expected), Arrays.toString(BridgeSink.COUNTS));
    }

    private static Field field(String name) throws Exception {
        Field field = EngineIntentBridge.class.getDeclaredField(name);
        field.setAccessible(true);
        return field;
    }

    private static void check(boolean ok, String what) {
        if (!ok) {
            throw new AssertionError(what);
        }
    }

    private static void eq(Object expected, Object got) {
        check(expected == null ? got == null : expected.equals(got),
                "se esperaba " + expected + " y llegó " + got);
    }

    private static void reset() throws Exception {
        for (String name : new String[] {"FORWARDS", "STASHES"}) {
            ((Map<?, ?>) field(name).get(null)).clear();
        }
        ((List<?>) field("LIVE").get(null)).clear();
        Arrays.fill((int[]) field("UNREPORTED").get(null), 0);
        BridgeSink.EVENTS.clear();
        BridgeSink.linked = true;
        Arrays.fill(BridgeSink.COUNTS, 0);
        CALLS.clear();
        SYSTEM.tasks.clear();
        SYSTEM.tasks.add(new ActivityManager.AppTask(OWN_TASK));
    }

    public static void main(String[] args) throws Exception {
        int passed = 0;
        int failed = 0;
        for (Method method : EngineIntentBridgeTest.class.getDeclaredMethods()) {
            if (!method.getName().startsWith("test") || !Modifier.isStatic(method.getModifiers())) {
                continue;
            }
            reset();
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
