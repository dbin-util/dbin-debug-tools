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
export PATH="$HOME/.cargo/bin:$PATH"          # 让 cargo / openidea-plugin 能被找到
cd /Users/dbin/project/openSource/openidea-arthas-invoke
VERSION=$(grep -m1 '^version' plugin.toml | sed 's/.*"\(.*\)".*/\1/')   # 从 plugin.toml 读版本号
PKG="dbin.debug-tools-${VERSION}.oiplugin"
echo "version=$VERSION pkg=$PKG"
```

## 1. 安装 openidea-plugin（打包/校验/签名都靠它）

`cargo` 是 Rust 的官方构建工具和包管理器（含 `rustc` 编译器、`rustup` 版本管理器）。
`openidea-plugin` 本身是用 Rust 写的，官方发布了源码，所以用 `cargo install` 从源码编译安装即可：

```sh
cargo install --locked --git https://github.com/l0ng-ai/openidea ide-host --bin openidea-plugin --tag v0.1.63
```

- 产物：`~/.cargo/bin/openidea-plugin`（本机 arm64 原生二进制，之后不再依赖 Docker）
- 首次编译约 5–20 分钟，依赖与 `target/` 会占几 GB；装完可 `cargo clean` 或删 `~/.cargo/git`、`~/.cargo/registry` 里的缓存
- 如果提示 `cargo: command not found`，先 `export PATH="$HOME/.cargo/bin:$PATH"` 或 `source "$HOME/.cargo/env"`

验证：

```sh
openidea-plugin --help        # 列出 new/build/check/link/unlink/links/keygen/endorse/pack/index/merge
openidea-plugin check .       # 期望输出 ok
```

> 注意：子命令不支持 `--help`（会报 `error: unknown option --help`），参数看顶层 `--help`。
>
> 备用方案：官方另发了一个 Linux x86_64 静态包 `openidea-plugin-linux-x86_64.gz`，没装 Rust 时可在 x86_64 Linux 或 Docker 里跑它，子命令与本手册完全一致。

### Cargo 在本项目里的常用命令

| 目的 | 命令 |
|---|---|
| 看版本 | `cargo --version && rustc --version` |
| 编译插件 wasm（release） | `cargo build --release --target wasm32-wasip2`，产物 `target/wasm32-wasip2/release/dbin_debug_tools.wasm`，复制为 `dist/plugin.wasm` |
| 只做类型检查（快） | `cargo check --target wasm32-wasip2` |
| 格式化 / 静态检查 | `cargo fmt` / `cargo clippy --target wasm32-wasip2` |
| 清编译缓存 | `cargo clean` |
| 装 wasm 目标（若提示 target 未安装） | `rustup target add wasm32-wasip2` |

日常发版不用手动跑上面这些：`openidea-plugin build .` 已经封装了"编译到 `dist/plugin.wasm` + 校验"。

## 2. 发新版本：按顺序执行

### 2.1 改版本号与更新说明

1. `plugin.toml`：改 `version = "x.y.z"`，并把本次改动写到 `change-notes` 最前面（格式参考现有：`x.y.z — 改动…<br/>`）。
2. `Cargo.toml`：`version = "x.y.z"` 与上面保持一致。
3. 本地先 `openidea-plugin build . && openidea-plugin check .` 自测通过再继续。

### 2.2 构建 + 校验 + 签名打包

```sh
openidea-plugin build .                                            # 编译 dist/plugin.wasm 并校验
openidea-plugin check .                                            # 校验目录：期望 ok
openidea-plugin pack . --key allen.key --publisher dbin --out "$PKG"
openidea-plugin check "$PKG"                                       # 校验签名包：期望 ok
shasum -a 256 "$PKG" | tee /tmp/sha256.txt                         # 记下 SHA-256，下一步和注册表都要用
unzip -l "$PKG"                                                    # 确认包含 manifest、wasm、webview、README、LICENSE、SIGNATURE.json
```

`SIGNATURE.json` 里的公钥必须等于第 0 节的发布者公钥，否则说明 `--publisher` 或密钥用错了。

### 2.3 提交源码并打 tag（推到 GitHub）

本地 `origin` 是 Gitee；市场要求公开的 GitHub 仓库，所以推 GitHub 用显式 URL：

```sh
git status --short                                  # 确认没有 allen.key / *.oiplugin 混进暂存区
git add -A
git commit -m "release v${VERSION}"
git tag "v${VERSION}"
git push https://github.com/dbin-util/dbin-debug-tools.git HEAD:main
git push https://github.com/dbin-util/dbin-debug-tools.git "v${VERSION}"
```

> 凭据用本机 `~/.git-credentials` 里的 GitHub token（账号 `dbin1573`）。若不想把 tag 同时推到 Gitee，别用 `git push origin --tags`。

### 2.4 建 GitHub Release 并上传签名包

**方式一：网页（最省事）**

打开 https://github.com/dbin-util/dbin-debug-tools/releases/new ，Tag 选刚推的 `v${VERSION}`，标题填 `v${VERSION}`，正文写更新说明，把根目录的 `$PKG` 拖进附件区，点 Publish release。

**方式二：API（脚本化）**

```sh
export GH_TOKEN=<你的 GitHub PAT，带 repo 权限>
SHA=$(shasum -a 256 "$PKG" | awk '{print $1}')
REL_ID=$(curl -s -X POST \
  -H "Authorization: token $GH_TOKEN" -H "Accept: application/vnd.github+json" \
  https://api.github.com/repos/dbin-util/dbin-debug-tools/releases \
  -d "{\"tag_name\":\"v${VERSION}\",\"name\":\"v${VERSION}\",\"body\":\"release v${VERSION}\"}" \
  | python3 -c "import json,sys;print(json.load(sys.stdin)['id'])")
curl -s -X POST \
  -H "Authorization: token $GH_TOKEN" -H "Content-Type: application/octet-stream" \
  --data-binary @"$PKG" \
  "https://uploads.github.com/repos/dbin-util/dbin-debug-tools/releases/${REL_ID}/assets?name=${PKG}"
```

上传后回读校验一次：

```sh
curl -sL -H "Authorization: token $GH_TOKEN" -H "Accept: application/octet-stream" \
  "https://api.github.com/repos/dbin-util/dbin-debug-tools/releases/assets/<上一步返回的 asset id>" \
  | shasum -a 256
# 结果应等于 $SHA
```

市场 CI 从下面这个固定格式的地址下载包，务必确认能下到：

```
https://github.com/dbin-util/dbin-debug-tools/releases/download/v${VERSION}/${PKG}
```

### 2.5 向注册表提交 PR（更新版本条目）

**网页操作（推荐，最不容易出错）**

1. 先同步 fork：打开 https://github.com/dbin-util/openidea-plugins ，若顶部提示 "This branch is behind"，点 **Sync fork → Update branch**。
2. 打开 fork 里的插件文件：https://github.com/dbin-util/openidea-plugins/blob/main/plugins/dbin.debug-tools.toml ，点右上角铅笔图标 **Edit this file**。
3. 在 `[[versions]]` 列表**最前面**插入本次新版本块（旧版本保留，供旧版 IDE 使用）。改完后整个文件应形如：

```toml
repository = "https://github.com/dbin-util/dbin-debug-tools"
suggest = ["pom.xml", "build.gradle", "build.gradle.kts"]

[[versions]]
version = "x.y.z"
package = "https://github.com/dbin-util/dbin-debug-tools/releases/download/vx.y.z/dbin.debug-tools-x.y.z.oiplugin"
sha256 = "<2.2 步算出的 SHA-256>"

[[versions]]
version = "0.3.6"
package = "https://github.com/dbin-util/dbin-debug-tools/releases/download/v0.3.6/dbin.debug-tools-0.3.6.oiplugin"
sha256 = "63d3ffc1d5e7742217428dc6fde5dfab2e06663846dc8102797a792e4c1dab16"
```

4. 点 **Commit changes…**，选 **Create a new branch for this commit and start a pull request**，分支名填 `dbin-debug-tools-x.y.z`，点 **Propose changes**。
5. 在 Comparing changes 页面确认 `base repository: l0ng-ai/openidea-plugins`、`base: main`、`head repository: dbin-util/openidea-plugins`、`compare: dbin-debug-tools-x.y.z`，填标题和正文（见下方模板），点 **Create pull request**。

**命令行操作（等效）**

```sh
git clone https://github.com/dbin-util/openidea-plugins.git /tmp/openidea-plugins 2>/dev/null || git -C /tmp/openidea-plugins pull
cd /tmp/openidea-plugins
git checkout main && git pull
git checkout -b "dbin-debug-tools-${VERSION}"
# 编辑 plugins/dbin.debug-tools.toml，在 [[versions]] 最前面插入新版本块
git add plugins/dbin.debug-tools.toml
git commit -m "Update dbin.debug-tools to ${VERSION}"
git push -u origin "dbin-debug-tools-${VERSION}"
```

推送后终端会打印创建 PR 的链接；也可以直接打开 https://github.com/l0ng-ai/openidea-plugins/compare/main...dbin-util:dbin-debug-tools-${VERSION} 点 **Create pull request**。

**PR 正文模板**

```markdown
Update dbin.debug-tools to x.y.z

- Package: https://github.com/dbin-util/dbin-debug-tools/releases/download/vx.y.z/dbin.debug-tools-x.y.z.oiplugin
- SHA-256: `<sha256>`
- Source: https://github.com/dbin-util/dbin-debug-tools (tag vx.y.z, commit `<sha>`)

Changes:
- …
```

`publishers/dbin.toml` **不需要改**（发布者、owner、公钥都没变）：

```toml
name = "dbin"
owners = ["dbin1573"]
keys = ["iUmdnTUGfmOdTo/x4Pds3+exx+NUm4oYKIEO/6zH9xo="]
revoked-keys = []
```

> 0.3.6 那次是通过 GitHub API 完成的：fork → 从 main 建分支 `add-dbin-debug-tools` → 用 `PUT /repos/dbin-util/openidea-plugins/contents/...` 写 `publishers/dbin.toml` 和 `plugins/dbin.debug-tools.toml` → `POST /repos/l0ng-ai/openidea-plugins/pulls`（`head: "dbin-util:add-dbin-debug-tools"`, `base: "main"`），得到 PR #1118。

### 2.6 等待上线

1. PR 的 `registry` CI 会下载包、校验 SHA-256、运行 `openidea-plugin check`、用 `publishers/dbin.toml` 的公钥验签。
2. 维护者合并后，注册表发布 `index.json`；OpenIDEA 定时任务约 1 小时内合入市场 `plugins-index.json`。
3. 用户在 **Settings › Plugins › Marketplace** 看到并安装；插件设置菜单里 **Rescan Plugins** 可立即刷新。

## 3. 密钥管理

- 生成（只在首次或换密钥时）：

```sh
openidea-plugin keygen allen.key    # 打印 public key: <base64>
```

- 私钥只留在本机项目根目录，权限 `600`，**备份到密码管理器/离线介质**；`.gitignore` 已用 `*.key` 忽略它。
- 公钥只该出现在两处：注册表 `publishers/dbin.toml` 的 `keys`，以及签名包内的 `SIGNATURE.json`。
- 更换密钥（轮换）时：新公钥放进 `keys` 最前面，旧公钥移到 `revoked-keys`，并在注册表 PR 里附上旧密钥对新密钥的背书（`openidea-plugin endorse` / `index --previous-key` 生成），否则老用户不会自动信任新密钥。

## 4. 已知的本次记录

### 0.3.8（安全修复版：固定内置完整 Arthas 4.3.6 运行时）

| 项 | 值 |
|---|---|
| 源码提交 | `dbin-util/dbin-debug-tools` `main` → tag `v0.3.8` |
| 签名包 | `dbin.debug-tools-0.3.8.oiplugin`（15.7 MiB，`openidea-plugin check` 通过） |
| SHA-256 | `041fabd1abc87f9ff588cd104651db0c439f292730c1e60a817f3796aa61645d` |
| Release 资产 | https://github.com/dbin-util/dbin-debug-tools/releases/download/v0.3.8/dbin.debug-tools-0.3.8.oiplugin |
| 修复内容 | 针对 PR #1118 第二轮评审「Pin the Arthas runtime loaded during automatic binding」：内置官方 Maven Central `arthas-packaging-4.3.6-bin.zip` 的完整运行时（core/agent/spy/client 等，全部锁定 SHA-256）并嵌入签名组件；绑定时显式传 `--arthas-home <plugin_dir>/arthas-runtime-4.3.6` 与 `--target-ip 127.0.0.1`，跳过 `arthas-boot` 的远程版本查询与下载分支；core 分两片写入私有目录后用自带 `ExtractArthasCore`（源码在 `tools/`）校验固定 SHA-256 拼接。无外网访问、不读写 `~/.arthas`；109 个单测通过。 |
| 注册表 PR | https://github.com/l0ng-ai/openidea-plugins/pull/1118 （分支 `add-dbin-debug-tools` 位于 `dbin-util/openidea-plugins`） |

### 0.3.7（安全修复版，替代被要求修改的 0.3.6；后被第二轮评审要求固定运行时）

| 项 | 值 |
|---|---|
| 源码提交 | `dbin-util/dbin-debug-tools` `main` → 见 Release 页对应 tag `v0.3.7` |
| 签名包 | `dbin.debug-tools-0.3.7.oiplugin` |
| SHA-256 | `912180294c030d92df19c35244f45403cbcb97d37faf8fa6132123520716f454` |
| Release 资产 | https://github.com/dbin-util/dbin-debug-tools/releases/download/v0.3.7/dbin.debug-tools-0.3.7.oiplugin |
| 修复内容 | 移除 `arthasJar` 设置，启动器固定为内置 Arthas 4.3.6（不再允许工程配置指定可执行 JAR） |
| 注册表 PR | https://github.com/l0ng-ai/openidea-plugins/pull/1118 （分支 `add-dbin-debug-tools` 位于 `dbin-util/openidea-plugins`） |

### 0.3.6 / 0.3.7（已废弃：被安全审查要求修改）

- 0.3.6 被拒原因：`arthasJar` 设置按工程解析，不可信工程可替换插件执行的 JAR。
- 0.3.7 被拒原因：挂载时未固定 Arthas 运行时，`arthas-boot` 在本地无缓存时会联网查询并下载运行时。
- 旧版本的 Release 与源码保留在历史上，注册表条目只列最新的 0.3.8。

## 5. 排错

| 症状 | 处理 |
|---|---|
| `cargo: command not found` | `export PATH="$HOME/.cargo/bin:$PATH"` 或 `source "$HOME/.cargo/env"` |
| `error: unknown option --help` | 子命令没有 `--help`，看顶层 `openidea-plugin --help` |
| `openidea-plugin check` 不 ok | 按输出逐项修：id 要带发布者前缀（`dbin.debug-tools`）、`categories` 合法、图标/README/LICENSE 存在、`[capabilities]` 的 `required` 与 README 说明对应 |
| 编译 wasm 报 target 缺失 | `rustup target add wasm32-wasip2` |
| `pack` 报签名/publisher 错误 | `--publisher` 必须是 `dbin`，`--key` 指向 `allen.key`，且其公钥与 `publishers/dbin.toml` 一致 |
| PR CI 一直 queued | 仓库对首次贡献者需要维护者手动批准工作流，等维护者操作；PR 可先保持 open |
| `git push` GitHub 被拒 | 确认用的是 `dbin1573` 的凭据（`~/.git-credentials`），推送地址写全 `https://github.com/dbin-util/dbin-debug-tools.git` |
