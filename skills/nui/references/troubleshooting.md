# Problemas frecuentes

Empezá por `python3 SKILL/scripts/doctor.py --app CARPETA_DE_LA_APP`, con `--android` si
corresponde. Muestra la causa y la solución de casi todo lo que sigue.

## Instalación

| Mensaje o síntoma | Causa | Solución |
|---|---|---|
| `command not found: cargo` o `nui` | La terminal es anterior a la instalación | Abrí otra. En la misma: `. "$HOME/.cargo/env"` |
| Se abre una ventana de Apple al usar `git` | Faltan las herramientas de Xcode | `xcode-select --install` |
| `requires rustc 1.90` | Rust viejo | `rustup update stable` |
| `subcomando desconocido: '--version'` | Es la versión anterior de `nui` | Funciona: usá la segunda columna de [cli.md](cli.md) |
| `nui` usa otro motor | Se compiló desde otra carpeta | `bootstrap.py --replace-nui`, con permiso |
| `binary nui already exists` | Hay otro `nui` instalado | Lo mismo, o `--root` para tener los dos |
| `linker link.exe not found` | Windows sin Build Tools | [platforms.md](platforms.md#windows) |
| `No space left on device` | Compilaciones viejas | `nui clean` o `cargo clean`, en cada app |

## La app no encuentra el motor

`failed to load manifest for dependency engine`: se movió la app o el motor.

- Con la forma corta: `nui sync engine` muestra las rutas nuevas y `--apply` las escribe.
- Con la versión anterior: corregí en `Cargo.toml` las rutas de `engine` y `ui`, y en
  `android/app/build.gradle.kts` la de `java.srcDir`. Las tres.
- La primera compilación después reescribe `Cargo.lock`. Es esperable.
- Si moviste el motor, reinstalá `nui` desde la carpeta nueva con `bootstrap.py`.

## No compila

| Mensaje | Causa |
|---|---|
| `cannot find type Rc in this scope` en un componente | El tipo va con ruta completa: `std::rc::Rc<crate::ui::Modelo>` |
| `expected value, found struct Rc` en `view!` | Usá `modelo.clone()`, no `Rc::clone(&modelo)` |
| `f32: From<i32>` al usar un componente | El número va entre llaves: `tamano: { 28.0 }` |
| `` `Rc<…>` cannot be sent between threads `` | Un `Computed` o una tarea captura un `Rc`. Capturá clones de señales |
| `the trait Hash is not implemented` en un `for` | La clave tiene un `f32`. Ver [listas](state.md#listas) |
| `prop … no permitida` | Esa propiedad no existe en ese control: [interface.md](interface.md#controles) |
| `requires rustc …` | `Cargo.lock` se hizo con un Rust más nuevo: `rustup update stable` |
| `Error de vista (debug)… falta text válido` | Una función propia dentro de un `for`. Ver [listas](state.md#listas) |
| `unused Admission that must be used` | Falta decidir qué pasa si se rechaza la carga |

## Compila, pero no hace lo que espero

| Síntoma | Causa |
|---|---|
| Un texto no cambia | Usa `{ expresión }`, que se calcula una vez. Usá `bind` |
| Un texto derivado cambia una vez y nunca más | Se soltó el `Computed`: guardalo en el modelo |
| Una fila muestra el dato viejo, **solo en release** | La clave no incluye el dato: [listas](state.md#listas) |
| La app se cierra al abrir una lista | Dos elementos tienen la misma clave |
| `Scroll` no se desplaza | No tiene un alto limitado: `grow: 1` en una `Column` con `height: "100%"` |
| El fondo de un `Text` no se ve | `background` va en un contenedor |
| La ventana se congela | Trabajo largo en una acción: [async.md](async.md) |
| Los datos no se guardan en Android | Se conectó el guardado fuera de `App::lazy` |

## El hot reload no actualiza

1. ¿`nui dev` sigue corriendo? Leé su última línea.
2. `rebuild:` indica que está recompilando y por qué. Es normal
   ([hot-reload.md](hot-reload.md)).
3. ¿El archivo es de la app? Para código de dependencias locales, `--watch-deps`.
4. ¿Es release? Ahí no hay hot reload.
5. Un error de compilación detiene la actualización hasta el próximo guardado correcto.

## Android

| Síntoma | Solución |
|---|---|
| No encuentra el SDK | `ANDROID_HOME` apunta a otra carpeta, o falta. `doctor.py --android` |
| Error de versión de Java | `JAVA_HOME` tiene que ser un JDK 17 a 22 |
| Pantalla negra en el emulador | NDK 28. Instalá el 27.2 y ejecutá `cargo clean` en la app |
| No aparece el dispositivo | `adb devices`. `unauthorized`: aceptá el aviso en el teléfono |
| Más de un dispositivo | `--serial ID`, con el ID de `nui devices` |
| `INSTALL_FAILED_UPDATE_INCOMPATIBLE` | Hay otra app con ese identificador y otra firma. Desinstalarla **borra sus datos**: preguntá |
| Hay red en debug y no en release | Falta el permiso de Internet: [android.md](android.md#permisos) |

## Si nada de esto alcanza

Hacé una app nueva con `nui new` y copiá lo mínimo que muestre el fallo. Si ahí también
falla, es un posible defecto del motor: no lo arregles por tu cuenta. Informá el código
mínimo, el resultado de `doctor.py` y la revisión de MOTOR.
