// Build raíz del scaffold Android de la demo (Fase 5).
//
// DECISIÓN v1: NativeActivity (plugin AGP sin Kotlin ni AARs — la actividad
// vive en el SO, el app es un .so de cargo-ndk). AGP 8.7 requiere Gradle 8.9+
// y JDK 17 (el wrapper fija 8.9 en gradle/wrapper/gradle-wrapper.properties).
plugins {
    id("com.android.application") version "8.7.2" apply false
}
