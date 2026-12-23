# Android

Requisitos y versiones: [platforms.md](platforms.md#android). Instalación:
[installation.md](installation.md#android).

## Abrir la app

1. Abrí un emulador arm64 desde Android Studio, en Device Manager, o conectá un
   teléfono con la depuración USB activada.
2. `nui devices` lo muestra como conectado.
3. `nui dev android` (o `nui dev -android` en la versión anterior de `nui`).

Con más de un dispositivo, elegí uno: `nui dev -android --serial emulator-5554` vale en las
dos versiones. Usá un emulador. Un teléfono es de alguien: pedí permiso antes.

La primera compilación de Android tarda más que la de escritorio, y Gradle descarga sus
componentes: necesita Internet una vez.

## Permisos

El manifiesto de `nui new` no pide ninguno. El de debug agrega Internet, para el hot
reload. **Una app que usa la red funciona en debug y falla en release** si no lo agregás
en `android/app/src/main/AndroidManifest.xml`, antes de `<application`:

```xml
<uses-permission android:name="android.permission.INTERNET" />
```

Usá siempre HTTPS: Android bloquea HTTP desde la versión 9. Pedí solo los permisos que la
app usa.

## Generar archivos

| Archivo | Para | Comando |
|---|---|---|
| APK de prueba | Instalar en un emulador | `nui build apk` |
| APK firmado | Repartir a mano | `nui build apk --release` |
| AAB | Google Play | `nui build aab` |

Con la versión anterior: `nui build` y `nui build --release`.

## Firma

La clave identifica a la app para siempre: **sin la misma clave no se puede publicar una
actualización.**

- Con clave propia: `NUI_KEYSTORE`, `NUI_KEYSTORE_PASSWORD`, `NUI_KEY_ALIAS` y
  `NUI_KEY_PASSWORD`. Las define la persona en su terminal. No las pidas por el chat, no
  las escribas en archivos del proyecto y no las muestres.
- Sin ellas, `--create-key` crea una local en `~/.nui`. La versión anterior la crea sin
  preguntar. Pedile a la persona que guarde una copia.

## Antes de publicar

- [ ] El identificador (`applicationId` en `android/app/build.gradle.kts`) es el
      definitivo.
- [ ] `versionCode` aumentó.
- [ ] Probaste el APK **de release** en un emulador: red, listas, volver, teclado.
- [ ] Está Internet en el manifiesto principal, si se usa.
- [ ] `android:allowBackup="false"` en `<application`, si la app guarda datos privados.
      Sin eso, Android los incluye en su copia de seguridad.

## Ciclo de vida

- En segundo plano no se dibuja y el sistema puede cerrar la app. Lo conectado
  con `persist_fallible` se guarda al salir; la pantalla vuelve si activaste
  `App::restoration`.
- Una variable `static` puede conservar su valor de la apertura anterior.
- `nui logcat` muestra los mensajes de la app.
