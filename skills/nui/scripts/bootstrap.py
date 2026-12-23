#!/usr/bin/env python3
"""Asistente de instalación de NUI.

  python3 bootstrap.py                    diagnostica, sin cambiar nada
  python3 bootstrap.py --desktop          muestra el plan y pide confirmación
  python3 bootstrap.py --desktop --yes    ejecuta el plan ya autorizado
  python3 bootstrap.py --android --yes    motor, CLI y herramientas de Android
  python3 bootstrap.py --all --dry-run    muestra el plan y termina

Se puede repetir: cada vez mira qué falta y hace solo eso. Nunca usa `sudo`,
no acepta licencias, no toca la configuración de Git y no borra nada tuyo.

Códigos de salida: 0 listo; 1 falta algo o hubo un error; 3 falta autorización.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import zipfile

import comun

RUSTUP = "https://static.rust-lang.org/rustup/dist"
CATALOGO_ANDROID = "https://dl.google.com/android/repository/repository2-3.xml"
DESCARGAS_ANDROID = "https://dl.google.com/android/repository"
TRIPLES = {
    ("macos", "arm64"): "aarch64-apple-darwin", ("macos", "x86_64"): "x86_64-apple-darwin",
    ("linux", "x86_64"): "x86_64-unknown-linux-gnu",
    ("linux", "arm64"): "aarch64-unknown-linux-gnu",
    ("windows", "x86_64"): "x86_64-pc-windows-msvc",
    ("windows", "arm64"): "aarch64-pc-windows-msvc",
}
SIN_AUTORIZAR = 3  # código de salida: el plan espera confirmación


class Error(Exception):
    """Un paso no se pudo completar. El mensaje dice qué hacer."""


def decir(texto=""):
    print(texto, file=decir.salida, flush=True)


decir.salida = sys.stdout


# --------------------------------------------------------------- herramientas

def ejecutar(orden, registro, env=None):
    """Corre una orden sin shell. Guarda la salida; muestra el final si falla."""
    orden = [str(parte) for parte in orden]
    decir("    $ " + " ".join(comun.corto(parte) for parte in orden))
    with open(registro, "ab") as salida:
        salida.write(("\n$ " + " ".join(orden) + "\n").encode())
        salida.flush()
        inicio = salida.tell()
        try:
            codigo = subprocess.run(orden, stdin=subprocess.DEVNULL, stdout=salida,
                                    stderr=subprocess.STDOUT, check=False,
                                    env=env or comun.entorno_con_cargo()).returncode
        except OSError as error:
            raise Error(f"no se pudo ejecutar {orden[0]}: {error.strerror}") from error
    if codigo:
        with open(registro, "rb") as salida:
            salida.seek(inicio)
            final = salida.read().decode("utf-8", "replace").strip().splitlines()[-15:]
        decir("\n".join("      " + linea for linea in final))
        raise Error(f"{Path(orden[0]).name} terminó con código {codigo}. Registro: {registro}")


def descargar(url, destino):
    """Solo HTTPS. Usa curl si está, porque conoce los certificados del sistema."""
    decir(f"    Descarga {url}")
    curl = shutil.which("curl")
    if curl:
        codigo, salida = comun.correr(
            [curl, "--proto", "=https", "--proto-redir", "=https", "-fsSL", "--retry", "2",
             "-o", destino, url], limite=1800)
        if codigo:
            raise Error(f"no se pudo descargar {url}: {salida[-200:]}")
        return
    from urllib.error import URLError
    from urllib.request import urlopen
    try:
        with urlopen(url, timeout=60) as origen, open(destino, "wb") as archivo:
            if not origen.geturl().startswith("https://"):
                raise Error(f"{url} redirige a una dirección sin HTTPS")
            shutil.copyfileobj(origen, archivo)
    except (URLError, OSError) as error:
        raise Error(f"no se pudo descargar {url}: {error}") from error


def comprobar(archivo, algoritmo, esperado):
    suma = hashlib.new(algoritmo)
    with open(archivo, "rb") as datos:
        for trozo in iter(lambda: datos.read(1 << 20), b""):
            suma.update(trozo)
    if suma.hexdigest() != esperado.lower():
        raise Error(f"{Path(archivo).name}: la suma {algoritmo} no coincide con la oficial. "
                    "No se usó. Repetí; si vuelve a pasar, revisá tu red.")
    decir(f"    Integridad comprobada ({algoritmo})")


def extraer(archivo, destino):
    """Descomprime sin salir de `destino` y conserva los permisos de ejecución."""
    destino = Path(destino).resolve()
    with zipfile.ZipFile(archivo) as paquete:
        for dato in paquete.infolist():
            ruta = (destino / dato.filename).resolve()
            modo = dato.external_attr >> 16
            if destino not in (ruta, *ruta.parents) or stat.S_ISLNK(modo):
                raise Error(f"el paquete contiene una ruta no permitida: {dato.filename}")
            paquete.extract(dato, destino)
            if modo & 0o111 and ruta.is_file():
                ruta.chmod(0o755)


# ---------------------------------------------------------------------- pasos

def instalar_rust(plan):
    sistema = plan.dato("sistema")
    triple = TRIPLES.get((sistema["sistema"], sistema["arquitectura"]))
    if not triple:
        raise Error("no hay instalador de Rust conocido para este sistema: https://rustup.rs")
    nombre = f"rustup-init{comun.EXE}"
    with tempfile.TemporaryDirectory(prefix="nui-rustup-") as carpeta:
        programa = Path(carpeta) / nombre
        descargar(f"{RUSTUP}/{triple}/{nombre}", programa)
        descargar(f"{RUSTUP}/{triple}/{nombre}.sha256", f"{programa}.sha256")
        comprobar(programa, "sha256", Path(f"{programa}.sha256").read_text().split()[0])
        programa.chmod(0o755)
        orden = [programa, "-y", "--profile", "minimal", "--default-toolchain", "stable"]
        if plan.opciones.no_path:
            orden.append("--no-modify-path")
        ejecutar(orden, plan.registro)


def clonar_motor(plan):
    destino = plan.motor_nuevo
    if destino.is_symlink():
        raise Error(f"{comun.corto(destino)} es un enlace simbólico. Elegí la carpeta real.")
    if destino.exists() and (not destino.is_dir() or any(destino.iterdir())):
        raise Error(f"{comun.corto(destino)} ya existe y no es NUI. No se toca. Usá --motor.")
    destino.parent.mkdir(parents=True, exist_ok=True)
    # Se clona al lado y se renombra: un corte no deja una carpeta a medias.
    parcial = Path(tempfile.mkdtemp(prefix=".nui-parcial-", dir=destino.parent))
    try:
        ejecutar(["git", "clone", "--quiet", comun.REPOSITORIO, parcial / "nui"], plan.registro,
                 env={**comun.entorno_con_cargo(), "GIT_TERMINAL_PROMPT": "0"})
        if not comun.es_motor(parcial / "nui"):
            raise Error("lo descargado no contiene los paquetes de NUI")
        if destino.exists():
            destino.rmdir()  # vacía: comprobado arriba
        (parcial / "nui").rename(destino)
    finally:
        shutil.rmtree(parcial, ignore_errors=True)


def instalar_cli(plan):
    orden = ["cargo", "install", "--path", plan.motor() / "tools/uidectl", "--bin", "nui",
             "--locked"]
    if plan.opciones.root:
        orden += ["--root", plan.opciones.root]
    if plan.opciones.replace_nui:
        orden.append("--force")
    ejecutar(orden, plan.registro)


def instalar_command_line_tools(plan):
    sdk = comun.buscar_sdk()[0] or Path.home() / (
        "Library/Android/sdk" if comun.SISTEMA == "macos" else "Android/Sdk")
    destino = sdk / "cmdline-tools" / "latest"
    if destino.exists():
        raise Error(f"{comun.corto(destino)} existe pero no tiene sdkmanager. Revisala.")
    with tempfile.TemporaryDirectory(prefix="nui-android-") as carpeta:
        catalogo = Path(carpeta) / "catalogo.xml"
        descargar(CATALOGO_ANDROID, catalogo)
        nombre, suma = elegir_command_line_tools(
            catalogo.read_text(encoding="utf-8"), comun.SISTEMA,
            plan.dato("sistema")["arquitectura"])
        paquete = Path(carpeta) / nombre
        descargar(f"{DESCARGAS_ANDROID}/{nombre}", paquete)
        comprobar(paquete, "sha1", suma)  # Google publica SHA-1 en su catálogo
        extraer(paquete, Path(carpeta) / "fuera")
        destino.parent.mkdir(parents=True, exist_ok=True)
        shutil.move(str(Path(carpeta) / "fuera" / "cmdline-tools"), str(destino))


def elegir_command_line_tools(catalogo, sistema, arquitectura):
    """(archivo, SHA-1) de la última versión estable para este sistema."""
    bloque = re.search(r'<remotePackage path="cmdline-tools;latest">(.*?)</remotePackage>',
                       catalogo, re.S)
    buscado = {"macos": "macosx"}.get(sistema, sistema)
    maquina = {"arm64": "aarch64", "x86_64": "x64"}.get(arquitectura)
    for archivo in re.findall(r"<archive>(.*?)</archive>", bloque.group(1) if bloque else "", re.S):
        dato = lambda etiqueta: (re.search(rf"<{etiqueta}[^>]*>([^<]+)<", archivo) or [None, None])[1]
        nombre, suma = dato("url"), dato("checksum")
        if dato("host-os") == buscado and dato("host-arch") in (None, maquina):
            if re.fullmatch(r"[\w.-]+\.zip", nombre or "") and re.fullmatch(r"[0-9a-f]{40}", suma or ""):
                return nombre, suma
    raise Error("el catálogo de Android no ofrece herramientas para este sistema")


def entorno_java():
    env = comun.entorno_con_cargo()
    for ruta, mayor, _ in comun.buscar_jdk():
        if mayor and comun.JDK_MINIMO <= mayor <= comun.JDK_MAXIMO:
            env["JAVA_HOME"] = str(ruta)
            break
    return env


def instalar_paquetes_android(plan):
    sdk = comun.buscar_sdk()[0]
    # Entrada vacía: si faltara una licencia, sdkmanager no la acepta y falla.
    ejecutar([comun.buscar_sdkmanager(sdk), f"--sdk_root={sdk}", "--install",
              *plan.paquetes_android()], plan.registro, env=entorno_java())


# ----------------------------------------------------------------------- plan

class Plan:
    """Lo que falta, en orden. Se vuelve a calcular después de cada paso."""

    def __init__(self, objetivo, opciones):
        self.objetivo, self.opciones, self.estado = objetivo, opciones, None
        self.motor_nuevo = Path(os.path.abspath(
            Path(opciones.motor).expanduser() if opciones.motor else comun.carpeta_predeterminada()))
        self.registro = None
        self.mirar()

    def mirar(self):
        elegido = self.motor_nuevo if self.opciones.motor else None
        self.estado = comun.diagnosticar(self.objetivo, elegido, self.opciones.root)

    def dato(self, clave):
        return next((p for p in comun.todas(self.estado) if p["id"] == clave), {})

    def falta(self, clave):
        dato = self.dato(clave)
        return bool(dato) and dato["obligatorio"] and dato["estado"] != comun.OK

    def motor(self):
        if self.opciones.motor:
            return self.motor_nuevo
        nui = (self.dato("cli").get("instaladas") or [None])[0]
        return comun.buscar_motor(None, nui) or self.motor_nuevo

    def paquetes_android(self):
        return [p["paquete"] for p in self.estado["android"]
                if p.get("paquete") not in (None, "cmdline-tools") and p["estado"] != comun.OK]

    def manuales(self):
        """Lo que tiene que hacer la persona. Lo primero bloquea todo lo demás."""
        bloqueos = [p for p in self.estado["base"] + self.estado["escritorio"]
                    if p["obligatorio"] and p["estado"] != comun.OK
                    and (p.get("manual") or p["id"] == "disco") and not p.get("reabrir")]
        # Rust fuera del PATH no impide seguir: el asistente sabe dónde está.
        return [p for p in bloqueos if p["estado"] != comun.NO_LOCALIZADO]

    def pasos(self):
        """[(clave, qué cambia, función)]"""
        pasos, rust = [], self.dato("rust")
        if self.falta("rust") and rust["estado"] != comun.NO_LOCALIZADO:
            if rust["estado"] == comun.FALTANTE:
                donde = "sin tocar tu PATH" if self.opciones.no_path else (
                    "y agrega Cargo al PATH de tu usuario")
                pasos.append(("rust", f"Instala Rust estable con rustup en "
                              f"{comun.corto(comun.cargo_home())} {donde}", instalar_rust))
            elif rust["estado"] == comun.INCOMPATIBLE:
                pasos.append(("rust", "Actualiza el Rust estable de rustup", lambda plan: ejecutar(
                    ["rustup", "update", "stable", "--no-self-update"], plan.registro)))
            else:
                pasos.append(("rust", "Elige Rust estable en rustup", lambda plan: ejecutar(
                    ["rustup", "default", "stable"], plan.registro)))
        if self.falta("motor"):
            pasos.append(("motor", f"Descarga NUI desde GitHub en {comun.corto(self.motor_nuevo)}",
                          clonar_motor))
        cli = self.dato("cli")
        if self.falta("cli") and cli["estado"] != comun.NO_LOCALIZADO:
            donde = self.opciones.root or comun.cargo_home()
            texto = "Reemplaza" if cli["estado"] in (
                comun.MAL_CONFIGURADO, comun.INCOMPATIBLE) else "Compila e instala"
            pasos.append(("cli", f"{texto} el comando `nui` en {comun.corto(Path(donde) / 'bin')}",
                          instalar_cli))
        if self.falta("target"):
            pasos.append(("target", f"Agrega a Rust el destino {comun.ANDROID_TARGET}",
                          lambda plan: ejecutar(["rustup", "target", "add", comun.ANDROID_TARGET],
                                                plan.registro)))
        if self.falta("cargo-ndk"):
            pasos.append(("cargo-ndk", "Compila e instala cargo-ndk", lambda plan: ejecutar(
                ["cargo", "install", "cargo-ndk", "--locked"], plan.registro)))
        if self.falta("jdk") and not self.dato("jdk").get("manual") and shutil.which("brew"):
            pasos.append(("jdk", f"Instala el JDK {comun.JDK_MINIMO} con Homebrew", lambda plan:
                          ejecutar(["brew", "install", f"openjdk@{comun.JDK_MINIMO}"],
                                   plan.registro)))
        if self.falta("disco_android"):
            return pasos
        if self.falta("sdkmanager") and not self.dato("sdk").get("manual"):
            pasos.append(("sdkmanager", "Descarga las herramientas de línea de comandos de Android "
                          "(150 MB)", instalar_command_line_tools))
        if self.paquetes_android() and not self.falta("licencias"):
            pasos.append(("paquetes", "Descarga del SDK de Android: "
                          + ", ".join(self.paquetes_android()), instalar_paquetes_android))
        return pasos

    def despues(self):
        """Pasos de la persona que no impiden empezar."""
        if self.objetivo == "desktop":
            return []
        salida = [self.dato("disco_android")] if self.falta("disco_android") else []
        for clave in ("jdk", "sdk", "ndk", "licencias"):
            if self.falta(clave) and self.dato(clave).get("manual"):
                salida.append(self.dato(clave))
        if self.falta("jdk") and not self.dato("jdk").get("manual") and not shutil.which("brew"):
            salida.append({**self.dato("jdk"), "solucion":
                           "Instalá un JDK 17, por ejemplo desde https://adoptium.net"})
        return salida


def revisar_reemplazo(plan):
    """Un `nui` que funciona con otro motor no se pisa sin permiso explícito."""
    cli = plan.dato("cli")
    if cli.get("estado") != comun.MAL_CONFIGURADO or plan.opciones.replace_nui:
        return
    raise Error(f"ya hay un `nui`: {cli['detalle']}.\n"
                "  Para reemplazarlo, repetí con --replace-nui.\n"
                "  Para conservarlo, instalá este aparte con --root CARPETA.")


def ejecutar_plan(plan):
    descriptor, plan.registro = tempfile.mkstemp(prefix="nui-instalacion-", suffix=".log")
    os.close(descriptor)
    hechos = []
    while True:
        if plan.manuales():
            break
        pendientes = [p for p in plan.pasos() if p[0] not in hechos]
        if not pendientes:
            break
        clave, texto, accion = pendientes[0]
        decir(f"\n→ {texto}")
        accion(plan)
        hechos.append(clave)
        plan.mirar()
        dato = plan.dato(clave)
        if dato and dato["estado"] not in (comun.OK, comun.NO_LOCALIZADO):
            raise Error(f"{dato['nombre']} sigue sin quedar bien: {dato['detalle'] or dato['estado']}."
                        f" {dato['solucion']}. Registro: {plan.registro}")
        decir("  ✓ Hecho y comprobado")
    return hechos


def mostrar_plan(plan):
    if plan.manuales():
        decir("Antes de seguir, hacé esto y repetí el mismo comando:")
        for dato in plan.manuales():
            decir(f"  ! {dato['nombre']}: {dato['solucion']}")
        decir()
    pasos = plan.pasos()
    if pasos:
        decir("Va a cambiar:")
        for numero, (_, texto, _) in enumerate(pasos, 1):
            decir(f"  {numero}. {texto}")
    if plan.despues():
        decir("\nTe toca a vos:")
        for dato in plan.despues():
            decir(f"  ! {dato['nombre']}: {dato['solucion']}")


def cerrar(plan):
    """Resultado final: (completo, hace falta abrir otra terminal)."""
    # Lo recién instalado cuenta aunque esta terminal todavía no lo vea.
    reabrir = [p for p in comun.todas(plan.estado) if p.get("reabrir")]
    for dato in reabrir:
        dato.update(estado=comun.OK, solucion="",
                    detalle=dato["detalle"].replace("fuera del PATH", "en una terminal nueva"))
    comun.resumir(plan.estado)
    return plan.estado["listo"], bool(reabrir)


def main():
    comun.consola()
    pedido = argparse.ArgumentParser(description="Asistente de instalación de NUI.")
    que = pedido.add_mutually_exclusive_group()
    que.add_argument("--desktop", action="store_const", const="desktop", dest="objetivo",
                     help="lo necesario para apps de escritorio")
    que.add_argument("--android", action="store_const", const="android", dest="objetivo",
                     help="lo necesario para apps de Android")
    que.add_argument("--all", action="store_const", const="all", dest="objetivo",
                     help="escritorio y Android")
    pedido.add_argument("--check", action="store_true", help="solo diagnostica")
    pedido.add_argument("--dry-run", action="store_true", help="muestra el plan y termina")
    pedido.add_argument("--yes", action="store_true", help="el plan ya está autorizado")
    pedido.add_argument("--motor", help="carpeta del motor; por defecto ~/Developer/nui")
    pedido.add_argument("--root", help="instala `nui` en CARPETA/bin en lugar de la de Cargo")
    pedido.add_argument("--replace-nui", action="store_true",
                        help="permite reemplazar un `nui` que usa otro motor")
    pedido.add_argument("--no-path", action="store_true",
                        help="al instalar Rust, no cambia el PATH")
    pedido.add_argument("--json", action="store_true", help="salida para programas")
    opciones = pedido.parse_args()
    if opciones.json:
        decir.salida = sys.stderr
    if opciones.root:
        opciones.root = os.path.abspath(os.path.expanduser(opciones.root))
    for valor in (opciones.motor, opciones.root):
        if valor and re.search(r"[\x00-\x1f]", valor):
            pedido.error("la ruta tiene caracteres de control")

    plan = Plan(opciones.objetivo or "desktop", opciones)
    codigo, error, hechos = 0, None, []
    if not opciones.json:
        comun.mostrar(plan.estado)
        decir()
    solo_mirar = opciones.check or not (opciones.objetivo or opciones.dry_run)
    try:
        if solo_mirar:
            codigo = 0 if plan.estado["listo"] else 1
        elif not plan.pasos() and not plan.manuales() and not plan.despues():
            decir("No hay nada que instalar.")
        else:
            mostrar_plan(plan)
            if not plan.manuales():
                revisar_reemplazo(plan)
            if opciones.dry_run:
                decir("\nSimulación: no se cambió nada.")
                codigo = 0 if plan.estado["listo"] else 1
            elif plan.pasos() and not plan.manuales():
                if not opciones.yes and not preguntar():
                    decir("\nNo se cambió nada. Para autorizar este plan, repetí con --yes.")
                    codigo = SIN_AUTORIZAR
                else:
                    hechos = ejecutar_plan(plan)
    except (Error, OSError) as fallo:
        error, codigo = str(fallo), 1
        if isinstance(fallo, OSError) and fallo.filename:
            error = f"no se pudo usar {comun.corto(Path(str(fallo.filename)))}: {fallo.strerror}"
        decir(f"\n✗ {error}")
        decir("  Lo ya instalado queda. Corregí esto y repetí el mismo comando.")
    except KeyboardInterrupt:
        error, codigo = "interrumpido", 1
        decir("\nInterrumpido. Repetí el mismo comando para seguir.")
    if hechos or (not solo_mirar and not opciones.dry_run and codigo == 0):
        completo, reabrir = cerrar(plan)
        codigo = codigo or (0 if completo else 1)
        if not opciones.json and hechos:
            decir()
            comun.mostrar(plan.estado)
        if completo and not error:
            decir("\nListo. Comprobalo con verify.py.")
            if reabrir:
                decir("Abrí una terminal nueva para que aparezcan `cargo` y `nui`.")
        elif not error:
            decir("\nFalta lo indicado arriba. Al terminarlo, repetí el mismo comando.")
    if opciones.json:
        print(json.dumps({"codigo": codigo, "error": error, "hechos": hechos,
                          "pasos": [{"id": c, "texto": t} for c, t, _ in plan.pasos()],
                          "manuales": [{"id": p["id"], "solucion": p["solucion"]}
                                       for p in plan.manuales() + plan.despues()],
                          "registro": plan.registro, "estado": plan.estado},
                         ensure_ascii=False, indent=2))
    return codigo


def preguntar():
    if not sys.stdin.isatty():
        return False
    try:
        return input("\n¿Continuar? [s/N] ").strip().lower() in ("s", "si", "sí", "y", "yes")
    except EOFError:
        return False


if __name__ == "__main__":
    sys.exit(main())
