# 打包与发布手册（dbin.debug-tools → OpenIDEA 插件市场）

> 面向"照着敲就能发一版"的可执行手册。所有命令默认在仓库根目录执行。

## 0. 固定信息

| 项 | 值 |
|---|---|
| 插件 id | `dbin.debug-tools` |
| 显示名 | `dbin-debug-tools` |
| 发布者 | `dbin` |
| 源码仓库 | https://github.com/dbin-util/dbin-debug-tools （GitHub 账号 `dbin1573`） |
| 签名私钥 | `allen.key`（仓库根目录，已被 `.gitignore` 的 `*.key` 忽略；**绝不提交、不泄露**） |
| 发布者公钥 | `iUmdnTUGfmOdTo/x4Pds3+exx+NUm4oYKIEO/6zH9xo=` |
| 市场注册表 | https://github.com/l0ng-ai/openidea-plugins （发布者文件 `publishers/dbin.toml`，插件文件 `plugins/dbin.debug-tools.toml`） |
| Fork | https://github.com/dbin-util/openidea-plugins |

每次开新终端，先执行这段把环境准备好：

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cd /Users/dbin/project/openSource/openidea-arthas-invoke
VERSION=$(grep -m1 '^version' plugin.toml | sed 's/.*"\(.*\)".*/\1/')
PKG="dbin.debug-tools-${VERSION}.oiplugin"
echo "version=$VERSION pkg=$PKG"
```

版本号约定：小版本每次 `+0.01`（如 `0.3.9` → `0.3.10`），不要跨到 `0.4.x`；同时改 `Cargo.toml`、`plugin.toml`、`Cargo.lock`（cargo 自动更新）并重新构建打包。

## 1. 工具链：cargo、JDK 与 openidea-plugin

### Rust / wasm

| 目的 | 命令 |
| --- | --- |
| 本机单测（MockHost） | `cargo test`（离线加 `--offline --config 'patch."https://github.com/l0ng-ai/openidea".openidea-plugin.path="/tmp/openidea-src/sdk/rust/openidea-plugin"'`） |
| 编译 release wasm | `cargo build --release --target wasm32-wasip2` 后 `cp target/wasm32-wasip2/release/dbin_debug_tools.wasm dist/plugin.wasm` |
| 装 wasm 目标 | `rustup target add wasm32-wasip2` |

> 本机拉取 `github.com` git 依赖很慢，推荐离线 + SDK 源码 patch（`/tmp/openidea-src/sdk/rust/openidea-plugin`，v0.1.63，支持 gutter-actions）。`python3 scripts/pack.py --build` 不带离线 patch，网络受限时请手动跑上面的离线 cargo build 再 `python3 scripts/pack.py`。

### 内置 Agent（JDK + Python）

改动了 `tools/agent/src` 下任何 Java 源码后，必须重建 jar 并同步 `src/agent/mod.rs` 中的测试期望哈希：

```sh
python3 scripts/build_agent.py          # javac --release 8 编译并生成固定时间戳/排序的 assets/dbin-agent.jar
python3 scripts/build_agent.py --check  # 校验与已提交 jar 字节一致
shasum -a 256 assets/dbin-agent.jar     # 如哈希变化，更新 src/agent/mod.rs 里 bundled_agent_jar_matches_the_reproducible_build_hash
# 若改了 AgentEntry.VERSION，还要同步 src/agent/mod.rs 的 BUNDLED_AGENT_VERSION（单测会校验两者一致）
cargo test --offline --config 'patch."https://github.com/l0ng-ai/openidea".openidea-plugin.path="/tmp/openidea-src/sdk/rust/openidea-plugin"'
```

### openidea-plugin CLI

`openidea-plugin` 官方只发布 Linux x86_64 二进制（本机 macOS arm64 通过 colima + qemu 运行）：

```sh
SYS=/Users/dbin/.oi-cli-tmp/x86sysroot
OI="colima ssh -- sh -c"
# 在 colima 中通过 qemu 调用（注意 dummy0 占位参数不可省略）：
colima ssh -- sh -c "cd $PWD && /usr/bin/qemu-x86_64 -L $SYS /Users/dbin/.oi-cli-tmp/openidea-plugin dummy0 check ."
```

## 2. 发新版本：按顺序执行

### 2.1 改版本号与更新说明

1. `plugin.toml`：改 `version`，把本次改动写到 `change-notes` 最前面（`x.y.z — …<br/>`）。
2. `Cargo.toml`：`version` 同步。
3. `README.md` / `settings.schema.json`：同步说明、设置项与权限表（README 的权限表必须列出 `plugin.toml` 全部 5 个 required capabilities，包括 `net:127.0.0.1`）。
4. 构建 `dist/plugin.wasm` 并确认 `python3 scripts/build_agent.py --check` 通过、`cargo test` 全过。

### 2.2 构建 + 校验 + 签名打包

```sh
SYS=/Users/dbin/.oi-cli-tmp/x86sysroot
cargo build --release --target wasm32-wasip2 --offline \
  --config 'patch."https://github.com/l0ng-ai/openidea".openidea-plugin.path="/tmp/openidea-src/sdk/rust/openidea-plugin"'
cp target/wasm32-wasip2/release/dbin_debug_tools.wasm dist/plugin.wasm
python3 scripts/pack.py   # 先确认未签名包文件清单只有预期文件（jar 内嵌于 wasm，不单独入包）

colima ssh -- sh -c "cd $PWD && /usr/bin/qemu-x86_64 -L $SYS /Users/dbin/.oi-cli-tmp/openidea-plugin dummy0 check ."
colima ssh -- sh -c "cd $PWD && /usr/bin/qemu-x86_64 -L $SYS /Users/dbin/.oi-cli-tmp/openidea-plugin dummy0 pack . --key allen.key --publisher dbin --out $PKG"
colima ssh -- sh -c "cd $PWD && /usr/bin/qemu-x86_64 -L $SYS /Users/dbin/.oi-cli-tmp/openidea-plugin dummy0 check $PKG"

shasum -a 256 "$PKG"
unzip -l "$PKG"
python3 -c 'import zipfile; s=zipfile.ZipFile("'$PKG'").read("SIGNATURE.json").decode(); assert "iUmdnTUGfmOdTo/x4Pds3+exx+NUm4oYKIEO/6zH9xo=" in s; print("pubkey ok")'
```

确认压缩包内只有 `plugin.toml`、`dist/plugin.wasm`、`icons/`、`webview/`、`settings.schema.json`、`README.md`、`LICENSE`、`SIGNATURE.json`；**不含** `allen.key`、`.openidea/`、`.oiplugin` 或第三方 Arthas jar。

### 2.3 提交源码并打 tag（推到 GitHub）

只暂存明确要提交的文件（显式列文件，不要 `git add -A` 把临时文件带上；`allen.key`、`*.oiplugin`、`.openidea/` 已被 `.gitignore` 忽略，但仍需检查 `git status`）：

```sh
git status --short
git add Cargo.toml Cargo.lock plugin.toml settings.schema.json README.md PUBLISHING.md LICENSE \
  src/ webview/ assets/dbin-agent.jar scripts/build_agent.py tools/agent/
# 已删除的旧运行时文件（若未 stage）：
git add -u assets/ scripts/prepare_arthas_runtime.py tools/ExtractArthasCore.java
git commit -m "release v${VERSION}: ..."
git tag -a "v${VERSION}" -m "v${VERSION}"
git push https://github.com/dbin-util/dbin-debug-tools.git HEAD:main
git push https://github.com/dbin-util/dbin-debug-tools.git "v${VERSION}"
```

> 本机 `git push` 若遇 HTTP2 framing / 502 代理问题，可改用 GitHub Git Data / Contents REST API（`api.github.com` 直连稳定），并确认远端 commit 与 tag 指向一致、被删文件通过 tree 替换删除。

### 2.4 建 GitHub Release 并上传签名包

网页：https://github.com/dbin-util/dbin-debug-tools/releases/new ，Tag 选 `v${VERSION}`，上传 `$PKG`。

API（本机推荐，稳定）：

1. `POST https://api.github.com/repos/dbin-util/dbin-debug-tools/releases`（body `{"tag_name":"v${VERSION}","name":"v${VERSION}","body":"..."}`）。
2. `POST https://uploads.github.com/repos/dbin-util/dbin-debug-tools/releases/<id>/assets?name=${PKG}`（`Content-Type: application/octet-stream`）。
3. 核对返回 asset 的 `digest`（`sha256:...`）与 `size` 等于本地签名包（比下载重算更快，CI 端 `fetch` 还会再按 SHA-256 实下校验）。

> 本节与 2.5 的远端步骤已封装进仓库脚本，本地准备好签名包并提交后直接运行：
> `python3 scripts/publish.py --dry-run` 检查，`python3 scripts/publish.py` 一次完成推送源码与 tag、创建 Release 上传签名包、向注册表提 PR。下面手工步骤保留作为原理与排错参考。

### 2.5 更新注册表 PR #1118

- 分支：`dbin-util/openidea-plugins` 的 `add-dbin-debug-tools`（PR 作者 `dbin1573`，base `l0ng-ai/openidea-plugins:main`）。
- 在 `plugins/dbin.debug-tools.toml` 追加当前版本的 `[[versions]]`（保留旧版本条目；`scripts/publish.py` 会自动追加并开新 PR）：

```toml
repository = "https://github.com/dbin-util/dbin-debug-tools"
suggest = ["pom.xml", "build.gradle", "build.gradle.kts"]

[[versions]]
version = "x.y.z"
package = "https://github.com/dbin-util/dbin-debug-tools/releases/download/vx.y.z/dbin.debug-tools-x.y.z.oiplugin"
sha256 = "<签名包 SHA-256>"
```

`publishers/dbin.toml` 不需要改（公钥 `iUmdnTUGfmOdTo/x4Pds3+exx+NUm4oYKIEO/6zH9xo=` 不变）。

用 GitHub Contents API `PUT /repos/dbin-util/openidea-plugins/contents/plugins/dbin.debug-tools.toml` 带 `branch: "add-dbin-debug-tools"` 与当前文件 `sha` 提交，避免本地未推送 commit `72247e1` 导致非快进。

本地等效跑一遍注册表 CI 再推：

1. `python3 -m unittest discover -s scripts -q`
2. 从 `origin/main` 提取 `scripts/.base_registry.py`，运行 `python3 scripts/.base_registry.py validate --base origin/main --author dbin1573`
3. `python3 scripts/registry.py fetch out --mirror https://github.com/l0ng-ai/openidea-plugins/releases/download/index`（实下 Release 包并核 sha256）
4. `python3 scripts/registry.py catalog out/catalog.json`
5. 对 `out/*.oiplugin` 运行 `openidea-plugin check`，并运行 `openidea-plugin index out --out out/index.json`

### 2.6 PR 回复与上线

在 PR #1118 下逐条对应回复最新评审意见、更新 PR 正文（tag/commit、包 URL、SHA-256、大小、能力说明），观察 `registry` CI。维护者合并后约 1 小时进入市场索引。

## 3. 密钥管理

- 私钥只留本机根目录，权限 `600`；`.gitignore` 已用 `*.key` 忽略。绝不把私钥打印到日志或发给任何人。
- 公钥只该出现在注册表 `publishers/dbin.toml` 的 `keys` 与签名包内的 `SIGNATURE.json`。
- 更换密钥（轮换）时新公钥放 `keys` 最前，旧公钥移到 `revoked-keys`，并用旧密钥背书新密钥。

## 4. 版本记录

### 0.3.11（自研调用点 Trace + HTTP 自定义请求头 + 自动绑定按钮 + 跨版本挂载/模板修复 + 请求头绑定实际目标）

| 项目 | 值 |
| --- | --- |
| 源码提交 | `dbin-util/dbin-debug-tools` tag `v0.3.11` |
| 内置 Agent | `dbin-agent` 1.1.0，`assets/dbin-agent.jar` 311,945 字节，SHA-256 `1a4570833e6ff619b2dfb9dfc29c4fb7154c3c76d098aae8993ded687bd4e963` |
| `dist/plugin.wasm` | 973,965 字节（约 951.1 KiB），SHA-256 `f747e0262d484f32e89a2a4226ab7a120302fd3c8cc6e6836679c38f5faf910f` |
| 签名包 | `dbin.debug-tools-0.3.11.oiplugin` **575,700 字节（562.2 KiB）**，SHA-256 `592fc4b28b4c706c7ef97a217316aca8e6d76252856af5ec992a72e74ac95847`，`package_digest` `d10937ea8208067751a1c299f4a506d43cf9d2dad7cd7063543b8b56b2181549` |
| 验证 | 107 个 Rust 测试通过（含模拟服务 A/B：绑定失效端口回退 8080 后旧目标请求头被拒绝、B 收不到 dummy-A；以及仅绑定身份变化时拒绝旧头）；内置 Agent `scripts/build_agent.py --check` 通过；新签名包经 OpenSSL Ed25519 公钥验签通过（摘要与官方算法一致） |
| 安全修复 | 自定义请求头与填写时的目标指纹（应用端口 + context-path + 绑定身份）绑定；目标变化时页面清空旧头并作废旧预览，插件拒绝 `headersTarget` 不符的 preview/invoke（`headers_stale`，fetch 前终止） |

### 0.3.10（对端身份验证 + 加密信封 + 绑定失效保护）

| 项目 | 值 |
| --- | --- |
| 源码提交 | `dbin-util/dbin-debug-tools` tag `v0.3.10` |
| 内置 Agent | `dbin-agent` 1.0.2，`assets/dbin-agent.jar` 113,262 字节，SHA-256 `ea3f075a5a4e68ae67cdfbc63946706c5941e1735cca9a45869943fa0ba941c1` |
| `dist/plugin.wasm` | 749,938 字节（约 732 KiB） |
| 签名包 | `dbin.debug-tools-0.3.10.oiplugin` **372,603 字节（363.9 KiB）**，SHA-256 `9dcc1a218e318608cd127aab179d4381741d9d520413155a1a7cd0616679606e`，`package_digest` `ad4648581dc834060e5fcb72cc5b944d7c7d40cd4df489047b2d515c9333203f` |
| 验证 | 97 个 Rust 测试通过；Agent 可复现构建 `--check` 通过；真实 JVM E2E（Python 与原生 Rust TCP 客户端双侧直连）通过；包签名经 OpenSSL Ed25519 公钥验签通过（digest 与官方 `package_digest` 一致） |

### 0.3.9（自研 mini-agent 大重构 + 强制会话令牌鉴权）

| 项 | 值 |
|---|---|
| 源码提交 | `dbin-util/dbin-debug-tools` tag `v0.3.9`（见 Release 对应 commit） |
| 内置 Agent | `dbin-agent` 1.0.1，`assets/dbin-agent.jar` 111,030 字节，SHA-256 `531af67bf9143fb3fe713d120808a042b6d03989a49505369c268938afd27d74` |
| 组件 wasm | `dist/plugin.wasm` 733,210 字节（716 KiB），0.3.8 为 18.58 MB |
| 签名包 | `dbin.debug-tools-0.3.9.oiplugin` **365,679 字节（357.1 KiB）**（0.3.8 为 16,496,096 字节 / 15.73 MiB） |
| 签名包 SHA-256 | `e66fd9e09f2dde8784f0a78dadd4e15c11530fe6c8da44465be5a8a22c376a64` |
| 验证 | Rust 96 单测通过；真实 JVM 鉴权与功能 E2E 通过（无/错令牌 401、非 `/api` 404、GET 405、坏 stdin 令牌拒绝启动、重挂载换令牌后旧令牌 401、有效 stop 不伤目标 JVM）；官方 `check` 通过；`build_agent.py --check` 字节级复现通过 |
| 修复内容 | 移除第三方 Arthas 运行时与 OGNL；自研 Agent 只监听 `127.0.0.1`、无 telnet、仅 `POST /api`、强制 256 位 Bearer 令牌鉴权（SHA-256 恒定时间比对，令牌经 stdin 传入、不进命令行参数/日志/webview），无版本检查/无外网下载；固定内置 jar 不接受工程配置 JAR |

### 0.3.8 / 0.3.7（历史安全修复版，均被后续评审要求继续修改）

- 0.3.7：移除 `arthasJar` 设置（commit `02d0ff0b`）；被指出 `arthas-boot` 未固定运行时会联网下载。
- 0.3.8：内嵌官方 Arthas 4.3.6 完整运行时并传 `--arthas-home`（commit `e624fde1`，签名包 `041fabd1...a61645d`）；被指出本地 HTTP/telnet 监听无鉴权且 `arthas.checkLatestVersion` 默认开启有外网版本检查 → 促成 0.3.9 自研 mini-agent 重构。

## 5. 排错

| 症状 | 处理 |
|---|---|
| `cargo: command not found` | `export PATH="$HOME/.cargo/bin:$PATH"` |
| cargo 拉 git 超时 | 使用 `--offline` 加 `patch."https://github.com/l0ng-ai/openidea".openidea-plugin.path=...` |
| `build_agent.py --check` 不一致 | Java 源码改了但没重建 jar，或改了源码导致 jar 哈希变了需同步 Rust 测试常量 |
| `openidea-plugin check` 不 ok | 确认 `[capabilities].required` 与 README 权限表一致、`publisher` 为 `dbin`、签名公钥与 `publishers/dbin.toml` 一致 |
| qemu 跑 `openidea-plugin` 参数报错 | 确认 `dummy0` 占位参数已加、`--out` 路径在 colima 可见路径内（仓库根目录下） |
| 推 GitHub 报 502 / HTTP2 framing | 改用 `api.github.com` REST 提交文件/更新分支/上传 Release 资产 |
