#!/usr/bin/env python3
"""把本插件打包成未签名的 .oiplugin（zip：清单及其引用的文件）。

用法：
    python3 scripts/pack.py            # 打包现有的 dist/plugin.wasm
    python3 scripts/pack.py --build    # 先 cargo build --release --target wasm32-wasip2，复制到 dist/plugin.wasm 后打包

签名包需要官方 CLI：
    openidea-plugin pack . --key <publisher>.key --publisher <publisher>
"""
from __future__ import annotations

import argparse
import hashlib
import re
import shutil
import subprocess
import sys
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ITEM_ID = re.compile(r"^[a-z0-9][a-z0-9._-]{0,63}$")
EXTRA_FILES = ["LICENSE", "README.md"]


def fail(msg: str) -> None:
    print(f"error: {msg}", file=sys.stderr)
    sys.exit(1)


def build() -> None:
    cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
    if not Path(cargo).exists():
        fail("cargo not found; install Rust (rustup) and run `rustup target add wasm32-wasip2`")
    print("+ cargo build --release --target wasm32-wasip2")
    res = subprocess.run(
        [cargo, "build", "--release", "--target", "wasm32-wasip2"],
        cwd=ROOT,
        env={**__import__("os").environ, "PATH": f"{Path(cargo).parent}:{__import__('os').environ.get('PATH', '')}"},
    )
    if res.returncode != 0:
        fail("cargo build failed")
    crate = re.sub(r"[^a-z0-9]+", "_", tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["name"].lower())
    built = ROOT / "target" / "wasm32-wasip2" / "release" / f"{crate}.wasm"
    if not built.exists():
        fail(f"built wasm not found at {built}")
    manifest = tomllib.loads((ROOT / "plugin.toml").read_text())
    wasm = ROOT / manifest.get("wasm", "dist/plugin.wasm")
    wasm.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(built, wasm)
    print(f"+ copied {built.relative_to(ROOT)} -> {wasm.relative_to(ROOT)} ({wasm.stat().st_size} bytes)")


def decls(contributes: dict, point: str) -> list[dict]:
    """`[[contributes.x]]` 解析为列表，`[contributes.x]` 解析为单个表。"""
    value = contributes.get(point, [])
    if isinstance(value, dict):
        return [value]
    return list(value)


def collect(manifest: dict) -> list[str]:
    """清单引用的所有文件，以及 LICENSE 和 README.md。"""
    files: set[str] = {"plugin.toml"}
    if manifest.get("wasm"):
        files.add(manifest["wasm"])
    for key in ("icon", "icon-dark"):
        if manifest.get(key):
            files.add(manifest[key])
    contributes = manifest.get("contributes", {})
    for view in decls(contributes, "views"):
        if view.get("web"):
            web = Path(view["web"])
            files.add(web.as_posix())
            # Web 视图从自己的目录提供服务，因此页面所在目录中的每个文件
            #（style.css、app.js 等）都会随包安装。
            for asset in (ROOT / web.parent).rglob("*"):
                if asset.is_file() and not asset.name.startswith("."):
                    files.add(asset.relative_to(ROOT).as_posix())
            if not (ROOT / web).is_file():
                fail(f"web view page {web.as_posix()} is missing")
            continue
        if view.get("icon"):
            files.add(view["icon"])
    for settings in decls(contributes, "settings"):
        if settings.get("schema"):
            files.add(settings["schema"])
    for extra in EXTRA_FILES:
        if (ROOT / extra).exists():
            files.add(extra)
    missing = sorted(f for f in files if not (ROOT / f).is_file())
    if missing:
        fail("manifest references missing files: " + ", ".join(missing))
    return sorted(files)


def validate(manifest: dict) -> None:
    for what, ids in (
        ("command", [c.get("id", "") for c in decls(manifest.get("contributes", {}), "commands")]),
        ("view", [v.get("id", "") for v in decls(manifest.get("contributes", {}), "views")]),
    ):
        for item in ids:
            if not ITEM_ID.match(item):
                fail(f"invalid {what} id {item!r}: OpenIDEA only accepts a-z, 0-9, '.', '-', '_' (all lowercase)")
    refs = []
    for v in decls(manifest.get("contributes", {}), "views"):
        refs.append(v.get("id"))
    for prefix in manifest.get("activation", []):
        if prefix.startswith("on-view:"):
            target = prefix.split(":", 1)[1]
            if target not in refs:
                fail(f"activation {prefix!r} does not match any view id {refs}")
    for section in ("menus", "keymaps"):
        for entry in decls(manifest.get("contributes", {}), section):
            cmd = entry.get("command")
            if cmd and cmd not in [c.get("id") for c in decls(manifest.get("contributes", {}), "commands")]:
                fail(f"contributes.{section} references unknown command {cmd!r}")


def is_stale(manifest: dict) -> bool:
    wasm = ROOT / manifest.get("wasm", "dist/plugin.wasm")
    if not wasm.exists():
        return True
    stamped = wasm.stat().st_mtime
    sources = (
        list((ROOT / "src").rglob("*.rs"))
        + [p for p in (ROOT / "webview").rglob("*") if p.is_file()]
        + [p for p in (ROOT / "assets").rglob("*") if p.is_file()]
        + [ROOT / "Cargo.toml", ROOT / "plugin.toml"]
    )
    return any(p.exists() and p.stat().st_mtime > stamped for p in sources)


def pack(quiet: bool = False) -> Path:
    manifest = tomllib.loads((ROOT / "plugin.toml").read_text())
    validate(manifest)
    files = collect(manifest)
    out = ROOT / f"{manifest['id']}-{manifest['version']}.oiplugin"
    tmp = out.with_suffix(".oiplugin.tmp")
    with zipfile.ZipFile(tmp, "w", compression=zipfile.ZIP_DEFLATED) as z:
        for rel in files:
            z.write(ROOT / rel, rel)
    tmp.replace(out)
    if not quiet:
        digest = hashlib.sha256(out.read_bytes()).hexdigest()[:16]
        print(f"{out.relative_to(ROOT)}  {out.stat().st_size} bytes  sha256:{digest}…  ({len(files)} files)")
        for rel in files:
            print(f"  {rel}")
    return out


def main() -> None:
    parser = argparse.ArgumentParser(description="Pack the plugin into <id>-<version>.oiplugin (unsigned)")
    parser.add_argument("--build", action="store_true", help="run cargo build --release --target wasm32-wasip2 and copy the wasm to dist/plugin.wasm first")
    args = parser.parse_args()
    if args.build:
        build()
    manifest = tomllib.loads((ROOT / "plugin.toml").read_text())
    if not (ROOT / manifest.get("wasm", "dist/plugin.wasm")).exists():
        fail("dist/plugin.wasm is missing; run with --build first")
    if is_stale(manifest):
        print("warning: dist/plugin.wasm is older than src/ or plugin.toml; run with --build to recompile", file=sys.stderr)
    pack()


if __name__ == "__main__":
    main()
