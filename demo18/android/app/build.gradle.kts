plugins {
    id("com.android.application")
}

android {
    namespace = "com.thinkly.uidemo18"
    // Si el SDK local no tiene platform 35, Android Studio lo descarga en la
    // primera sync (o bajamos este número al mayor instalado en
    // $ANDROID_HOME/platforms — ver BUILD.md).
    compileSdk = 35

    defaultConfig {
        applicationId = "com.thinkly.uidemo18"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        // El .so lo produce cargo-ndk en app/src/main/jniLibs/<abi>/.
        // arm64-v8a es el ABI OBLIGATORIO de la Fase 5 (emulador/AVD arm64
        // o dispositivo real). x86_64 es opcional para emuladores Intel
        // (requiere compilar el .so para ese target también).
        ndk {
            abiFilters += "arm64-v8a"
        }
    }

    // NativeActivity + hasCode=false (manifest): no hay código Java/Kotlin
    // que compilar ni AARs de Google; el APK es solo el .so + el manifest.
    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }
}
