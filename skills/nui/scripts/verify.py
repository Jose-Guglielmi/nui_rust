#!/usr/bin/env python3
"""Comprueba una instalación de NUI creando y compilando una app de verdad.

  python3 verify.py              crea la app, la compila y prueba su contador
  python3 verify.py --window     además, la abre unos segundos
  python3 verify.py --android    además, genera un APK de prueba
  python3 verify.py --json       salida para programas

Trabaja en una carpeta temporal y la borra al terminar (--keep la conserva).
La primera vez compila todo el motor: puede tardar varios minutos.

Código de salida: 0 si todo pasó; 1 si algo falló.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

import comun

SKILL = Path(__file__).resolve().parents[1]


class Fallo(Exception):
    pass


class Prueba:
    def __init__(self, opciones, carpeta):
        self.opciones, self.carpeta, self.pasos = opciones, carpeta, []
        self.salida = sys.stderr if opciones.json else sys.stdout
        self.env = comun.entorno_con_cargo()
        self.env["CARGO_TARGET_DIR"] = str(carpeta / "target")
        self.registro = carpeta / "verificacion.log"

    def paso(self, nombre, accion):
        inicio = time.monotonic()
        print(f"  … {nombre}", file=self.salida, flush=True)
        try:
            detalle = accion() or ""
        except Fallo as fallo:
            self.pasos.append({"paso": nombre, "ok": False, "detalle": str(fallo)})
            print(f"  ✗ {nombre}\n{fallo}", file=self.salida, flush=True)
            raise
        segundos = round(time.monotonic() - inicio, 1)
        self.pasos.append({"paso": nombre, "ok": True, "segundos": segundos, "detalle": detalle})
        print(f"  ✓ {nombre} ({segundos} s){' — ' + detalle if detalle else ''}",
              file=self.salida, flush=True)

    def orden(self, partes, carpeta):
        with open(self.registro, "ab") as registro:
            inicio = registro.tell()
            codigo = subprocess.run([str(p) for p in partes], cwd=carpeta, env=self.env,
                                    stdin=subprocess.DEVNULL, stdout=registro,
                                    stderr=subprocess.STDOUT, check=False).returncode
        texto = self.registro.read_bytes()[inicio:].decode("utf-8", "replace")
        if codigo:
            final = "\n".join("      " + linea for linea in texto.strip().splitlines()[-20:])
            raise Fallo(f"      `{Path(partes[0]).name} {partes[1]}` terminó con código {codigo}\n{final}")
        return texto


def buscar_cli(opciones):
    if opciones.nui:
        ruta = Path(opciones.nui).expanduser().resolve()
        if not comun.motor_de_nui(ruta)[0]:
            raise Fallo(f"{comun.corto(ruta)} no es la CLI de NUI")
        return ruta, comun.capacidades(ruta)
    for dato in comun.buscar_nui():
        if dato["es_nui"]:
            return Path(dato["ruta"]).expanduser(), dato
    raise Fallo("no se encontró `nui`. Ejecutá bootstrap.py --desktop.")


def ventana_visible(pid):
    """¿El proceso muestra una ventana propia? `None` si acá no se puede saber."""
    if comun.SISTEMA != "windows":
        return None
    import ctypes
    from ctypes import wintypes
    user32 = ctypes.WinDLL("user32")
    visibles = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def revisar(ventana, _):
        dueno, clase = wintypes.DWORD(), ctypes.create_unicode_buffer(256)
        user32.GetWindowThreadProcessId(wintypes.HWND(ventana), ctypes.byref(dueno))
        if dueno.value == pid and user32.IsWindowVisible(wintypes.HWND(ventana)):
            user32.GetClassNameW(wintypes.HWND(ventana), clase, 256)
            # La consola figura con el mismo proceso, y winit crea una ventana
            # auxiliar «visible» de estilo herramienta (WS_EX_TOOLWINDOW).
            auxiliar = user32.GetWindowLongW(wintypes.HWND(ventana), -20) & 0x80
            if not auxiliar and clase.value not in ("ConsoleWindowClass", "PseudoConsoleWindow"):
                visibles.append(ventana)
        return True

    user32.EnumWindows(revisar, 0)
    return bool(visibles)


def abrir(prueba, app):
    """Abre la app, espera y la cierra. Una app sana sigue abierta y se ve."""
    programa = prueba.carpeta / "target/debug" / f"verificacion{comun.EXE}"
    with open(prueba.registro, "ab") as registro:
        proceso = subprocess.Popen([programa], cwd=app, env=prueba.env, stdout=registro,
                                   stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
        try:
            codigo = proceso.wait(timeout=6)
        except subprocess.TimeoutExpired:
            visible = ventana_visible(proceso.pid)
            # Con la computadora ocupada, el arranque puede tardar más.
            limite = time.monotonic() + 24
            while visible is False and proceso.poll() is None and time.monotonic() < limite:
                time.sleep(0.5)
                visible = ventana_visible(proceso.pid)
            proceso.terminate()
            try:
                proceso.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proceso.kill()
                proceso.wait()
            if visible is False:
                raise Fallo("      la app siguió en marcha, pero su ventana nunca se mostró")
            return "la ventana se ve" if visible else "la app siguió abierta 6 segundos"
    raise Fallo(f"      la app se cerró sola con código {codigo}")


def verificar(prueba):
    opciones, carpeta = prueba.opciones, prueba.carpeta
    encontrada = {}

    def cli():
        encontrada["nui"], encontrada["dato"] = buscar_cli(opciones)
        return comun.corto(encontrada["nui"])

    prueba.paso("Encuentra la CLI", cli)
    nui = encontrada["nui"]
    prueba.paso("Crea una aplicación", lambda: prueba.orden([nui, "new", "verificacion"], carpeta) and "")
    app = carpeta / "verificacion"
    prueba.paso("Compila la aplicación recién creada",
                lambda: prueba.orden(["cargo", "build"], app) and "")

    def ejemplo():
        shutil.copy(SKILL / "examples/contador/src/ui.rs", app / "src/ui.rs")
        shutil.copy(SKILL / "assets/banco.rs", app / "src/banco.rs")
        texto = prueba.orden(["cargo", "test", "--lib"], app)
        if "cuenta_y_reinicia ... ok" not in texto:
            raise Fallo("      la prueba del contador no se ejecutó")
        prueba.orden(["cargo", "build"], app)

    prueba.paso("Prueba el contador", ejemplo)
    if opciones.window:
        prueba.paso("Abre la aplicación", lambda: abrir(prueba, app))
    if opciones.android:
        orden = [nui, "build", "apk"] if encontrada["dato"]["forma_corta"] else [nui, "build"]

        def apk():
            prueba.orden(orden, app)
            if not list(app.rglob("*.apk")) and not list((carpeta / "target").rglob("*.apk")):
                raise Fallo("      no se generó ningún APK")

        prueba.paso("Genera un APK de prueba", apk)


def main():
    comun.consola()
    pedido = argparse.ArgumentParser(description="Comprueba una instalación de NUI.")
    pedido.add_argument("--window", action="store_true", help="abre la app unos segundos")
    pedido.add_argument("--android", action="store_true", help="genera un APK de prueba")
    pedido.add_argument("--nui", metavar="RUTA", help="CLI para probar; por defecto, la activa")
    pedido.add_argument("--keep", action="store_true", help="conserva la carpeta temporal")
    pedido.add_argument("--json", action="store_true", help="salida para programas")
    opciones = pedido.parse_args()

    carpeta = Path(tempfile.mkdtemp(prefix="nui-verificacion-")).resolve()
    prueba = Prueba(opciones, carpeta)
    print("NUI — Verificación", file=prueba.salida)
    try:
        libre = shutil.disk_usage(carpeta).free / 2**30
        if libre < 2:
            raise Fallo(f"quedan {libre:.1f} GiB libres y hacen falta 2")
        verificar(prueba)
        correcto = True
    except (Fallo, OSError) as fallo:
        if not prueba.pasos or prueba.pasos[-1]["ok"]:
            print(f"  ✗ {fallo}", file=prueba.salida)
        correcto = False
    finally:
        if opciones.keep:
            print(f"Carpeta conservada: {carpeta}", file=prueba.salida)
        else:
            shutil.rmtree(carpeta, ignore_errors=True)
    print("Todo funciona." if correcto else "Hay algo por corregir.", file=prueba.salida)
    if opciones.json:
        print(json.dumps({"correcto": correcto, "pasos": prueba.pasos}, ensure_ascii=False, indent=2))
    return 0 if correcto else 1


if __name__ == "__main__":
    os.environ.setdefault("CARGO_INCREMENTAL", "0")
    sys.exit(main())
