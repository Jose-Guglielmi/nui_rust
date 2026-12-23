#!/bin/sh
# Regenera vendor/winit-android.patch comparando contra el winit 0.30.13 oficial.
# Uso: vendor/make-winit-android-patch.sh [ruta-al-winit-0.30.13-oficial]
# Sin argumento descarga el crate de crates.io y verifica su checksum.
set -eu
cd "$(dirname "$0")/.."
SHA=a6755fa58a9f8350bd1e472d4c3fcc25f824ec358933bba33306d0b63df5978d
if [ $# -ge 1 ]; then ORIG=$1; else
  T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
  curl -fsSL https://static.crates.io/crates/winit/winit-0.30.13.crate -o "$T/w.crate"
  [ "$(shasum -a 256 "$T/w.crate" | cut -d' ' -f1)" = "$SHA" ] || { echo "checksum distinto" >&2; exit 1; }
  mkdir "$T/o"; tar xzf "$T/w.crate" -C "$T/o" --strip-components=1; ORIG=$T/o
fi
# Se comparan a/ (oficial) y b/ (fork) por enlace simbólico para que las rutas
# del diff sean relativas y estables. Excluye lo que nunca se copia.
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
ln -s "$(cd "$ORIG" && pwd)" "$W/a"; ln -s "$PWD/vendor/winit-android" "$W/b"
(cd "$W" && diff -ruN -x .DS_Store -x .cargo-ok -x Cargo.lock a/ b/) > vendor/winit-android.patch || true
grep -c '^[-+][^-+]' vendor/winit-android.patch
