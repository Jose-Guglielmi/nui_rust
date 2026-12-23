# Instalar, actualizar y quitar

- [Instalación asistida](#instalación-asistida)
- [Android](#android)
- [Instalar la skill](#instalar-la-skill)
- [Instalación manual](#instalación-manual)
- [Actualizar](#actualizar)
- [Quitar](#quitar)
- [Dónde queda cada cosa](#dónde-queda-cada-cosa)

En estos comandos, `SKILL` es la carpeta de la skill. Recién clonado el motor es
`skills/nui`. En Windows usá `py` en lugar de `python3`.

## Instalación asistida

```sh
python3 SKILL/scripts/doctor.py                          # qué hay y qué falta
python3 SKILL/scripts/bootstrap.py --desktop --dry-run   # el plan, sin cambiar nada
python3 SKILL/scripts/bootstrap.py --desktop --yes       # ejecuta el plan
python3 SKILL/scripts/verify.py --window                 # crea, compila, prueba y abre una app
```

Mostrale el plan a la persona antes de usar `--yes`: ese es el momento de
autorizar. Sin `--yes`, el asistente pregunta; si no hay a quién preguntar,
termina con código 3 y no cambia nada.

El asistente mira qué falta y hace solo eso, así que se puede repetir después de
un corte. Instala Rust con `rustup`, clona el motor en `~/Developer/nui` si no
encuentra uno, y compila `nui`. No usa `sudo`, no acepta licencias, no cambia la
configuración de Git y no borra carpetas.

| Opción | Para |
|---|---|
| `--motor CARPETA` | Usar o clonar el motor en otro lugar |
| `--root CARPETA` | Instalar `nui` aparte, en `CARPETA/bin` |
| `--replace-nui` | Reemplazar un `nui` que usa otro motor. Pedí permiso antes |
| `--no-path` | Instalar Rust sin cambiar el `PATH` |
| `--json` | Leer el resultado desde un programa |

Compilar puede tardar varios minutos la primera vez. Si tu herramienta corta los
comandos largos, ejecutalo en segundo plano y esperá a que termine.

Lo que tiene que hacer la persona, porque abre una ventana o pide contraseña:

- **macOS**: `xcode-select --install`.
- **Windows**: Visual Studio Build Tools, con «Desarrollo para el escritorio con C++».
- **Linux**: los paquetes de compilación, con `sudo`.

`doctor.py` muestra el comando exacto que falta.

## Android

Solo si van a hacer apps de Android. Ocupa unos 3 GB más.

```sh
python3 SKILL/scripts/bootstrap.py --android --dry-run
python3 SKILL/scripts/bootstrap.py --android --yes
```

1. Agrega el destino de Rust, `cargo-ndk`, el JDK (con Homebrew, si está) y las
   herramientas del SDK. Se detiene y muestra el comando de las licencias.
2. La persona lee y acepta las licencias con ese comando. No lo hagas por ella ni
   uses `yes |`. Por lo mismo, no uses `nui setup --yes`: las acepta sin mostrarlas.
3. Repetí el comando: descarga la plataforma, Build Tools y el NDK.
4. `verify.py --android` genera un APK de prueba.

## Instalar la skill

Para que el agente conozca NUI desde la carpeta de cualquier app:

```sh
python3 SKILL/scripts/install_skill.py --agent claude --dry-run
python3 SKILL/scripts/install_skill.py --agent claude      # o codex, o all
```

| Agente | Para tu usuario | Para una app (`--project RUTA`) | Se llama con |
|---|---|---|---|
| Claude Code | `~/.claude/skills/nui` | `.claude/skills/nui` | `/nui` |
| Codex | `~/.agents/skills/nui` | `.agents/skills/nui` | `$nui` |

Otro agente que lea `SKILL.md`: `--skills-dir CARPETA`. Si no lee skills, indicale
en sus instrucciones que abra `SKILL/SKILL.md`.

Es una copia. `--status` dice si está al día y `--uninstall` la quita. Si cambiaste
un archivo, se conserva y la versión nueva queda al lado, terminada en `.nueva`.

## Instalación manual

Sin Python ni agente:

1. Instalá Git y el compilador de tu sistema (arriba).
2. Instalá Rust 1.90 o posterior desde <https://rustup.rs>.
3. Descargá NUI e instalá el comando:

   ```sh
   git clone https://github.com/Jose-Guglielmi/nui_rust.git ~/Developer/nui
   cargo install --path ~/Developer/nui/tools/uidectl --bin nui --locked
   ```

4. Abrí otra terminal y creá una app:

   ```sh
   nui new mi-app
   cd mi-app
   cargo run
   ```

## Actualizar

El motor es un repositorio de Git compartido por todas las apps. No lo actualices
sin permiso.

1. Mirá si hay cambios propios: `git -C MOTOR status --short`. Si hay, **pará** y
   preguntá. No uses `stash`, `reset` ni `checkout`.
2. Mostrá lo que cambia:

   ```sh
   git -C MOTOR fetch
   git -C MOTOR log --oneline HEAD..origin/main
   ```

3. Anotá la revisión actual (`git -C MOTOR rev-parse HEAD`) y actualizá:
   `git -C MOTOR pull --ff-only`.
4. Repetí `bootstrap.py --desktop --yes`. Reinstala `nui` porque el motor cambió.
5. Repetí `install_skill.py` para actualizar la copia de la skill.
6. En cada app: `cargo test`, y `nui sync android` para ver si cambió algo de Android.

Para volver atrás: `git -C MOTOR switch --detach REVISIÓN` y repetí 4 y 5.

¿Está al día? Después de `fetch`, el paso 2 no muestra nada.

## Quitar

```sh
python3 SKILL/scripts/install_skill.py --agent all --uninstall
cargo uninstall uidectl        # quita el comando nui
```

La carpeta del motor se borra a mano, y solo si ninguna app la usa. Rust, el JDK y
el SDK sirven para otras cosas: preguntá antes. `rustup self uninstall` quita Rust.

## Dónde queda cada cosa

| Qué | Dónde |
|---|---|
| Motor | `~/Developer/nui`, o donde lo clonaste |
| Comando `nui` | `~/.cargo/bin/nui` |
| Tus apps | Donde quieras, fuera del motor |
| Compilaciones | `target/` y `android/app/build/` de cada app |
| Clave de firma local de Android | `~/.nui`. Hacé una copia: sin ella no se puede actualizar una app publicada |
| Datos de cada app | Los da `engine::storage_dir("nombre")` |

`nui` recuerda la carpeta del motor con la que se compiló. Si movés el motor,
repetí la instalación desde la carpeta nueva.
