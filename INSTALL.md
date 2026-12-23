# Instalar NUI

Esta guía sirve para una computadora sin nada instalado. La puede seguir un agente de
IA o una persona. No hace falta una cuenta de GitHub.

- [Si sos un agente](#si-sos-un-agente)
- [Si lo hacés a mano](#si-lo-hacés-a-mano)
- [Si algo falla](#si-algo-falla)

## Si sos un agente

Objetivo: dejar `nui` funcionando y una app de prueba que abra.

Reglas:

- Pedí permiso **una vez**, con el plan completo del paso 3 a la vista.
- No uses `sudo` ni aceptes licencias por la persona. Si hace falta, mostrale el comando.
- No ejecutes scripts bajados de Internet directo en la terminal (`curl … | sh`).
- No borres ni sobrescribas carpetas que ya existan.
- Si no piden Android, no lo instales.

### 1. Git y Python

En macOS ejecutá primero `xcode-select -p`. Si da error, pedile a la persona que ejecute
`xcode-select --install`, acepte la ventana y espere a que termine: instala Git, Python y
el compilador. Sin eso, `git` y `python3` solo abren esa ventana.

En Windows y Linux comprobá `git --version` y `python3 --version` (en Windows,
`py --version`). Hace falta Python 3.9 o posterior.

| Si falta | Windows | Debian o Ubuntu |
|---|---|---|
| Git | `winget install --id Git.Git` | `sudo apt install git` |
| Python | `winget install --id Python.Python.3.12` | `sudo apt install python3` |

Si no se puede instalar Python, seguí [a mano](#si-lo-hacés-a-mano).

### 2. El motor

Si `nui` ya funciona, o si existe `~/Developer/nui`, no clones otra copia: usá esa. Si no:

```sh
git clone https://github.com/Jose-Guglielmi/nui_rust.git ~/Developer/nui
cd ~/Developer/nui
```

En Windows, `"$HOME\Developer\nui"`. Si la persona prefiere otra carpeta, usala en todos
los pasos.

### 3. Diagnóstico y plan

```sh
python3 skills/nui/scripts/bootstrap.py --desktop --dry-run
```

Muestra qué hay, qué falta y qué va a cambiar. No modifica nada. Para Android usá
`--all` en lugar de `--desktop`: ocupa unos 3 GB más.

Mostrale el plan a la persona y esperá su respuesta. Si aparece «Antes de seguir», eso lo
hace ella y después se repite este paso.

### 4. Instalación

```sh
python3 skills/nui/scripts/bootstrap.py --desktop --yes
```

Compila la herramienta: puede tardar varios minutos. Si tu terminal corta los comandos
largos, ejecutalo en segundo plano. Si se interrumpe, repetilo: continúa donde quedó.

Si el resultado menciona que ya hay un `nui` de otro motor, no lo reemplaces sin permiso.

### 5. Comprobación

En una terminal nueva:

```sh
python3 skills/nui/scripts/verify.py --window
```

Crea una app, la compila, prueba su contador y la abre unos segundos. Terminó bien si dice
**«Todo funciona»**. Por SSH o en un contenedor, sin `--window`.

### 6. La skill

Permite trabajar con NUI desde la carpeta de cualquier app:

```sh
python3 skills/nui/scripts/install_skill.py --agent claude
```

Usá `codex` en lugar de `claude` si sos Codex. Para otro agente, ver
[Instalar la skill](skills/nui/references/installation.md#instalar-la-skill).

### 7. La primera app

```sh
mkdir -p ~/Proyectos && cd ~/Proyectos
nui new mi-app
cd mi-app
cargo run
```

Usá la carpeta donde la persona guarda sus proyectos y el nombre que pida. Desde acá
seguí [la skill](skills/nui/SKILL.md): explica cómo programar la app y cómo ver los
cambios al guardar.

### 8. Contale a la persona

Dónde quedó el motor, dónde quedó la app, cómo abrirla y qué quedó pendiente. Si el
sistema no está entre [los probados](skills/nui/references/platforms.md), decíselo.

## Si lo hacés a mano

1. Instalá las herramientas de tu sistema.

   | Sistema | Qué instalar |
   |---|---|
   | macOS | `xcode-select --install` |
   | Windows | [Git](https://git-scm.com/downloads) y [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/), con «Desarrollo para el escritorio con C++» |
   | Debian o Ubuntu | `sudo apt install git build-essential pkg-config libfontconfig-dev libvulkan1 mesa-vulkan-drivers libxkbcommon0` |

2. Instalá Rust desde <https://rustup.rs>. Hace falta la versión 1.90 o posterior.
3. En una terminal nueva:

   ```sh
   git clone https://github.com/Jose-Guglielmi/nui_rust.git
   cd nui_rust
   cargo install --path tools/uidectl --bin nui --locked
   cd ..
   nui new mi-app
   cd mi-app
   cargo run
   ```

La primera compilación tarda más. No muevas la carpeta `nui_rust` después: las apps y el
comando `nui` la usan.

Para Android, ver
[Android](skills/nui/references/platforms.md#android) y
[su instalación](skills/nui/references/installation.md#android).

## Si algo falla

`python3 skills/nui/scripts/doctor.py` dice qué falta y cómo arreglarlo. Los casos
conocidos están en
[Problemas frecuentes](skills/nui/references/troubleshooting.md).
