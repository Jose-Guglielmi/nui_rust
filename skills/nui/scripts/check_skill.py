#!/usr/bin/env python3
"""Comprueba que la skill sea válida y siga de acuerdo con el código de NUI.

  python3 check_skill.py              formato, enlaces, privacidad y tablas
  python3 check_skill.py --compile    además, compila todos los fragmentos y
                                      ejecuta las pruebas de los ejemplos
  python3 check_skill.py --compile --release   lo mismo en release
  python3 check_skill.py --strict     falla también si cambió una fuente
  python3 check_skill.py --refresh    anota las fuentes como ya revisadas

Es para quien mantiene la skill. Se ejecuta desde el repositorio de NUI.
Código de salida: 0 si todo está bien; 1 si hay algo por corregir.
"""
import argparse
import ast
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

import comun

SKILL = Path(__file__).resolve().parents[1]
FUENTES = SKILL / "assets" / "fuentes.json"

# Qué código respalda cada referencia. Si cambia, hay que releerla.
RESPALDO = {
    "references/interface.md": ["ui-view/src/ir.rs", "ui/src/theme.rs", "ui/src/image.rs"],
    "references/state.md": ["engine/src/state/computed.rs", "engine/src/state/store.rs",
                            "ui/src/list.rs", "ui/src/lib.rs"],
    "references/navigation.md": ["ui/src/nav.rs"],
    "references/forms.md": ["ui/src/focus.rs"],
    "references/async.md": ["engine/src/state/resource.rs", "engine/src/state/task.rs"],
    "references/persistence.md": ["engine/src/state/persistence.rs", "ui/src/restore.rs"],
    "references/project-structure.md": ["ui/src/app.rs"],
    "references/cli.md": ["tools/uidectl/src/main.rs"],
    "references/platforms.md": ["tools/uidectl/src/setup.rs", "tools/uidectl/src/env.rs"],
}

ENTRADA = ("INSTALL.md", "README.md", "ANDROID.md")

PRIVADO = [
    (r"/(?:Users|home)/(?!\.)[A-Za-z][\w.-]*", "ruta de una computadora"),
    (r"[A-Z]:\\Users\\(?!%)\w+", "ruta de una computadora"),
    (r"/private/(?:tmp|var)/", "ruta temporal"),
    (r"[\w.+-]+@(?!ejemplo|example)[\w-]+\.(?:com|net|org|uy|ar)\b", "correo"),
    (r"(?:ghp_|github_pat_|sk-|xox[bap]-|AKIA)[A-Za-z0-9_-]{12,}", "credencial"),
    (r"-----BEGIN [A-Z ]*PRIVATE KEY", "clave privada"),
    (r"\b0\d{2}-[A-Z]\d*(?:\.\d+)*\b", "código de tarea interna"),
    (r"docs/agents|\bqa_[a-z_]+/|AGENTS\.md", "documento que no se publica"),
]

COMUNES = """\
#![allow(dead_code, unused_imports, unused_variables)]
mod comunes {
    pub use engine::EngineConfig;
    pub use engine::state::{
        Admission, CancelToken, Computed, Effect, Resource, ResourceState, Signal, Store,
        TaskFailure, TaskOptions,
    };
    pub use engine::tree::WidgetId;
    pub use std::rc::Rc;
    pub use std::sync::Arc;
    pub use std::time::Duration;
    pub use ui::app::App;
    pub use ui::nav::Navigator;
    pub use ui::{EditorRef, Scope, UiContext};
}
pub mod ui_fragmento;
pub use ui_fragmento as ui;
"""


class Revision:
    def __init__(self, motor):
        self.motor, self.errores, self.avisos = motor, [], []

    def error(self, lugar, texto):
        self.errores.append(f"{lugar}: {texto}")

    def aviso(self, lugar, texto):
        self.avisos.append(f"{lugar}: {texto}")


def documentos():
    return [SKILL / "SKILL.md", *sorted((SKILL / "references").glob("*.md"))]


def nombre(ruta):
    return ruta.relative_to(SKILL).as_posix()


# ------------------------------------------------------------------- formato

def revisar_cabecera(rev):
    texto = (SKILL / "SKILL.md").read_text(encoding="utf-8")
    partes = re.match(r"---\n(.*?)\n---\n", texto, re.S)
    if not partes:
        rev.error("SKILL.md", "falta la cabecera entre ---")
        return
    datos = dict(re.findall(r"^([\w-]+):\s*(.*)$", partes.group(1), re.M))
    permitidas = {"name", "description", "license", "compatibility", "metadata", "allowed-tools"}
    for clave in datos.keys() - permitidas:
        rev.error("SKILL.md", f"clave que el formato no define: {clave}")
    valor = datos.get("name", "")
    if not re.fullmatch(r"[a-z0-9]+(-[a-z0-9]+)*", valor) or len(valor) > 64:
        rev.error("SKILL.md", f"nombre no válido: {valor!r}")
    if valor != SKILL.name:
        rev.error("SKILL.md", f"el nombre {valor!r} no coincide con la carpeta {SKILL.name!r}")
    descripcion = datos.get("description", "")
    if not 80 <= len(descripcion) <= 1024:
        rev.error("SKILL.md", f"la descripción tiene {len(descripcion)} caracteres (80 a 1024)")
    for clave in ("description", "compatibility"):
        # `: ` y ` #` cambian el significado de un texto YAML sin comillas.
        if re.search(r": | #", datos.get(clave, "")):
            rev.error("SKILL.md", f"{clave} necesita comillas")
    if len(datos.get("compatibility", "")) > 500:
        rev.error("SKILL.md", "compatibility pasa de 500 caracteres")
    if not re.search(r'^\s+version:\s*"\d+\.\d+\.\d+"', partes.group(1), re.M):
        rev.error("SKILL.md", "falta metadata.version")
    if texto.count("\n") > 500:
        rev.error("SKILL.md", "pasa de 500 líneas")


def ancla(titulo):
    """El identificador que da GitHub a un título."""
    limpio = re.sub(r"[`*]", "", titulo.strip().lower())
    return re.sub(r"[^\w\- ]", "", limpio).replace(" ", "-")


def anclas(ruta):
    texto = re.sub(r"```.*?```", "", ruta.read_text(encoding="utf-8"), flags=re.S)
    return {ancla(t) for t in re.findall(r"^#{1,6}\s+(.+)$", texto, re.M)}


def enlaces(ruta):
    texto = re.sub(r"```.*?```", "", ruta.read_text(encoding="utf-8"), flags=re.S)
    return re.findall(r"\]\(([^)\s]+)\)", texto)


def revisar_enlaces(rev):
    grafo = {}
    for ruta in documentos():
        grafo[nombre(ruta)] = set()
        for destino in enlaces(ruta):
            if re.match(r"https?://", destino):
                continue
            archivo, _, marca = destino.partition("#")
            final = (ruta.parent / archivo).resolve() if archivo else ruta
            if SKILL not in final.parents or not final.is_file():
                rev.error(nombre(ruta), f"enlace roto: {destino}")
                continue
            if marca and marca not in anclas(final):
                rev.error(nombre(ruta), f"no existe la sección: {destino}")
            if final != ruta:
                grafo[nombre(ruta)].add(nombre(final))
    for ruta in documentos()[1:]:
        if nombre(ruta) not in grafo["SKILL.md"]:
            rev.error("SKILL.md", f"no menciona {nombre(ruta)}")
    ciclo = buscar_ciclo(grafo)
    if ciclo:
        rev.error("enlaces", "los documentos se remiten en círculo: " + " → ".join(ciclo))
    for carpeta in ("examples", "scripts", "assets"):
        for ruta in sorted((SKILL / carpeta).rglob("*")):
            if ruta.is_symlink():
                rev.error(nombre(ruta), "es un enlace simbólico")


def revisar_entrada(rev):
    """Los enlaces de los documentos de entrada."""
    for archivo in ENTRADA:
        ruta = rev.motor / archivo
        if not ruta.is_file():
            rev.error(archivo, "no existe")
            continue
        for destino in enlaces(ruta):
            if re.match(r"https?://", destino):
                continue
            camino, _, marca = destino.partition("#")
            final = ruta.parent / camino if camino else ruta
            if not final.exists():
                rev.error(archivo, f"enlace roto: {destino}")
            elif marca and final.is_file() and marca not in anclas(final):
                rev.error(archivo, f"no existe la sección: {destino}")


def buscar_ciclo(grafo):
    estado = {}

    def visitar(nodo, camino):
        estado[nodo] = "abierto"
        for otro in sorted(grafo.get(nodo, ())):
            if estado.get(otro) == "abierto":
                return camino[camino.index(otro):] + [otro]
            if otro not in estado:
                hallado = visitar(otro, camino + [otro])
                if hallado:
                    return hallado
        estado[nodo] = "cerrado"
        return None

    for nodo in grafo:
        if nodo not in estado:
            hallado = visitar(nodo, [nodo])
            if hallado:
                return hallado
    return None


def revisar_privacidad(rev):
    extras = [rev.motor / nombre for nombre in ENTRADA[:2]] if rev.motor else []
    archivos = [r for r in SKILL.rglob("*") if r.is_file() and "__pycache__" not in r.parts]
    for ruta in [*archivos, *(e for e in extras if e.is_file())]:
        if ruta == Path(__file__).resolve() or ruta.name == ".nui-skill.json":
            continue
        try:
            texto = ruta.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            rev.error(ruta.name, "no es texto UTF-8")
            continue
        for patron, que in PRIVADO:
            for hallado in re.finditer(patron, texto):
                linea = texto.count("\n", 0, hallado.start()) + 1
                rev.error(f"{ruta.name}:{linea}", f"{que}: {hallado.group(0)[:40]}")


def revisar_scripts(rev):
    for ruta in sorted((SKILL / "scripts").glob("*.py")):
        try:
            arbol = ast.parse(ruta.read_text(encoding="utf-8"), feature_version=(3, 9))
        except SyntaxError as error:
            rev.error(nombre(ruta), f"no es Python 3.9 válido: {error}")
            continue
        usados = {(n.module if isinstance(n, ast.ImportFrom) else a.name).split(".")[0]
                  for n in ast.walk(arbol) if isinstance(n, (ast.Import, ast.ImportFrom))
                  for a in n.names}
        for modulo in usados - set(getattr(sys, "stdlib_module_names", usados)) - {"comun"}:
            rev.error(nombre(ruta), f"depende de {modulo}, que no viene con Python")
        if re.search(r"shell\s*=\s*True|os\.system|sudo\b(?!`)(?=\s+\w+['\"]\])",
                     ruta.read_text(encoding="utf-8")) and ruta.name != "check_skill.py":
            rev.error(nombre(ruta), "ejecuta texto en un shell")
        if ruta.name != "comun.py":
            codigo, _ = comun.correr([sys.executable, ruta, "--help"])
            if codigo:
                rev.error(nombre(ruta), "--help no funciona")


# --------------------------------------------------------- acuerdo con el código

def leer(rev, relativa):
    try:
        return (rev.motor / relativa).read_text(encoding="utf-8")
    except OSError:
        rev.error(relativa, "no existe en el motor; hay que actualizar la skill")
        return ""


def cuerpo(texto, inicio):
    """El bloque entre llaves que empieza en `inicio`."""
    desde = texto.find(inicio)
    if desde < 0:
        return ""
    nivel, i = 0, texto.index("{", desde)
    for j in range(i, len(texto)):
        nivel += {"{": 1, "}": -1}.get(texto[j], 0)
        if nivel == 0:
            return texto[i:j]
    return ""


def props_del_motor(ir):
    """({control: propiedades propias}, {propiedades comunes}) según `Kind::allows`."""
    nombres = dict(re.findall(r'^\s+(\w+) => "([a-z0-9_]+)",$', ir, re.M))
    permite = cuerpo(ir, "pub const fn allows")
    comunes, _, propias = permite.partition("common\n")
    usar = lambda texto: {nombres[v] for v in re.findall(r"PropName::(\w+)", texto) if v in nombres}
    por_control = {}
    for rama in re.split(r"\n\s{16}(?=Self::)", propias)[1:]:
        controles, _, resto = rama.partition("=>")
        for control in re.findall(r"Self::(\w+)", controles):
            por_control[control] = usar(resto)
    return por_control, usar(comunes)


def revisar_controles(rev):
    por_control, comunes = props_del_motor(leer(rev, "ui-view/src/ir.rs"))
    texto = (SKILL / "references/interface.md").read_text(encoding="utf-8")
    tabla = texto[texto.index("| Control |"):texto.index("La lista sale de")]
    nota = tabla[tabla.index("En todos:"):]
    documentadas = {}
    for fila in re.findall(r"^\| (`.+)$", tabla, re.M):
        controles, propias = fila.split("|")[:2]
        for control in re.findall(r"`(\w+)`", controles):
            documentadas[control] = set(re.findall(r"`(\w+)`", propias))
    documentadas["TextArea"] = documentadas.get("TextField", set()) - {"ime_action", "on_submit"}
    comunes_doc = set(re.findall(r"`(\w+)`", nota))
    comparar(rev, "propiedades comunes", comunes_doc, comunes - {"max_lines"})
    # El motor las reconoce para rechazarlas con un mensaje propio.
    sin_efecto = {"caret_color", "focus_border_color"}
    por_control.setdefault("Text", set()).add("max_lines")
    for control, reales in por_control.items():
        comparar(rev, f"propiedades de {control}", documentadas.get(control, set()),
                 reales - sin_efecto)
    if not por_control:
        rev.error("interface.md", "no se pudo leer Kind::allows")


def comparar(rev, que, documentado, real):
    if documentado - real:
        rev.error("interface.md", f"{que}: no existen {sorted(documentado - real)}")
    if real - documentado:
        rev.error("interface.md", f"{que}: faltan {sorted(real - documentado)}")


def revisar_versiones(rev):
    preparar = leer(rev, "tools/uidectl/src/setup.rs") + leer(rev, "tools/uidectl/src/env.rs")
    for valor in (comun.ANDROID_NDK, comun.ANDROID_PLATAFORMA, comun.ANDROID_BUILD_TOOLS,
                  comun.ANDROID_TARGET):
        if valor not in preparar:
            rev.error("comun.py", f"el motor ya no usa {valor}")
    minimo = ".".join(map(str, comun.RUST_MINIMO))
    candado = leer(rev, "Cargo.lock")
    if 'name = "ordered-float"\nversion = "5.' not in candado:
        rev.aviso("comun.py", f"cambió ordered-float: revisá si Rust {minimo} sigue siendo el mínimo")
    for ruta in documentos():
        for otra in re.findall(r"Rust (1\.\d+)", ruta.read_text(encoding="utf-8")):
            if otra != minimo:
                rev.error(nombre(ruta), f"dice Rust {otra} y el mínimo es {minimo}")
        for otra in re.findall(r"\b\d{2}\.\d\.\d{7,}", ruta.read_text(encoding="utf-8")):
            if otra != comun.ANDROID_NDK:
                rev.error(nombre(ruta), f"dice NDK {otra} y el probado es {comun.ANDROID_NDK}")


def revisar_comandos(rev):
    """Cada `nui <algo>` de los documentos tiene que existir en la CLI."""
    fuentes = "".join(r.read_text(encoding="utf-8") for r in
                      sorted((rev.motor / "tools/uidectl/src").glob("*.rs")))
    corta = (rev.motor / "tools/uidectl/src/commands.rs").is_file()
    solo_corta = {"init", "run", "clean"}
    for ruta in [*documentos(), rev.motor / "INSTALL.md"]:
        texto = ruta.read_text(encoding="utf-8") if ruta.is_file() else ""
        # Entre comillas invertidas, o al principio de una línea de un bloque de código.
        ordenes = re.findall(r"`nui ([a-z]+)\b", texto)
        for bloque in re.findall(r"^ *```\w*\n(.*?)^ *```", texto, flags=re.M | re.S):
            ordenes += re.findall(r"^\s*nui ([a-z]+)\b", bloque, flags=re.M)
        for orden in sorted(set(ordenes)):
            if f'"{orden}"' in fuentes or (not corta and orden in solo_corta):
                continue
            rev.error(nombre(ruta), f"la CLI no tiene `nui {orden}`")
    # Las palabras que un agente busca en la salida de `nui dev`.
    guia = (SKILL / "references" / "hot-reload.md").read_text(encoding="utf-8")
    for palabra in ("hot reload:", "rebuild:", "error en view!"):
        if f"`{palabra}`" not in guia or palabra not in fuentes:
            rev.error("references/hot-reload.md", f"`nui dev` y la guía no coinciden: {palabra}")


def huellas(rev):
    salida = {}
    for documento, fuentes in RESPALDO.items():
        for fuente in fuentes:
            ruta = rev.motor / fuente
            if ruta.is_file():
                salida.setdefault(documento, {})[fuente] = hashlib.sha256(
                    ruta.read_bytes()).hexdigest()
            else:
                rev.error(documento, f"su fuente {fuente} ya no existe")
    return salida


def revisar_fuentes(rev, anotar):
    reales = huellas(rev)
    if anotar:
        FUENTES.write_text(json.dumps(reales, indent=2) + "\n", encoding="utf-8")
        print("Fuentes anotadas como revisadas.")
        return
    try:
        anotadas = json.loads(FUENTES.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        rev.error("assets/fuentes.json", "falta: ejecutá --refresh después de revisar")
        return
    for documento, fuentes in reales.items():
        for fuente, suma in fuentes.items():
            if anotadas.get(documento, {}).get(fuente) != suma:
                rev.aviso(documento, f"cambió {fuente}: releé el documento y usá --refresh")


# ------------------------------------------------------------------ compilación

def fragmentos():
    """[(lugar, código)] de cada bloque ```rust de los documentos."""
    salida = []
    for ruta in documentos():
        texto = ruta.read_text(encoding="utf-8")
        for hallado in re.finditer(r"^```rust\n(.*?)^```", texto, re.S | re.M):
            linea = texto.count("\n", 0, hallado.start()) + 1
            salida.append((f"{nombre(ruta)}:{linea}", hallado.group(1)))
        if re.search(r"^```rust[^\n]", texto, re.M):
            salida.append((nombre(ruta), None))
    return salida


def compilar(rev, optimizado):
    carpeta = Path(tempfile.mkdtemp(prefix="nui-skill-")).resolve()
    try:
        ruta_motor = json.dumps(str(rev.motor), ensure_ascii=False)[1:-1]
        paquete = lambda n: (f'[package]\nname = "{n}"\nversion = "0.0.0"\nedition = "2024"\n'
                             f'[dependencies]\nengine = {{ path = "{ruta_motor}/engine" }}\n'
                             f'ui = {{ path = "{ruta_motor}/ui" }}\n')
        lugares = {}
        for numero, (lugar, codigo) in enumerate(fragmentos()):
            if codigo is None:
                rev.error(lugar, "un bloque de Rust está marcado para no compilarse")
                continue
            base = carpeta / f"fragmento{numero}"
            lugares[base.name] = lugar
            (base / "src").mkdir(parents=True)
            (base / "Cargo.toml").write_text(paquete(base.name), encoding="utf-8")
            (base / "src/lib.rs").write_text(COMUNES, encoding="utf-8")
            (base / "src/ui_fragmento.rs").write_text(
                "use super::comunes::*;\nuse ::ui;\n" + codigo, encoding="utf-8")
            shutil.copy(SKILL / "assets/banco.rs", base / "src/banco.rs")
        for ejemplo in sorted((SKILL / "examples").iterdir()):
            if not (ejemplo / "src/ui.rs").is_file():
                rev.error(nombre(ejemplo), "falta src/ui.rs")
                continue
            base = carpeta / f"ejemplo-{ejemplo.name}"
            lugares[base.name] = f"examples/{ejemplo.name}"
            shutil.copytree(ejemplo / "src", base / "src")
            (base / "Cargo.toml").write_text(paquete(base.name), encoding="utf-8")
            (base / "src/lib.rs").write_text("pub mod ui;\n", encoding="utf-8")
            shutil.copy(SKILL / "assets/banco.rs", base / "src/banco.rs")
        (carpeta / "Cargo.toml").write_text(
            '[workspace]\nresolver = "3"\nmembers = ["fragmento*", "ejemplo-*"]\n', encoding="utf-8")
        shutil.copy(rev.motor / "Cargo.lock", carpeta / "Cargo.lock")
        env = comun.entorno_con_cargo()
        env.setdefault("CARGO_TARGET_DIR", str(carpeta / "target"))
        orden = ["cargo", "test", "--workspace", "--lib", "--no-fail-fast"]
        print(f"Compila {len(lugares)} fragmentos y ejemplos. Puede tardar varios minutos.", flush=True)
        listo = subprocess.run(orden + (["--release"] if optimizado else []), cwd=carpeta, env=env,
                               stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, check=False)
        texto = listo.stdout.decode("utf-8", "replace")
        pasaron = sum(int(n) for n in re.findall(r"test result: \w+\. (\d+) passed", texto))
        if listo.returncode:
            culpables = {lugares[n] for n in re.findall(
                r"(?:could not compile `|-p )([\w-]+)", texto) if n in lugares}
            rev.error("compilación", "fallan " + (", ".join(sorted(culpables)) or "las pruebas"))
            print("\n".join(re.findall(r"^(?:error.*|\s+--> .*|test .* FAILED)$", texto, re.M)[:40]))
        print(f"Pruebas correctas: {pasaron}")
        if "ejemplo-" in "".join(lugares) and pasaron < 10:
            rev.error("compilación", "se ejecutaron menos pruebas de las esperadas")
    finally:
        shutil.rmtree(carpeta, ignore_errors=True)


def main():
    comun.consola()
    pedido = argparse.ArgumentParser(description="Comprueba la skill de NUI.")
    pedido.add_argument("--motor", help="repositorio de NUI")
    pedido.add_argument("--compile", action="store_true", help="compila fragmentos y ejemplos")
    pedido.add_argument("--release", action="store_true", help="con --compile, en release")
    pedido.add_argument("--strict", action="store_true", help="los avisos también fallan")
    pedido.add_argument("--refresh", action="store_true", help="anota las fuentes como revisadas")
    opciones = pedido.parse_args()

    motor = comun.buscar_motor(opciones.motor)
    if not motor or not comun.es_motor(motor):
        print("✗ no se encontró el repositorio de NUI: indicá --motor", file=sys.stderr)
        return 1
    rev = Revision(motor)
    revisar_cabecera(rev)
    revisar_enlaces(rev)
    revisar_entrada(rev)
    revisar_privacidad(rev)
    revisar_scripts(rev)
    revisar_controles(rev)
    revisar_versiones(rev)
    revisar_comandos(rev)
    revisar_fuentes(rev, opciones.refresh)
    if opciones.compile:
        os.environ.setdefault("CARGO_INCREMENTAL", "0")
        compilar(rev, opciones.release)
    for texto in rev.errores:
        print(f"✗ {texto}")
    for texto in rev.avisos:
        print(f"! {texto}")
    malo = bool(rev.errores or (opciones.strict and rev.avisos))
    print("Hay algo por corregir." if malo else "La skill está bien.")
    return 1 if malo else 0


if __name__ == "__main__":
    sys.exit(main())
