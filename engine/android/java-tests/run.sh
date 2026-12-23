#!/bin/bash
# Pruebas JVM de EngineIntentBridge (TAREA 012-D), EngineBackBridge y EngineInsetsBridge. No necesitan SDK ni teléfono:
# `stubs/` simula lo mínimo de `android.*` y los nativos se sustituyen por un
# registro en memoria. Uso: engine/android/java-tests/run.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
java=$here/../java/com/thinkly/engine/android
mkdir -p "$out/src" "$out/classes"
# `native void f(args);` pasa a llamar a `BridgeSink.f(args)`.
perl -0pe '
  s/static native void nativeIntentEvent\((.*?)\);/static void nativeIntentEvent($1) { BridgeSink.event(generation, seq, origin, payload, javaDropped); }/s;
  s/static native void nativeHandoverCount\((.*?)\);/static void nativeHandoverCount($1) { BridgeSink.count(counter, amount); }/s;
' "$java/EngineIntentBridge.java" > "$out/src/EngineIntentBridge.java"
perl -0pe '
  s/static native boolean nativePlatformBack\((.*?)\);/static boolean nativePlatformBack($1) { return EngineBackBridgeTest.rust(receiver); }/s;
' "$java/EngineBackBridge.java" > "$out/src/EngineBackBridge.java"
perl -0pe '
  s/static native void nativeInsetsChanged\((.*?)\);/static void nativeInsetsChanged($1) { EngineInsetsBridgeTest.rust(receiver); }/s;
' "$java/EngineInsetsBridge.java" > "$out/src/EngineInsetsBridge.java"
javac -nowarn -d "$out/classes" $(find "$here/stubs" "$here/test" -name '*.java') "$out"/src/*.java
java -cp "$out/classes" com.thinkly.engine.android.EngineIntentBridgeTest
java -cp "$out/classes" com.thinkly.engine.android.EngineBackBridgeTest
java -cp "$out/classes" com.thinkly.engine.android.EngineInsetsBridgeTest
