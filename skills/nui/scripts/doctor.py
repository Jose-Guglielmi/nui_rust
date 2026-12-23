#!/usr/bin/env python3
"""Diagnóstico del entorno de NUI. Solo lee: no instala, no escribe, no usa la red.

  python3 doctor.py                  escritorio
  python3 doctor.py --android        escritorio y Android
  python3 doctor.py --app RUTA       además, revisa una app
  python3 doctor.py --json           salida para programas

Código de salida: 0 si está todo lo necesario; 1 si falta algo.
"""
import argparse
import json
from pathlib import Path
import re
import sys

import comun


def ver_app(carpeta, motor):
    """Las rutas al motor que declara una app, y si existen."""
    carpeta = Path(carpeta).expanduser().resolve()
    manifiesto = carpeta / "Cargo.toml"
    if not manifiesto.is_file():
        return comun.pieza("app", "Aplicación", comun.FALTANTE,
                           f"no hay Cargo.toml en {comun.corto(carpeta)}",
                           "Creá una con `nui new <nombre>`.", manual=True)
    texto = manifiesto.read_text(encoding="utf-8", errors="replace")
    rutas = {}
    for nombre in ("engine", "ui"):
        hallado = re.search(rf'^\s*{nombre}\s*=\s*\{{[^}}\n]*\bpath\s*=\s*"([^"]*)"', texto, re.M)
        rutas[nombre] = hallado.group(1) if hallado else None
    if not all(rutas.values()):
        return comun.pieza("app", "Aplicación", comun.MAL_CONFIGURADO,
                           "Cargo.toml no declara `engine` y `ui` por ruta",
                           "¿Es una app de NUI?", manual=True)
    rotas = [n for n, r in rutas.items() if not (carpeta / r / "Cargo.toml").is_file()]
    gradle = carpeta / "android/app/build.gradle.kts"
    if gradle.is_file():
        hallado = re.search(r'java\.srcDir\(rootProject\.file\("([^"]+)"\)\)',
                            gradle.read_text(encoding="utf-8", errors="replace"))
        if hallado and not (carpeta / "android" / hallado.group(1)).is_dir():
            rotas.append("clases Java (android/app/build.gradle.kts)")
    if rotas:
        return comun.pieza("app", "Aplicación", comun.MAL_CONFIGURADO,
                           "no encuentra el motor: " + ", ".join(rotas),
                           "Ver «La app no encuentra el motor» en references/troubleshooting.md",
                           manual=True)
    usado = (carpeta / rutas["engine"]).resolve().parent
    detalle = f"usa el motor {comun.corto(usado)}"
    if motor and usado != Path(motor).resolve():
        detalle += f". `nui` usa otro: {comun.corto(motor)}"
    return comun.pieza("app", "Aplicación", comun.OK, detalle)


def main():
    comun.consola()
    pedido = argparse.ArgumentParser(description="Diagnóstico del entorno de NUI (solo lee).")
    grupo = pedido.add_mutually_exclusive_group()
    grupo.add_argument("--desktop", action="store_const", const="desktop", dest="objetivo")
    grupo.add_argument("--android", action="store_const", const="all", dest="objetivo")
    pedido.add_argument("--motor", help="carpeta del motor NUI")
    pedido.add_argument("--app", help="carpeta de una aplicación para revisar")
    pedido.add_argument("--json", action="store_true", help="salida para programas")
    opciones = pedido.parse_args()

    resultado = comun.diagnosticar(opciones.objetivo or "desktop", opciones.motor)
    if opciones.app:
        instalada = next((p for p in resultado["base"] if p["id"] == "cli"), {})
        motor = (instalada.get("instaladas") or [{}])[0].get("motor")
        dato = ver_app(opciones.app, motor)
        resultado["escritorio"].append(dato)
        if dato["estado"] != comun.OK:
            resultado["listo"] = resultado["escritorio_listo"] = resultado["android_listo"] = False
    if opciones.json:
        print(json.dumps(resultado, ensure_ascii=False, indent=2))
    else:
        comun.mostrar(resultado)
    return 0 if resultado["listo"] else 1


if __name__ == "__main__":
    sys.exit(main())
