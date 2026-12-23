#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$repo_root/target}"
cargo check --locked --offline -p ui --no-default-features

# Una app externa evita que las dev-dependencies de ui habiliten parse.
# El lock temporal conserva las versiones resueltas por el workspace.
python3 - <<'PY'
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

root = Path.cwd()
with tempfile.TemporaryDirectory(prefix="nui-consumer-") as tmp:
    app = Path(tmp)
    (app / "src").mkdir()
    shutil.copyfile("ui/examples/app_basica.rs", app / "src/main.rs")
    shutil.copyfile("Cargo.lock", app / "Cargo.lock")
    manifest = app / "Cargo.toml"
    manifest.write_text(
        '[package]\nname = "nui-consumer-check"\nversion = "0.0.0"\nedition = "2024"\n'
        '[workspace]\n[dependencies]\n'
        f'engine = {{ path = {json.dumps(str(root / "engine"))} }}\n'
        f'ui = {{ path = {json.dumps(str(root / "ui"))}, default-features = false }}\n',
        encoding="utf-8",
    )
    for flags in ([], ["--release"], ["--release", "--features", "ui/a11y-android"]):
        subprocess.run(["cargo", "build", "--offline", "--manifest-path", str(manifest), *flags], check=True)
PY

cargo test --locked --offline --release -p ui --test view_release_expansion
