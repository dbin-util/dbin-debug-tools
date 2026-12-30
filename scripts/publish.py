#!/usr/bin/env python3
"""一键发布当前版本到 GitHub Release 和 OpenIDEA 插件市场注册表。

前置条件（本脚本只负责"推出去"，不负责编译）：
  1. `dist/plugin.wasm` 已按当前源码构建；
  2. 已运行 `python3 scripts/pack.py` 并完成签名，仓库根目录存在
     `dbin.debug-tools-<version>.oiplugin`（含 SIGNATURE.json）；
  3. 本地改动已提交到当前 HEAD（工作区干净），且 HEAD 包含远端 main。

用法：
    python3 scripts/publish.py --dry-run   # 只检查与打印计划，不写任何远端
    python3 scripts/publish.py             # 推送源码/tag -> 建 Release 传包 -> 提注册表 PR

凭证：从 `git credential fill`（host=github.com）读取 GitHub token，不写入任何文件。
网络：直接访问 api.github.com / uploads.github.com（忽略环境里的失效代理变量）。
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OWNER, REPO = "dbin-util", "dbin-debug-tools"
REG_OWNER, REG_REPO = "l0ng-ai", "openidea-plugins"
FORK_OWNER = "dbin-util"
PUBLISHER = "dbin"
PUBLIC_KEY = "iUmdnTUGfmOdTo/x4Pds3+exx+NUm4oYKIEO/6zH9xo="
API = "https://api.github.com"
UPLOADS = "https://uploads.github.com"

TOKEN = ""
DRY = False


class PublishError(RuntimeError):
    pass


def run(cmd: list[str], binary: bool = False):
    r = subprocess.run(cmd, cwd=ROOT, capture_output=True)
    if r.returncode != 0:
        err = r.stderr.decode("utf-8", "replace").strip()
        raise PublishError(f"命令失败：{' '.join(cmd)}\n{err}")
    return r.stdout if binary else r.stdout.decode("utf-8", "replace")


def git(*args: str) -> str:
    return run(["git", *args]).strip()


def read_token() -> str:
    r = subprocess.run(
        ["git", "credential", "fill"],
        input="protocol=https\nhost=github.com\n\n",
        capture_output=True,
        text=True,
    )
    for line in r.stdout.splitlines():
        if line.startswith("password="):
            return line.split("=", 1)[1].strip()
    raise PublishError(
        "取不到 GitHub token（git credential fill host=github.com 为空）；请先配置 git 凭据"
    )


def http(method: str, url: str, payload=None, raw: bytes | None = None,
         content_type: str | None = None) -> tuple[int, dict | bytes | str]:
    """发请求并返回 (status, json-or-text)。不抛 HTTPError，便于处理 404/422。"""
    headers = {
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "dbin-debug-tools-publish",
    }
    if TOKEN:
        headers["Authorization"] = f"Bearer {TOKEN}"
    body = None
    if payload is not None:
        body = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"
    elif raw is not None:
        body = raw
        headers["Content-Type"] = content_type or "application/octet-stream"
    # 显式绕过环境代理（本机系统代理常指向已关闭的端口，直连 api.github.com 可用）
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    req = urllib.request.Request(url, data=body, method=method, headers=headers)
    try:
        with opener.open(req, timeout=180) as resp:
            status, data = resp.status, resp.read()
    except urllib.error.HTTPError as e:
        status, data = e.code, e.read()
    except urllib.error.URLError as e:
        raise PublishError(f"无法访问 {url}：{e.reason}") from e
    text = data.decode("utf-8", "replace")
    try:
        return status, json.loads(text)
    except json.JSONDecodeError:
        return status, text


def api(method: str, path: str, payload=None, raw: bytes | None = None,
        content_type: str | None = None):
    return http(method, API + path, payload=payload, raw=raw, content_type=content_type)


def must(status: int, parsed, what: str, ok=(200, 201)):
    if status not in ok:
        detail = parsed if isinstance(parsed, (str, dict)) else str(parsed)
        raise PublishError(f"{what} 失败：HTTP {status} {str(detail)[:400]}")
    return parsed


# ── 本地校验 ────────────────────────────────────────────────────────────────

def load_manifest() -> tuple[str, str, str]:
    text = (ROOT / "plugin.toml").read_text(encoding="utf-8")
    pid = re.search(r'^id\s*=\s*"([^"]+)"', text, re.M).group(1)
    ver = re.search(r'^version\s*=\s*"([^"]+)"', text, re.M).group(1)
    notes = re.search(r'^change-notes\s*=\s*"((?:[^"\\]|\\.)*)"', text, re.M).group(1)
    return pid, ver, notes


def verify_package(pkg: Path, pid: str, ver: str) -> tuple[str, int, str]:
    """校验签名包结构、SIGNATURE.json 与 Ed25519 签名，返回 (sha256, size, digest)。"""
    data = pkg.read_bytes()
    sha = hashlib.sha256(data).hexdigest()
    with zipfile.ZipFile(pkg) as z:
        names = z.namelist()
        for need in ("plugin.toml", "SIGNATURE.json"):
            if need not in names:
                raise PublishError(f"{pkg.name} 缺少 {need}（请先完成签名打包）")
        manifest = z.read("plugin.toml").decode("utf-8")
        mver = re.search(r'^version\s*=\s*"([^"]+)"', manifest, re.M).group(1)
        mid = re.search(r'^id\s*=\s*"([^"]+)"', manifest, re.M).group(1)
        if (mid, mver) != (pid, ver):
            raise PublishError(f"{pkg.name} 内清单是 {mid}@{mver}，与当前 {pid}@{ver} 不一致")
        sig = json.loads(z.read("SIGNATURE.json").decode("utf-8"))
        if sig.get("publisher") != PUBLISHER or sig.get("key") != PUBLIC_KEY:
            raise PublishError("SIGNATURE.json 的 publisher/key 与 dbin 发布者配置不一致")
        # 与官方一致的摘要：按路径排序，对清单及引用文件（不含 README/LICENSE/SIGNATURE.json）做 blake3(path\0content\0)
        entries = {n: z.read(n) for n in names if not n.endswith("/")}
    try:
        sys.path.insert(0, "/tmp/pyblake3")
        import blake3  # type: ignore
    except ImportError:
        # 首次运行自动装到 /tmp/pyblake3（纯离线包缓存命中时也很快）
        subprocess.run(
            [sys.executable, "-m", "pip", "install", "--quiet", "--disable-pip-version-check",
             "--timeout", "15", "--retries", "1", "--target", "/tmp/pyblake3", "blake3"],
            capture_output=True,
        )
        sys.path.insert(0, "/tmp/pyblake3")
        try:
            import blake3  # type: ignore
        except ImportError:
            raise PublishError(
                "缺少 blake3 模块，无法校验签名包摘要；请先执行："
                "python3 -m pip install --target /tmp/pyblake3 blake3"
            )
    if blake3 is not None:
        h = blake3.blake3()
        for name in sorted(entries):
            if name in ("README.md", "LICENSE", "SIGNATURE.json"):
                continue
            h.update(name.encode() + b"\0" + entries[name] + b"\0")
        digest = h.hexdigest()
        # 用 openssl 验签
        msg = f"openidea-plugin/1\n{pid}\n{ver}\n{digest}".encode()
        spki = bytes.fromhex("302a300506032b6570032100") + base64.b64decode(PUBLIC_KEY)
        with tempfile.TemporaryDirectory() as td:
            pub = Path(td) / "pub.pem"
            pub.write_text(
                "-----BEGIN PUBLIC KEY-----\n" + base64.encodebytes(spki).decode() + "-----END PUBLIC KEY-----\n"
            )
            mfile = Path(td) / "msg.bin"
            sfile = Path(td) / "sig.bin"
            mfile.write_bytes(msg)
            sfile.write_bytes(base64.b64decode(sig["signature"]))
            r = subprocess.run(
                ["openssl", "pkeyutl", "-verify", "-pubin", "-inkey", str(pub), "-rawin", "-in", str(mfile), "-sigfile", str(sfile)],
                capture_output=True,
            )
        if r.returncode != 0:
            raise PublishError("签名验证失败：SIGNATURE.json 与包内容不匹配")
    return sha, len(data), digest


# ── 1. 推送源码与 tag ────────────────────────────────────────────────────────

def ls_tree() -> list[tuple[str, str, str, str]]:
    out = run(["git", "ls-tree", "-r", "-z", "HEAD"], binary=True).decode("utf-8")
    entries = []
    for rec in out.split("\0"):
        if not rec:
            continue
        meta, path = rec.split("\t", 1)
        mode, typ, sha = meta.split(" ")
        if typ != "blob":
            raise PublishError(f"不支持非 blob 条目：{rec}")
        entries.append((mode, typ, sha, path))
    return entries


def commit_meta() -> tuple[str, str, dict, dict]:
    raw = run(["git", "cat-file", "commit", "HEAD"], binary=True).decode("utf-8")
    head_part, message = raw.split("\n\n", 1)

    def person(kind: str) -> dict:
        name = git("log", "-1", f"--format=%{kind}n")
        email = git("log", "-1", f"--format=%{kind}e")
        date = git("log", "-1", f"--format=%{kind}I")
        return {"name": name, "email": email, "date": date}

    author = person("a")
    committer = person("c")
    return head_part, message, author, committer


def ensure_remote_main(push: bool) -> tuple[str, str | None]:
    """确保远端 main == 本地 HEAD；需要时用 Git Data API 推送。返回 (远端/本地 head, 新提交 sha 或 None)。"""
    local_head = git("rev-parse", "HEAD")
    local_tree = git("rev-parse", "HEAD^{tree}")
    st, remote = api("GET", f"/repos/{OWNER}/{REPO}/commits/main")
    remote_sha = must(st, remote, "读取远端 main")["sha"]
    if remote_sha == local_head:
        print(f"[1/3] 源码已同步：远端 main 已是 {local_head[:8]}")
        return local_head, None
    # 仅允许快进：远端 main 必须是本地 HEAD 的祖先
    anc = subprocess.run(["git", "merge-base", "--is-ancestor", remote_sha, "HEAD"], cwd=ROOT).returncode
    if anc != 0:
        raise PublishError(f"远端 main ({remote_sha[:8]}) 不是本地 HEAD 的祖先，请先同步/变基再发布")
    if DRY:
        print(f"[1/3] [dry-run] 将通过 Git Data API 推送本地 HEAD {local_head[:8]} 到远端 main")
        return local_head, None

    st, rtree = api("GET", f"/repos/{OWNER}/{REPO}/git/trees/{remote_sha}?recursive=1")
    rtree = must(st, rtree, "读取远端 tree")
    if rtree.get("truncated"):
        raise PublishError("远端 tree 过大被截断，暂不支持")
    remote_blobs = {t["path"]: t["sha"] for t in rtree.get("tree", []) if t.get("type") == "blob"}
    entries = ls_tree()
    tree_entries = []
    created = 0
    for mode, typ, sha, path in entries:
        if remote_blobs.get(path) != sha:
            content = run(["git", "cat-file", "blob", sha], binary=True)
            st, blob = api("POST", f"/repos/{OWNER}/{REPO}/git/blobs",
                           {"content": base64.b64encode(content).decode(), "encoding": "base64"})
            blob = must(st, blob, f"创建 blob {path}")
            if blob["sha"] != sha:
                raise PublishError(f"blob 校验失败 {path}: 本地 {sha} 远端 {blob['sha']}")
            created += 1
        tree_entries.append({"path": path, "mode": mode, "type": "blob", "sha": sha})
    st, new_tree = api("POST", f"/repos/{OWNER}/{REPO}/git/trees", {"tree": tree_entries})
    new_tree = must(st, new_tree, "创建 tree")
    if new_tree["sha"] != local_tree:
        raise PublishError(f"tree 校验失败：本地 {local_tree} 远端 {new_tree['sha']}")
    _, message, author, committer = commit_meta()
    st, new_commit = api("POST", f"/repos/{OWNER}/{REPO}/git/commits", {
        "message": message, "tree": local_tree, "parents": [remote_sha],
        "author": author, "committer": committer,
    })
    new_commit = must(st, new_commit, "创建 commit")
    if new_commit["sha"] != local_head:
        raise PublishError(
            f"commit 校验失败：本地 {local_head} 远端 {new_commit['sha']}；可改用 git push 推送该提交"
        )
    st, _ = api("PATCH", f"/repos/{OWNER}/{REPO}/git/refs/heads/main", {"sha": local_head, "force": False})
    must(st, _, "更新远端 main")
    print(f"[1/3] 已推送源码提交 {local_head[:8]}（新增/更新 {created} 个 blob）")
    return local_head, local_head


def ensure_tag(head: str, tag: str, push: bool) -> None:
    local = subprocess.run(["git", "rev-parse", "-q", "--verify", f"refs/tags/{tag}"], cwd=ROOT, capture_output=True, text=True)
    if local.returncode != 0:
        if not push:
            print(f"    [dry-run] 将在本地创建 tag {tag} -> {head[:8]}")
        else:
            run(["git", "tag", tag, head])
    elif local.stdout.strip() != head:
        # 允许 annotated tag（解引用后等于 head）
        deref = subprocess.run(["git", "rev-parse", f"{tag}^{{commit}}"], cwd=ROOT, capture_output=True, text=True).stdout.strip()
        if deref != head:
            raise PublishError(f"本地 tag {tag} 指向 {local.stdout.strip()[:8]}，不是当前 HEAD")
    st, ref = api("GET", f"/repos/{OWNER}/{REPO}/git/ref/tags/{tag}")
    if st == 200:
        rsha = ref["object"]["sha"]
        if ref["object"]["type"] == "tag":
            st2, obj = api("GET", f"/repos/{OWNER}/{REPO}/git/tags/{rsha}")
            rsha = must(st2, obj, "读取 tag 对象")["object"]["sha"]
        if rsha != head:
            raise PublishError(f"远端 tag {tag} 已指向 {rsha[:8]}，与 HEAD {head[:8]} 不一致")
        print(f"    tag {tag} 已在远端且指向 {head[:8]}")
        return
    if DRY:
        print(f"    [dry-run] 将创建远端 tag {tag} -> {head[:8]}")
        return
    st, res = api("POST", f"/repos/{OWNER}/{REPO}/git/refs", {"ref": f"refs/tags/{tag}", "sha": head})
    must(st, res, f"创建远端 tag {tag}")
    print(f"    已创建远端 tag {tag} -> {head[:8]}")


# ── 2. GitHub Release 与签名包 ────────────────────────────────────────────────

def release_body(ver: str, notes: str, pkg_name: str, sha: str) -> str:
    first = notes.split("<br/>", 1)[0].strip()
    return (
        f"{first}\n\n"
        f"签名安装包：`{pkg_name}`\n\n"
        f"SHA-256：`{sha}`\n"
    )


def ensure_release(pug: str, ver: str, notes: str, pkg: Path, sha: str) -> str:
    tag = f"v{ver}"
    st, rel = api("GET", f"/repos/{OWNER}/{REPO}/releases/tags/{tag}")
    if st == 404:
        if DRY:
            print(f"[2/3] [dry-run] 将创建 Release {tag} 并上传 {pkg.name}（{pkg.stat().st_size} 字节）")
            return ""
        st, rel = api("POST", f"/repos/{OWNER}/{REPO}/releases", {
            "tag_name": tag, "name": tag,
            "body": release_body(ver, notes, pkg.name, sha),
        })
        rel = must(st, rel, f"创建 Release {tag}")
        print(f"[2/3] 已创建 Release {tag}：{rel.get('html_url')}")
    else:
        rel = must(st, rel, f"读取 Release {tag}")
        print(f"[2/3] Release {tag} 已存在：{rel.get('html_url')}")

    assets = rel.get("assets", [])
    existing = next((a for a in assets if a.get("name") == pkg.name), None)
    if existing:
        want_digest = f"sha256:{sha}"
        if existing.get("size") == pkg.stat().st_size and existing.get("digest") in (None, want_digest):
            print(f"    资产 {pkg.name} 已存在且校验一致")
            return rel.get("html_url", "")
        raise PublishError(
            f"Release {tag} 已有同名资产 {pkg.name}，但大小/摘要不一致"
            f"（远端 {existing.get('size')} / {existing.get('digest')}）；请先手动删除旧资产再重跑"
        )
    if DRY:
        print(f"    [dry-run] 将上传资产 {pkg.name}（{pkg.stat().st_size} 字节）")
        return rel.get("html_url", "")
    rid = rel["id"]
    url = f"{UPLOADS}/repos/{OWNER}/{REPO}/releases/{rid}/assets?{urllib.parse.urlencode({'name': pkg.name})}"
    st, asset = http("POST", url, raw=pkg.read_bytes(), content_type="application/octet-stream")
    asset = must(st, asset, f"上传资产 {pkg.name}")
    if asset.get("size") != pkg.stat().st_size:
        raise PublishError(f"上传后大小不一致：{asset.get('size')} != {pkg.stat().st_size}")
    if asset.get("digest") not in (None, f"sha256:{sha}"):
        raise PublishError(f"上传后 digest 不一致：{asset.get('digest')}")
    print(f"    已上传资产 {pkg.name}（{asset.get('size')} 字节，digest={asset.get('digest')}）")
    return rel.get("html_url", "")


# ── 3. 注册表 PR ────────────────────────────────────────────────────────────

def registry_entry(ver: str, pkg_name: str, sha: str) -> str:
    return (
        f'\n[[versions]]\n'
        f'version = "{ver}"\n'
        f'package = "https://github.com/{OWNER}/{REPO}/releases/download/v{ver}/{pkg_name}"\n'
        f'sha256 = "{sha}"\n'
    )


def ensure_registry_pr(ver: str, pkg_name: str, sha: str, notes: str) -> str:
    path = f"plugins/dbin.debug-tools.toml"
    st, info = api("GET", f"/repos/{REG_OWNER}/{REG_REPO}/contents/{path}")
    info = must(st, info, "读取注册表插件清单")
    text = base64.b64decode(info["content"]).decode("utf-8")
    if re.search(rf'^version\s*=\s*"{re.escape(ver)}"', text, re.M):
        print(f"[3/3] 注册表已列出 {ver}，无需新 PR："
              f"https://github.com/{REG_OWNER}/{REG_REPO}/blob/main/{path}")
        return f"https://github.com/{REG_OWNER}/{REG_REPO}/blob/main/{path}"

    new_text = text.rstrip("\n") + "\n" + registry_entry(ver, pkg_name, sha)
    branch = f"update-dbin-debug-tools-{ver}"
    title = f"Update dbin.debug-tools to {ver}"
    body = (
        f"发布 `{OWNER}/{REPO}` {ver}。\n\n"
        f"- 安装包：`{pkg_name}`（{''}见 Release 资产）\n"
        f"- SHA-256：`{sha}`\n"
        f"- Release：https://github.com/{OWNER}/{REPO}/releases/tag/v{ver}\n\n"
        f"更新说明：{notes.split('<br/>', 1)[0].strip()}\n"
    )

    if DRY:
        print(f"[3/3] [dry-run] 将在 fork 分支 {branch} 更新 {path} 并提交 PR：{title}")
        print("    ----- 拟写入的新增内容 -----" + registry_entry(ver, pkg_name, sha))
        return ""

    # 以上游 main 的 commit 为起点在 fork 建分支（对象在 fork 网络内共享）
    st, up_main = api("GET", f"/repos/{REG_OWNER}/{REG_REPO}/commits/main")
    up_sha = must(st, up_main, "读取注册表上游 main")["sha"]
    st, ref = api("POST", f"/repos/{FORK_OWNER}/{REG_REPO}/git/refs",
                  {"ref": f"refs/heads/{branch}", "sha": up_sha})
    if st == 422 and "already exists" in str(ref).lower():
        print(f"    分支 {FORK_OWNER}:{branch} 已存在，复用")
    else:
        must(st, ref, f"在 fork 创建分支 {branch}")

    # 当前分支上的文件 sha（首次等于上游文件的 sha）
    st, cur = api("GET", f"/repos/{FORK_OWNER}/{REG_REPO}/contents/{path}?ref={branch}")
    cur = must(st, cur, f"读取 fork 分支 {branch} 的 {path}")
    cur_text = base64.b64decode(cur["content"]).decode("utf-8")
    if re.search(rf'^version\s*=\s*"{re.escape(ver)}"', cur_text, re.M):
        print(f"    分支 {branch} 已包含 {ver} 条目，跳过重复提交")
    else:
        upd_text = cur_text.rstrip("\n") + "\n" + registry_entry(ver, pkg_name, sha)
        st, put = api("PUT", f"/repos/{FORK_OWNER}/{REG_REPO}/contents/{path}", {
            "message": title,
            "content": base64.b64encode(upd_text.encode("utf-8")).decode(),
            "sha": cur["sha"],
            "branch": branch,
        })
        put = must(st, put, f"提交注册表更新到 {branch}")
        print(f"    已提交 {path} 到 {FORK_OWNER}:{branch}（{put['commit']['sha'][:8]}）")

    st, prs = api("GET", f"/repos/{REG_OWNER}/{REG_REPO}/pulls?state=open&head={FORK_OWNER}:{branch}")
    if st == 200 and isinstance(prs, list) and prs:
        url = prs[0]["html_url"]
        print(f"    已存在打开的 PR：{url}")
        return url
    st, pr = api("POST", f"/repos/{REG_OWNER}/{REG_REPO}/pulls", {
        "title": title, "head": f"{FORK_OWNER}:{branch}", "base": "main", "body": body,
    })
    pr = must(st, pr, "创建注册表 PR")
    print(f"    已创建 PR：{pr['html_url']}")
    return pr["html_url"]


# ── main ────────────────────────────────────────────────────────────────────

def main() -> int:
    global TOKEN, DRY
    ap = argparse.ArgumentParser(description="发布 dbin.debug-tools 到 GitHub Release 与 OpenIDEA 插件市场")
    ap.add_argument("--dry-run", action="store_true", help="只检查本地/远端状态并打印计划，不做任何写入")
    args = ap.parse_args()
    DRY = args.dry_run

    os.chdir(ROOT)
    pid, ver, notes = load_manifest()
    if pid != "dbin.debug-tools":
        raise PublishError(f"插件 id 异常：{pid}")
    dirty = git("status", "--porcelain")
    if dirty:
        raise PublishError("工作区有未提交改动，请先提交再发布：\n" + dirty)
    head = git("rev-parse", "HEAD")
    pkg = ROOT / f"{pid}-{ver}.oiplugin"
    if not pkg.exists():
        raise PublishError(f"找不到签名包 {pkg.name}；请先 cargo 构建 wasm、scripts/pack.py 并签名")
    sha, size, digest = verify_package(pkg, pid, ver)
    print(f"版本 {ver} | HEAD {head[:8]} | 包 {pkg.name} {size} 字节 sha256={sha}")
    print(f"package_digest={digest}")
    TOKEN = read_token()

    print("== 1/3 源码与 tag ==" if not DRY else "== 1/3 源码与 tag（dry-run） ==")
    tip, pushed = ensure_remote_main(push=not DRY)
    ensure_tag(tip, f"v{ver}", push=not DRY)

    print("== 2/3 GitHub Release ==")
    rel_url = ensure_release(pkg, ver, notes, pkg, sha)

    print("== 3/3 插件市场注册表 PR ==")
    pr_url = ensure_registry_pr(ver, pkg.name, sha, notes)

    print("\n完成。")
    if rel_url:
        print(f"Release: {rel_url}")
    else:
        print(f"Release: https://github.com/{OWNER}/{REPO}/releases/tag/v{ver}")
    if pr_url:
        print(f"PR: {pr_url}")
    if DRY:
        print("（dry-run：未做任何远端写入）")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except PublishError as e:
        print(f"发布失败：{e}", file=sys.stderr)
        sys.exit(1)
