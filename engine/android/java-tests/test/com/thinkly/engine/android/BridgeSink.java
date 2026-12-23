package com.thinkly.engine.android;

import java.util.ArrayList;
import java.util.List;

/** Sustituye a los nativos de Rust. */
final class BridgeSink {
    static final class Event {
        final long generation;
        final long seq;
        final int origin;
        final String text;
        Event(long generation, long seq, int origin, char[] payload) {
            this.generation = generation;
            this.seq = seq;
            this.origin = origin;
            this.text = new String(payload);
        }
    }

    static final List<Event> EVENTS = new ArrayList<>();
    static final int[] COUNTS = new int[7];
    /** {@code false}: Rust todavía no registró los nativos. */
    static boolean linked = true;

    static void event(long generation, long seq, int origin, char[] payload, int dropped) {
        EVENTS.add(new Event(generation, seq, origin, payload));
    }

    static void count(int counter, int amount) {
        if (!linked) {
            throw new UnsatisfiedLinkError("nativeHandoverCount");
        }
        COUNTS[counter] += amount;
    }
}
