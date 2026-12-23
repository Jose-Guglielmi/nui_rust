#!/usr/bin/env python3
"""Instala la skill de NUI para que el agente la encuentre desde cualquier carpeta.

  python3 install_skill.py --agent claude           Claude Code, para tu usuario
  python3 install_skill.py --agent codex            Codex, para tu usuario
  python3 install_skill.py --agent all              los dos
  python3 install_skill.py --agent all --project .  solo para esa aplicación
  python3 install_skill.py --status --agent all     qué hay instalado
  python3 install_skill.py --uninstall --agent all  la quita
  ... --dry-run                                     muestra los cambios y termina

Copia archivos y anota la suma de cada uno en `.nui-skill.json`. Así puede
actualizar y quitar solo lo suyo. Un archivo que cambiaste se conserva; la
versión nueva queda al lado, terminada en `.nueva`.

Código de salida: 0 si terminó; 1 si no pudo.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import sys
import tempfile

import comun

ORIGEN = Path(__file__).resolve().parents[1]
REGISTRO = ".nui-skill.json"
IGNORADOS = {REGISTRO, ".DS_Store", "__pycache__"}


class Error(Exception):
    pass


def suma(datos):
    return hashlib.sha256(datos).hexdigest()


def archivos_nuevos():
    """{ruta relativa: contenido} de la skill que trae este script."""
    salida = {}
    for ruta in sorted(ORIGEN.rglob("*")):
        relativa = ruta.relative_to(ORIGEN)
        if IGNORADOS & set(relativa.parts) or ruta.name.endswith((".pyc", ".nueva")):
            continue
        if ruta.is_symlink():
            raise Error(f"la skill de origen tiene un enlace: {relativa}")
        if ruta.is_file():
            salida[relativa.as_posix()] = ruta.read_bytes()
    if "SKILL.md" not in salida:
        raise Error("falta SKILL.md en la skill de origen")
    return salida


def version_de(texto):
    hallado = re.search(rb'^\s+version:\s*"?([\w.-]+)"?\s*$', texto, re.M)
    return hallado.group(1).decode() if hallado else "sin versión"


def destinos(agente, proyecto, carpeta):
    """{nombre: carpeta de la skill}. Las ubicaciones son las de cada agente."""
    if carpeta:
        return {"otro": Path(carpeta).expanduser().absolute() / "nui"}
    if proyecto:
        base = Path(proyecto).expanduser().resolve()
        if not base.is_dir():
            raise Error(f"no existe {comun.corto(base)}")
        lugares = {"claude": base / ".claude/skills/nui", "codex": base / ".agents/skills/nui"}
    else:
        claude = Path(os.environ.get("CLAUDE_CONFIG_DIR") or Path.home() / ".claude")
        lugares = {"claude": claude / "skills/nui", "codex": Path.home() / ".agents/skills/nui"}
    return lugares if agente == "all" else {agente: lugares[agente]}


def leer_registro(destino):
    """Registro de una instalación nuestra, o None si no hay nada instalado."""
    if destino.is_symlink():
        raise Error(f"{comun.corto(destino)} es un enlace simbólico. No se toca.")
    if not destino.exists():
        return None
    ajena = Error(f"{comun.corto(destino)} ya existe y no la instaló este script. No se toca.")
    archivo = destino / REGISTRO
    if archivo.is_symlink() or not archivo.is_file():
        if destino.is_dir() and not any(destino.iterdir()):
            return None
        raise ajena
    try:
        registro = json.loads(archivo.read_text(encoding="utf-8"))
        archivos = registro["archivos"]
    except (OSError, ValueError, KeyError, TypeError) as error:
        raise ajena from error
    for relativa in archivos:
        ruta = PurePosixPath(relativa)
        if ruta.is_absolute() or ".." in ruta.parts or not ruta.parts:
            raise Error(f"el registro de {comun.corto(destino)} tiene una ruta no permitida")
    return registro


def actual(destino, relativa):
    """Contenido instalado; None si no está; False si no es un archivo normal."""
    ruta = destino / relativa
    paso = destino
    for parte in PurePosixPath(relativa).parts:
        paso = paso / parte
        if paso.is_symlink():
            return False
    if not ruta.exists():
        return None
    return ruta.read_bytes() if ruta.is_file() else False


def escribir(ruta, datos):
    """Escritura atómica: un corte no deja un archivo a medias."""
    ruta.parent.mkdir(parents=True, exist_ok=True)
    descriptor, temporal = tempfile.mkstemp(dir=ruta.parent, prefix=".nui-")
    try:
        with os.fdopen(descriptor, "wb") as archivo:
            archivo.write(datos)
        os.chmod(temporal, 0o644)
        os.replace(temporal, ruta)
    except OSError:
        os.unlink(temporal)
        raise


def planear(destino, registro, nuevos):
    """[(acción, ruta relativa)] sin cambiar nada."""
    previos = registro["archivos"] if registro else {}
    plan = []
    for relativa, datos in nuevos.items():
        hay = actual(destino, relativa)
        if hay is None:
            plan.append(("agrega", relativa))
        elif hay is not False and suma(hay) == suma(datos):
            plan.append(("igual", relativa))
        elif hay is not False and previos.get(relativa) == suma(hay):
            plan.append(("actualiza", relativa))
        else:
            plan.append(("conserva el tuyo", relativa))
    for relativa, anotada in previos.items():
        if relativa not in nuevos:
            hay = actual(destino, relativa)
            if hay is not None:
                propio = hay is not False and suma(hay) == anotada
                plan.append(("quita" if propio else "deja el tuyo", relativa))
    return plan


def instalar(destino, nuevos, simular):
    registro = leer_registro(destino)
    version = version_de(nuevos["SKILL.md"])
    plan = planear(destino, registro, nuevos)
    cambios = [(accion, r) for accion, r in plan if accion != "igual"]
    antes = f" (había {registro['version']})" if registro else ""
    print(f"{comun.corto(destino)}: versión {version}{antes}")
    for accion, relativa in cambios:
        print(f"  {accion}: {relativa}")
    if not cambios:
        print("  sin cambios")
    if simular:
        return
    anotados = {}
    for accion, relativa in plan:
        if accion in ("agrega", "actualiza"):
            escribir(destino / relativa, nuevos[relativa])
        elif accion == "quita":
            (destino / relativa).unlink()
        elif accion == "conserva el tuyo":
            nueva = destino / f"{relativa}.nueva"
            if actual(destino, f"{relativa}.nueva") is False:
                raise Error(f"{comun.corto(nueva)} no es un archivo normal. No se toca.")
            escribir(nueva, nuevos[relativa])
            # Conserva la suma anterior: sigue contando como modificado.
            if registro and relativa in registro["archivos"]:
                anotados[relativa] = registro["archivos"][relativa]
            else:
                anotados[relativa] = suma(nuevos[relativa])
        if accion in ("agrega", "actualiza", "igual"):
            anotados[relativa] = suma(nuevos[relativa])
    motor = comun.buscar_motor()
    datos = {"skill": "nui", "version": version, "motor": str(motor) if motor else None,
             "archivos": anotados}
    escribir(destino / REGISTRO, json.dumps(datos, ensure_ascii=False, indent=2).encode())
    limpiar_vacias(destino, {Path(r).parent for a, r in plan if a == "quita"})


def limpiar_vacias(destino, carpetas):
    """Quita solo carpetas vacías que contenían archivos nuestros."""
    todas = set()
    for carpeta in carpetas:
        todas.update([carpeta, *carpeta.parents])
    for carpeta in sorted(todas - {Path(".")}, key=lambda c: len(c.parts), reverse=True):
        ruta = destino / carpeta
        if ruta.is_dir() and not ruta.is_symlink() and not any(ruta.iterdir()):
            ruta.rmdir()


def desinstalar(destino, simular):
    registro = leer_registro(destino)
    if registro is None:
        print(f"{comun.corto(destino)}: no está instalada")
        return
    print(f"{comun.corto(destino)}: quita la versión {registro['version']}")
    quedan = False
    for relativa, anotada in registro["archivos"].items():
        hay = actual(destino, relativa)
        if hay is None:
            continue
        if hay is False or suma(hay) != anotada:
            print(f"  deja el tuyo: {relativa}")
            quedan = True
        elif not simular:
            (destino / relativa).unlink()
    if simular:
        return
    (destino / REGISTRO).unlink()
    limpiar_vacias(destino, {Path(r).parent for r in registro["archivos"]})
    if not any(destino.iterdir()):
        destino.rmdir()
    elif not quedan:
        print("  quedan archivos que no son de la skill")


def estado(destino, nuevos):
    registro = leer_registro(destino)
    if registro is None:
        print(f"{comun.corto(destino)}: no está instalada")
        return
    cambiados = [r for r, s in registro["archivos"].items()
                 if (hay := actual(destino, r)) is None or hay is False or suma(hay) != s]
    pendientes = [r for accion, r in planear(destino, registro, nuevos) if accion != "igual"]
    motor = registro.get("motor")
    print(f"{comun.corto(destino)}: versión {registro['version']}")
    print(f"  motor: {comun.corto(motor) if motor else 'sin registrar'}"
          + ("" if motor and comun.es_motor(motor) else " (no se encuentra)"))
    print(f"  {len(cambiados)} archivos cambiados por vos o ausentes")
    print("  al día" if not pendientes else
          f"  {len(pendientes)} archivos distintos de la versión {version_de(nuevos['SKILL.md'])}")


def main():
    comun.consola()
    pedido = argparse.ArgumentParser(description="Instala la skill de NUI en tu agente.")
    donde = pedido.add_mutually_exclusive_group(required=True)
    donde.add_argument("--agent", choices=["claude", "codex", "all"])
    donde.add_argument("--skills-dir", metavar="CARPETA",
                       help="carpeta de skills de otro agente que lea SKILL.md")
    que = pedido.add_mutually_exclusive_group()
    que.add_argument("--status", action="store_true", help="muestra qué hay instalado")
    que.add_argument("--uninstall", action="store_true", help="quita la skill")
    pedido.add_argument("--project", metavar="RUTA", help="solo para esa aplicación")
    pedido.add_argument("--dry-run", action="store_true", help="muestra los cambios y termina")
    opciones = pedido.parse_args()
    if opciones.project and opciones.skills_dir:
        pedido.error("--project se usa con --agent")
    try:
        nuevos = archivos_nuevos()
        lugares = destinos(opciones.agent, opciones.project, opciones.skills_dir)
    except (Error, OSError) as error:
        print(f"✗ {error}", file=sys.stderr)
        return 1
    fallos = 0
    for destino in lugares.values():
        try:
            if destino.resolve() == ORIGEN:
                raise Error("el origen y el destino son la misma carpeta")
            if opciones.status:
                estado(destino, nuevos)
            elif opciones.uninstall:
                desinstalar(destino, opciones.dry_run)
            else:
                instalar(destino, nuevos, opciones.dry_run)
        except (Error, OSError) as error:
            print(f"✗ {error}", file=sys.stderr)
            fallos += 1
    if opciones.dry_run:
        print("Simulación: no se cambió nada.")
    elif not fallos and not opciones.status and not opciones.uninstall:
        print("Listo. En Claude Code: /nui. En Codex: $nui. Si no aparece, abrí otra sesión.")
    return 1 if fallos else 0


if __name__ == "__main__":
    sys.exit(main())
