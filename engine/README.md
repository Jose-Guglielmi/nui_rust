# engine

`engine` es el motor retained-mode de UI del repositorio. Las apps deben
componer controles con `ui::UiContext`/`view!`; este crate ofrece los
primitivos de ventana, ciclo de vida, render, archivos e imágenes.

## Imágenes runtime

Con la feature predeterminada `images`, `engine::image::decode_image` y la
carga usada por `ui::Image` manejan PNG/JPEG con decodificadores dedicados y
delegan otros formatos habilitados en la crate `image`. Están habilitados
WebP, GIF y BMP. La fachada respeta el límite de bytes de entrada y el máximo
de dimensiones (`MAX_IMAGE_DIMENSION`); los formatos adicionales también
respetan el límite de asignación antes de producir RGBA8. HEIC/HEIF no están
habilitados por esta vía.

## Callback de reanudación

`EngineConfig::with_resume(Box<dyn FnMut()>)` registra un callback liviano que
corre en el hilo de UI al entrar o volver a foreground. La UI inicial ya está
montada cuando se llama. No escanees ni leas bibliotecas grandes dentro del
callback: vuelve a consultar permisos y delega el trabajo a `std::thread`.

## Integraciones de almacenamiento

En Android, `engine::android_external_storage::ExternalStorageAccess` se crea
con el `AndroidApp` de `android_main`. `is_granted()` consulta
`Environment.isExternalStorageManager()`, `open_settings()` agenda el Intent
específico de la app en el hilo Java principal y `scan_file(path)` agenda una
actualización de MediaStore. El consumidor agrega
`<uses-permission android:name="android.permission.MANAGE_EXTERNAL_STORAGE" />`
al manifiesto y vuelve a comprobar el permiso al reanudar.

En macOS, `engine::trash_file(path)` mueve un archivo a la Papelera del usuario
con `NSFileManager::trashItemAtURL`; las rutas inválidas o fallos de Foundation
se devuelven como `std::io::Error`. En otras plataformas no se exporta esa API.

## Navegación Back

`WidgetTree::push_back_handler` registra un `BackHandler` y devuelve un
`BackHandlerId` para retirarlo con `remove_back_handler`. El motor consulta los
handlers en orden LIFO; `true` consume Back y `false` deja probar el anterior.
En Android, el runner aplica la política después de cerrar IME/editor y el
menú nativo de selección, consulta handlers en LIFO y solo si nadie consume
finaliza la Activity. El motor no termina el proceso: pide `Activity.finish()`
y `run_android*` retorna después de `onDestroy`, también ante un error fatal o un panic contenido
(`EngineError::Panicked`). Para proteger además la construcción de la
configuración, usar `run_android_with(app, options, ui::demo_config)`. Si
Android conserva el proceso, los `static` de la app mantienen su valor en la
siguiente apertura. El botón `KEYCODE_BACK` llega por winit; con la Activity
Java del motor (`ImeNativeActivity` o `ActionModeNativeActivity`), Android 13+
también enruta el gesto/back del sistema por `OnBackInvokedCallback` a esa
misma ruta. En desktop, Escape ofrece el fallback después del ruteo normal de
teclado. Las apps de `ui` suelen preferir `ui::back::on_back`, que liga el
registro al ciclo de vida de un `Scope`.

Para un harness sin ventana/JNI, `WidgetTree::handle_back_for_test(false,
false)` ejecuta la misma prioridad de handlers y devuelve si Back fue
consumido. Los dos argumentos simulan IME/editor y menú de selección; el método
es una API pública de prueba, aunque esté oculto de la documentación rustdoc.

`WidgetTree::root_system_insets()` devuelve `[left, top, right, bottom]` en px
lógicos, sin alterar layout. Se actualiza antes del callback de cada frame y
permite overlays edge-to-edge que pintan detrás de las barras y mantienen sus
controles dentro del área segura.

## Gesto pinch

`WidgetTree::set_on_pinch` registra un handler en un widget; el input resuelve
el ancestro más cercano al hit-test y mantiene esa captura durante el gesto.
`PinchInfo` informa `Started`, `Moved`, `Ended` o `Cancelled`, centro en px
lógicos y un `scale_delta` multiplicativo: valores mayores que `1.0` acercan y
valores positivos menores que `1.0` alejan. Android calcula el factor con dos
`WindowEvent::Touch`; macOS usa `WindowEvent::PinchGesture` de winit. El gesto
se cancela al perder foco o suspender la ventana. En macOS,
`WindowEvent::DoubleTapGesture` (smart magnification del trackpad) también se
envía a `on_double_tap`, junto con los dos taps táctiles confirmados.
