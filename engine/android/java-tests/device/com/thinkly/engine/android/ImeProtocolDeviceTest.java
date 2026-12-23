package com.thinkly.engine.android;

import android.content.Context;
import android.os.Looper;
import android.text.Editable;
import android.text.Selection;
import android.view.View;
import android.view.inputmethod.BaseInputConnection;
import java.util.ArrayDeque;

/**
 * Protocolo de edición del lado Java con el {@code Editable} y el
 * {@code BaseInputConnection} reales de Android. El test hace de Rust: publica
 * revisiones y lee los comandos que saldrían por JNI. Se ejecuta con
 * {@code app_process} (ver {@code run-device.sh}); no instala nada.
 */
public final class ImeProtocolDeviceTest {
    private static final int NONE = -1;
    private static final ArrayDeque<Command> SENT = new ArrayDeque<>();
    private static Context context;
    private static int passed;

    static final class Command {
        long session;
        long seq;
        long base;
        int kind;
        String shadow;
        int anchor;
        int caret;
        int compStart;
        int compEnd;
    }

    /** Sustituye al método nativo en la compilación de la prueba. */
    static void sink(long session, long seq, long base, int kind, char[] argument, int a, int b,
            char[] shadow, int anchor, int caret, int compStart, int compEnd) {
        Command c = new Command();
        c.session = session;
        c.seq = seq;
        c.base = base;
        c.kind = kind;
        c.shadow = new String(shadow);
        c.anchor = anchor;
        c.caret = caret;
        c.compStart = compStart;
        c.compEnd = compEnd;
        SENT.add(c);
    }

    static final class Host extends ImeNativeActivity {
        Host() {
            attachBaseContext(context);
        }

        /** Sin ventana no hay contenido donde colgar la vista del IME. */
        @Override
        public <T extends View> T findViewById(int id) {
            return null;
        }
    }

    /** Un editor con sesión 1 abierta sobre {@code text}, cursor al final. */
    static final class Editor {
        final ImeNativeActivity activity = new Host();
        final EngineInputConnection ic;

        Editor(String text) {
            SENT.clear();
            activity.enableTextInputBridge(ImeNativeActivity.PROTOCOL_VERSION);
            begin(1, text);
            EngineImeView view = new EngineImeView(activity);
            ic = new EngineInputConnection(view, activity, ImeNativeActivity.EditorSnapshot.create(
                    text.toCharArray(), text.length(), text.length(), NONE, NONE, 0, 0, 0));
            activity.onConnectionCreated(ic);
        }

        void begin(long session, String text) {
            activity.beginTextInput(session, ImeNativeActivity.PROTOCOL_VERSION,
                    text.toCharArray(), text.length(), text.length(), NONE, NONE, 0, 0, 0);
        }

        void full(long revision, long ack, String text, int anchor, int caret) {
            activity.applyTextInputSnapshot(1, revision, ack, text.toCharArray(), anchor, caret,
                    NONE, NONE, 0, 0, 0);
        }

        void state(long revision, long ack, int anchor, int caret) {
            activity.applyTextInputSelectionOnly(1, revision, ack, anchor, caret, NONE, NONE);
        }

        void is(String text, int anchor, int caret) {
            Editable e = ic.getEditable();
            eq(text, e.toString());
            eq(anchor + ":" + caret,
                    Selection.getSelectionStart(e) + ":" + Selection.getSelectionEnd(e));
        }
    }

    static void eq(Object expected, Object actual) {
        if (!expected.equals(actual)) {
            throw new AssertionError("esperado <" + expected + ">, real <" + actual + ">");
        }
    }

    static void check(String name, Runnable test) {
        try {
            test.run();
        } catch (Throwable error) {
            // Sin capturarlo, Android mata el proceso sin decir por qué.
            System.out.println("FALLA " + name);
            error.printStackTrace(System.out);
            System.exit(1);
        }
        passed++;
        System.out.println("ok " + name);
    }

    public static void main(String[] args) throws Exception {
        Looper.prepareMainLooper();
        Object thread = Class.forName("android.app.ActivityThread")
                .getMethod("systemMain").invoke(null);
        context = (Context) thread.getClass().getMethod("getSystemContext").invoke(thread);

        check("cada comando dice sobre qué revisión se emitió", () -> {
            Editor e = new Editor("abcd");
            e.ic.setComposingRegion(0, 4);
            eq(0L, SENT.getLast().base);
            e.state(7, 1, 0, 0);
            e.ic.setComposingRegion(0, 4);
            eq(7L, SENT.getLast().base);
            eq(2L, SENT.getLast().seq);
            eq(0, SENT.getLast().caret);
        });
        check("un movimiento de Rust mueve el cursor sin cambiar el texto", () -> {
            Editor e = new Editor("abcd");
            e.state(2, 0, 0, 0);
            e.is("abcd", 0, 0);
            e.ic.commitText("x", 1);
            e.is("xabcd", 1, 1);
            eq("xabcd", SENT.getLast().shadow);
            eq(2L, SENT.getLast().base);
        });
        check("la selección invertida conserva su dirección", () -> {
            Editor e = new Editor("abcd");
            e.state(2, 0, 4, 1);
            e.is("abcd", 4, 1);
            e.ic.setComposingRegion(0, 4);
            eq("4:1", SENT.getLast().anchor + ":" + SENT.getLast().caret);
            eq("0:4", SENT.getLast().compStart + ":" + SENT.getLast().compEnd);
        });
        check("lo que no cubre un comando en vuelo no se aplica ni cambia la base", () -> {
            Editor e = new Editor("abcd");
            e.ic.commitText("e", 1);
            e.state(2, 0, 0, 0);
            e.is("abcde", 5, 5);
            e.ic.commitText("f", 1);
            eq(0L, SENT.getLast().base);
            e.full(3, 2, "abcdef", 0, 0);
            e.is("abcdef", 0, 0);
            e.ic.commitText("x", 1);
            eq(3L, SENT.getLast().base);
        });
        check("un movimiento posterior resuelve el texto aparcado", () -> {
            Editor e = new Editor("");
            e.ic.commitText("ab", 1);
            e.ic.setComposingRegion(0, 2);
            e.full(2, 1, "ab", 2, 2);
            e.state(3, 2, 0, 0);
            e.is("ab", 0, 0);
            e.ic.commitText("x", 1);
            eq(3L, SENT.getLast().base);
        });
        check("el texto aparcado llega con la selección nueva", () -> {
            Editor e = new Editor("1");
            e.ic.commitText("a", 1);
            e.ic.commitText("b", 1);
            // Rust rechazó «a» y todavía no vio «b».
            e.full(2, 1, "1", 1, 1);
            e.is("1ab", 3, 3);
            e.state(3, 2, 0, 1);
            e.is("1", 0, 1);
        });
        check("una revisión vieja no reemplaza a la aparcada", () -> {
            Editor e = new Editor("a");
            e.ic.commitText("b", 1);
            e.ic.commitText("c", 1);
            e.full(5, 1, "ab", 0, 0);
            e.state(4, 2, 1, 1);
            e.is("abc", 3, 3);
            e.state(6, 2, 1, 1);
            e.is("ab", 1, 1);
        });
        check("repetir o atrasar una revisión no hace nada", () -> {
            Editor e = new Editor("abcd");
            e.state(3, 0, 1, 1);
            e.state(3, 0, 2, 2);
            e.state(2, 0, 3, 3);
            e.full(2, 0, "viejo", 0, 0);
            e.is("abcd", 1, 1);
        });
        check("un movimiento quita la composición que Rust terminó", () -> {
            Editor e = new Editor("");
            e.ic.setComposingText("hola", 1);
            e.state(2, 1, 0, 0);
            e.is("hola", 0, 0);
            eq(NONE, BaseInputConnection.getComposingSpanStart(e.ic.getEditable()));
            e.ic.commitText("x", 1);
            e.is("xhola", 1, 1);
        });
        check("los índices siguen en UTF-16 con pares sustitutos", () -> {
            Editor e = new Editor("a🙂b");
            e.state(2, 0, 3, 1);
            e.is("a🙂b", 3, 1);
            e.ic.commitText("x", 1);
            e.is("axb", 2, 2);
            // En medio de un par: se rechaza entero.
            Editor f = new Editor("a🙂b");
            f.state(2, 0, 2, 2);
            f.is("a🙂b", 4, 4);
        });
        check("un lote emite todos sus comandos con la misma base", () -> {
            Editor e = new Editor("hola");
            e.state(2, 0, 0, 0);
            SENT.clear();
            e.ic.beginBatchEdit();
            e.ic.setComposingRegion(0, 4);
            e.ic.commitText("Hola", 1);
            e.ic.commitText(" ", 1);
            e.ic.endBatchEdit();
            eq(3, SENT.size());
            for (Command c : SENT) {
                eq(2L, c.base);
            }
            e.is("Hola ", 5, 5);
        });
        check("otra sesión empieza de cero y no recibe lo anterior", () -> {
            Editor e = new Editor("uno");
            e.state(9, 0, 0, 0);
            e.activity.endTextInput(1);
            SENT.clear();
            e.ic.commitText("x", 1);
            eq(0, SENT.size());
            e.begin(2, "dos");
            e.state(10, 0, 0, 0);
            e.ic.beginNewSession(2, ImeNativeActivity.EditorSnapshot.create(
                    "dos".toCharArray(), 3, 3, NONE, NONE, 0, 0, 0));
            e.activity.onConnectionCreated(e.ic);
            e.is("dos", 3, 3);
            e.ic.commitText("x", 1);
            eq(2L, SENT.getLast().session);
            eq(1L, SENT.getLast().seq);
            eq(0L, SENT.getLast().base);
        });
        System.out.println("ImeProtocolDeviceTest: " + passed + " pruebas correctas");
        System.exit(0);
    }
}
