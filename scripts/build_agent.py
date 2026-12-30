#!/usr/bin/env python3
"""构建并校验内置自研 Agent（assets/dbin-agent.jar）。

输出是固定时间戳、固定排序的 zip JAR，字节可复现；包含：
- tools/agent/src 下所有 Java 源码编译出的 class（javac --release 8）；
- 4 个平台官方 VmTool 原生小库（SHA-256 固定，作为 /native/ 资源嵌入 jar）；
- Apache-2.0 LICENSE 与上游 NOTICE。

用法：
    python3 scripts/build_agent.py                   # 从当前 tools/agent/native 构建 assets/dbin-agent.jar
    python3 scripts/build_agent.py --check           # 只检查重建产物与已提交 JAR 是否字节一致
    python3 scripts/build_agent.py --from-zip /path/to/arthas-packaging-4.3.6-bin.zip
                                                     # 先从官方 zip 刷新 native/（校验 zip 与各库 SHA-256）再构建
"""
from __future__ import annotations

import hashlib
import io
import os
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NATIVE_DIR = ROOT / "tools" / "agent" / "native"
LIC_DIR = ROOT / "tools" / "agent" / "licenses"
SRC_DIR = ROOT / "tools" / "agent" / "src"
SPY_SRC_DIR = ROOT / "tools" / "agent" / "spy-src"
LIB_DIR = ROOT / "tools" / "agent" / "lib"
OUT = ROOT / "assets" / "dbin-agent.jar"

OFFICIAL_ZIP_URL = "https://repo1.maven.org/maven2/com/taobao/arthas/arthas-packaging/4.3.6/arthas-packaging-4.3.6-bin.zip"
OFFICIAL_ZIP_SHA256 = "5b115d84a740073d61d456c950a357c60513ffb527df1a73e4f838627c653b97"

NATIVE_SHA256 = {
    "libArthasJniLibrary-aarch64.so": "81524cb550e3c154ad1e4f96ac649bad6e0c07f96467ffdec9624fea10dab64e",
    "libArthasJniLibrary-x64.dll": "921d70ac101fff78b3db08516caac1d44389a8e3a278a52a47d06d7f87e04973",
    "libArthasJniLibrary-x64.so": "e4559caa794f548deafbed771afb92e3331c4521b7bd7b78ed2c8350b7de7462",
    "libArthasJniLibrary.dylib": "12ac4b65069a2d728f12773bf34d73ba7077e0c5fa56a56eaa6daed1d2565d5d",
}

ASM_SHA256 = {
    "asm-9.7.1.jar": "8cadd43ac5eb6d09de05faecca38b917a040bb9139c7edeb4cc81c740b713281",
    "asm-tree-9.7.1.jar": "9929881f59eb6b840e86d54570c77b59ce721d104e6dfd7a40978991c2d3b41f",
}

# 两个包名长度相同，可以在 class 常量池中逐字节替换，避免目标应用自己的 ASM 版本冲突。
ASM_PACKAGE_FROM = b"org/objectweb/asm"
ASM_PACKAGE_TO = b"io/dbin/trace/asm"

MANIFEST = (
    "Manifest-Version: 1.0\r\n"
    "Main-Class: io.github.dbin.agent.AgentEntry\r\n"
    "Agent-Class: io.github.dbin.agent.AgentEntry\r\n"
    "Premain-Class: io.github.dbin.agent.AgentEntry\r\n"
    "Can-Redefine-Classes: false\r\n"
    "Can-Retransform-Classes: true\r\n"
    "\r\n"
).encode("utf-8")


def sha256(data: bytes) -> str:
    """计算构建输入摘要；用于锁定下载产物并保证打包输入未漂移。"""
    return hashlib.sha256(data).hexdigest()


def zip_bytes(entries: dict[str, bytes]) -> bytes:
    """生成可复现 ZIP/JAR；通过固定排序、时间戳、权限和压缩级别保证字节稳定。"""
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as z:
        for rel in sorted(entries):
            info = zipfile.ZipInfo(rel, date_time=(1980, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            z.writestr(info, entries[rel], compresslevel=9)
    return out.getvalue()


def install_relocated_asm(classes: Path) -> None:
    """安装重定位后的 ASM 类；只复制固定哈希 JAR 中的类并改写内部包名。"""
    if len(ASM_PACKAGE_FROM) != len(ASM_PACKAGE_TO):
        raise SystemExit("ASM 重定位包名长度必须一致")
    for name, expected in ASM_SHA256.items():
        jar = LIB_DIR / name
        if not jar.is_file() or sha256(jar.read_bytes()) != expected:
            raise SystemExit(f"tools/agent/lib/{name} 缺失或 SHA-256 不匹配")
        with zipfile.ZipFile(jar) as source:
            for rel in sorted(source.namelist()):
                if not rel.startswith("org/objectweb/asm/") or not rel.endswith(".class"):
                    continue
                target_rel = rel.replace("org/objectweb/asm/", "io/dbin/trace/asm/", 1)
                target = classes / target_rel
                target.parent.mkdir(parents=True, exist_ok=True)
                # 包名等长替换不会改变 class 常量池长度，可保持第三方字节码其余内容不变。
                target.write_bytes(source.read(rel).replace(ASM_PACKAGE_FROM, ASM_PACKAGE_TO))


def compile_spy(javac: str, work: Path) -> tuple[Path, bytes]:
    """编译 bootstrap TraceSpy；返回编译目录和确定性嵌套 JAR 字节。"""
    classes = work / "spy-classes"
    classes.mkdir(parents=True)
    sources = sorted(str(p) for p in SPY_SRC_DIR.rglob("*.java"))
    if not sources:
        raise SystemExit("tools/agent/spy-src 下没有 TraceSpy 源码")
    # Spy 必须保持 Java 8 字节码，确保被附加到老 JVM 的 bootstrap classpath 后仍可加载。
    subprocess.run(
        [javac, "-Xlint:-options", "--release", "8", "-encoding", "UTF-8", "-d", str(classes), *sources],
        check=True,
    )
    entries = {
        p.relative_to(classes).as_posix(): p.read_bytes()
        for p in sorted(classes.rglob("*.class"))
    }
    return classes, zip_bytes(entries)


def refresh_from_zip(archive: Path) -> None:
    """刷新官方 VmTool 原生库；先核对发行包与每个目标文件摘要再落盘。"""
    digest = sha256(archive.read_bytes())
    if digest != OFFICIAL_ZIP_SHA256:
        raise SystemExit(f"官方 zip SHA-256 不匹配：{digest} != {OFFICIAL_ZIP_SHA256}")
    NATIVE_DIR.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(archive) as z:
        for name, expected in NATIVE_SHA256.items():
            data = z.read(f"lib/{name}")
            if sha256(data) != expected:
                raise SystemExit(f"native/{name} SHA-256 不匹配")
            (NATIVE_DIR / name).write_bytes(data)
            print(f"extracted lib/{name} ({len(data)} bytes)")


def build(dest: Path) -> None:
    """构建自包含 Agent；编译 Spy、重定位 ASM、编译业务源码后确定性打包。"""
    for name, expected in NATIVE_SHA256.items():
        p = NATIVE_DIR / name
        if not p.is_file() or sha256(p.read_bytes()) != expected:
            raise SystemExit(f"tools/agent/native/{name} 缺失或 SHA-256 不匹配")

    javac = shutil.which("javac")
    if not javac:
        raise SystemExit("找不到 javac：请安装 JDK 9+（JDK 17/21 推荐，产物兼容 Java 8）后重试")

    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        classes = work / "classes"
        classes.mkdir(parents=True)
        # 先准备 bootstrap Spy，让 Agent 编译时能引用由 bootstrap 加载的 Handler 接口。
        spy_classes, spy_jar = compile_spy(javac, work)
        # ASM 重定位到插件私有包名，避免与目标 JVM 中应用依赖的 ASM 发生链接冲突。
        install_relocated_asm(classes)
        sources = sorted(str(p) for p in SRC_DIR.rglob("*.java"))
        classpath = os.pathsep.join([str(classes), str(spy_classes)])
        # Agent 源码使用重定位 ASM 和 TraceSpy 接口，统一输出 Java 8 字节码。
        subprocess.run(
            [javac, "-Xlint:-options", "--release", "8", "-encoding", "UTF-8", "-cp", classpath,
             "-d", str(classes), *sources],
            check=True,
        )
        entries: dict[str, bytes] = {"META-INF/MANIFEST.MF": MANIFEST}
        for p in sorted(classes.rglob("*")):
            if p.is_file():
                entries[p.relative_to(classes).as_posix()] = p.read_bytes()
        for name in NATIVE_SHA256:
            entries[f"native/{name}"] = (NATIVE_DIR / name).read_bytes()
        entries["trace/trace-spy.jar"] = spy_jar
        entries["META-INF/LICENSE-APACHE-2.0"] = (LIC_DIR / "LICENSE-APACHE-2.0").read_bytes()
        entries["META-INF/NOTICE-ARTHAS"] = (LIC_DIR / "NOTICE-ARTHAS").read_bytes()
        entries["META-INF/LICENSE-ASM"] = (LIC_DIR / "LICENSE-ASM").read_bytes()

        dest.parent.mkdir(parents=True, exist_ok=True)
        tmp_out = work / "dbin-agent.jar"
        # 外层 Agent JAR 与嵌套 Spy JAR 使用同一套确定性 ZIP 规则。
        tmp_out.write_bytes(zip_bytes(entries))
        shutil.copy2(tmp_out, dest)


def main() -> None:
    """解析命令行并执行校验、刷新或正式构建；异常时保持非零退出码。"""
    args = sys.argv[1:]
    if args == ["--check"]:
        with tempfile.TemporaryDirectory() as tmp:
            candidate = Path(tmp) / "dbin-agent.jar"
            build(candidate)
            if candidate.read_bytes() != OUT.read_bytes():
                raise SystemExit("assets/dbin-agent.jar 与 tools/agent/src 重建结果不一致；请运行 python3 scripts/build_agent.py")
            print(f"ok: assets/dbin-agent.jar 与源码重建字节一致（sha256={sha256(OUT.read_bytes())}）")
        return
    if args and args[0] == "--from-zip":
        if len(args) != 2:
            raise SystemExit("用法：python3 scripts/build_agent.py --from-zip <zip 路径>")
        refresh_from_zip(Path(args[1]))
        args = []
    if args:
        raise SystemExit(__doc__)
    build(OUT)
    size = OUT.stat().st_size
    print(f"built {OUT.relative_to(ROOT)}: {size} bytes, sha256={sha256(OUT.read_bytes())}")


if __name__ == "__main__":
    main()
