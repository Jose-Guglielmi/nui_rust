# vendor/

## winit-android — fork mínimo de winit 0.30.13 para Android

| | |
|---|---|
| Origen | crate `winit` 0.30.13, crates.io, checksum `a6755fa58a9f8350bd1e472d4c3fcc25f824ec358933bba33306d0b63df5978d` (commit upstream `e9809ef5…`) |
| Licencia | Apache-2.0 (`winit-android/LICENSE`, sin cambios) |
| Autoría | The winit contributors (ver `winit-android/Cargo.toml`); el fork no cambia atribuciones |
| Uso | Solo `target_os = "android"` (dependencia por ruta en `engine/Cargo.toml`). Escritorio usa el winit oficial de crates.io |
| Workspace | Excluido (`exclude = ["vendor"]` en el `Cargo.toml` raíz): no es miembro del workspace |
| Diff | `winit-android.patch` (relativo al crate oficial, aplicable con `patch -p1`) |

### Qué cambia (≈130 líneas funcionales y sus tests)

1. `MainEvent::Destroy` (backend Android): `running = false` y `window_target.exit()`.
   El hilo Java espera en `onDestroy` a que `android_main` retorne (android-activity);
   el original solo registraba una advertencia y el bucle no terminaba nunca.
2. `EVENT_LOOP_CREATED` se restablece cuando el `EventLoop` Android se destruye
   (`EventLoopCreationGuard`, último campo del `EventLoop`, por lo que se libera
   después de todo lo que el bucle posee). La protección contra dos EventLoops
   simultáneos se mantiene.
3. `allow_event_loop_recreation` pasa a compilarse también en Android.
4. `Resized` se deriva del tamaño vivo del `ANativeWindow` (`surface_size.rs`).
   `NativeActivity` no llama a `onNativeWindowResized` cuando la misma ventana vuelve
   al tamaño guardado en su último `surfaceChanged` con ventana nueva, caso habitual
   tras `recreate()`. `ContentRectChanged`, `RedrawNeeded`, `ConfigChanged` y `Resume`
   comparan el tamaño con el último conocido y emiten `Resized` solo si cambió. Un
   resize recibido en pausa se entrega al reanudar. No hay sondeo por frame.
   Los tests se ejecutan con `cargo test -p engine --lib winit_android_surface_size`.
5. `KeyEventExtAndroid::is_cancelled()` informa si un `ACTION_UP` trae
   `FLAG_CANCELED` (`key_action.rs`). El original lo entrega como una liberación
   normal, y Android envía además la real: un Back contaba dos veces. Las acciones que
   no son `DOWN` ni `UP` ya no se convierten en `Released`. `android-activity` no expone
   los flags; se leen del `ndk::event::KeyEvent` que envuelve con
   `#[repr(transparent)]`. Es un detalle privado: por eso `Cargo.toml` fija
   `android-activity = "=0.6.1"`. Al cambiar esa versión, comprobar el `repr` en
   `src/native_activity/input.rs` o usar su API de flags si ya existe.
   Tests: `cargo test -p engine --lib winit_android_key_action`.
6. SavedState de la Activity (`EventLoopExtAndroid::set_saved_state_handlers`).
   El original ignoraba `MainEvent::SaveState` con una advertencia y no leía el
   estado de `onCreate`. Ahora el primer `MainEvent::Resume` entrega
   `StateLoader::load()` al primer handler, una sola vez. `MainEvent::SaveState`
   llama al segundo y, si devuelve bytes, los guarda con `StateSaver::store`. Un
   vacío borra lo anterior y `None` conserva lo que tenía `android-activity`. Ambos
   corren en el hilo del bucle. `SaveState` bloquea el hilo Java hasta que vuelve.
   Sin handlers, el comportamiento es el del original, sin la advertencia. El
   motor los instala en `engine::saved_state`; la clave del Bundle es la de
   NativeActivity (`android:native_state`).

7. Modificadores (`key_action::modifiers`). El original nunca emite
   `ModifiersChanged` en Android: el motor no veía Shift ni Ctrl. Se derivan del
   `metaState` de cada tecla, que ya los trae, y se avisa antes de la tecla solo si
   cambiaron; al perder el foco de la ventana quedan vacíos. No se sigue el DOWN/UP de
   Shift: un UP perdido lo dejaría trabado.
   Tests: `cargo test -p engine --lib winit_android_key_action`.

No toca otras plataformas. Equivale a los cambios propuestos en winit
(PR rust-windowing/winit#4752, #4711, #4739), todavía abiertos; los puntos 4, 5, 6 y 7 son propios.

El fork conserva el formato del crate oficial. No pasar `cargo fmt --all`: también
formatea las dependencias por ruta y reescribe el fork, y el parche deja de ser
mínimo. Formatear solo los miembros del workspace (`cargo fmt -p <crate>`).

### Actualizar el fork

1. Bajar el crate oficial nuevo (misma serie 0.30.x) a un directorio limpio.
2. Copiar su contenido sobre `winit-android/` (sin `Cargo.lock` ni `.cargo-ok`).
3. Reaplicar: `cd vendor/winit-android && patch -p1 < ../winit-android.patch`.
4. Regenerar el patch: `vendor/make-winit-android-patch.sh` (descarga y verifica el
   checksum del 0.30.13; pasar la ruta del oficial nuevo y actualizar `SHA` en el script).
5. `cargo check --locked --target aarch64-linux-android -p ui` y la validación en
   teléfono (`recreate007`).

### Retirar el fork

Cuando winit publique el arreglo en la serie usada: en `engine/Cargo.toml` borrar la
dependencia por ruta de `[target.'cfg(target_os = "android")'.dependencies]`, mover
`winit = "<versión>"` con `features = ["android-native-activity"]` a
`[dependencies]`, quitar `exclude = ["vendor"]` y borrar `vendor/winit-android*`,
`vendor/make-winit-android-patch.sh` y esta sección.

### Compatibilidad con consumidores antiguos

Los proyectos que declaran `winit = "0.30.13"` para Android siguen compilando sin
cambios: compilan además el winit oficial (sin usarlo en tiempo de ejecución: el
tipo `AndroidApp` es el mismo de `android-activity`). El APK solo ejecuta el bucle
del fork. Migración sin tocar fuentes: ninguna necesaria; opcionalmente borrar la
dependencia `winit` de Android y cambiar el tipo del parámetro a `engine::AndroidApp`.
