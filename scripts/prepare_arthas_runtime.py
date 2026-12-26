#!/usr/bin/env python3
"""从官方发布包重建 assets/ 中内置的 Arthas 4.3.6 运行时，并编译校验工具。

来源与固定哈希：
- Maven Central 官方构件 `com.taobao.arthas:arthas-packaging:4.3.6:zip`（分类器 `bin`）：
  https://repo1.maven.org/maven2/com/taobao/arthas/arthas-packaging/4.3.6/arthas-packaging-4.3.6-bin.zip
  SHA-256 = 5b115d84a740073d61d456c950a357c60513ffb527df1a73e4f838627c653b97
  （与 Maven Central `.sha256` 文件一致；也等于阿里官方分发站下载的该版本 zip。）
- 包内 `arthas-boot.jar` 单独取自同一 zip（与原有 assets/arthas-boot.jar 完全一致）。

用法：
    python3 scripts/prepare_arthas_runtime.py /path/to/arthas-packaging-4.3.6-bin.zip
    python3 scripts/prepare_arthas_runtime.py --compile-helper-only
"""
from __future__ import annotations

import hashlib
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ZIP_SHA256 = "5b115d84a740073d61d456c950a357c60513ffb527df1a73e4f838627c653b97"
# 包内各文件的固定 SHA-256（与 Rust 单测中的断言一致）。
MEMBER_SHA256 = {
    "arthas-boot.jar": "88e6c30beec6d9bb22a0e527a5d696add8a03e052d8541d58f04939b04322759",
    "arthas-core.jar": "08eef37c45ecc29b1de8c0c0cac9827c0d8eea1051bf69df2330a45e02ff18bf",
    "arthas-agent.jar": "fe8e41afd399652788b2fd511c889a371256ff0b473b97a54ac7f004ce93ae3f",
    "arthas-spy.jar": "9b3491e82510f52031089c4691a44136f89afeae569804b6a23cc915fc36f91e",
    "arthas-client.jar": "26fcbb608233f4989a54ae49e5affaf0e791845cf26a374304a6b39205fd9e4c",
    "logback.xml": "e038b9c097cf0fe801483c65871565f6d120c1365c4d55b65666b05d533f7445",
    "arthas.properties": "74b8083c189078f5f294596fbcc4014cc483db95635927b8f37691eadddf6270",
}


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def compile_helper() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(
            ["javac", "-Xlint:-options", "--release", "8", "-encoding", "UTF-8", "-d", tmp, str(ROOT / "tools/ExtractArthasCore.java")],
            check=True,
        )
        built = Path(tmp) / "ExtractArthasCore.class"
        dest = ROOT / "assets/ExtractArthasCore.class"
        shutil.copy2(built, dest)
        print(f"compiled {dest.relative_to(ROOT)} ({dest.stat().st_size} bytes)")


def main() -> None:
    args = sys.argv[1:]
    if args == ["--compile-helper-only"]:
        compile_helper()
        return
    if len(args) != 1:
        raise SystemExit(__doc__)
    archive = Path(args[0])
    digest = sha256(archive.read_bytes())
    if digest != ZIP_SHA256:
        raise SystemExit(f"archive SHA-256 mismatch: {digest} != {ZIP_SHA256}")
    with zipfile.ZipFile(archive) as z:
        for member, expected in MEMBER_SHA256.items():
            data = z.read(member)
            if sha256(data) != expected:
                raise SystemExit(f"member {member} SHA-256 mismatch: {sha256(data)} != {expected}")
            dest = ROOT / "assets" / member
            dest.write_bytes(data)
            print(f"wrote assets/{member} ({len(data)} bytes, sha256={sha256(data)})")
    compile_helper()


if __name__ == "__main__":
    main()
