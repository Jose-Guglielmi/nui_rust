# Puente Java de entrada de texto (IME) para el motor

Fuente Java NUEVA y autónoma para servir un `InputConnection` real sobre una
`android.app.NativeActivity`, sin `EditText`, sin `GameActivity` y sin
AndroidX. La plantilla de `nui new` lo consume como source set Java
(`android:hasCode="true"`); este README documenta esas fuentes, el contrato JNI
y las reglas R8. El código se compiló y ejecutó en un **emulador API 34**; los
flujos cubiertos y sus límites están en §Estado de verificación. **No se
declara verificación en dispositivo físico ni en macOS.**

`ActionModeNativeActivity` hereda de `ImeNativeActivity` y añade el action mode
de selección, por lo que una aplicación puede tener ambos puentes en la misma
Activity (ver §Action mode de selección).

## Archivos

```text
engine/android/java/com/thinkly/engine/android/ImeNativeActivity.java
engine/android/java/com/thinkly/engine/android/EngineImeView.java
engine/android/java/com/thinkly/engine/android/EngineInputConnection.java
engine/android/java/com/thinkly/engine/android/ActionModeNativeActivity.java
engine/android/java/com/thinkly/engine/android/EngineSelectionActionMode.java
engine/android/consumer-rules.pro
engine/android/README.md
```

`ActionModeNativeActivity` es la Activity combinada: hereda este puente IME y
añade el action mode. `EngineSelectionActionMode` es su controlador.

Paquete: `com.thinkly.engine.android`.

## Integración en un consumidor (fuera del alcance de esta misión)

El consumidor debe:

1. Añadir el directorio Java a su source set. Ejemplo Kotlin DSL:

   ```kotlin
   android {
       sourceSets["main"].java.srcDir(
           rootProject.file("engine/android/java")
       )
   }
   ```

   Ejemplo Groovy:

   ```groovy
   android {
       sourceSets {
           main.java.srcDirs += "../../engine/android/java"
       }
   }
   ```

2. Poner `android:hasCode="true"` en `<application>` (antes los demos Android
   usaban `false`; con estas clases debe compilarse DEX).

3. Declarar la Activity como
   `com.thinkly.engine.android.ImeNativeActivity` (NO
   `android.app.NativeActivity`) y **conservar intacto** el
   `meta-data android.app.lib_name` con el nombre del cdylib:

   ```xml
   <activity
       android:name="com.thinkly.engine.android.ImeNativeActivity"
       android:exported="true"
       android:configChanges="orientation|keyboardHidden|screenSize|screenLayout|smallestScreenSize|keyboard|navigation">
       <meta-data
           android:name="android.app.lib_name"
           android:value="demoX" />
       <!-- intent-filter LAUNCHER igual que antes -->
   </activity>
   ```

   La subclase hereda el `onCreate` de `NativeActivity`: la carga de
   `libdemoX.so`, `ANativeActivity_onCreate`, el `Surface`, el
   `AInputQueue` y el ciclo de vida nativo siguen siendo los mismos. La
   subclase **no** llama a `setContentView`, no sustituye la vista nativa y
   solo añade una vista de 1×1 px como hermana.

   Si la aplicación también necesita el action mode de selección, se declara
   `com.thinkly.engine.android.ActionModeNativeActivity`: hereda de
   `ImeNativeActivity`, así que expone este mismo puente y añade el action
   mode en una sola Activity. No hay que elegir entre ambos ni declarar dos
   Activities; el nombre launcher y `android.app.lib_name` no cambian.

4. Si se usa R8/minify, incluir `engine/android/consumer-rules.pro` en las
   reglas de la aplicación. Mantiene la Activity, sus métodos públicos
   invocados por JNI y el nombre del método nativo registrado.

Requisitos asumidos por el código: Java 8, `minSdk 26`, `compileSdk 35`,
APIs de framework (sin AndroidX). No hay dependencias nuevas ni cambios de
Gradle/manifest en este slice.

## Contrato JNI

`ImeNativeActivity` declara UN ÚNICO método nativo, `private static`:

```java
private static native void nativeTextInputCommand(
        long session, long seq, long baseRevision, int kind,
        char[] argument, int a, int b,
        char[] shadow, int anchor, int caret,
        int composingStart, int composingEnd);
```

Descriptor JNI: **`(JJJI[CII[CIIII)V`**.

| # | Tipo Java | Significado |
|---|---|---|
| 1 | `long` | `session` |
| 2 | `long` | `seq` monótono por sesión |
| 3 | `long` | `baseRevision`: última revisión de Rust aplicada al emitir el comando |
| 4 | `int` | `kind` (tabla siguiente) |
| 5 | `char[]` | argumento de texto; `null` si el comando no lleva texto. `kind=10` usa `char[0]` |
| 6 | `int` | `a` |
| 7 | `int` | `b` |
| 8 | `char[]` | shadow completo resultante; `kind=10` usa `char[0]` vacío |
| 9 | `int` | selection `anchor` (UTF-16, puede ser mayor que caret) |
| 10 | `int` | selection `caret` (UTF-16) |
| 11 | `int` | composingStart UTF-16, `-1` si no hay composición |
| 12 | `int` | composingEnd UTF-16, `-1` si no hay composición |

`shadow` es el texto de PRESENTACIÓN completo (confirmado + preedit) en
UTF-16; `anchor`/`caret`/`composingStart`/`composingEnd` indexan ese mismo
texto. `-1/-1` significa «sin composición». En el shadow de SALIDA un rango
vacío (`composingStart == composingEnd`) se conserva tal cual lo reporte el
`Editable`; en snapshots de ENTRADA (begin/apply) un rango vacío se normaliza
a None. No se envía un texto confirmado separado.

### `kind`

| kind | Operación del protocolo | `argument` | `a` / `b` |
|---|---|---|---|
| 1 | `SetComposingText` | texto RAW del request | `0 / 0`; NO se exige igualdad con el shadow. Android puede normalizar y un texto vacío puede dejar composición None. Solo se valida integridad UTF-16/bounds |
| 2 | `SetComposingRegion` | `null` | rango de composición RESULTANTE, ordenado y clamped (`start / end`) |
| 3 | `CommitText` | texto confirmado | `0 / 0` |
| 4 | `FinishComposing` | `null` | `0 / 0`; shadow sin composición (rango vacío = None) |
| 5 | `DeleteSurrounding` UTF-16 | `null` | `before / after` (unidades UTF-16, saneadas a ≥0) |
| 6 | `DeleteSurrounding` code points | `null` | `before / after` (code points, saneados a ≥0) |
| 7 | `SetSelection` | `null` | `anchor / caret` RESULTANTES clamped (direccionales) |
| 8 | `PerformEditorAction` | `null` | código Android `IME_ACTION_*`; `b = 0` |
| 9 | `CloseConnection` | `null` | `0 / 0`; shadow sin composición; cierra la conexión, NO la sesión |
| 10 | `RESYNC_REQUIRED` | `char[0]` vacío | `0 / 0`; `shadow = char[0]` vacío y comp `-1/-1`. Canal de error fuera de las operaciones normales |

Códigos Android publicados en `kind = 8` (sin `super`, para no duplicar el
Enter/acción):

| Acción del protocolo | Código Android |
|---|---|
| `None` | `EditorInfo.IME_ACTION_NONE` (1) |
| `Done` | `IME_ACTION_DONE` (6) |
| `Next` | `IME_ACTION_NEXT` (5) |
| `Go` | `IME_ACTION_GO` (2) |
| `Search` | `IME_ACTION_SEARCH` (3) |
| `Send` | `IME_ACTION_SEND` (4) |

Cualquier otro código Android (`UNSPECIFIED`, `PREVIOUS`, …) se normaliza a
`IME_ACTION_NONE`; nunca se inventa una acción distinta.

### Resync explícito (`kind = 10`)

Si un shadow no se puede publicar (surrogates incompletos, bounds inválidos,
límite de 4 MiB, transmutación de op, o el `Editable` no produce un shadow
válido), Java **no lo descarta en silencio**:

1. invalida la conexión y bloquea toda publicación de esa sesión;
2. emite `kind = 10` por el MISMO `nativeTextInputCommand` (firma invariante
   `(JJJI[CII[CIIII)V`), con `session` actual, siguiente `seq`, `argument` y
   `shadow` vacíos, anchor/caret 0 y comp `-1/-1` — **sin payload de texto**;
3. espera un `endTextInput` y un **Begin nuevo con snapshot** de Rust.

La secuencia por sí sola no expone el fallo; el canal explícito es `kind=10`.
El lado Rust cierra la sesión al recibir 10, hace `End` (si aplica) y un
`Begin` nuevo con snapshot completo. Si no hay bridge listo o no queda `seq`,
Java solo invalida localmente y no llama al nativo.
`lastSentSeq` avanza antes de la llamada; un fallo JNI produce un halt
explícito sin reintentar el mismo `seq`.

### Campos `kind`/`action` de los snapshots (begin/apply)

- `kind`: `0 = SingleLine`, `1 = MultiLine` (`TextInputKind` del protocolo).
- `keyboard`: `0 = Text`, `1 = Number`, `2 = Decimal`, `3 = Phone`,
  `4 = Email`, `5 = Url` (`KeyboardType` del protocolo).
- `action`: ordinal del enum estable de `text_input.rs`:
  `0 = None`, `1 = Done`, `2 = Next`, `3 = Go`, `4 = Search`, `5 = Send`.
  El puente rechaza un snapshot completo si el ordinal está fuera de 0–5.

Para `TextField` single-line, `on_enter`/Submit anuncia `Done`; la política
`EnterAction::Next` anuncia `Next`; si no hay handler se conserva `None`.
`TextArea` sigue anunciando `None`. En `EngineInputConnection`,
`performEditorAction` confirma primero una composición activa (publica
`FinishComposing`) y luego `PerformEditorAction`. Si llega la acción sin ese
finish, `TextField` también materializa el preedit antes del handler. Así,
`None`, `Done` y `Next` despachan el mismo handler que `Enter`, después de que
`on_change` observe el valor confirmado; la acción no genera un segundo
submit. `Go`/`Search`/`Send` no se inventan ni se reinterpretan como submit.

Un IME también puede entregar Enter mediante `sendKeyEvent(KEYCODE_ENTER)`.
Con preedit single-line, la conexión confirma y convierte el down de Enter en
la acción de editor anunciada, consumiendo el up pareado: no reenvía una
segunda tecla ni duplica submit. La misma intercepción se aplica en
`EngineImeView.dispatchKeyEvent` antes de delegar la tecla física a
`NativeContentView`, porque los teclados hardware suelen llegar por
NativeActivity/winit y no por `InputConnection.sendKeyEvent`. El finish publica
la selección sin composición (`updateSelection`) antes de la acción; un eco de
`performEditorAction` de la misma acción se consume durante la pareja down/up
o dentro de una ventana de 500 ms posterior, incluso si `restartInput`
reemplaza la conexión. Sin preedit, y para TextArea/multiline, se conserva la
ruta nativa normal. En escritorio, Enter físico con preedit sigue sin enviar
el formulario.

## Métodos públicos que Rust invocará por JNI

Todos menos `enableTextInputBridge` exigen el hilo principal de Java (Rust
debe usar `AndroidApp::run_on_java_main_thread`). Si se llaman desde otro
hilo se descartan sin tocar la UI. `enableTextInputBridge` solo modifica flags
`volatile` y puede llamarse desde cualquier hilo.

| Método Java | Descriptor JNI |
|---|---|
| `void beginTextInput(long,int,char[],int,int,int,int,int,int,int)` | `(JI[CIIIIIII)V` |
| `void applyTextInputSnapshot(long,long,long,char[],int,int,int,int,int,int,int)` | `(JJJ[CIIIIIII)V` |
| `void endTextInput(long)` | `(J)V` |
| `void showTextInput(long)` | `(J)V` |
| `void hideTextInput(long)` | `(J)V` |
| `void enableTextInputBridge(int)` | `(I)V` |

Órdenes:

```text
beginTextInput(session, protocol, text, anchor, caret,
               composingStart, composingEnd, kind, action, keyboard)

applyTextInputSnapshot(session, revision, ackSeq, text, anchor, caret,
                       composingStart, composingEnd, kind, action, keyboard)

endTextInput(session)
showTextInput(session)
hideTextInput(session)
```

Flujo de handshake:

1. Rust registra `nativeTextInputCommand` con `RegisterNatives` en la clase que
   lo declara (`com/thinkly/engine/android/ImeNativeActivity`), resolviendo la
   clase real de la Activity y ascendiendo por la jerarquía. Con
   `ActionModeNativeActivity` la clase real es la subclase; el nativo sigue
   declarado en `ImeNativeActivity`.
2. Rust llama a `enableTextInputBridge(2)`.
3. Rust llama a `beginTextInput(...)` con el editor sembrado.
4. Rust llama a `showTextInput(session)` cuando quiera mostrar el teclado.

`enableTextInputBridge` con un valor distinto de `1` deja el puente
desactivado. Mientras no esté activado **no se invoca el método nativo**, de
modo que una carrera no produce `UnsatisfiedLinkError`. No hay
`System.loadLibrary` ni `JNI_OnLoad` en Java.

### Diferencias deliberadas con `TextInputSnapshot` de Rust

- `beginTextInput` no recibe `revision`/`ackSeq`: el protocolo Begin los fija
  a `revision = 0`, `lastSentSeq = 0`, `ack = 0`.
- `applyTextInputSnapshot` no recibe `protocol`: se validó en begin. Tampoco
  recibe `cursor_rect`: el protocolo neutral actual no transporta geometría y el
  puente Java no inventa coordenadas. La notificación al IME es local:
  `InputMethodManager.updateSelection` y, si el IME pide monitor, un
  `CursorAnchorInfo` **solo con selección** (sin composición, matriz,
  insertion marker ni bounds). Añadir geometría al protocolo sería un cambio
  de API/JNI aparte.
- El `char[]` de entrada se convierte a `String` solo después del preflight de
  tamaño; un array mayor de 4 MiB se rechaza sin materializar el texto.

## Política de sesión, revisión, secuencia y ack

- `session == 0` está reservado: `beginTextInput(0, …)` desactiva la sesión y
  no publica eventos. Ningún comando se publica sin sesión válida.
- `beginTextInput` siembra la sesión sin robar foco y **no emite eventos
  nativos/JNI ni mutaciones hacia Rust**. Si ya existía una conexión (Begin de
  nuevo sobre la misma vista), se reutiliza y se resiembra sin eventos de
  protocolo; en ese caso sí puede notificar localmente al IME el estado
  resembrado mediante `updateSelection` (y, con monitor de cursor activo, un
  `CursorAnchorInfo` solo de selección).
- `endTextInput(session)` solo actúa si la sesión coincide. Un end viejo nunca
  invalida ni confirma la sesión actual. No publica un commit.
- `showTextInput`/`hideTextInput`/`applyTextInputSnapshot` ignoran sesiones
  viejas.
- Cada comando publicado usa `seq = lastSentSeq + 1`. En operación normal no
  se inventan huecos; el primer comando de una sesión es `seq = 1`.
  `lastSentSeq` avanza antes de la llamada nativa: un fallo JNI deja un hueco
  explícito, invalida la sesión y no reintenta el mismo `seq`.
- `applyTextInputSnapshot`:
  - `ackSeq > lastSentSeq` es imposible (Rust no puede confirmar lo no
    enviado): se ignora el snapshot.
  - `ackSeq < lastAckSeq` (ack retrocede): se ignora.
  - Revisión aplicada stale: `revisionIn < revision` se ignora. Misma revisión
    con `ackSeq <= lastAckSeq` es duplicado.
  - El pending se ordena por la tupla **(revisión, ack)**: una misma revisión
    con ack mayor no se ignora solo porque `revision <= pendingRevision`.
  - `ackSeq < lastSentSeq`: el snapshot no cubre comandos en vuelo. Se guarda
    como ÚLTIMO pending por (revisión, ack) y **no** se aplica, para no pisar
    la edición local pendiente de confirmar.
  - `ackSeq >= lastSentSeq`: cubre lo enviado; se aplica, se actualiza
    `revision`/`lastAck` y se descarta el pending. Si el mismo snapshot estaba
    pending y ahora cubre, se permite reaplicarlo (antes no se aplicó).
- Una sesión invalidada por `kind=10` o por agotamiento de `seq` no vuelve a
  publicar hasta un Begin nuevo de Rust. `endTextInput` sí puede cerrarla.
- `endTextInput`/`onDestroy` invalidan la sesión; ningún comando de una
  conexión retirada vuelve a publicarse.

### Aplicación de composición desde Rust

Al aplicar un snapshot que cubre los comandos en vuelo, se reemplaza el texto
completo del `Editable`, se fija la selección y, si hay composición no vacía,
se marca con la API pública
`BaseInputConnection.setComposingRegion(start, end)` (verificada en API 26+).
No se usan spans privados ni un workaround de substring/`setComposingText`.
Al final se restaura la selección DIRECCIONAL `anchor/caret`. En snapshots de
entrada, una composición vacía se normaliza a None.

### Ecos IME durante un long press pendiente

Con presenter nativo, la ventana protegida del gate de ecos IME no se limita al
long press: incluye (a) un long press o gesto táctil pendiente (dedo aún DOWN,
`Started` sin `Ended`); (b) una selección activa con menú/tiradores abiertos
(`selection.is_active()`); y (c) el arrastre de un tirador
(`selection.dragging()`). Mientras dure cualquiera de ellas, un comando
puramente de estado IME (`SetSelection`, `SetComposingRegion`,
`FinishComposing`, `SetComposingText` vacío) **no se aplica**: se ignora su
shadow, se conservan selección, tiradores y pending, y se reafirma el snapshot
canónico Rust→Java sin repintado ni `on_change`. `FinishComposing` se trata como
cierre de estado en esta ventana; el IME puede reenviarlo cuando el gesto haya
terminado. `CommitText`, `DeleteSurrounding`, `SetComposingText` no vacío y
`PerformEditorAction` son comandos reales: desactivan la UI táctil y siguen el
camino normal de aplicación/publicación, con `on_change` si cambió el texto
confirmado.

### Auto-reveal del caret en el protocolo

El reveal post-layout es un contrato **por widget**: no se promete paridad entre
`TextField` y `TextArea`.

**`TextField`:** `apply_text_input_event` sincroniza visuales solo si el
`Disposition` es `Applied` con `repaint: true`, pero rearma el reveal para todo
`Applied` de comando que pasa por la aplicación normal, incluido `SetSelection`
redundante con `repaint: false` y `PerformEditorAction` (que no muta texto ni
dispara `on_change`; Done/Next/None despachan el handler de Enter). La excepción es el gate de ecos IME durante un pending: responde
`Applied` con `repaint: false` sin armar reveal porque no muta ni repinta. Así
puede recentrarse/revelarse un caret fuera de viewport sin repintar texto ni
volver a emitir `on_change`. `EndSession` no arma reveal: descarta el preedit y,
si lo había, sincroniza visuales; no publica `on_change`. El hook post-layout de
un solo uso usa el caret de PRESENTACIÓN (incluye el preedit) y el `scroll_max`
fresco de ese layout; no se aplica un offset con geometría vieja. Cubre
`CommitText`, `SetComposingText` (preedit), el reemplazo de una selección por
commit (pegado nativo sobre selección), `SetSelection`, `PerformEditorAction` y
tecleo continuo por commits. Un texto que cabe deja el offset en 0; con layout
limpio el reveal no instala hook y el hook consumido no se acumula entre
eventos. `Disposition`, `on_change`, la composición y el `ImeEvent` legacy no
cambian.

**`TextArea` (implementación actual, sin paridad prometida):** en `Applied` de
comando, arma reveal y sincroniza visuales SOLO si `repaint: true`; un
`SetSelection` redundante con `repaint: false` no instala hook, y
`PerformEditorAction` se acepta sin repintar ni armar reveal. En `EndSession`,
si había preedit, lo descarta, limpia afinidades, arma reveal y sincroniza; sin
preedit no arma reveal. `on_change` conserva la regla de texto confirmado.

Checklist de auto-reveal (la evidencia >80/>113 es de `TextField`; no se
extrapola a `TextArea`):

- [x] `TextField`, texto largo por commits (>80 y >113 caracteres): el caret
  confirmado queda visible; auto-scroll validado previamente en emulador API 34.
- [ ] `TextField`, `Applied` con `repaint: false` (p. ej. `SetSelection`
  redundante): rearma reveal sin emitir `on_change`.
- [ ] `TextField`, `PerformEditorAction(Done|Next)` sin mutación: `Applied`,
  despacho Submit/Next una vez y reveal rearmado mientras conserve el foco.
- [ ] `TextField`, eco state-only durante pending: `Applied` con
  `repaint: false` sin armar reveal.
- [ ] `TextField`, preedit largo: se revela el extremo de presentación.
- [ ] `TextField`, reemplazo/pegado sobre una selección: caret final visible.
- [ ] `TextField`, tecleo continuo por commits: sin hooks acumulados ni saltos.
- [ ] `TextArea`, `Applied` con `repaint: true`: arma reveal y sincroniza.
- [ ] `TextArea`, `Applied` con `repaint: false` o `PerformEditorAction`: no
  arma reveal ni repinta.
- [ ] `TextArea`, `EndSession` con preedit: lo descarta, arma reveal y
  sincroniza.
- [ ] `TextArea`, `EndSession` sin preedit: no arma reveal.
- [ ] `TextField`/`TextArea`, texto corto: offset 0 y sin scroll inventado.
- [ ] `TextField`/`TextArea`, `Disposition`/`on_change`/composición intactos
  salvo la diferencia de reveal descrita.

Los casos sin marcar siguen siendo contrato a verificar; no se presentan como
probados.

## Supresión de comandos internos

`EngineInputConnection` incrementa una profundidad de mutación alrededor de
cada llamada a `super` y, al terminar, lee el `Editable` resultante:

- `commitText` puede finalizar la composición internamente: ese
  `finishComposingText` anidado se ejecuta en `super` pero **no** publica; la
  operación externa publica exactamente un `kind = 3`.
- `deleteSurroundingTextInCodePoints` puede reentrar en
  `deleteSurroundingText`: la llamada anidada no publica; se emite un único
  `kind = 6`.
- `setComposingText`, `setComposingRegion`, `setSelection`, `finishComposing` y
  las dos variantes de borrado siguen el mismo patrón «super primero, shadow
  después». No se calcula `newCursorPosition` a mano: manda la selección que
  deja la plataforma.

`closeConnection` retira los spans de composición públicos, lee un shadow sin
composición, cierra la conexión y publica como máximo un `kind = 9`. No cierra
la sesión: una reconexión mientras la Activity viva continúa con la misma
sesión y la misma secuencia. Si el cierre llega después de un
`endTextInput`, la sesión ya no es válida y no se publica nada.

## Vista IME: foco, toques, accesibilidad y autofill

`EngineImeView`:

- 1×1 px, fondo `null`, padding 0, no clicable ni long-clicable.
- `IMPORTANT_FOR_ACCESSIBILITY_NO` y `IMPORTANT_FOR_AUTOFILL_NO`; sin
  descripción de contenido ni guardado de estado. TalkBack/autofill no ven un
  editor falso.
- Nace NO focusable. Solo `showTextInput`/una ganancia de foco con
  `wantsImeVisible` la hacen focusable y piden foco. `hideTextInput` retira el
  foco y lo devuelve (best-effort) a la `NativeContentView` capturada, sin
  recrear la Activity.
- `showSoftInput(this, 0)` va posteado una sola vez y sin `SHOW_FORCED`; no
  hay bucles de reintento. Una solicitud explícita de `showTextInput` se
  consume una sola vez: `onWindowFocusChanged` solo actúa como fallback si la
  solicitud llegó antes de que la ventana tuviera foco. Un cierre del IME con
  Back no se reabre espontáneamente en cada foco; hace falta otra llamada
  explícita de Rust a `showTextInput`.
- `recreate()` conserva la ventana: si ya tenía el foco, Android no avisa a la
  Activity nueva. Al crear la ventana de cada generación, Rust consulta
  `hasWindowFocus()` en el hilo principal y, si es `true`, llama a
  `onWindowFocusChanged(true)`. Una subclase puede recibir ese aviso repetido.
- Antes de `showSoftInput`, el show posteado llama
  `InputMethodManager.restartInput(this)` como máximo **una vez por sesión**
  (sentinel por id de sesión, reseteado al detach). Es una contingencia para
  dispositivos en los que IMMS conserva la vista servida pero con una
  `InputConnection` nula o de plataforma: fuerza a pedir una conexión nueva
  (`onCreateInputConnection`, que crea `EngineInputConnection`) y a refrescar
  `EditorInfo`. No se repite en cada show de la misma sesión, no hay
  reintentos, y la sesión solo se marca si la llamada no lanza (falla cerrada,
  sin logs de texto).
- No se toca `WindowInsets`, `adjustResize` ni el layout de la ventana; se usa
  el `InputMethodManager` estándar de API 26+.

## Teclado hardware

Si la vista IME tiene foco (IME visible), el despacho normal de la ventana
llega a `EngineImeView.dispatchKeyEvent`, que:

1. llama **una vez** a `super.dispatchKeyEvent(event)`;
2. si no se consume y es Enter con preedit de un snapshot single-line, la
   `EngineInputConnection` publica `FinishComposing` y luego la acción
   (`None`/`Done`/`Next`), consume down y up pareados y no reenvía Enter a Rust;
3. en los demás casos delega **una vez** a
   `nativeContentView.dispatchKeyEvent(event)`;
4. si la `NativeContentView` no existe (routing inválido), devuelve `false`
   sin inventar otra entrega.

No se vuelve a llamar a `super` con el mismo evento desde la Activity (la
Activity NO sobrescribe `dispatchKeyEvent`). BACK sigue la prioridad IME/editor →
selección/action mode → pila LIFO de la app → `Activity.finish()`, llegue por la
tecla o por `OnBackInvokedCallback` (ver «BACK» más abajo). Requiere declarar `ImeNativeActivity` o
`ActionModeNativeActivity` (la subclase combinada); una `NativeActivity`
estándar no incluye este puente Java. Enter sin composición y teclas distintas
de Enter mantienen la entrega nativa existente; TextArea/multiline no se
intercepta.

La Activity desregistra el callback al destruirse. La referencia a los tipos
API 33 está aislada en una clase auxiliar, así que la misma fuente conserva
compatibilidad con `minSdk 26`.

## Límites y validación

- 4 MiB UTF-8 (`text_input.rs::MAX_TEXT_BYTES`) por argumento y por shadow.
  El preflight Java mide sin asignar memoria y rechaza antes de convertir a
  `char[]`; no se escribe texto en logs.
- Surrogates UTF-16 incompletos, índices fuera de rango, cortes en medio de un
  par sustituto, `composingStart > composingEnd`, `kind`/`action` fuera de
  rango o un shadow no publicable: no se trunca en silencio. En salida se
  invalida la conexión y se emite `kind=10`; en snapshots de entrada se
  rechaza el snapshot completo.
- Consultas (`getTextBeforeCursor`, `getTextAfterCursor`, `getSelectedText`,
  `getCursorCapsMode`, `getExtractedText`) se sirven localmente sin JNI.
  **NO** se sobrescribe `getSurroundingText`: su firma pública cambió en API
  31+ (devuelve `SurroundingText`, no `CharSequence`), así que se hereda la
  implementación de `BaseInputConnection`; no se asume la firma antigua ni se
  llama manualmente en minSdk 26. No se garantiza la conservación de estilos
  (el extracted text es texto plano) y no se emite `updateExtractedText`.
- `getExtractedText` devuelve el texto completo con `startOffset = 0` y
  `partialStartOffset = partialEndOffset = -1`; `hintMaxChars` se ignora para
  no truncar.
- `requestCursorUpdates(int)` acepta `CURSOR_UPDATE_IMMEDIATE` y
  `CURSOR_UPDATE_MONITOR`; bits desconocidos devuelven `false` sin mutar
  estado, y `mode == 0` cancela el monitor y devuelve `true`. Devuelve
  `false` si la conexión está cerrada/detached, no hay `Editable`, no se está
  en el hilo UI o la sesión no es la vigente. La variante de dos argumentos
  (API 33+) delega en la misma lógica e ignora `filter` (advisory).
- `onTopResumedActivityChanged` existe desde API 29. En API 29+ un `false`
  cierra el menú por lifecycle sin depender de `Focused(false)`. En API < 29
  no se invoca: `topResumed` queda `true` por defecto y la salida de primer
  plano se cubre con `onPause`, `onStop`, `onUserLeaveHint` y
  `TRIM_MEMORY_UI_HIDDEN`, idempotentes entre sí.
- La vía garantizada es `InputMethodManager.updateSelection` (selección
  ordenada, composición inválida `-1/-1`), deduplicada y emitida tras Begin,
  snapshot de Rust, `setSelection` y cada mutador; no se emite tras End,
  cierre o detach. Con monitor habilitado se intenta además
  `updateCursorAnchorInfo` con un `CursorAnchorInfo` **solo de selección**:
  sin `composingText`, `Matrix`, insertion marker, bounds de caracteres ni de
  editor, y sin contenido. Si la plataforma rechaza un anchor info sin
  geometría, la actualización se descarta (falla cerrado): no se inventan
  coordenadas y `updateSelection` sigue funcionando.
- Solo se publican las mutaciones enumeradas en la tabla `kind`. Llamadas
  directas del IME a `replaceText`, `commitCompletion`, `commitCorrection` o
  `sendKeyEvent` de teclas distintas de Enter single-line no tienen operación
  neutral en el protocolo actual: mutan el `Editable` local (o despachan
  teclas) pero no generan un comando de texto. Enter con composición
  single-line es la excepción descrita arriba: publica FinishComposing y
  PerformEditorAction. Los IMEs que usen las otras operaciones quedan fuera de
  la garantía de shadow completo; debe validarse en QA.

## R8

`consumer-rules.pro` conserva:

- `ImeNativeActivity` completa (métodos públicos invocados por JNI, método
  nativo privado y su nombre);
- `EngineImeView` y `EngineInputConnection` (overrides de framework que R8 no
  debe renombrar).

## Estado de verificación

El código Java y el puente se compilaron y ejecutaron en un **emulador API 34**
para los flujos de entrada de texto y menú nativo listados en §Estado de
verificación (action mode). No se declara verificación en dispositivo físico ni
en macOS, ni un build reproducible fuera de ese emulador. El verificador
independiente sigue siendo quien valida las firmas públicas y los entornos no
cubiertos. Las APIs usadas se limitan a API 26+, con la rama API 29+ de
`onTopResumedActivityChanged`, y a la firma pública verificada
`BaseInputConnection.setComposingRegion(int, int)`.

## Action mode de selección (W3a)

Activity que extiende `ImeNativeActivity` para mostrar un `ActionMode` flotante
de selección sobre una `android.app.NativeActivity`, sin AndroidX, sin
`EditText` y sin crear una `View` propia. **Verificado en emulador API 34 para
los flujos listados en §Estado de verificación (action mode); no hay
verificación en dispositivo físico ni en macOS.** Desde S2/S3 la misma Activity
combina los dos puentes: hereda el puente IME y añade el action mode; no hay
integración visual nueva (la `EngineImeView` 1×1 heredada se conserva) ni
cambios de manifest o del nombre launcher.

### Archivos

```text
engine/android/java/com/thinkly/engine/android/ActionModeNativeActivity.java
engine/android/java/com/thinkly/engine/android/EngineSelectionActionMode.java
engine/android/java/com/thinkly/engine/android/ImeNativeActivity.java
engine/android/java/com/thinkly/engine/android/EngineImeView.java
engine/android/java/com/thinkly/engine/android/EngineInputConnection.java
engine/android/consumer-rules.pro
engine/android/README.md
```

Paquete: `com.thinkly.engine.android`.

### Integración en un consumidor (fuera del alcance de esta misión)

1. Añadir `engine/android/java` al source set Java, igual que para el puente
   IME.
2. Mantener `android:hasCode="true"` en `<application>` (las clases deben
   compilarse a DEX).
3. Declarar la Activity como
   `com.thinkly.engine.android.ActionModeNativeActivity` y conservar intacto el
   `meta-data android.app.lib_name` con el nombre del cdylib. La subclase
   extiende `ImeNativeActivity` (que a su vez extiende `NativeActivity`):
   hereda el `onCreate` del puente IME y, por tanto, la carga de `libdemoX.so`,
   `ANativeActivity_onCreate`, `Surface`, `AInputQueue`, ciclo de vida nativo,
   captura de la vista nativa y la `EngineImeView` de 1×1 px. No se llama a
   `setContentView` ni se declara una segunda Activity para el IME.
4. Incluir `engine/android/consumer-rules.pro` si se usa R8/minify.

`ActionModeNativeActivity` extiende `ImeNativeActivity`, que extiende
`NativeActivity`. Java no permite heredar de dos Activities, pero esta
jerarquía ya integra ambos puentes en una sola: action mode + IME. No hay que
elegir entre uno y otro ni declarar dos Activities; `ImeNativeActivity` sigue
siendo la opción si la aplicación solo necesita entrada de texto. En la plantilla de `nui new`
el source set Java y el manifest ya apuntan a esta Activity. Este slice no
cambia la configuración: ni elementos/atributos del manifest, ni source set, ni
launcher, ni Gradle; solo se actualizó documentación/comentario. El nombre
launcher y `android.app.lib_name` no cambian.

Requisitos asumidos: Java 8, `minSdk 26`, `compileSdk 35`, APIs de framework.
No se usan dependencias nuevas, AndroidX, `EditText` ni recursos XML propios.

### Gestos que abren el menú

- Con presenter nativo, `LongPressPhase::Started` **no** muestra el
  `ActionMode`: prepara foco, intención de IME exacta, selección/ancla, reveal,
  tiradores (si hay rango) y el pending. `Moved` extiende la selección y
  `Ended` consume el pending y llama a `showSelectionActionMode` **una sola
  vez** con la geometría/máscara vigentes. El menú nunca se abre con el dedo
  DOWN; un gesto sin `Ended` (cancelado o blur) no deja sesión nativa.
- Un press con selección previa colapsada/`None` y cerca del caret prepara el
  menú colapsado junto al caret **sin tiradores**: no se inventa selección ni
  ancla. Esa rama `Caret` también se difiere a `Ended`.
- Con palabra seleccionada, `Started` crea los tiradores y `Ended` abre el
  menú de palabra. `Cancelled` descarta el pending, restaura la selección base
  (o deselecciona), elimina menú/tiradores y no abre nada.

### Contrato JNI

`ActionModeNativeActivity` declara UN ÚNICO método nativo PROPIO, `private` de
INSTANCIA:

```java
private native void nativeSelectionActionMode(long token, int event, int action);
```

Además, la superclase declara el nativo `private static` del puente IME,
`nativeTextInputCommand(JJJI[CII[CIIII)V`, documentado en la sección anterior.
La Activity combinada hereda los métodos públicos del IME, pero el nativo
permanece declarado en `ImeNativeActivity`.

Descriptor JNI de `nativeSelectionActionMode`: **`(JII)V`**. Rust lo registra
con `RegisterNatives` sobre
`com/thinkly/engine/android/ActionModeNativeActivity` o recorriendo la
jerarquía hasta la clase que lo declara, y llama después a
`enableSelectionActionMode(1)`. El nativo IME declarado en la superclase se
registra por el puente IME: al ser `private static` y estar en
`ImeNativeActivity`, Rust no asume que `RegisterNatives` sobre una subclase
baste; recorre la cadena y registra en la clase declarante. Java NO llama a
`System.loadLibrary` ni define `JNI_OnLoad`. Mientras el puente no esté
activado no se invoca el método nativo, de modo que una carrera no produce
`UnsatisfiedLinkError`.

Métodos públicos propios que Rust invocará por JNI:

| Método Java | Descriptor JNI |
|---|---|
| `void enableSelectionActionMode(int)` | `(I)V` |
| `void showSelectionActionMode(long,float,float,float,float,int)` | `(JFFFFI)V` |
| `void updateSelectionActionMode(long,float,float,float,float,int)` | `(JFFFFI)V` |
| `void hideSelectionActionMode(long)` | `(J)V` |

La Activity combinada hereda además los métodos públicos del puente IME
(`enableTextInputBridge`, `beginTextInput`, `applyTextInputSnapshot`,
`endTextInput`, `showTextInput`, `hideTextInput`) con los descriptores de la
sección anterior; Rust los resuelve sobre la clase real y sus superclases.

Órdenes:

```text
enableSelectionActionMode(enabled)          // 1 activa; otro valor desactiva
showSelectionActionMode(token, x, y, w, h, actions)
updateSelectionActionMode(token, x, y, w, h, actions)
hideSelectionActionMode(token)
```

`enableSelectionActionMode(1)` marca el puente como registrado. Cualquier otro
valor lo desactiva, cierra el action mode vigente y suprime sus callbacks. No
se emite ningún evento con el puente desactivado.

#### Eventos y acciones

`event` en `nativeSelectionActionMode`:

| event | Significado | `action` |
|---|---|---|
| `1` (`EVENT_ACTION`) | El usuario pulsó un ítem del menú | Bit de la acción pulsada |
| `2` (`EVENT_DISMISS`) | Cierre de usuario (Back/toque fuera con foco), cierre real de lifecycle (`onPause`, `onStop`, `onUserLeaveHint`, `TRIM_MEMORY_UI_HIDDEN`, `onTopResumedActivityChanged(false)` en API 29+) o fallo de recreación transitoria | `0` |
| `3` (`EVENT_SHOW_FAILED`) | `startActionMode` no pudo crear el modo en un `show` explícito, o el `show` llegó sin primer plano demostrado (pausa, no reanudado o no superior; fail-closed por token) | `0` |

`actions` es una máscara; los IDs de menú son exactamente esos bits:

| Bit | Acción |
|---|---|
| `1` | Copy |
| `2` | Cut |
| `4` | Paste |
| `8` | Seleccionar todo |

Los bits desconocidos se ignoran. Una máscara sin bits válidos no arranca un
menú vacío: cierra el modo vigente de forma programática, sin `Dismiss`.

#### Token y eventos

- `token == 0` está reservado; `show`/`update`/`hide` lo ignoran.
- `show` con el token vigente actualiza máscara/rect en sitio.
- `show` con otro token finaliza el anterior de forma programática (sin
  `Dismiss`) y arranca el nuevo.
- `update` y `hide` solo actúan si el token coincide con el vigente; un token
  viejo nunca toca el modo actual.
- Un clic válido emite `EVENT_ACTION` UNA vez, marca el cierre como esperado y
  finaliza; ese cierre NO emite `Dismiss`.
- `hide`, desactivar el puente, un re-show con otro token y `onDestroy` cierran
  de forma programática y NO emiten `Dismiss`.
- La pérdida de foco de ventana es TRANSITORIA (el IME o un diálogo del sistema
  puede provocarla): solo se registra y NUNCA finaliza el action mode. Si el
  framework destruye el `ActionMode` flotante, `onDestroyActionMode` difiere la
  clasificación al siguiente turno del main looper (sin temporizador) para
  observar `onWindowFocusChanged`. El foco capturado en el momento del cierre
  es AUTORITATIVO: solo si NO había foco se conserva token/rect/mask como
  cierre transitorio y NO se emite `Dismiss`. Si había foco, es un Dismiss de
  usuario aunque el foco se pierda antes de que corra el runnable.
- Al recuperar el foco, si el token sigue vigente, no hay `ActionMode` y hay un
  cierre transitorio, se recrea DIRECTAMENTE en Java con el estado guardado y
  el mismo token, sin pasar por `showSelectionActionMode` ni por Rust. Hay como
  máximo un intento de recreación por token/cierre; si ese mismo token vuelve a
  cerrarse de forma transitoria, se falla cerrado con un único `Dismiss` para
  no entrar en bucle.
- Un cierre no programático con foco real (Back/toque fuera) es un Dismiss de
  usuario: resetea token/rect/mask y emite exactamente un `EVENT_DISMISS`.
- `onPause`, `onStop`, `onUserLeaveHint` (Home/Recents/otra app) y
  `TRIM_MEMORY_UI_HIDDEN` son cierres REALES y comparten una transición
  idempotente: marcan `resumed=false`/`paused=true`, invalidan peticiones y
  clasificaciones diferidas, cierran todos los modos rastreados, resetean
  token/rect/mask y emiten como máximo un `EVENT_DISMISS` para que Rust limpie
  la sesión. Encadenar `onUserLeaveHint` + `onPause` + `onStop` (Home) produce
  exactamente un `Dismiss`. `onResume` limpia `paused`/marca reanudado y
  refresca el foco, pero no resucita la sesión; un `show` explícito posterior
  vuelve a abrir con normalidad.
- En API 29+, `onTopResumedActivityChanged(false)` cierra el menú por la misma
  transición de lifecycle (Recents/otra app), **sin depender de
  `Focused(false)`** y sin tocar `paused`/`resumed`; `true` solo marca
  `topResumed` y no recrea ni resucita. En API < 29 el callback no se invoca y
  `topResumed` queda `true`: la salida la cubren las transiciones anteriores.
- Mientras `paused`, `!resumed`, `!topResumed` o `destroyed`, un `Show` viejo
  no reemplaza a un token más nuevo tras el lifecycle. Si un `show` con token
  nuevo llega fuera de primer plano, Java NO adopta la sesión y responde
  `EVENT_SHOW_FAILED` para ese token (fail-closed), porque Rust ya recibió
  `Shown`. Si el token coincide con uno para el que Java ya emitió `Dismiss`
  (incluido el cierre de lifecycle), se omite el evento duplicado. El orden es
  por token: `Dismiss` de la sesión vieja y, como máximo, un `ShowFailed` del
  token nuevo; Rust debe procesarlos de forma idempotente. Con `destroyed` o
  puente inválido no se invoca la Activity y se conserva el teardown seguro.
- Un cierre iniciado por el usuario (Back o toque fuera con foco de ventana)
  emite `EVENT_DISMISS` por la vía del callback diferido. También lo emiten los
  cierres reales de lifecycle, un segundo cierre transitorio del mismo token y
  un fallo de recreación; nunca hay más de un `Dismiss` por cierre.
- Si `startActionMode` falla o lanza una excepción en un `show` explícito, se
  emite `EVENT_SHOW_FAILED` (si el puente sigue activo) y no se emite
  `Dismiss`. Si falla la recreación transitoria en Java, se falla cerrado y se
  emite un único `Dismiss`; no hay fallback nativo inventado.
- Tras `onDestroy`, `destroyed` suprime cualquier callback nativo tardío y los
  callbacks diferidos comprueban token/generación/lifecycle antes de actuar.

### Geometría y `onGetContentRect`

Rust envía un rect LÓGICO. `EngineSelectionActionMode` lo convierte a píxeles
multiplicando por `Resources.getDisplayMetrics().density` únicamente (no por
`scaledDensity` ni por la escala de fuente). Se sanean NaN/infinitos, se exige
`width/height >= 1` lógico y se recorta a los límites razonables del decor (con
el tamaño del display o una cota fija como respaldo si el decor aún no está
medido). El resultado está en píxeles de ventana/decor.

El action mode se arranca con
`Activity.startActionMode(callback, ActionMode.TYPE_FLOATING)`.
`EngineSelectionActionMode` extiende `ActionMode.Callback2` (clase abstracta de
framework) y `onGetContentRect` devuelve el rect vigente en coordenadas de
ventana/decor, nunca degenerado. `update` refresca con `invalidate()` y
`invalidateContentRect()` (API 26).

La correspondencia exacta entre las coordenadas lógicas del motor y el origen
de la ventana/decor (barras del sistema, insets, rotación) debe validarse en
QA; esta fuente no la asume más allá del recorte indicado.

### Menú y comportamiento

- Solo se añaden ítems cuyos bits estén activos. Copy/Cut/Paste usan
  `android.R.string.copy`/`cut`/`paste`; Seleccionar todo usa una constante
  local (`"Seleccionar todo"`) para no depender de que
  `android.R.string.selectAll` sea público y para mantener el texto en español
  como el resto del menú de la app. No hay recursos XML nuevos.
- Copy/Cut/Paste usan `SHOW_AS_ACTION_ALWAYS`; Seleccionar todo usa
  `SHOW_AS_ACTION_IF_ROOM`.
- `onPrepareActionMode` reconstruye el menú a partir de la máscara vigente.
- El clic valida que el bit siga activo antes de emitir el evento.
- **NO se lee ni se escribe el clipboard**: el motor decide qué hacer con la
  acción. Este puente solo informa del bit pulsado.
- Un menú de caret colapsado **no crea tiradores**: solo se adjuntan cuando hay
  un rango de selección vivo. La rama caret conserva cursor, ausencia de
  selección e intención de IME exactos.
- Back y toque fuera se dejan al comportamiento estándar del `ActionMode`;
  terminan en `onDestroyActionMode`. La clasificación es diferida un turno del
  main looper: si el cierre no fue programático y la ventana tenía foco AL
  CERRARSE, se emite `Dismiss` y se resetea el token, aunque el foco se pierda
  antes de clasificar. Si no había foco al cerrarse, se conserva la sesión como
  cierre transitorio y se recrea en Java al recuperar el foco (sin emitir
  `Dismiss`); el foco actual solo decide si la recreación se intenta de
  inmediato.

### Hilos y limpieza

La ruta prevista es el hilo principal de Java. Todos los métodos públicos
verifican el hilo UI; si se invocan desde otro hilo se postean al `Handler`
principal con un número de secuencia. Una petición antigua que se ejecute
después de una más nueva se descarta, y los checks de token evitan callbacks
stale. `destroy()` elimina los callbacks pendientes del `Handler`, marca
`destroyed` antes de cerrar y suprime cualquier evento nativo posterior. Aun
así, la ruta off-main es una red de seguridad best-effort y debe validarse en
QA; Rust debe usar el hilo principal.

### Coexistencia con el IME

- La Activity combinada hereda `onCreate` y el ciclo de vida del puente IME.
  Los overrides de action mode llaman a `super` (foco de ventana, pausa,
  destrucción) para no perder la captura de la vista nativa, la `EngineImeView`
  ni la sesión de texto.
- El action mode (`TYPE_FLOATING`) y el teclado virtual son mecanismos
  independientes con tokens y callbacks nativos distintos. El action mode solo
  informa del bit pulsado y **no** lee ni escribe el clipboard; los commits,
  borrados y selección que el teclado entrega por `InputConnection` (incluido
  texto insertado desde el portapapeles mediante commit) se publican a Rust por
  `nativeTextInputCommand`.
- La convivencia de foco entre la `EngineImeView` de 1×1 px y el menú flotante
  se cubrió en emulador API 34 para el flujo de long press de palabra + IME.
  No se probaron teclados concretos ni su historial de portapapeles (p. ej.
  Gboard o Samsung): no se promete que esas rutas lleguen a Rust.
  `commitContent` y `performContextMenuAction` no se implementan; un IME que
  dependa de ellos queda fuera de la garantía de shadow completo.
- **Foco transitorio + IME:** abrir el IME puede quitar el foco de ventana y
  hacer que el framework destruya el `ActionMode` flotante. Ese cierre NO es un
  `Dismiss` de usuario: Java lo clasifica de forma diferida en el hilo UI,
  conserva token/rect/mask y lo recrea directamente con el mismo token al
  recuperar el foco. El **pending** de un long press aún DOWN también se
  preserva: con puente de `ActionMode` y selección/pending activos, la pérdida
  no despacha `Cancelled` ni destruye tiradores, así que al volver el foco el
  gesto puede consumir su `Ended`. No hay refresh nativo desde Rust, ni jobs
  asíncronos, ni temporizadores en milisegundos. Un `Dismiss` real (Back/toque
  fuera con foco), `onTopResumedActivityChanged(false)` (API 29+), `onPause`,
  `onStop` o un blur de árbol resetea el token y gana; no se reabre una sesión
  cerrada. No se añaden métodos JNI ni cambian los descriptores (`(JII)V`,
  `show/update/hide`).
- **`Focused(false)` en Android es TRANSITORIO con puentes:** con el puente IME
  instalado, Rust NO termina la sesión (`end_session(FocusLost)`) ni oculta por
  el puente al perder el foco. Con el puente de `ActionMode` y una RUTA DE
  SELECCIÓN ACTIVA o un pending de long press en el mismo árbol no se cancela
  esa selección en curso ni el gesto táctil que la sostiene (despachar
  `Cancelled` la destruiría). Sin una interacción activa, o sin puente de
  `ActionMode`, la pérdida cancela con normalidad los gestos pendientes (long
  press, fling, hover, pressed). `hideSoftInput` puede ocultar el IME y
  desprender el `Popup` sin cerrar la sesión. El cierre REAL llega por
  `Suspended`, por las transiciones de lifecycle de la Activity o por un blur
  de árbol; Java sigue siendo la defensa (reclasifica y recrea el action mode).
  Sin puentes (desktop/mac/legacy) se conserva el comportamiento clásico:
  cancelar gestos y ocultar el IME.
- **Ciclo de vida y Recents (API 29+):** `onTopResumedActivityChanged(false)`
  cierra el menú por la transición común de lifecycle, sin depender de
  `Focused(false)` y sin tocar `paused`/`resumed`: invalida peticiones y
  clasificaciones diferidas, cierra todos los modos y emite como máximo un
  `Dismiss` deduplicado. `true` solo marca `topResumed` y no recrea ni resucita
  la sesión. En API < 29 el callback no se invoca y `topResumed` permanece
  `true`; la salida la cubren `onPause`, `onStop`, `onUserLeaveHint` y
  `TRIM_MEMORY_UI_HIDDEN`, todos idempotentes entre sí. Home produce exactamente
  **un `Dismiss`** aunque se encadenen `onUserLeaveHint` + `onPause` + `onStop`.
  La tarjeta de Recents puede mostrar el último frame/snapshot, pero al volver
  **no hay popup**: la sesión quedó cerrada y no se recrea; hace falta una
  selección nueva.
- **Reapertura S-D por serial (defensa secundaria):** el flujo primario difiere
  el `show` al `Ended`; con el dedo aún DOWN no hay un token nativo vigente que
  pueda recibir un `Dismiss` espontáneo en la ruta normal. La reapertura por
  serial queda como defensa acotada para ordenaciones anómalas o rutas legacy,
  **no** como mecanismo primario ni como promesa de recuperación visible. Si se
  da (token vigente, long press confirmado DOWN y ruta con `attach_handles` +
  `preserve_ime`), Rust invalida solo esa sesión nativa y reabre UNA vez por
  serial con token nuevo; un segundo `Dismiss` del mismo serial ejecuta el
  teardown clásico. Un `Dismiss` por Back/toque fuera sin serial, sin IME
  preservado o sin tiradores mantiene el teardown clásico. Si el re-show no
  puede mostrarse (`Unavailable`/`Busy`/token ajeno), se falla cerrado sin
  dejar una ruta zombie. No hay bucles, timers, cambios de foco ni JNI/Java
  nuevos.
- **Evidencia de lifecycle (emulador API 34):** long press de palabra + IME
  sobre `TextField` y `TextArea`: **3/3** en la última pasada; Recents:
  **3/3**, con popup **0** al volver; Home: exactamente **un `Dismiss`**;
  estabilidad: **sin crash** durante la pasada. La rotación/destroy, el
  multiventana/OEM y los teclados de terceros siguen sin verificar; no se
  declara dispositivo físico ni macOS.
- Requisitos sin cambios: Java 8, `minSdk 26`, `compileSdk 35`, APIs de
  framework, `android:hasCode="true"`, el directorio Java en el source set y
  `consumer-rules.pro` si se usa R8. No se añaden dependencias, `EditText` ni
  recursos XML.

### R8

`consumer-rules.pro` conserva:

- `ActionModeNativeActivity` completa (métodos públicos invocados por JNI y
  método nativo propio);
- el nombre de `nativeSelectionActionMode` (`native <methods>`);
- `EngineSelectionActionMode` completa (overrides de framework y callback).

La regla de `ImeNativeActivity` de la sección IME sigue siendo necesaria: es la
superclase, declara los métodos públicos que la Activity combinada hereda y el
nativo que Rust registra en esa clase.

### Estado de verificación (action mode)

Verificado en **emulador API 34** (build/instalación/ejecución de la Activity
combinada):

- long press de palabra + IME sobre `TextField` y `TextArea`: **3/3** en la
  última pasada;
- Recents: **3/3**, con popup **0** al volver;
- Home: exactamente **un `Dismiss`**;
- estabilidad: **sin crash** durante la pasada.

El auto-scroll del caret de `TextField` se validó previamente con textos de más
de **80** y **113** caracteres (ver checklist de la sección IME); no se
extrapola a `TextArea`. **No se declara verificación en dispositivo físico ni
en macOS**, ni un build reproducible fuera de ese emulador. Rotación/destroy,
multiventana/OEM y teclados de terceros siguen sin verificar. Las APIs usadas
se limitan a API 26+, con la rama API 29+ de
`onTopResumedActivityChanged` y `ActionMode.Callback2`/`TYPE_FLOATING`/
`startActionMode(Callback, int)`/`invalidateContentRect`. El verificador
independiente debe confirmar firmas y los entornos no cubiertos; cualquier
fallo debe corregirse antes de dar por válido el puente JNI de Rust.

## BACK (tecla y `OnBackInvokedCallback`)

| Situación | Quién entrega BACK |
|---|---|
| Android 12 o anterior | `KEYCODE_BACK` por la cola nativa |
| Android 13+, `enableOnBackInvokedCallback` inactivo | `KEYCODE_BACK` por la cola nativa; Android ignora el callback |
| Android 13+, atributo activo | `EngineBackBridge`, por JNI |
| Android 16, `targetSdk` 36 y atributo ausente | Igual: Android lo activa por defecto |

El motor admite los cuatro casos sin configuración. No hace falta declarar el
atributo ni ponerlo a `false`.

**Callback.** `EngineBackBridge.onBack` avisa a Rust sin esperar
(`nativePlatformBack(long)`, registrado sobre esa clase) y el motor lo atiende en
su hilo, con el mismo código que la tecla. Cada receptor de Rust tiene un
identificador único: un aviso para una generación anterior se rechaza. Un BACK
que llega mientras el motor arranca se guarda hasta que haya receptor, y se
descarta en `onDestroy`. Si el motor no pudo arrancar, o un panic lo detuvo, BACK
reintenta `finish()`.

**Tecla.** Solo cuenta una pulsación completa: un `ACTION_UP` cancelado
(`FLAG_CANCELED`), sin su `ACTION_DOWN` o repetido no es un BACK (`BackPresses`,
en `android_back.rs`). Es imprescindible también con el callback: Android 16
entrega ADEMÁS la tecla a la cola nativa, con el `ACTION_UP` cancelado.

**Prioridad.** El callback se registra con `PRIORITY_DEFAULT`, la del teclado. A
igual prioridad gana el último registrado, así que BACK cierra primero el teclado
y el editor conserva el foco, igual que con la tecla. Con `PRIORITY_OVERLAY` el
motor se adelantaría al teclado.

**Predictive Back.** BACK funciona con gestos y botones, y un gesto cancelado no
hace nada. No hay animaciones predictivas: el motor solo recibe la confirmación,
y tener siempre un callback registrado impide la animación del sistema al salir
de la app. Para añadirlas habría que registrar `OnBackAnimationCallback` (API 34)
y retirar el callback cuando la app esté en su raíz.

Las pruebas JVM de este puente y del de intents: `engine/android/java-tests/run.sh`.

## Insets y teclado visible (`EngineInsetsBridge`)

`EngineImeView.onApplyWindowInsets` avisa a Rust de cada despacho de insets
(`nativeInsetsChanged(long)`, registrado sobre `EngineInsetsBridge`). La vista es
del motor: no reemplaza listeners de la app ni consume insets, y deja de recibir
al desprenderse. No se usa `WindowInsetsAnimation.Callback`: cambiaría la
duración y la sincronización de la animación del teclado.

El aviso no lleva valores. Rust relee `getRootWindowInsets()` en su hilo una vez
por lote de avisos, así que un aviso atrasado no aplica un estado viejo. De ahí
salen dos datos distintos:

| Dato | Origen | Uso |
|---|---|---|
| `FrameInfo::keyboard_inset` | `getInsets(ime()).bottom` | espacio que tapa el teclado: layout y scroll |
| `WidgetTree::keyboard_visible()` | `isVisible(ime())` | si el teclado está en pantalla, también flotante (altura 0) |

Una lectura fallida es «desconocido» y conserva el valor anterior. Con avisos no
hay consultas periódicas. Una Activity sin este puente conserva las lecturas cada
250 ms mientras el teclado está visible.

**Cambio de editor.** Si otro editor toma el relevo en el mismo lote y el teclado
está pedido, Rust no publica `endTextInput`: `beginTextInput` reemplaza la sesión
y `showTextInput` pide un `EditorInfo` nuevo. El teclado no se oculta entre
campos.

## Puente de intents (TAREA 012-B)

`EngineIntentBridge.java` entrega a Rust el intent de arranque y los de
`onNewIntent`. Lo usa `ImeNativeActivity` (y por herencia
`ActionModeNativeActivity`); la API Rust está en `engine/src/android_intent.rs`
y el uso para apps, en `ANDROID.md` (sección 9).

### Ganchos en `ImeNativeActivity`

| Método | Qué hace |
|---|---|
| `onCreate` | Tras `super.onCreate`, `intentBridge.onActivityCreated(this, getIntent(), savedInstanceState)`: serializa y guarda el intent. |
| `onNewIntent` | `super.onNewIntent`, `setIntent(intent)` y `intentBridge.onNewIntent(intent)`. |
| `onSaveInstanceState` | Guarda el identificador del proceso y el de los eventos sin enviar. |
| `onResume` / `onPause` | Informan al puente si la Activity está en primer plano. |
| `onDestroy` | `intentBridge.destroy(isFinishing())`: no envía más. Si Android la está recreando, los eventos sin enviar pasan a la instancia nueva. |
| `enableIntentBridge(long)` | Rust registró el nativo para esa generación: se envía lo guardado, en orden. |
| `disableIntentBridge(long)` | Rust cerró la generación. |
| `intentBridgeClass()` | Devuelve `EngineIntentBridge.class`, la clase que declara los nativos. |
| `resolveEngineBusy(Activity, boolean)` | Rust lo llama si el motor lo usa otra Activity (ver "Activity secundaria"). |

### Contrato JNI

- Nativo de eventos: `private static native void nativeIntentEvent(long generation, long seq, int origin, char[] payload, int javaDropped)`, descriptor `(JJI[CI)V`.
- Nativo de contadores: `nativeHandoverCount(int counter, int amount)`,
  descriptor `(II)V`. Alimenta los `secondary_*` de `AndroidIntentDiagnostics`.
- Rust los registra con `RegisterNatives` **sobre `EngineIntentBridge`**, la
  clase que los declara, obtenida con `intentBridgeClass()`. No recorre la
  jerarquía de la Activity: así no aparece la advertencia de CheckJNI
  `method to register ... not in the given class`. Esa advertencia sigue
  saliendo, preexistente, para `nativeTextInputCommand` del puente IME, que
  registra desde la subclase hacia arriba.
- Registro, `enableIntentBridge` y `disableIntentBridge` corren en el hilo
  principal Java (`run_on_java_main_thread`). El callback nativo solo copia el
  `char[]` (con el tamaño comprobado antes de reservar), valida, encola y
  despierta el loop. No toca el árbol, no llama a Java ni a la app.
- `seq` es único por proceso (`AtomicLong`); Rust descarta un `seq` ya visto,
  pero acepta uno menor que el último: pudo esperar en otra Activity.
  `origin`: 1 inicial, 2 nuevo, 3 restaurado.
- Java guarda el `char[]` serializado y el `Intent` solo mientras el evento no
  se entrega (como máximo 16 por Activity). El puente suelta su `Activity` en
  `onDestroy`.
- Solo se captura `UnsatisfiedLinkError` al llamar al nativo (puente sin
  registrar). Un `RuntimeException` al leer el intent o el `Bundle` produce un
  rechazo o `extras_unreadable`; no se ocultan otras excepciones.

El formato del `char[]` está documentado en `decode` (`android_intent.rs`). Una
prueba de Rust compara las constantes de límites de ambos archivos.

### Activity secundaria (TAREA 012-D)

Con el motor en uso por otra Activity (`owner`), `android_close::begin` obtiene
`Admission::Busy` y pide a Java que decida en el hilo principal. Ese job no
puede correr a mitad de `onCreate`, así que el intent ya está registrado aunque
el hilo nativo vaya por delante (el rechazo ocurre durante `super.onCreate`).
Rust mantiene tomado el lock de la generación: la referencia a `owner` es válida.

| Resultado (`BUSY_*`) | Qué hizo Java | Qué hace Rust |
|---|---|---|
| `ASK_AGAIN` | Está creando las Activities que esta tapa (`setTranslucent`) para juntar sus intents | Repite la llamada a los 32 ms |
| `FORWARDED` | Reenvió los intents y cerró la Activity | Espera `Destroy`; `Ok` |
| `TAKE_OVER` | Cerró `owner` (task ajena o en cuarentena) | Espera su fin y recrea la Activity; `Ok` |
| `INCOMPATIBLE` | `owner` es de otra clase; intents descartados y contados | Cierra; `RecreationAttempt` |
| `OWNER_STUCK` | `owner` no sirve y no se cierra | Cierra; `RecreationAttempt` |

Contrato de un intent transferido:

1. Lo posee el puente de la secundaria desde `onCreate`/`onNewIntent`.
2. Al reenviarlo pasa a una tabla del proceso, con una marca de un solo uso que
   viaja como categoría del intent.
3. Lo reclama la primera Activity que presenta la marca. Esta se quita antes de
   que la app vea el intent.
4. Si nadie la presentó cuando se destruye la secundaria, se entrega dentro del
   proceso a la Activity que tiene el motor. Una llegada posterior se ignora.
5. Una Activity nacida de un reenvío no reenvía: no hay bucles.
6. La marca de otra app o de otro proceso no existe en la tabla y no tiene
   efecto.

El componente de destino es siempre el propio, explícito. Solo se transfiere a la
misma clase. Se ceden los permisos de URI (`FLAG_GRANT_*`) que traía el intent.

Pruebas sin teléfono ni SDK: `engine/android/java-tests/run.sh` (necesita un JDK).
