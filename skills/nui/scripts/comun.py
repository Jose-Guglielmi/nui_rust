"""Detección del entorno para los scripts de la skill de NUI.

Solo lee: no instala, no escribe y no usa la red. Python 3.9 o posterior, sin
dependencias. Lo usan `doctor.py`, `bootstrap.py`, `verify.py` y
`install_skill.py`.
"""
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

REPOSITORIO = "https://github.com/Jose-Guglielmi/nui_rust.git"

# Requisitos. `check_skill.py` comprueba que coincidan con el código del motor.
RUST_MINIMO = (1, 90)
ANDROID_TARGET = "aarch64-linux-android"
ANDROID_PLATAFORMA = "android-35"
ANDROID_BUILD_TOOLS = "34.0.0"
ANDROID_NDK = "27.2.12479018"
JDK_MINIMO, JDK_MAXIMO = 17, 22  # Gradle 8.9
DISCO_APP_GIB = 2         # todo instalado: alcanza para compilar una app
DISCO_ESCRITORIO_GIB = 4
DISCO_ANDROID_GIB = 8

OK, INCOMPATIBLE, NO_LOCALIZADO = "ok", "incompatible", "no_localizado"
MAL_CONFIGURADO, FALTANTE = "mal_configurado", "faltante"
OPCIONAL, NO_NECESARIO = "opcional", "no_necesario"

SISTEMA = {"Darwin": "macos", "Windows": "windows", "Linux": "linux"}.get(
    platform.system(), platform.system().lower()
)
EXE = ".exe" if SISTEMA == "windows" else ""


def consola():
    """Evita que una consola sin UTF-8 corte la salida."""
    for flujo in (sys.stdout, sys.stderr):
        if hasattr(flujo, "reconfigure"):
            flujo.reconfigure(errors="replace")


def corto(ruta):
    """Ruta para mostrar: sin el nombre del usuario."""
    texto, casa = str(ruta), str(Path.home())
    if texto == casa or texto.startswith(casa + os.sep):
        return "~" + texto[len(casa):]
    return texto


def cargo_home():
    return Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")


def entorno_con_cargo():
    """Entorno con la carpeta de Cargo en el PATH, sin repetirla."""
    env = dict(os.environ)
    carpeta = str(cargo_home() / "bin")
    partes = env.get("PATH", "").split(os.pathsep)
    if carpeta not in partes:
        env["PATH"] = os.pathsep.join([carpeta, *[p for p in partes if p]])
    return env


def correr(orden, limite=20, env=None):
    """Ejecuta una lista de argumentos, sin shell. Devuelve (código, salida)."""
    try:
        listo = subprocess.run(
            [str(parte) for parte in orden], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, timeout=limite, env=env or entorno_con_cargo(), check=False,
        )
        return listo.returncode, listo.stdout.decode("utf-8", "replace").strip()
    except (OSError, subprocess.TimeoutExpired) as error:
        return 127, type(error).__name__


def en_path(nombre):
    """Todos los ejecutables `nombre` del PATH, en orden y sin repetidos."""
    vistos, salida = set(), []
    for carpeta in os.environ.get("PATH", "").split(os.pathsep):
        ruta = Path(carpeta or ".") / (nombre + EXE)
        if ruta.is_file() and os.access(ruta, os.X_OK) and ruta.resolve() not in vistos:
            vistos.add(ruta.resolve())
            salida.append(ruta)
    return salida


def version(texto):
    hallado = re.search(r"(\d+)\.(\d+)(?:\.(\d+))?", texto or "")
    return tuple(int(n or 0) for n in hallado.groups()) if hallado else None


def pieza(clave, nombre, estado, detalle="", solucion="", obligatorio=True, **extra):
    return {"id": clave, "nombre": nombre, "estado": estado, "obligatorio": obligatorio,
            "detalle": detalle, "solucion": solucion, **extra}


# ------------------------------------------------------------------- sistema

def herramientas_apple():
    """Sin ellas, /usr/bin/git y /usr/bin/python3 solo abren un instalador."""
    return SISTEMA != "macos" or correr(["xcode-select", "-p"])[0] == 0


def ver_sistema():
    arquitectura = platform.machine().lower()
    arquitectura = {"amd64": "x86_64", "aarch64": "arm64"}.get(arquitectura, arquitectura)
    nombre = {"macos": f"macOS {platform.mac_ver()[0]}"}.get(
        SISTEMA, f"{platform.system()} {platform.release()}")
    probado = SISTEMA == "macos" and arquitectura == "arm64"
    detalle = f"{nombre}, {arquitectura}"
    if not probado:
        detalle += ". NUI no se probó en este sistema: ver references/platforms.md"
    shell = os.environ.get("SHELL") or os.environ.get("ComSpec") or ""
    return pieza("sistema", "Sistema", OK, detalle, sistema=SISTEMA, arquitectura=arquitectura,
                 probado=probado, shell=Path(shell).name, python=platform.python_version())


def ver_disco(minimo, clave="disco", nombre="Espacio libre"):
    libre = shutil.disk_usage(Path.home()).free / 2**30
    if libre < minimo:
        return pieza(clave, nombre, INCOMPATIBLE,
                     f"{libre:.1f} GiB; hacen falta {minimo}", "Liberá espacio y repetí.",
                     libre_gib=round(libre, 1))
    return pieza(clave, nombre, OK, f"{libre:.1f} GiB", libre_gib=round(libre, 1))


def ver_git():
    if not herramientas_apple():
        return pieza("git", "Git", FALTANTE, "lo instala Apple junto con el compilador",
                     "xcode-select --install", manual=True)
    ruta = shutil.which("git")
    if not ruta:
        solucion = {"windows": "winget install --id Git.Git", "linux": "Instalá el paquete git."}
        return pieza("git", "Git", FALTANTE, "", solucion.get(SISTEMA, "xcode-select --install"),
                     manual=True)
    return pieza("git", "Git", OK, correr([ruta, "--version"])[1].replace("git version ", ""))


def ver_compilador():
    nombre = "Compilador nativo"
    if SISTEMA == "macos":
        if herramientas_apple():
            return pieza("compilador", nombre, OK, "herramientas de línea de comandos de Xcode")
        return pieza("compilador", nombre, FALTANTE, "faltan las herramientas de Xcode",
                     "xcode-select --install", manual=True)
    if SISTEMA == "windows":
        base = os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")
        buscador = Path(base) / "Microsoft Visual Studio/Installer/vswhere.exe"
        hallado = correr([buscador, "-latest", "-products", "*", "-requires",
                          "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property",
                          "installationPath"])[1] if buscador.is_file() else ""
        kit = (Path(base) / "Windows Kits/10/Lib").is_dir()
        if hallado and kit:
            return pieza("compilador", nombre, OK, "MSVC y Windows SDK")
        falta = " y ".join(n for n, hay in (("MSVC", hallado), ("Windows SDK", kit)) if not hay)
        return pieza("compilador", nombre, FALTANTE, f"falta {falta}",
                     "Instalá Visual Studio Build Tools con «Desarrollo para el escritorio con C++».",
                     manual=True)
    ruta = shutil.which("cc") or shutil.which("gcc") or shutil.which("clang")
    # El motor lee las fuentes del sistema con fontconfig y lo busca con pkg-config.
    faltan = [n for n, hay in (
        ("compilador de C", ruta), ("pkg-config", shutil.which("pkg-config")),
        ("fontconfig", correr(["pkg-config", "--exists", "fontconfig"])[0] == 0)) if not hay]
    if faltan:
        return pieza("compilador", nombre, FALTANTE, "falta " + ", ".join(faltan),
                     "Debian/Ubuntu: sudo apt install build-essential pkg-config libfontconfig-dev",
                     manual=True)
    return pieza("compilador", nombre, OK, f"{corto(ruta)}, pkg-config y fontconfig")


def ver_ventana_linux():
    """Bibliotecas que winit y wgpu cargan al abrir la ventana."""
    from ctypes.util import find_library
    faltan = [n for n in ("vulkan", "xkbcommon") if not find_library(n)]
    if not (os.environ.get("WAYLAND_DISPLAY") or os.environ.get("DISPLAY")):
        faltan.append("una sesión gráfica (X11 o Wayland)")
    if faltan:
        return pieza("ventana", "Ventana y GPU", FALTANTE, "falta " + ", ".join(faltan),
                     "Debian/Ubuntu: sudo apt install libvulkan1 mesa-vulkan-drivers libxkbcommon0",
                     manual=True)
    return pieza("ventana", "Ventana y GPU", OK, "Vulkan, xkbcommon y sesión gráfica")


# ---------------------------------------------------------------------- Rust

def ver_rust():
    """Rust, Cargo y rustup. Distingue «no está» de «no está en el PATH»."""
    carpeta = cargo_home() / "bin"
    cargo = shutil.which("cargo")
    fuera = cargo is None and (carpeta / f"cargo{EXE}").is_file()
    if not cargo and not fuera:
        return [pieza("rust", "Rust y Cargo", FALTANTE, "", "bootstrap.py lo instala con rustup")]
    ruta = Path(cargo) if cargo else carpeta / f"cargo{EXE}"
    codigo, salida = correr([ruta, "--version"])
    actual = version(salida) if codigo == 0 else None
    rustup = shutil.which("rustup") or (
        str(carpeta / f"rustup{EXE}") if (carpeta / f"rustup{EXE}").is_file() else None)
    if actual is None:
        # rustup sin toolchain, o un cargo roto.
        solucion = "rustup default stable" if rustup else "Reinstalá Rust con rustup."
        return [pieza("rust", "Rust y Cargo", MAL_CONFIGURADO, "cargo no responde", solucion)]
    texto = ".".join(map(str, actual))
    extra = {"version": texto, "rustup": bool(rustup)}
    if rustup:
        extra["toolchain"] = correr([rustup, "show", "active-toolchain"])[1].split(" ")[0]
        extra["targets"] = targets_instalados()
    if actual[:2] < RUST_MINIMO:
        minimo = ".".join(map(str, RUST_MINIMO))
        solucion = "rustup update stable" if rustup else (
            "Actualizalo con el programa que lo instaló, o instalá rustup.")
        return [pieza("rust", "Rust y Cargo", INCOMPATIBLE, f"{texto}; hace falta {minimo}",
                      solucion, manual=not rustup, **extra)]
    if fuera:
        return [pieza("rust", "Rust y Cargo", NO_LOCALIZADO,
                      f"{texto} en {corto(carpeta)}, fuera del PATH", linea_path(),
                      manual=True, reabrir=lo_ve_otra_terminal("cargo"), **extra)]
    detalle = texto if rustup else f"{texto}, instalado sin rustup"
    return [pieza("rust", "Rust y Cargo", OK, detalle, **extra)]


def targets_instalados():
    codigo, salida = correr(["rustup", "target", "list", "--installed"])
    return salida.split() if codigo == 0 else []


def lo_ve_otra_terminal(programa):
    """¿Aparece en una terminal nueva? rustup cambia el PATH de las próximas."""
    shell = os.environ.get("SHELL")
    if SISTEMA == "windows" or not shell or Path(shell).name not in ("zsh", "bash", "sh"):
        return False
    env = {k: v for k, v in os.environ.items() if k in ("HOME", "USER", "CARGO_HOME", "ZDOTDIR")}
    env["PATH"] = "/usr/bin:/bin"
    return correr([shell, "-lc", f"command -v {programa}"], env=env)[0] == 0


def linea_path():
    carpeta = corto(cargo_home() / "bin")
    if SISTEMA == "windows":
        return f"Agregá {carpeta} a la variable PATH de tu usuario y abrí otra terminal."
    if (cargo_home() / "env").is_file():
        return f'Abrí otra terminal, o ejecutá: . "{corto(cargo_home() / "env").replace("~", "$HOME")}"'
    return f'Agregá a la configuración de tu shell: export PATH="{carpeta.replace("~", "$HOME")}:$PATH"'


# --------------------------------------------------------------------- motor

def _paquete(manifiesto):
    try:
        texto = manifiesto.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return None
    hallado = re.search(r'^\s*name\s*=\s*"([^"]+)"', texto, re.M)
    return hallado.group(1) if hallado else None


def es_motor(carpeta):
    """Un checkout de NUI tiene los paquetes engine, ui y uidectl."""
    carpeta = Path(carpeta)
    return all(_paquete(carpeta / lugar / "Cargo.toml") == nombre for lugar, nombre in
               (("engine", "engine"), ("ui", "ui"), ("tools/uidectl", "uidectl")))


def git_de(carpeta, *args):
    if not herramientas_apple() or not shutil.which("git"):
        return None
    env = {k: v for k, v in entorno_con_cargo().items() if not k.startswith("GIT_")}
    codigo, salida = correr(["git", "--no-optional-locks", "-C", carpeta, *args], env=env)
    return salida if codigo == 0 else None


def datos_motor(carpeta):
    """Procedencia y estado de un checkout. La dirección sale sin credenciales."""
    carpeta = Path(carpeta).resolve()
    raiz = git_de(carpeta, "rev-parse", "--show-toplevel")
    propio = raiz is not None and Path(raiz).resolve() == carpeta
    remoto = git_de(carpeta, "remote", "get-url", "origin") if propio else None
    remoto = re.sub(r"//[^/@]*@", "//", remoto) if remoto else None
    oficial = bool(remoto and re.search(r"[:/]Jose-Guglielmi/nui_rust(\.git)?/?$", remoto))
    cambios = git_de(carpeta, "status", "--porcelain") if propio else None
    return {
        "ruta": corto(carpeta), "git": propio, "remoto": remoto, "oficial": oficial,
        "rama": git_de(carpeta, "branch", "--show-current") if propio else None,
        "revision": git_de(carpeta, "rev-parse", "--short=12", "HEAD") if propio else None,
        "cambios_locales": len(cambios.splitlines()) if cambios is not None else None,
        "forma_corta": (carpeta / "tools/uidectl/src/commands.rs").is_file(),
    }


def carpeta_predeterminada():
    return Path.home() / "Developer" / "nui"


def registro_de_skill():
    """Datos que dejó `install_skill.py` en esta copia, si es una copia."""
    try:
        return json.loads((Path(__file__).resolve().parents[1] / ".nui-skill.json").read_text())
    except (OSError, ValueError):
        return {}


def buscar_motor(explicito=None, nui=None):
    """Primer motor válido: el pedido, el de esta skill, el de `nui`, el habitual."""
    if explicito:
        return Path(explicito).expanduser().resolve()
    registrado = registro_de_skill().get("motor")
    candidatos = [
        Path(__file__).resolve().parents[3],
        Path(registrado) if registrado else None,
        Path(nui["motor"]).expanduser() if nui and nui.get("motor") else None,
        carpeta_predeterminada(),
    ]
    for candidato in candidatos:
        if candidato and es_motor(candidato):
            return candidato.resolve()
    return None


def ver_motor(ruta):
    if ruta is None or not ruta.exists() or (ruta.is_dir() and not any(ruta.iterdir())):
        return pieza("motor", "Motor NUI", FALTANTE, "",
                     f"bootstrap.py lo clona en {corto(ruta or carpeta_predeterminada())}")
    if not es_motor(ruta):
        return pieza("motor", "Motor NUI", MAL_CONFIGURADO, f"{corto(ruta)} no contiene NUI",
                     "Elegí otra carpeta con --motor.", manual=True)
    datos = datos_motor(ruta)
    detalle = datos["ruta"]
    if datos["revision"]:
        detalle += f", revisión {datos['revision']}"
    if datos["cambios_locales"]:
        detalle += f", {datos['cambios_locales']} cambios locales"
    if datos["git"] and not datos["oficial"]:
        detalle += ", no viene del repositorio oficial"
    return pieza("motor", "Motor NUI", OK, detalle, motor=datos)


# ----------------------------------------------------------------------- CLI

_MARCA = re.compile(rb"[\\/]tools[\\/]uidectl/\.\./\.\./")


def motor_de_nui(binario):
    """Motor con el que se compiló un `nui`, leído del propio archivo.

    Devuelve (es_nui, ruta o None). No lo ejecuta: puede ser otro programa.
    """
    try:
        datos = Path(binario).resolve().read_bytes()
    except OSError:
        return False, None
    marca = _MARCA.search(datos)
    if not marca:
        return False, None
    # Los textos de un binario van pegados: se prueba cada comienzo posible.
    previo = datos[max(0, marca.start() - 1024):marca.start()]
    inicio = rb"[A-Za-z]:[\\/]" if SISTEMA == "windows" else rb"/"
    for posible in re.finditer(inicio, previo):
        try:
            ruta = Path(previo[posible.start():].decode("utf-8"))
            if es_motor(ruta):
                return True, ruta
        except (UnicodeDecodeError, OSError, ValueError):
            continue
    # El motor se movió: queda lo que anotó Cargo al instalar.
    try:
        anotado = json.loads((Path(binario).parent.parent / ".crates2.json").read_text())
        for clave, valor in anotado.get("installs", {}).items():
            hallado = re.search(r"\(path\+file://(.+)/tools/uidectl(?:#[^)]*)?\)", clave)
            if "nui" + EXE in valor.get("bins", []) and hallado:
                from urllib.parse import unquote
                return True, Path(unquote(hallado.group(1)))
    except (OSError, ValueError, AttributeError):
        pass
    return True, None


def capacidades(binario):
    """Qué sabe hacer esta `nui`, según su propia ayuda."""
    codigo, salida = correr([binario, "--version"])
    ayuda = correr([binario, "help"])[1]
    hay = lambda patron: re.search(patron, ayuda, re.M) is not None
    return {
        "version": salida.split()[-1] if codigo == 0 and salida else None,
        "forma_corta": codigo == 0 and hay(r"^\s+dev \[mac\|android\]"),
        "init": hay(r"^\s+init\b"), "run": hay(r"^\s+run \["), "clean": hay(r"^\s+clean\b"),
        "sync_engine": hay(r"^\s+sync engine\b"),
    }


def buscar_nui(root=None):
    """Todas las `nui` a la vista. La primera es la que usa la terminal.

    Con `root` cuenta primero la de esa carpeta, esté o no en el PATH.
    """
    rutas = en_path("nui")
    propia = cargo_home() / "bin" / f"nui{EXE}"
    if propia.is_file() and propia.resolve() not in {r.resolve() for r in rutas}:
        rutas.append(propia)
    activas = {r.resolve() for r in en_path("nui")[:1]}
    if root:
        elegida = Path(root) / "bin" / f"nui{EXE}"
        if not elegida.is_file():
            return []
        rutas = [elegida] + [r for r in rutas if r.resolve() != elegida.resolve()]
        activas = {elegida.resolve()}
    salida = []
    for ruta in rutas:
        es_nui, motor = motor_de_nui(ruta)
        dato = {"ruta": corto(ruta), "activa": ruta.resolve() in activas, "es_nui": es_nui,
                "motor": str(motor) if motor else None}
        if es_nui:
            dato.update(capacidades(ruta))
        salida.append(dato)
    return salida


def cli_atrasada(binario, motor):
    """¿Cambió la CLI del motor después de compilar este binario?"""
    try:
        compilada = Path(binario).expanduser().stat().st_mtime
        return any(archivo.stat().st_mtime > compilada
                   for lugar in ("tools/uidectl/src", "tools/uidectl/templates", "ui-view/src")
                   for archivo in (Path(motor) / lugar).rglob("*") if archivo.is_file())
    except OSError:
        return False


def ver_cli(instaladas, motor):
    if not instaladas:
        return pieza("cli", "CLI nui", FALTANTE, "", "bootstrap.py la instala desde el motor")
    activa = instaladas[0]
    otras = [i["ruta"] for i in instaladas[1:]]
    nota = f". También hay: {', '.join(otras)}" if otras else ""
    base = {"instaladas": instaladas}
    if not activa["es_nui"]:
        return pieza("cli", "CLI nui", MAL_CONFIGURADO,
                     f"{activa['ruta']} es otro programa que también se llama nui{nota}",
                     "Poné la carpeta de Cargo antes en el PATH, o usá la ruta completa.",
                     manual=True, **base)
    if not activa["activa"]:
        return pieza("cli", "CLI nui", NO_LOCALIZADO, f"{activa['ruta']}, fuera del PATH{nota}",
                     linea_path(), manual=True, reabrir=lo_ve_otra_terminal("nui"), **base)
    apunta = Path(activa["motor"]) if activa["motor"] else None
    if apunta is None or not es_motor(apunta):
        donde = corto(apunta) if apunta else "una carpeta que ya no existe"
        return pieza("cli", "CLI nui", MAL_CONFIGURADO, f"busca el motor en {donde}{nota}",
                     "Reinstalala desde el motor actual con bootstrap.py --replace-nui.", **base)
    if motor and apunta.resolve() != Path(motor).resolve():
        return pieza("cli", "CLI nui", MAL_CONFIGURADO,
                     f"usa otro motor: {corto(apunta)}{nota}",
                     "Elegí ese motor con --motor, o reemplazala con --replace-nui.", **base)
    detalle = f"{activa['version'] or 'sin número de versión'}, motor {corto(apunta)}"
    if cli_atrasada(activa["ruta"], apunta):
        return pieza("cli", "CLI nui", INCOMPATIBLE,
                     f"{detalle}. El motor cambió después de instalarla{nota}",
                     "bootstrap.py la vuelve a instalar", **base)
    return pieza("cli", "CLI nui", OK, detalle + nota, **base)


# ------------------------------------------------------------------- Android

def buscar_sdk():
    """(ruta o None, variable mal configurada o None)."""
    malas = []
    for variable in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
        valor = os.environ.get(variable)
        if valor and Path(valor).is_dir():
            return Path(valor), malas[0] if malas else None
        if valor:
            malas.append(variable)
    habitual = Path.home() / ("Library/Android/sdk" if SISTEMA == "macos" else "Android/Sdk")
    lugares = [habitual]
    if SISTEMA == "windows" and os.environ.get("LOCALAPPDATA"):
        lugares.insert(0, Path(os.environ["LOCALAPPDATA"]) / "Android/Sdk")
    if SISTEMA == "windows":
        lugares.append(Path.home() / "android-sdk")
    for lugar in lugares:
        if lugar.is_dir():
            return lugar, malas[0] if malas else None
    return None, malas[0] if malas else None


def version_jdk(casa):
    """Versión mayor según el archivo `release` del JDK."""
    try:
        texto = (Path(casa) / "release").read_text(errors="replace")
    except OSError:
        return None
    hallado = re.search(r'JAVA_VERSION="(?:1\.)?(\d+)', texto)
    return int(hallado.group(1)) if hallado else None


def jdks_de_windows():
    """Los JDK de `Program Files`, primero el compatible más cercano a 17. Igual que `nui`."""
    programas = os.environ.get("ProgramFiles")
    hallados = []
    for marca in ("Eclipse Adoptium", "Java", "Microsoft", "Zulu") if programas else ():
        for java in (Path(programas) / marca).glob("*/bin/java.exe"):
            mayor = version_jdk(java.parents[1])
            if mayor and JDK_MINIMO <= mayor <= JDK_MAXIMO:
                hallados.append((mayor, str(java.parents[1])))
    return [ruta for _, ruta in sorted(hallados)]


def buscar_jdk():
    """[(ruta, versión, origen)] sin repetir. JAVA_HOME va primero."""
    lugares = [(os.environ.get("JAVA_HOME"), "JAVA_HOME")]
    if SISTEMA == "macos":
        for numero in range(JDK_MINIMO, JDK_MAXIMO + 1):
            codigo, salida = correr(["/usr/libexec/java_home", "-F", "-v", str(numero)])
            if codigo == 0:
                lugares.append((salida, "sistema"))
        casa = f"opt/openjdk@{JDK_MINIMO}/libexec/openjdk.jdk/Contents/Home"
        lugares += [(f"/opt/homebrew/{casa}", "Homebrew"), (f"/usr/local/{casa}", "Homebrew")]
        lugares.append(("/Applications/Android Studio.app/Contents/jbr/Contents/Home",
                        "Android Studio"))
    if SISTEMA == "windows":
        lugares += [(ruta, "Program Files") for ruta in jdks_de_windows()]
    java = shutil.which("java")
    if java and SISTEMA != "macos":
        lugares.append((str(Path(java).resolve().parents[1]), "PATH"))
    salida, vistos = [], set()
    for ruta, origen in lugares:
        if ruta and Path(ruta).is_dir() and Path(ruta).resolve() not in vistos:
            vistos.add(Path(ruta).resolve())
            salida.append((Path(ruta), version_jdk(ruta), origen))
    return salida


def ver_jdk():
    rango = f"{JDK_MINIMO} a {JDK_MAXIMO}"
    solucion = {"macos": f"brew install openjdk@{JDK_MINIMO}"}.get(
        SISTEMA, f"Instalá un JDK {JDK_MINIMO}, por ejemplo desde https://adoptium.net")
    declarado = os.environ.get("JAVA_HOME")
    if declarado and not Path(declarado).is_dir():
        return pieza("jdk", "JDK", MAL_CONFIGURADO, "JAVA_HOME apunta a una carpeta que no existe",
                     "Corregí o quitá JAVA_HOME.", manual=True)
    hallados = buscar_jdk()
    for ruta, mayor, origen in hallados:
        if mayor and JDK_MINIMO <= mayor <= JDK_MAXIMO:
            if declarado and ruta != Path(declarado):
                break  # Gradle usa JAVA_HOME, aunque haya otro mejor.
            return pieza("jdk", "JDK", OK, f"{mayor} ({origen})", ruta=str(ruta))
    if hallados:
        ruta, mayor, origen = hallados[0]
        return pieza("jdk", "JDK", INCOMPATIBLE, f"{mayor or '?'} ({origen}); sirve {rango}",
                     f"{solucion}, y apuntá JAVA_HOME a ese.", manual=SISTEMA != "macos")
    return pieza("jdk", "JDK", FALTANTE, "", solucion, manual=SISTEMA != "macos")


def buscar_sdkmanager(sdk, nombre="sdkmanager"):
    archivo = nombre + (".bat" if SISTEMA == "windows" else "")
    lugares = []
    if sdk:
        lugares = [sdk / "cmdline-tools/latest/bin" / archivo, sdk / "cmdline-tools/bin" / archivo]
        lugares += sorted((sdk / "cmdline-tools").glob(f"*/bin/{archivo}"), reverse=True)
    lugares += [Path(r) for r in [shutil.which(nombre)] if r]
    return next((r for r in lugares if r.is_file()), None)


def ver_android():
    sdk, mala = buscar_sdk()
    piezas = [ver_jdk()]
    if sdk is None:
        estado = MAL_CONFIGURADO if mala else FALTANTE
        detalle = f"{mala} apunta a una carpeta que no existe" if mala else ""
        piezas.append(pieza("sdk", "Android SDK", estado, detalle,
                            f"Corregí {mala}." if mala else "bootstrap.py --android lo instala",
                            manual=bool(mala)))
    else:
        nota = f". Aviso: {mala} apunta a una carpeta que no existe" if mala else ""
        piezas.append(pieza("sdk", "Android SDK", OK, corto(sdk) + nota, ruta=str(sdk)))
    administrador = buscar_sdkmanager(sdk)
    paquetes = [
        ("sdkmanager", "Administrador del SDK", administrador is not None, "cmdline-tools"),
        ("platform-tools", "adb (platform-tools)", bool(
            sdk and (sdk / f"platform-tools/adb{EXE}").is_file()), "platform-tools"),
        ("plataforma", f"Plataforma {ANDROID_PLATAFORMA}", bool(
            sdk and (sdk / "platforms" / ANDROID_PLATAFORMA / "android.jar").is_file()),
         f"platforms;{ANDROID_PLATAFORMA}"),
        ("build-tools", f"Build Tools {ANDROID_BUILD_TOOLS}", bool(
            sdk and (sdk / "build-tools" / ANDROID_BUILD_TOOLS).is_dir()),
         f"build-tools;{ANDROID_BUILD_TOOLS}"),
    ]
    for clave, nombre, hay, paquete in paquetes:
        piezas.append(pieza(clave, nombre, OK if hay else FALTANTE, "",
                            "" if hay else "bootstrap.py --android lo instala", paquete=paquete))
    piezas.append(ver_ndk(sdk))
    licencia = bool(sdk and (sdk / "licenses/android-sdk-license").is_file())
    piezas.append(pieza(
        "licencias", "Licencias del SDK", OK if licencia else FALTANTE, "",
        "" if licencia else "Leelas y aceptalas vos: "
        f"{corto(administrador) if administrador else 'sdkmanager'} --licenses"
        + ("" if administrador else " (después de descargarlo)"), manual=True))

    hay = ANDROID_TARGET in targets_instalados()
    piezas.append(pieza("target", f"Rust para {ANDROID_TARGET}", OK if hay else FALTANTE, "",
                        "" if hay else f"rustup target add {ANDROID_TARGET}"))
    codigo, salida = correr(["cargo", "ndk", "--version"])
    hay = codigo == 0
    piezas.append(pieza("cargo-ndk", "cargo-ndk", OK if hay else FALTANTE,
                        salida.split()[-1] if hay and salida else "",
                        "" if hay else "cargo install cargo-ndk --locked"))
    emulador = bool(sdk and (sdk / f"emulator/emulator{EXE}").is_file())
    avds = correr([sdk / f"emulator/emulator{EXE}", "-list-avds"])[1].split() if emulador else []
    piezas.append(pieza("emulador", "Emulador", OK if avds else OPCIONAL,
                        f"{len(avds)} creados" if avds else
                        "sin emulador: sirve un teléfono con depuración USB",
                        "" if avds else "Android Studio, Device Manager", obligatorio=False))
    hay = buscar_sdkmanager(sdk, "avdmanager") is not None
    piezas.append(pieza("avdmanager", "Administrador de emuladores", OK if hay else OPCIONAL,
                        obligatorio=False))
    return piezas


def ver_ndk(sdk):
    variable = os.environ.get("ANDROID_NDK_HOME")
    if variable and not Path(variable).is_dir():
        return pieza("ndk", "Android NDK", MAL_CONFIGURADO,
                     "ANDROID_NDK_HOME apunta a una carpeta que no existe",
                     "Corregí o quitá ANDROID_NDK_HOME.", manual=True)
    versiones = sorted(p.name for p in (sdk / "ndk").iterdir()
                       if p.is_dir() and p.name[:1].isdigit()) if sdk and (sdk / "ndk").is_dir() else []
    paquete = f"ndk;{ANDROID_NDK}"
    if variable:
        nombre = Path(variable).name
        if nombre == ANDROID_NDK:
            return pieza("ndk", "Android NDK", OK, nombre)
        return pieza("ndk", "Android NDK", INCOMPATIBLE,
                     f"ANDROID_NDK_HOME elige {nombre}; el probado es {ANDROID_NDK}",
                     "Quitá ANDROID_NDK_HOME o apuntala al NDK probado.", manual=True)
    if ANDROID_NDK in versiones:
        return pieza("ndk", "Android NDK", OK, ANDROID_NDK)
    if versiones:
        return pieza("ndk", "Android NDK", INCOMPATIBLE,
                     f"{', '.join(versiones)}; el probado es {ANDROID_NDK}",
                     "bootstrap.py --android agrega el NDK probado sin quitar el tuyo",
                     paquete=paquete)
    return pieza("ndk", "Android NDK", FALTANTE, "", "bootstrap.py --android lo instala",
                 paquete=paquete)


# ----------------------------------------------------------------- resultado

def diagnosticar(objetivo="desktop", motor=None, root=None):
    """Estado completo. `objetivo`: desktop, android o all."""
    instaladas = buscar_nui(root)
    ruta = buscar_motor(motor, instaladas[0] if instaladas else None)
    if objetivo == "desktop":
        android = [pieza("android", "Android", NO_NECESARIO, "no se pidió", obligatorio=False)]
    else:
        android = ver_android()
    base = [ver_sistema(), ver_git(), *ver_rust(), ver_motor(ruta),
            ver_cli(instaladas, ruta if ruta and es_motor(ruta) else None)]
    escritorio = [ver_compilador()]
    # Cuánto espacio hace falta depende de lo que quede por instalar.
    falta = any(p["estado"] in (FALTANTE, INCOMPATIBLE, MAL_CONFIGURADO)
                for p in base + escritorio if p["obligatorio"])
    base.insert(1, ver_disco(DISCO_ESCRITORIO_GIB if falta else DISCO_APP_GIB))
    # Que no entre el SDK no impide usar el escritorio.
    if any(p.get("paquete") and p["estado"] != OK for p in android):
        android.insert(0, ver_disco(DISCO_ANDROID_GIB, "disco_android", "Espacio para el SDK"))
    if SISTEMA == "linux":
        escritorio.append(ver_ventana_linux())
    if objetivo == "android":
        for dato in escritorio[1:]:
            dato["estado"], dato["obligatorio"] = NO_NECESARIO, False
    return resumir({"objetivo": objetivo, "base": base, "escritorio": escritorio,
                    "android": android})


def resumir(resultado):
    """Calcula si está todo lo obligatorio de cada plataforma."""
    listo = lambda piezas: all(p["estado"] == OK for p in piezas if p["obligatorio"])
    objetivo = resultado["objetivo"]
    base, escritorio, android = (resultado[c] for c in ("base", "escritorio", "android"))
    resultado["escritorio_listo"] = listo(base + escritorio)
    resultado["android_listo"] = objetivo != "desktop" and listo(base + escritorio + android)
    pedidos = {"desktop": ["escritorio_listo"], "android": ["android_listo"],
               "all": ["escritorio_listo", "android_listo"]}[objetivo]
    resultado["listo"] = all(resultado[p] for p in pedidos)
    return resultado


def todas(resultado):
    return resultado["base"] + resultado["escritorio"] + resultado["android"]


SIGNOS = {OK: "✓", OPCIONAL: "·", NO_NECESARIO: "·"}


def mostrar(resultado):
    print("NUI — Configuración del entorno\n")
    for titulo, clave in (("General", "base"), ("Escritorio", "escritorio"), ("Android", "android")):
        print(titulo)
        for dato in resultado[clave]:
            signo = SIGNOS.get(dato["estado"], "✗" if dato["obligatorio"] else "!")
            detalle = f" — {dato['detalle']}" if dato["detalle"] else ""
            aviso = {FALTANTE: " (falta)", INCOMPATIBLE: " (no sirve)", NO_LOCALIZADO: " (no se ve)",
                     MAL_CONFIGURADO: " (mal configurado)"}.get(dato["estado"], "")
            print(f"  {signo} {dato['nombre']}{aviso}{detalle}")
            if dato["solucion"] and dato["estado"] not in (OK, NO_NECESARIO):
                print(f"      {dato['solucion']}")
        print()
    print("Resultado")
    print("  Escritorio listo." if resultado["escritorio_listo"] else "  Escritorio pendiente.")
    if resultado["objetivo"] != "desktop":
        print("  Android listo." if resultado["android_listo"] else "  Android pendiente.")
