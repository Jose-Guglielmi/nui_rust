package com.thinkly.engine.android;

import android.app.Activity;
import android.app.ActivityManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Looper;
import android.os.Process;
import android.os.SystemClock;
import android.util.Log;

import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Set;
import java.util.TreeSet;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Puente de intents de la Activity del motor hacia Rust (TAREA 012-B).
 *
 * <p>Copia los campos simples de cada intent (acción, URI, tipo MIME,
 * categorías, flags y extras de tipos simples) a un {@code char[]} acotado y
 * lo entrega a Rust con {@link #nativeIntentEvent}. No guarda la
 * {@code Activity} ni el {@code Context}, y solo conserva el {@code Intent}
 * mientras el evento no se entrega. No ejecuta, abre ni navega nada por su
 * cuenta; la única Activity que puede abrir es la propia (ver "Activity
 * secundaria").
 *
 * <p><b>Hilo:</b> todos los métodos corren en el hilo principal. Rust llama a
 * {@link #enable}/{@link #disable} desde un job de
 * {@code run_on_java_main_thread}; si llegan desde otro hilo se ignoran.
 *
 * <p><b>Antes de habilitar:</b> mientras Rust no llama a {@link #enable}, los
 * intents se guardan, ya serializados, hasta
 * {@link #MAX_PENDING_BEFORE_ENABLE}. Por encima se descarta el más nuevo y
 * se informa la cantidad a Rust con el siguiente evento.
 *
 * <p><b>Recreación:</b> el estado guardado lleva un identificador del
 * proceso. Si la Activity se recrea en el mismo proceso, el intent ya
 * entregado no se vuelve a enviar y los que quedaban sin enviar pasan todos,
 * en orden, a la instancia nueva. Si el proceso murió, se envía con origen
 * {@link #ORIGIN_RESTORED}.
 *
 * <p><b>Activity secundaria (TAREA 012-D, P038):</b> Android puede crear otra
 * instancia de la Activity con el motor ya en uso (por ejemplo, al compartir
 * desde la task de otra app). Esa instancia no arranca el motor:
 * {@link #resolveBusy} reenvía sus intents a la Activity que lo tiene, con el
 * componente propio y {@code NEW_TASK | CLEAR_TOP | SINGLE_TOP}. Así Android
 * la trae al frente y se los entrega por {@code onNewIntent}. Cada reenvío
 * lleva una marca de un solo uso: quien la presenta primero se queda con el
 * evento. Si Android no lo entregó cuando se destruye la secundaria, se entrega
 * dentro del proceso. Si la otra Activity no se puede traer al frente, se
 * cierra y esta toma el motor, salvo que esta tampoco esté a la vista.
 *
 * <p><b>Extras:</b> se leen con el cargador de clases de arranque, así que un
 * {@code Parcelable} o {@code Serializable} propio de una app no se instancia:
 * queda como no admitido. Se copian {@code String}, {@code boolean},
 * {@code int}, {@code long}, {@code float}, {@code double} y {@code null}.
 *
 * <p>El formato lo documenta {@code engine/src/android_intent.rs}
 * ({@code decode}). Los límites deben coincidir con los de Rust: una prueba
 * de Rust lee este archivo y los compara.
 */
final class EngineIntentBridge {

    private static final String TAG = "ThinklyIntent";

    static final int WIRE_VERSION = 1;
    static final int ORIGIN_INITIAL = 1;
    static final int ORIGIN_NEW = 2;
    static final int ORIGIN_RESTORED = 3;

    static final int MAX_PENDING_BEFORE_ENABLE = 16;
    static final int MAX_PAYLOAD_UNITS = 64 * 1024;
    static final int MAX_URI_UNITS = 8 * 1024;
    static final int MAX_SHORT_TEXT_UNITS = 256;
    static final int MAX_CATEGORIES = 16;
    static final int MAX_EXTRAS = 32;
    static final int MAX_EXTRA_TEXT_UNITS = 4 * 1024;

    private static final int REJECT_TOO_LARGE = 1;
    private static final int REJECT_UNREADABLE = 2;

    private static final String KEY_PROCESS = "com.thinkly.engine.intent.process";
    private static final String KEY_STASH = "com.thinkly.engine.intent.stash";
    /** Prefijo de la categoría con la que viaja la marca de un reenvío. */
    private static final String FORWARD_CATEGORY = "com.thinkly.engine.intent.FORWARDED.";

    // Resultado de resolveBusy. Deben coincidir con `BusyOutcome` de Rust.
    static final int BUSY_FORWARDED = 1;
    static final int BUSY_TAKE_OVER = 2;
    static final int BUSY_INCOMPATIBLE = 3;
    static final int BUSY_OWNER_STUCK = 4;
    static final int BUSY_ASK_AGAIN = 5;

    // Contadores para Rust. Deben coincidir con `Handover` de Rust.
    static final int COUNT_RECEIVED = 0;
    static final int COUNT_FORWARDED = 1;
    static final int COUNT_DIRECT = 2;
    static final int COUNT_TAKE_OVER = 3;
    static final int COUNT_INCOMPATIBLE = 4;
    static final int COUNT_FAILED = 5;
    static final int COUNT_DESTROYED = 6;
    private static final int COUNTERS = 7;

    private static final int MAX_FORWARDS = 64;
    private static final int MAX_STASHES = 8;
    private static final int FORWARD_FLAGS = Intent.FLAG_ACTIVITY_NEW_TASK
            | Intent.FLAG_ACTIVITY_CLEAR_TOP
            | Intent.FLAG_ACTIVITY_SINGLE_TOP;
    /** Permisos sobre URIs que la Activity secundaria recibió con el intent. */
    private static final int GRANT_FLAGS = Intent.FLAG_GRANT_READ_URI_PERMISSION
            | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
            | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
            | Intent.FLAG_GRANT_PREFIX_URI_PERMISSION;

    /** Identificadores crecientes por proceso: Rust descarta los repetidos. */
    private static final AtomicLong NEXT_SEQ = new AtomicLong(1);

    /** Distingue este proceso de uno anterior en el estado guardado. */
    private static final long PROCESS_TOKEN = processToken();

    // Estado del proceso, solo en el hilo principal.

    /** Puentes de las Activities vivas, de la más antigua a la más nueva. */
    private static final List<EngineIntentBridge> LIVE = new ArrayList<>();
    /** Reenvíos por marca. Valor {@code null}: ya entregado por otra vía. */
    private static final LinkedHashMap<String, Pending> FORWARDS = new LinkedHashMap<>();
    /** Eventos sin enviar de una Activity que Android está recreando. */
    private static final LinkedHashMap<Long, ArrayDeque<Pending>> STASHES = new LinkedHashMap<>();
    private static final int[] UNREPORTED = new int[COUNTERS];
    private static long nextToken = 1;

    /** Suma {@code amount} a un contador de diagnóstico de Rust. */
    private static native void nativeHandoverCount(int counter, int amount);

    /**
     * Nativo que entrega los eventos. Lo registra Rust con {@code RegisterNatives}
     * sobre ESTA clase (la que lo declara). Descriptor {@code (JJI[CI)V}.
     */
    private static native void nativeIntentEvent(
            long generation, long seq, int origin, char[] payload, int javaDropped);

    private static final class Pending {
        final long seq;
        final int origin;
        final char[] payload;
        /** Intent original, por si hay que reenviarlo. */
        final Intent source;

        Pending(long seq, int origin, char[] payload, Intent source) {
            this.seq = seq;
            this.origin = origin;
            this.payload = payload;
            this.source = source;
        }
    }

    private final ArrayDeque<Pending> pending = new ArrayDeque<>();
    /** Generación habilitada por Rust; 0 = sin habilitar. */
    private long generation;
    private boolean destroyed;
    private int droppedUnreported;
    private long stashId;
    /** Dueña del puente; {@code null} antes de crearla y tras destruirla. */
    private Activity activity;
    private ComponentName component;
    /** El motor lo usa otra Activity y los intents de esta se le reenvían. */
    private Activity forwardingFrom;
    /** La Activity está en primer plano. */
    private boolean resumed;
    /** Esta Activity nació de un reenvío: no se vuelve a reenviar. */
    private boolean bornFromForward;
    /** Está buscando Activities secundarias tapadas por esta. */
    private boolean probing;
    /** Marcas de los reenvíos hechos desde esta Activity. */
    private final List<String> sentTokens = new ArrayList<>();

    /** Intent con el que se creó la Activity. */
    void onActivityCreated(Activity self, Intent intent, Bundle savedInstanceState) {
        if (!isUiThread()) {
            return;
        }
        activity = self;
        component = self.getComponentName();
        LIVE.add(this);
        if (intent == null) {
            return;
        }
        int origin;
        if (savedInstanceState == null) {
            origin = ORIGIN_INITIAL;
        } else if (savedInstanceState.getLong(KEY_PROCESS, 0L) == PROCESS_TOKEN) {
            // Recreación en el mismo proceso: lo enviado no se repite y lo que
            // la instancia anterior no llegó a enviar se hereda.
            ArrayDeque<Pending> unsent = STASHES.remove(savedInstanceState.getLong(KEY_STASH, 0L));
            if (unsent != null) {
                pending.addAll(unsent);
            }
            return;
        } else {
            origin = ORIGIN_RESTORED;
        }
        bornFromForward = accept(intent, origin);
    }

    void onResumedChanged(boolean isResumed) {
        resumed = isResumed;
    }

    /** Intent nuevo con la Activity ya creada. */
    void onNewIntent(Intent intent) {
        if (!isUiThread() || intent == null) {
            return;
        }
        accept(intent, ORIGIN_NEW);
    }

    void onSaveInstanceState(Bundle outState) {
        if (!isUiThread() || outState == null) {
            return;
        }
        outState.putLong(KEY_PROCESS, PROCESS_TOKEN);
        if (stashId == 0) {
            stashId = NEXT_SEQ.getAndIncrement();
        }
        outState.putLong(KEY_STASH, stashId);
    }

    /** Rust registró el nativo: se envía lo guardado, en orden. */
    void enable(long newGeneration) {
        if (!isUiThread() || destroyed || newGeneration <= 0) {
            return;
        }
        generation = newGeneration;
        flushReports();
        while (generation != 0 && !pending.isEmpty()) {
            send(pending.pollFirst());
        }
    }

    /** Rust cerró la generación: no se envía nada más a ella. */
    void disable(long closedGeneration) {
        if (!isUiThread()) {
            return;
        }
        if (generation == closedGeneration) {
            generation = 0;
        }
    }

    /**
     * La Activity se destruye.
     *
     * @param finishing {@code false} si Android la va a recrear: lo que no se
     *     envió espera a la instancia nueva.
     */
    void destroy(boolean finishing) {
        if (destroyed) {
            return;
        }
        destroyed = true;
        generation = 0;
        forwardingFrom = null;
        activity = null;
        probing = false;
        LIVE.remove(this);
        deliverUnclaimed();
        if (!finishing && stashId != 0 && !pending.isEmpty()) {
            Iterator<ArrayDeque<Pending>> oldest = STASHES.values().iterator();
            while (STASHES.size() >= MAX_STASHES && oldest.hasNext()) {
                report(COUNT_DESTROYED, oldest.next().size());
                oldest.remove();
            }
            STASHES.put(stashId, new ArrayDeque<>(pending));
        } else if (!pending.isEmpty()) {
            report(COUNT_DESTROYED, pending.size());
            Log.w(TAG, "destroy: " + pending.size() + " intents sin enviar, descartados");
        }
        if (droppedUnreported > 0) {
            report(COUNT_DESTROYED, droppedUnreported);
            Log.w(TAG, "destroy dropped=" + droppedUnreported);
        }
        pending.clear();
    }

    // ------------------------------------------------------------------
    // Activity secundaria
    // ------------------------------------------------------------------

    /**
     * El motor está en uso por {@code owner}: decide qué pasa con {@code self}
     * y lo hace. Rust lo llama en el hilo principal, con {@code self} ya
     * creada, y mantiene válida a {@code owner} durante la llamada. Si devuelve
     * {@link #BUSY_ASK_AGAIN}, Rust repite la llamada poco después.
     *
     * @param ownerUnusable la generación de {@code owner} no puede recibir nada
     *     (falló y su cierre no prosperó).
     * @return una de las constantes {@code BUSY_*}.
     */
    int resolveBusy(Activity self, Activity owner, boolean ownerUnusable) {
        if (!isUiThread() || destroyed) {
            return BUSY_OWNER_STUCK;
        }
        if (forwardingFrom != null) {
            return BUSY_FORWARDED; // Otra secundaria ya se hizo cargo.
        }
        if (!self.getComponentName().equals(owner.getComponentName())) {
            report(COUNT_RECEIVED, pending.size());
            discardPending(COUNT_INCOMPATIBLE, "otra Activity del motor en uso");
            return BUSY_INCOMPATIBLE;
        }
        if (collectCovered(self, owner)) {
            return BUSY_ASK_AGAIN;
        }
        report(COUNT_RECEIVED, pending.size());
        ActivityManager.AppTask task = ownerUnusable || bornFromForward ? null : ownTask(self, owner);
        if (task == null && !ownerUnusable && !resumed) {
            // El usuario no está viendo esta Activity: quitarle el motor a la
            // otra cerraría la pantalla que sí ve.
            forwardingFrom = self;
            while (!pending.isEmpty()) {
                deliverDirect(pending.pollFirst());
            }
            self.finish();
            return BUSY_FORWARDED;
        }
        if (task == null) {
            owner.finish();
            if (!owner.isFinishing()) {
                discardPending(COUNT_FAILED, "la Activity anterior no se cierra");
                return BUSY_OWNER_STUCK;
            }
            if (Build.VERSION.SDK_INT >= 30) {
                self.setTranslucent(false); // La cambió collectCovered.
            }
            report(COUNT_TAKE_OVER, 1);
            return BUSY_TAKE_OVER;
        }
        boolean sameTask = self.getTaskId() == owner.getTaskId();
        if (sameTask) {
            // CLEAR_TOP se detiene en la instancia más alta que no esté
            // terminando: sin esto se encontraría a sí misma.
            self.finish();
        }
        forwardingFrom = self;
        if (pending.isEmpty()) {
            moveToFront(task);
        }
        while (!pending.isEmpty()) {
            forward(pending.pollFirst());
        }
        if (!sameTask) {
            self.finish();
        }
        return BUSY_FORWARDED;
    }

    /**
     * Junta los intents de las Activities secundarias que {@code self} tapa.
     *
     * <p>Si la otra app lanza varios intents seguidos, Android apila una
     * Activity por intent y solo crea la de arriba; las demás esperan a ser
     * visibles. Al saltar a la Activity del motor quedarían ahí, con su intent
     * sin entregar. Con {@code self} translúcida Android crea la siguiente;
     * aquí se toma su intent y se cierra, hasta que no aparece ninguna.
     *
     * @return {@code true} si hay que volver a mirar.
     */
    private boolean collectCovered(Activity self, Activity owner) {
        int task = self.getTaskId();
        EngineIntentBridge covered = null;
        for (EngineIntentBridge live : LIVE) {
            if (live == this || live.activity == owner || live.forwardingFrom != null
                    || live.generation != 0 || live.activity.getTaskId() != task) {
                continue;
            }
            if (live.probing) {
                return true; // Es la de arriba: ella recogerá a esta.
            }
            covered = live;
        }
        if (!probing) {
            if (Build.VERSION.SDK_INT < 30 || self.isTaskRoot() || !self.setTranslucent(true)) {
                return false;
            }
            probing = true;
            return true;
        }
        if (covered == null || !component.equals(covered.component)) {
            probing = false;
            return false;
        }
        // La de abajo es más antigua: sus intents van primero.
        while (!covered.pending.isEmpty()) {
            pending.addFirst(covered.pending.pollLast());
        }
        bornFromForward |= covered.bornFromForward;
        covered.forwardingFrom = covered.activity;
        covered.activity.finish();
        return true;
    }

    /**
     * Task de {@code owner}, o {@code null} si es de otra app: Android no deja
     * traerla al frente ni la encuentra al reenviar.
     */
    private static ActivityManager.AppTask ownTask(Activity self, Activity owner) {
        ActivityManager manager = (ActivityManager) self.getSystemService(Context.ACTIVITY_SERVICE);
        int id = owner.getTaskId();
        if (manager == null || id < 0) {
            return null;
        }
        for (ActivityManager.AppTask task : manager.getAppTasks()) {
            try {
                ActivityManager.RecentTaskInfo info = task.getTaskInfo();
                if (info != null && info.id == id) {
                    return task;
                }
            } catch (RuntimeException gone) {
                // La task desapareció entre la consulta y la lectura.
            }
        }
        return null;
    }

    private static void moveToFront(ActivityManager.AppTask task) {
        try {
            task.moveToFront();
        } catch (RuntimeException error) {
            Log.w(TAG, "moveToFront: " + error.getClass().getSimpleName());
        }
    }

    /** Reenvía el evento a la Activity del motor por medio de Android. */
    private void forward(Pending event) {
        String token = Long.toHexString(PROCESS_TOKEN) + "." + nextToken++;
        // Solo se olvidan marcas gastadas. Las vigentes las resuelve su
        // Activity al destruirse, así que no crecen sin límite.
        Iterator<Pending> oldest = FORWARDS.values().iterator();
        while (FORWARDS.size() >= MAX_FORWARDS && oldest.hasNext()) {
            if (oldest.next() == null) {
                oldest.remove();
            }
        }
        FORWARDS.put(token, event);
        sentTokens.add(token);
        Intent copy = new Intent(event.source);
        copy.setSelector(null);
        copy.setComponent(component);
        copy.addCategory(FORWARD_CATEGORY + token);
        copy.setFlags(FORWARD_FLAGS | (event.source.getFlags() & GRANT_FLAGS));
        try {
            try {
                forwardingFrom.startActivity(copy);
            } catch (SecurityException noGrant) {
                // El permiso sobre la URI ya no se puede ceder; el resto sí.
                copy.setFlags(FORWARD_FLAGS);
                forwardingFrom.startActivity(copy);
            }
        } catch (RuntimeException error) {
            // Lo resuelve deliverUnclaimed al destruirse esta Activity.
            Log.w(TAG, "reenvío rechazado: " + error.getClass().getSimpleName());
        }
    }

    /** Entrega dentro del proceso los reenvíos que Android no entregó. */
    private void deliverUnclaimed() {
        for (String token : sentTokens) {
            Pending event = FORWARDS.get(token);
            if (event == null) {
                continue; // Entregado.
            }
            // La marca queda gastada: si Android lo entrega tarde, se ignora.
            FORWARDS.put(token, null);
            deliverDirect(event);
        }
        sentTokens.clear();
    }

    /**
     * Entrega el evento a la Activity que tiene el motor o, si está
     * arrancando, a la más nueva de la misma clase.
     */
    private void deliverDirect(Pending event) {
        EngineIntentBridge target = null;
        for (EngineIntentBridge live : LIVE) {
            if (live.forwardingFrom == null && component.equals(live.component)
                    && (live.generation != 0 || target == null || target.generation == 0)) {
                target = live;
            }
        }
        if (target == null) {
            report(COUNT_FAILED, 1);
            Log.w(TAG, "reenvío sin receptor: id=" + event.seq + " descartado");
            return;
        }
        report(COUNT_DIRECT, 1);
        Log.i(TAG, "reenvío dentro del proceso: id=" + event.seq);
        target.enqueue(new Pending(
                NEXT_SEQ.getAndIncrement(), forwardedOrigin(event, ORIGIN_NEW),
                event.payload, event.source));
    }

    /** Un evento restaurado lo sigue siendo tras el reenvío. */
    private static int forwardedOrigin(Pending event, int arrival) {
        return event.origin == ORIGIN_RESTORED ? ORIGIN_RESTORED : arrival;
    }

    private void discardPending(int counter, String reason) {
        if (!pending.isEmpty()) {
            report(counter, pending.size());
            Log.w(TAG, pending.size() + " intents descartados: " + reason);
            pending.clear();
        }
    }

    /** Quita la marca de un reenvío y la devuelve, o {@code null}. */
    private static String takeToken(Intent intent) {
        Set<String> categories = intent.getCategories();
        if (categories == null) {
            return null;
        }
        for (String category : categories) {
            if (category != null && category.startsWith(FORWARD_CATEGORY)) {
                intent.removeCategory(category);
                return category.substring(FORWARD_CATEGORY.length());
            }
        }
        return null;
    }

    private static void report(int counter, int amount) {
        UNREPORTED[counter] += amount;
        flushReports();
    }

    private static void flushReports() {
        try {
            for (int counter = 0; counter < COUNTERS; counter++) {
                if (UNREPORTED[counter] > 0) {
                    nativeHandoverCount(counter, UNREPORTED[counter]);
                    UNREPORTED[counter] = 0;
                }
            }
        } catch (UnsatisfiedLinkError notYet) {
            // Aún no se registró el nativo: se informa al habilitar.
        }
    }

    // ------------------------------------------------------------------

    /** Devuelve {@code true} si el intent era un reenvío vigente. */
    private boolean accept(Intent intent, int origin) {
        if (destroyed) {
            return false;
        }
        String token = takeToken(intent);
        // Una marca desconocida (otro proceso, otra app) no vale nada: el
        // intent se trata como cualquier otro.
        if (token != null && FORWARDS.containsKey(token)) {
            Pending event = FORWARDS.get(token);
            if (event == null) {
                return false; // Ya se entregó dentro del proceso.
            }
            FORWARDS.remove(token);
            report(COUNT_FORWARDED, 1);
            enqueue(new Pending(
                    NEXT_SEQ.getAndIncrement(), forwardedOrigin(event, origin), event.payload, intent));
            return true;
        }
        enqueue(new Pending(NEXT_SEQ.getAndIncrement(), origin, encode(intent), intent));
        return false;
    }

    private void enqueue(Pending event) {
        if (forwardingFrom != null) {
            report(COUNT_RECEIVED, 1);
            forward(event);
        } else if (generation != 0) {
            send(event);
        } else if (pending.size() < MAX_PENDING_BEFORE_ENABLE) {
            pending.addLast(event);
        } else {
            droppedUnreported++;
            Log.w(TAG, "buffer lleno antes de habilitar: id=" + event.seq + " descartado");
        }
    }

    private void send(Pending event) {
        int dropped = droppedUnreported;
        try {
            nativeIntentEvent(generation, event.seq, event.origin, event.payload, dropped);
            droppedUnreported = 0;
        } catch (UnsatisfiedLinkError error) {
            // El nativo no está registrado: Rust no habilitó bien el puente.
            // Se deja de enviar; el resto de errores no se oculta.
            Log.w(TAG, "nativeIntentEvent no registrado; puente desactivado", error);
            generation = 0;
        }
    }

    // ------------------------------------------------------------------
    // Serialización
    // ------------------------------------------------------------------

    /** Serializa el intent. Nunca lanza: un fallo se envía como rechazo. */
    static char[] encode(Intent intent) {
        try {
            Encoder out = new Encoder();
            String action = intent.getAction();
            if (action != null) {
                if (action.length() > MAX_SHORT_TEXT_UNITS) {
                    return reject(REJECT_TOO_LARGE);
                }
                out.tag('A').text(action);
            }
            Uri data = intent.getData();
            if (data != null) {
                String uri = data.toString();
                if (uri.length() > MAX_URI_UNITS) {
                    return reject(REJECT_TOO_LARGE);
                }
                out.tag('D').text(uri);
            }
            String type = intent.getType();
            if (type != null) {
                if (type.length() > MAX_SHORT_TEXT_UNITS) {
                    return reject(REJECT_TOO_LARGE);
                }
                out.tag('T').text(type);
            }
            Set<String> categories = intent.getCategories();
            if (categories != null) {
                int copied = 0;
                int omitted = 0;
                for (String category : new TreeSet<>(categories)) {
                    if (category == null
                            || category.length() > MAX_SHORT_TEXT_UNITS
                            || copied >= MAX_CATEGORIES) {
                        omitted++;
                        continue;
                    }
                    out.tag('C').text(category);
                    copied++;
                }
                if (omitted > 0) {
                    out.tag('G').u32(omitted);
                }
            }
            out.tag('F').u32(intent.getFlags());
            encodeExtras(intent, out);
            if (out.overflow) {
                return reject(REJECT_TOO_LARGE);
            }
            return out.toArray();
        } catch (RuntimeException error) {
            Log.w(TAG, "intent ilegible: " + error.getClass().getSimpleName());
            return reject(REJECT_UNREADABLE);
        }
    }

    @SuppressWarnings("deprecation") // Bundle.get: el tipo se comprueba abajo.
    private static void encodeExtras(Intent intent, Encoder out) {
        Bundle extras;
        TreeSet<String> keys;
        try {
            extras = intent.getExtras();
            if (extras == null) {
                return;
            }
            // Cargador de arranque: clases propias de apps (Parcelable,
            // Serializable) no se pueden instanciar desde un intent externo.
            extras.setClassLoader(Object.class.getClassLoader());
            keys = new TreeSet<>();
            for (String key : extras.keySet()) {
                if (key != null) {
                    keys.add(key);
                }
            }
        } catch (RuntimeException error) {
            out.tag('X');
            return;
        }
        int copied = 0;
        int omitted = 0;
        for (String key : keys) {
            if (key.length() > MAX_SHORT_TEXT_UNITS || copied >= MAX_EXTRAS) {
                omitted++;
                continue;
            }
            Object value;
            try {
                value = extras.get(key);
            } catch (RuntimeException error) {
                out.tag('E').text(key).tag('U');
                copied++;
                continue;
            }
            out.tag('E').text(key);
            if (value == null) {
                out.tag('N');
            } else if (value instanceof String) {
                String text = (String) value;
                if (text.length() > MAX_EXTRA_TEXT_UNITS) {
                    out.tag('L');
                } else {
                    out.tag('S').text(text);
                }
            } else if (value instanceof Boolean) {
                out.tag('Z').unit(((Boolean) value) ? 1 : 0);
            } else if (value instanceof Integer) {
                out.tag('I').u32((Integer) value);
            } else if (value instanceof Long) {
                out.tag('J').u64((Long) value);
            } else if (value instanceof Float) {
                out.tag('F').u32(Float.floatToRawIntBits((Float) value));
            } else if (value instanceof Double) {
                out.tag('D').u64(Double.doubleToRawLongBits((Double) value));
            } else {
                out.tag('U');
            }
            copied++;
        }
        if (omitted > 0) {
            out.tag('K').u32(omitted);
        }
    }

    private static char[] reject(int reason) {
        return new char[] {
            (char) WIRE_VERSION, 'R', (char) (reason >>> 16), (char) (reason & 0xFFFF)
        };
    }

    /** Buffer UTF-16 acotado por {@link #MAX_PAYLOAD_UNITS}. */
    private static final class Encoder {
        private char[] buffer = new char[256];
        private int length;
        boolean overflow;

        Encoder() {
            unit(WIRE_VERSION);
        }

        Encoder unit(int value) {
            if (overflow) {
                return this;
            }
            if (length >= MAX_PAYLOAD_UNITS) {
                overflow = true;
                return this;
            }
            if (length == buffer.length) {
                char[] grown = new char[Math.min(buffer.length * 2, MAX_PAYLOAD_UNITS)];
                System.arraycopy(buffer, 0, grown, 0, length);
                buffer = grown;
            }
            buffer[length++] = (char) value;
            return this;
        }

        Encoder tag(char tag) {
            return unit(tag);
        }

        Encoder u32(int value) {
            return unit(value >>> 16).unit(value & 0xFFFF);
        }

        Encoder u64(long value) {
            return u32((int) (value >>> 32)).u32((int) value);
        }

        Encoder text(String text) {
            int len = text.length();
            if (length + 2 + len > MAX_PAYLOAD_UNITS) {
                overflow = true;
                return this;
            }
            u32(len);
            for (int i = 0; i < len; i++) {
                unit(text.charAt(i));
            }
            return this;
        }

        char[] toArray() {
            char[] result = new char[length];
            System.arraycopy(buffer, 0, result, 0, length);
            return result;
        }
    }

    private static long processToken() {
        long token = SystemClock.elapsedRealtimeNanos() ^ ((long) Process.myPid() << 40);
        return token == 0L ? 1L : token;
    }

    private static boolean isUiThread() {
        Looper main = Looper.getMainLooper();
        return main != null && Looper.myLooper() == main;
    }
}
