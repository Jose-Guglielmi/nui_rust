#!/bin/bash
# Pruebas del protocolo del IME con las clases reales de Android. Necesita el SDK
# y un emulador o teléfono: compila, copia un .dex a /data/local/tmp, lo corre con
# `app_process` y lo borra. No instala nada. Uso: run-device.sh <serial>
set -euo pipefail
serial=${1:?uso: run-device.sh <serial>}
here=$(cd "$(dirname "$0")" && pwd)
sdk=${ANDROID_HOME:-$HOME/Library/Android/sdk}
platform=$(ls -d "$sdk"/platforms/android-* | sort -V | tail -1)
tools=$(ls -d "$sdk"/build-tools/* | sort -V | tail -1)
adb=("$sdk/platform-tools/adb" -s "$serial")
out=$(mktemp -d)
remote=/data/local/tmp/ime-protocol-test-$$.dex
trap 'rm -rf "$out"; "${adb[@]}" shell rm -f "$remote" || true' EXIT
cp -R "$here/../java" "$out/java"
perl -0pi -e '
  s/private static native void nativeTextInputCommand\((.*?)\);/private static void nativeTextInputCommand($1) { ImeProtocolDeviceTest.sink(session, seq, baseRevision, kind, argument, a, b, shadow, anchor, caret, composingStart, composingEnd); }/s;
' "$out/java/com/thinkly/engine/android/ImeNativeActivity.java"
mkdir "$out/classes"
javac -nowarn --release 8 -Xlint:-options -encoding UTF-8 -cp "$platform/android.jar" -d "$out/classes" \
  $(find "$out/java" "$here/device" -name '*.java') 2>&1 | grep -v "^Note:" || true
"$tools/d8" --min-api 26 --lib "$platform/android.jar" --output "$out" $(find "$out/classes" -name '*.class')
"${adb[@]}" push "$out/classes.dex" "$remote" >/dev/null
"${adb[@]}" shell "CLASSPATH=$remote app_process / com.thinkly.engine.android.ImeProtocolDeviceTest"
