# Reglas R8 para los puentes Java del motor (entrada de texto y action mode).
#
# Rust resuelve por nombre (JNI) los métodos públicos de las Activities y
# registra los métodos nativos privados con RegisterNatives. R8 no debe
# eliminar ni renombrar las clases, sus miembros ni los nombres nativos.

-keep class com.thinkly.engine.android.ImeNativeActivity { *; }

# Convención explícita: preserva el nombre de los métodos nativos registrados.
-keepclasseswithmembernames class com.thinkly.engine.android.ImeNativeActivity {
    native <methods>;
}

# Vistas/conexión: sobrescriben métodos de framework y no se resuelven por
# reflexión, pero se conservan para evitar renombrados que dificulten el
# diagnóstico y el mantenimiento del puente.
-keep class com.thinkly.engine.android.EngineImeView { *; }
-keep class com.thinkly.engine.android.EngineInputConnection { *; }

# Action mode de selección (W3a): Rust resuelve por nombre los métodos
# públicos de ActionModeNativeActivity y registra el método nativo privado con
# RegisterNatives. R8 no debe eliminar ni renombrar la Activity, sus miembros ni
# el nombre nativeSelectionActionMode.
-keep class com.thinkly.engine.android.ActionModeNativeActivity { *; }

-keepclasseswithmembernames class com.thinkly.engine.android.ActionModeNativeActivity {
    native <methods>;
}

# Controlador: extiende ActionMode.Callback2 e implementa sus overrides de
# framework; se conserva completo para que los callbacks del framework y el
# diagnóstico no dependan de nombres ofuscados.
-keep class com.thinkly.engine.android.EngineSelectionActionMode { *; }

# Puente de intents: Rust registra sus nativos privados sobre esta clase.
-keep class com.thinkly.engine.android.EngineIntentBridge { *; }

# BACK de Android 13+: Rust registra `nativePlatformBack` por nombre y firma.
-keep class com.thinkly.engine.android.EngineBackBridge { *; }

# Insets: Rust registra `nativeInsetsChanged` por nombre y firma.
-keep class com.thinkly.engine.android.EngineInsetsBridge { *; }
