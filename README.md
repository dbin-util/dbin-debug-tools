# dbin-debug-tools for OpenIDEA

在编辑器里直接调用你正在读的方法——插件把**随签名包内置的自研轻量 Agent（`dbin-agent`）**挂载到当前工程的 JVM，然后在侧边面板里填一段 JSON 参数，点「调用」。编辑器行号列（IDEA 折叠箭头旁）的每个方法声明行都有可点击的调用按钮（`gutter-actions` 的 `run` 图标），点击后打开面板、选中该方法并填入参数模板；也可通过方法行右键 **Invoke This Method…** 定位并调用。

- **进程内调用** Tab（`tab = "jvm"`，默认）：列出类里所有可调用的 public 方法——包括 Controller 里的 Spring 映射方法——通过内置 Agent 在目标 JVM 进程内直接调用（结构化 JSON 参数，不拼接 OGNL 或其它脚本），把返回值带回面板；可按次勾选「Trace 本次调用」，采集最终目标方法内同步调用点的耗时树。
- **HTTP 调用** Tab（`tab = "http"`，可选，仅 Spring MVC 映射）：按声明的映射向 `127.0.0.1` 上的目标应用发出真实的 HTTP 请求；GET 路径模板里的 `{id}` 会自动从 JSON 中识别成路径参数。可添加自定义请求头（如同名覆盖 `@RequestHeader` 或 `Content-Type`）；请求头与实际目标（端口 + context-path + 绑定身份）绑定，目标变化时自动清空旧头并使旧预览失效。

两个 Tab 各自维护选中的方法、参数 JSON、预览和响应，切换时不会互相覆盖。自动匹配不到、或者同时匹配到多个进程时，可以在「目标进程」卡片里点击进程，或直接**手动输入 PID 绑定**。「调用」按钮固定在面板最下方。

**自研 Agent 与包体积**：0.3.9 彻底移除了第三方 Arthas 运行时（`arthas-core.jar` / `arthas-boot.jar` / `arthas-agent.jar` / `arthas-spy.jar` / `arthas-client.jar` 等合计约 17.8 MB）。当前 `dbin-agent.jar` 为 **311,945 字节（约 304.6 KiB）**，加入固定版本、私有包名重定位的 ASM 与 bootstrap TraceSpy，实现按次调用点 Trace；仍不内置完整 Arthas 运行时。Agent 源码完全可读且可字节级复现构建，挂载、探测、调用和 Trace 全程**不需要任何外网下载，也绝不主动访问外网**。

## 内置 Agent（dbin-agent 1.1.0）

`assets/dbin-agent.jar` 在编译时通过 `include_bytes!` 嵌入 `dist/plugin.wasm`，绑定时释放到插件私有数据目录（`fs.plugin_dir()`，无需额外文件系统权限），执行 `java -jar <私有目录>/dbin-agent-1.1.0.jar <pid> <httpPort>` 通过 JDK Attach API 挂载。

启动器兼容 PATH 中 JDK 8 及以上版本：JDK 8 的 Attach API 位于 `lib/tools.jar`（`java -jar` 默认不在类路径上），启动器会自动定位并加载；PATH 中 java 与目标 JVM 的 JDK 版本不同时（如用 JDK 17/21 启动器挂载 JDK 8![](<make app>) 目标），两代 JDK 的 attach 返回码格式差异会让原生客户端在 Agent 已成功加载后误报 `AgentLoadException: 0` / `Non-numeric value found - int expected`，启动器会改用本次会话令牌完成零秘密 challenge 证明，确认 Agent 确实已在目标 PID 的本次端口监听后才判定挂载成功，否则保留原始错误。

### 组成与第三方代码说明

Jar 大小固定为 **311,945**，SHA-256 为 **`1a4570833e6ff619b2dfb9dfc29c4fb7154c3c76d098aae8993ded687bd4e963`**（Rust 单测与构建脚本双重锁定）：

| 内容 | 来源与用途 |
| --- | --- |
| `io.github.dbin.agent.AgentEntry` | 自研：外部启动器（读取 stdin 令牌、JDK Attach `loadAgent`）与进程内入口（`agentmain`） |
| `io.github.dbin.agent.AgentServer` | 自研：仅绑定 `127.0.0.1` 的 HTTP 服务（仅 `/api`），零秘密挑战应答证明 + 加密信封鉴权、超时控制 |
| `io.github.dbin.agent.Invoker` | 自研：实例查找（VmTool / Spring 容器）、反射参数转换、重载选择、Jackson 桥接与返回值序列化 |
| `io.github.dbin.agent.TraceEngine`、`TraceBootstrap` | 自研：精确增强最终选中的方法、记录同步调用点、限制节点数与时长，并在调用结束后恢复字节码 |
| `trace/trace-spy.jar` | 自研 bootstrap Spy：让任意业务 ClassLoader 的增强代码都能安全回调 Agent；回调异常会被隔离，不改变业务控制流 |
| `io.github.dbin.agent.Json` | 自研：无第三方依赖的 JSON 解析/序列化器（避免把 JSON 库 fat jar 塞进目标 JVM） |
| `io/dbin/trace/asm/**` | ASM 9.7.1（BSD-3-Clause）：构建时校验固定 SHA-256 并从 `org.objectweb.asm` 等长重定位，避免与目标应用自己的 ASM 冲突 |
| `arthas/VmTool.java`、`VmToolMXBean.java` | 上游 Arthas 4.3.6 官方源码（Apache-2.0，保留原版权头）：仅用于 `getInstances` 枚举存活实例（JVMTI） |
| `native/libArthasJniLibrary*`（4 个平台小库） | 来自官方 `arthas-packaging-4.3.6-bin.zip` 的 VmTool JNI 小库（macOS dylib、Linux x64/aarch64 so、Windows x64 dll），单独提取、SHA-256 锁定，运行时按需解压到临时文件并 `System.load` |
| `META-INF/LICENSE-APACHE-2.0`、`META-INF/NOTICE-ARTHAS`、`META-INF/LICENSE-ASM` | Arthas/VmTool 与 ASM 的许可证、NOTICE，随 jar 分发并保留在仓库 `tools/agent/licenses/` |

Spring 容器访问**全部通过接口反射**完成（`ApplicationContext`、`Environment`、`AutowireCapableBeanFactory`），适配 Spring Boot fat jar 的 `LaunchedURLClassLoader` 和自定义上下文类加载器。Trace 使用重定位后的 ASM 9.7.1；manifest 保持 `Can-Redefine-Classes: false`，仅开启 `Can-Retransform-Classes: true`，且只有用户按次开启 Trace 时才临时重转换最终选中的目标类。

### 可复现构建与校验

构建脚本 `scripts/build_agent.py` 使用 `javac --release 8 -encoding UTF-8` 编译 Agent 与独立 bootstrap Spy，构建前强制核对 4 个原生小库和 ASM 9.7.1 JAR 的固定 SHA-256；外层 Agent JAR 与嵌套 Spy JAR 的条目均按名称排序，并固定时间戳 `1980-01-01`、压缩级别和权限，因此同一源码重建出的 jar **逐字节一致**。原生库也可通过 `--from-zip` 从官方 zip 刷新并校验。

```sh
# 校验已提交 jar 与当前 Java 源码重建结果字节一致
python3 scripts/build_agent.py --check

# 从 tools/agent/src 重新构建 assets/dbin-agent.jar
python3 scripts/build_agent.py

# 可选：从官方 Maven Central zip 重新提取并校验原生小库后再构建
curl -fLO https://repo1.maven.org/maven2/com/taobao/arthas/arthas-packaging/4.3.6/arthas-packaging-4.3.6-bin.zip
python3 scripts/build_agent.py --from-zip arthas-packaging-4.3.6-bin.zip
```

官方 `arthas-packaging-4.3.6-bin.zip` 的固定 SHA-256 为 `5b115d84a740073d61d456c950a357c60513ffb527df1a73e4f838627c653b97`（仅构建期离线提取 4 个原生小库使用，运行期不下载、不读取该 zip）。

### 自研调用点 Trace

「Trace 本次调用」是自研的调用点追踪能力，功能语义类似 Arthas `trace`，但不会启动 Arthas runtime、telnet 或第二个 HTTP listener。开关默认关闭，只在 JVM Tab 显示；开启后，Trace 配置随现有加密信封发给 Agent，Agent 精确定位最终选中的方法描述符，临时增强该方法，执行一次业务调用后立即移除 transformer 并重转换目标类恢复字节码。业务返回值与 Trace 结果分开返回；增强不可用、类不可重转换或已有另一个 Trace 时，本次会降级为普通调用并单独展示 Trace 失败原因。

第一版边界：

- 只采集最终目标方法字节码中的同步方法调用点，不跨线程传播到线程池、异步任务或 Reactor 流。
- 构造器调用和 `invokedynamic` 暂不增强；JDK 动态代理、接口/抽象方法、native 方法会降级为普通调用。
- 同一 JVM 同时只允许一个 Trace；默认最多记录 300 个节点，页面默认过滤低于 100 微秒的调用点。
- watchdog 到期会停采并恢复增强，但 Java 无法安全强杀忽略中断的业务方法；此时目标方法可能仍在运行。

## 安全模型（对齐市场评审要求）

本插件处理的核心风险是：自动绑定会在打开面板时触发，且要在目标 JVM 中开启一个能调用方法的入口。0.3.10 针对评审提出的每一项做了明确收敛：

1. **可执行 JAR 不来自工程设置（对应评审「Keep executable JAR selection out of project settings」）**
   - 不提供 `arthasJar` 或任何自定义 JAR 路径设置（即使工程级配置里写了 `arthasJar` 也会被忽略）。
   - 启动器始终是 wasm 内嵌、释放到插件私有目录 `fs.plugin_dir()` 的 `dbin-agent-<version>.jar`。工程配置永远无法选择要执行的代码。

2. **运行期固定且无外网下载、无外网版本检查（对应「Pin the runtime」与「Disable outbound version check」）**
   - 运行时就是内嵌在已签名 wasm 中的固定 `dbin-agent.jar`，释放时不需要分片或外部拼接工具，没有 `arthas-boot`、没有 `~/.arthas` 查找或下载逻辑。
   - Agent 代码里**没有任何外网 HTTP 客户端或版本检查逻辑**，不会连接 `arthas.aliyun.com` 或任何远程地址。除绑定时的 JDK Attach 和 `127.0.0.1` 回环通信外，插件只在你主动使用「HTTP 调用」Tab 时访问 `127.0.0.1` 上的目标应用端口。

3. **只监听回环、无 telnet、最小端点、强制令牌鉴权，且令牌不出现在命令行参数与日志中（对应「Require authentication for the local listeners」）**
   - **禁用未使用的监听器**：Agent **不开启 telnet**（已移除 `telnetPort` 设置），只监听 HTTP，且 socket 明确绑定 `InetAddress.getByName("127.0.0.1")`。
   - **最小化端点**：`HttpServer` 只注册 `/api` 一个 context，其它路径由 JDK 直接返回 **404**；非 `POST` 请求返回 **405**。
   - **每次绑定独立的强随机令牌**：插件侧生成 256 位随机令牌（64 个十六进制字符，源自 WASI `random_get` 操作系统 CSPRNG）。同一目标进程重新挂载时会先停掉旧服务并以新令牌启动，旧令牌立即失效。
   - **令牌不进命令行参数**：启动命令行参数只有 4 个（`-jar <jar> <pid> <port>`）。令牌通过 `run_process` 的 **stdin** 传给 `java -jar`，再由启动器通过 JVM Attach API 的 `loadAgent(jarPath, "<port> <token>")` 进程内参数传给目标 JVM——不出现在 `java` 或目标 JVM 的 OS 进程命令行中（`ps`、`jps -lvm` 均看不到），启动器和 Agent 的 stdout/stderr/异常消息也从不打印令牌。
   - **所有请求强制鉴权（含 `version` 与 `stop`）**：不接受明文 `Authorization: Bearer` 头，所有业务请求都必须是带 HMAC-SHA256 的加密信封（见下节）。Agent 内存中只保留令牌的 SHA-256，用 `MessageDigest.isEqual` 做恒定时间比较；未封装或 MAC 错误的请求一律返回 **HTTP 401**，响应体仅含 `{"state":"FAILED","code":"unauthorized","agent":"dbin-agent"}`，不泄露任何 JVM 或业务信息。
   - **令牌不离开插件内存**：令牌只保存在 Rust 插件内存的窗口状态里，**不会下发给 iframe 面板页面**（`bound_json` 不含 `token`），也不会写入工程目录。
   - **自定义请求头绑定实际目标**：页面的「请求头」只对填写时的目标有效（`headersTarget = v1|port=<端口>|ctx=<context-path>|bind=<绑定身份>`，其中 `bound.id` 是由 PID、Agent 端口与会话令牌派生的不可逆短指纹）；应用端口、context-path 或绑定身份（解绑/失效/重新挂载）变化时，前端立即清空旧请求头、作废旧预览并提示重新添加，插件端也拒绝 `headersTarget` 与当前目标不一致的 `preview` / `invoke`（返回 `code: "headers_stale"`，`invoke` 在 `host::fetch` 之前终止）。因此原应用 A 退出、刷新后端口回退到 8080 时，A 的 `Authorization` 令牌不会被发给占用 8080 的其它本地服务。
   - **不抢占无令牌的会话**：其它窗口或外部启动的 Agent 会话（本插件没有它们的令牌）会被识别并跳过（顺延到下一个空闲端口），插件绝不会尝试停止它们或向它们发送业务请求。解绑只对本插件挂载且持有有效令牌的会话发送 `stop`，`stop` 只关闭 Agent 的 HTTP 服务并释放端口，**不会结束目标 JVM**。

4. **发送敏感数据前先验证对端身份，且业务数据与令牌全程密文传输（对应「Authenticate the agent before sending JVM invocation data」）**
   - **威胁场景**：原目标 JVM 退出后，保存的回环端口被本机另一个服务抢占。若客户端直接向该端口发送方法名、参数和会话令牌，数据就会泄露给抢占者；而宿主 `HttpRequest` 只暴露普通 HTTP 请求/响应、不支持固定自签 TLS 证书链，因此我们在应用层做端到端认证与加密。
   - **密钥派生（绑定到可信 attach 通道）**：会话令牌只经 `stdin` → `loadAgent` 进程内参数传给目标 JVM。双方各自计算 `keySeed = SHA-256(token)`（服务端只存此哈希），再按域分离标签用 `SHA-256(label || keySeed)` 派生出服务端证明密钥 `kSrv`、消息认证密钥 `kMac` 与加密密钥 `kEnc`。
   - **发送业务数据前的挑战应答（`action: "challenge"`）**：客户端每次业务请求前先生成 128 位随机 `nonce`，发送**不含任何令牌、鉴权头、方法名或参数**的 `{"action":"challenge","nonce":"..."}`。真实 Agent 返回自身 `pid` 与 `proof = HMAC-SHA256(kSrv, "server\n<pid>\n<nonce>")`。客户端用恒定时间比较校验 `proof`，并核对 `pid` 等于当前绑定的目标 PID。任何拿不到会话密钥的端口抢占者都无法伪造这个证明——证明不通过时客户端**立即中止，绝不发送后续业务请求**。
   - **加密信封与防重放（`sealed: true`）**：类名、方法名、原始参数、`token` 与目标 `pid` 全部封装进密文（`kEnc` + `nonce` 的 SHA-256 计数器密钥流 XOR，消息完整性由 `HMAC-SHA256(kMac, "req\n<nonce>\n<data>")` 保证）。Agent 解密后还会在内层再次核对 `SHA-256(token)` 与自身 `pid`。响应同样用新的服务端随机 nonce 加密，其 MAC 额外绑定客户端请求的 nonce，防止抢占者重放旧响应或伪造结果。**即使抢占发生在挑战之后、发送之前，新占用者也只能看到纯十六进制密文，拿不到也改不了任何业务数据或令牌。**
   - **对端不符或断连即视为绑定失效**：挑战连接失败/超时、HTTP 非 200、证明或 PID 不匹配、业务信封返回 401、响应格式异常或响应 MAC 不符、发送阶段连接中断——一律返回带 `code: "binding_expired"` 的失败结果，**立即清除插件内该窗口的 `bound` 并同步 `bound: null` 到面板**，要求用户重新绑定挂载后才能再次调用，绝不自动把参数重发到另一条未验证的连接。唯一例外是业务执行超时（常见于停在调试断点，原 Agent 会话仍健康），保留绑定并提示 Resume 后重试。

5. **只执行结构化方法调用，不执行脚本**
   - 进程内接口只接受 JSON：`className`、`beanName`、`method`、`isStatic`、`args`（原始 JSON 值数组）、`useJackson`、`timeoutMs`。类名与方法名在插件侧还有字符白名单校验，PID 只接受纯数字。
   - 没有 OGNL 引擎、没有脚本字符串拼接，不存在 OGNL 表达式注入面。目标方法自身抛出的业务异常立即返回失败，绝不会为了“试别的实例”而重复执行业务副作用。

## 怎么用

1. `dbin-debug-tools › Open Invoke Panel`（工具菜单，或 `⌘⌥I` / `Ctrl+Alt+I`）打开右侧面板。
2. 打开任意一个 Java 文件，把光标放在方法里，右键 **Invoke This Method…**（或点行号列 `run` 图标）——面板会定位到该方法并切到 **进程内调用** Tab（Controller 映射方法也一样，不会自动走 HTTP）；也可以在「方法」下拉框里切换。
3. 面板顶部「目标进程」列出 `jps -lvm` 看到的所有 JVM；打开面板时会自动扫描并尝试绑定当前工程对应的那个 JVM。点击某个进程即绑定；如果自动绑定失败或进程不在列表里，在卡片底部「手动绑定」输入 PID 后按回车或点「绑定」即可。
4. 两个 Tab：
   - **进程内调用**：列出所有可调用的 public 方法（含接口方法、Controller 映射方法），带 `JVM · static` / `JVM · 实例方法` 标记。
   - **HTTP 调用**：只列出 Spring 映射方法，带 HTTP 方法和路径标签。
5. 选中方法时会按方法签名把参数模板自动填入「参数 JSON」，点「重置模板」可恢复。
6. **「调用预览」/「请求预览」卡片**固定在内容最底部、默认折叠，点击标题行展开/收起（每个 Tab 各自记忆），预览有误时折叠行会提示。
7. 点底部固定栏的「调用」/「发送 HTTP 请求」（或在 JSON 输入框按 `⌘/Ctrl+Enter`）。按钮被禁用时按钮上方会直接说明原因；遇到无法进程内构造的框架注入参数时，若是 Spring 接口会给出「改用 HTTP 调用」一键切换。

### HTTP 调用参数规则

| 位置 | 识别方式 | JSON 里的处理 |
| --- | --- | --- |
| 路径参数 | 路径模板 `{userId}` / `{regexp1:[a-z-]+}`，以及 `@PathVariable` | 按名字取值、RFC 3986 编码填入路径；缺失或非标量报错 |
| 查询参数 | `@RequestParam` 或未注解的简单类型参数 | 标量直接编码；`required=false` 可省略，`defaultValue` 在缺失时生效 |
| 请求头 | `@RequestHeader` | 作为 HTTP 头发出 |
| 自定义请求头 | 面板「请求头」里的 `名称 / 值` 行 | 同名（忽略大小写）覆盖声明值；仅对填写时的目标（端口 + context-path + 绑定身份）有效，目标变化即清空并拒绝复用 |
| 请求体 | `@RequestBody` | 扣除路径变量和 header 后剩余字段组成 JSON body（无 `@RequestBody` 时剩余字段进 query） |

### 面板折叠与重绑校验

- 绑定成功后「目标进程」折叠为一行（PID、应用名、「已挂载/手动」徽标、「切换进程」「解绑」），顶部徽标显示 `PID <pid> · :<agentHttpPort>`。
- 点「切换进程」展开进程列表时，插件会向后端发送 `rebind` 校验当前绑定：要求目标端口上的 Agent **仍认可本窗口的令牌**且归属 PID 与绑定一致；若失效（进程退出、Agent 被停、端口被其它会话抢占等），自动重新挂载同一 PID 并换发新令牌，结果只在页面底部提示条显示（不弹 IDE 通知）。
- 「方法」卡片固定在 Tab 下方，下拉框下的「方法签名与参数」默认折叠；「参数 JSON」「响应」默认展开可折叠（新响应自动展开响应）。进程内调用的原始返回与调用目标折叠在响应卡片底部的「调用详情」里，默认收起。

### 自动绑定规则

面板打开、点击刷新或执行 `Bind Project JVM (auto-detect)` 时，插件先从当前工程推断身份，再与 `jps -lvm` 的输出逐项打分：

| 信号 | 来源 | 分数 |
| --- | --- | --- |
| 主类全名 | 项目里含 `static void main(` 的源文件（优先 `*Application.java`、`App.java`、`Main.java`，兼容 `pom.xml` `start-class`、`*Server`/`*Main`/`*Starter`） | 100 |
| 工程根目录出现在启动参数里 | `jps -lvm` 的 arguments | 90 |
| jar 名包含构建名 | `pom.xml` 的 `<artifactId>` / `settings.gradle(.kts)` 的 `rootProject.name` / 目录名 | 80 |
| 主类在工程包名前缀下 | `package` 声明 | 60 |
| 主类简单名与工程名相同 | 工程名 | 55 |

命中任一信号（得分 ≥ 50）才成为候选；只有候选唯一、或最高分严格高于第二名时才自动绑定。`jps` 输出里的 `Jps`、`arthas-boot` 和 `dbin-agent` 自身辅助进程会被过滤掉。自动绑定失败后下次刷新会重试同一 PID；主动解绑后不会立刻再次自动绑回。手动绑定接受任意纯数字 PID（即使 `jps` 不可用）。

**多窗口分别绑定**：插件绑定状态按窗口工程根目录隔离。两个窗口打开不同工程时各自绑定自己的 JVM；Agent 令牌按会话独立，端口被另一窗口的有效绑定或其它 Agent 会话占用时自动顺延（如 `8563` → `8564`）。同一工程的多个窗口共享同一份绑定。

### 进程内参数转换与实例查找

- 工程 POJO / record 参数：插件从源码解析字段预填 JSON 模板（按 `import` 与同包规则解析，嵌套深度最多 3 层）；调用时把原始 JSON 对象放进 `args` 发给 Agent，**Agent 在目标 JVM 内根据 `Method.getGenericParameterTypes()` 的真实类型转换**——支持基本类型/包装类、`String`、`char`、`BigDecimal`/`BigInteger`、`UUID`、`Date`/`LocalDate`/`LocalDateTime`/`LocalTime`/`Instant`/`Duration`、枚举（按常量名或序号）、泛型 `List`/`Set`/`Map`（含非 String 键转换）、数组、POJO、record。应用 classpath 有 Jackson 时优先用 Jackson（自动注册 `findModules` 模块），没有 Jackson 时用内置反射字段/setter/构造器绑定器。依赖 jar 里没有源码的 POJO 也可直接传 JSON 给 Agent 转换。
- 重载方法：Agent 按候选重载的参数类型与 JSON 值匹配度打分排序；参数转换失败才尝试下一个重载，一旦调用进入目标方法并抛出业务异常立即终止返回（`InterruptedException` 恢复中断标记并报告中断）。
- 框架注入参数（`HttpServletRequest`/`HttpServletResponse`/`HttpSession`/`Model`/`BindingResult`/`Principal`/`Authentication`/`Locale`/`MultipartFile`/`Pageable`/`Sort` 等）：非 `null` 值在预览阶段直接提示填 `null` 或改用 HTTP Tab。
- 实例获取顺序（非静态方法）：
  1. **VmTool 存活实例**：通过 Spring 上下文类加载器 / TCCL / `Instrumentation.getAllLoadedClasses` 定位 `Class`，取第一个存活实例调用（`via` 省略）。
  2. **Spring `ApplicationContext` 按 bean 名 / 按类型 `getBean`**（通过 VmTool 枚举最多 5 个上下文，优先 Web 上下文）：`via: "springBean"`。
  3. **Spring `AutowireCapableBeanFactory.createBean`**（带依赖注入，优先 Web 上下文）或默认构造 `newInstance`：`via: "newInstance"`。

### 返回值展示与超时

- 返回值 `null` 转为空串，`String`/`Character`/`Number`/`Boolean` 原样返回文本；其它对象在 Jackson 可用时由目标应用的 `ObjectMapper`（带 `findModules` 模块）序列化为 JSON，无 Jackson 时用内置有环检测的字段序列化器。结果能解析成 JSON 对象/数组时在面板缩进展示并标注 JSON。
- 每次「进程内调用」同时受两层超时保护：服务端 Agent 的 `timeoutMs`（客户端超时减去 1.5 秒余量，最低 500ms）到期后返回 `code: "timeout"` 并 `future.cancel(true)` 中断工作线程；客户端 HTTP 请求超时取完整「调用超时时间」。超时（常见于停在调试断点）会提示在 IDE 中 Resume 后重试或调大 `invokeTimeoutSec`。

## 权限（Capabilities）

`plugin.toml` 的 `[capabilities].required` 声明以下 5 项（安装时会列出）：

| 能力 | 风险级别 | 用途 |
| --- | --- | --- |
| `editor.read` | Low | 读取当前编辑器文本与光标行号，识别类、方法、映射和行号列按钮位置；不修改编辑器 |
| `project.read` | Low | 读取工程内 `pom.xml` / `application*.yml` / 源码文件，推断主类、包名、端口、context-path 与 POJO 模板字段 |
| `process:jps` | High | 执行 `jps -lvm` 列出本机 JVM 供选择与打分 |
| `process:java` | High | 仅执行 `java -jar <插件私有目录>/dbin-agent-<version>.jar <pid> <httpPort>`（通过 JDK Attach API 挂载内置自研 Agent；令牌经 stdin 传入）。除此之外不运行其它 Java 命令 |
| `net:127.0.0.1` | Medium | 访问 `http://127.0.0.1:<agentPort>/api`（挑战应答与加密信封 Agent 请求）以及「HTTP 调用」Tab 发往 `127.0.0.1` 目标应用的请求 |

磁盘写入仅限插件私有数据目录（API `fs.plugin_dir()`，无需 `fs.*` 能力）：释放内置 `dbin-agent-<version>.jar`；Agent 在目标 JVM 内按需把原生小库解压到系统临时目录并标记 `deleteOnExit`。不读取也不写入 `~/.arthas`。

## 设置

`Settings › Plugins › dbin-debug-tools`（`settings.schema.json`，标题、分组与说明均为中文）：

| 设置 | 默认 | 说明 |
| --- | --- | --- |
| `autoBind` | `true` | 打开面板/刷新时是否自动绑定当前工程的 JVM（失败后可手动输入 PID 绑定） |
| `httpPort` | `8563` | 内置 Agent HTTP 端口（只监听 `127.0.0.1`，仅 `POST /api`，需挑战证明与加密信封；被其它窗口或外部 Agent 会话占用时自动顺延，如 8564） |
| `appPort` | `0` | 应用 HTTP 端口覆盖；`0` 表示自动识别：运行期经 Agent 读 Spring `local.server.port` / `server.port`（含随机端口）→ `-Dserver.port=` → 项目配置文件（支持 `bootstrap` active profile、Boot 1.x `context-path`、`${PORT:8080}` 占位）→ 8080 |
| `invokeTimeoutSec` | `300` | 调用超时时间（秒，5–3600），同时作用于进程内 Agent 调用与 HTTP 请求；停在断点时请 Resume 或调大此值 |

`telnetPort` 与 `arthasJar` 设置均已移除。context-path 优先取运行期 Agent 从 Spring Environment 读到的 `server.servlet.context-path` / `server.context-path`，其次 JVM 参数，最后静态工程配置。

## 设计与目录结构

```
webview/index.html      ←→  src/lib.rs (Plugin / Views / LanguageFeatures)
  + style.css + app.js        消息路由、命令与 gutter 动作、页面内联渲染（render）
                                 ├─ src/state.rs      设置、Bound/WindowState（含仅存内存的 token）、端口与 context-path 默认值
                                 ├─ src/binding/      【功能】进程绑定：jps 扫描、自动绑定、令牌生成与释放、端口分配、重绑校验
                                 │    └─ mod.rs
                                 ├─ src/invoke/       【功能】方法调用：面板请求处理 + 参数 JSON → HTTP / 结构化进程内调用
                                 │    ├─ mod.rs       Built / HttpCall / JvmCall，build_for
                                 │    ├─ handler.rs   方法目录、POJO/枚举模板字段解析、预览与调用执行
                                 │    ├─ http.rs      路径变量、header/query/body、curl
                                 │    ├─ jvm.rs       进程内请求参数取值与框架类型校验（不拼脚本）
                                 │    └─ tests.rs     调用构造测试
                                 ├─ src/analysis/     【功能】源码与工程解析
                                 │    ├─ java.rs      Java 词法 + 轻量解析：类、注解、方法、参数类型
                                 │    ├─ spring.rs    映射注解 → Endpoint，参数归类，JSON 模板
                                 │    └─ project.rs   pom/gradle 名称、主类、端口、context-path
                                 └─ src/agent/        【功能】与内置 Agent 交互：jps 解析打分、stdin 令牌 attach、挑战应答验证与加密信封 API（crypto.rs 纯 std 实现 SHA-256/HMAC/信封）
                                      └─ mod.rs

tools/agent/                 自研 Agent 完整 Java 源码（src/io/github/dbin/agent）+ 上游 VmTool 源码（src/arthas）+ 原生小库与许可证
scripts/build_agent.py       可复现构建与校验 dbin-agent.jar（固定时间戳/排序/压缩参数，锁定原生库 SHA-256）
scripts/pack.py              生成未签名 .oiplugin（只含清单引用文件、webview 目录、settings schema、README、LICENSE）
```

**为什么逻辑放在 Rust + 内置 Java Agent**：OpenIDEA 视图页面运行在沙箱 iframe 里，网络与 IDE 操作全部由 Rust 侧通过宿主能力完成；进程内的反射、类加载、Spring 容器和对象转换在目标 JVM 内用 Java 做最直接可靠。页面与插件通过 `openidea.postMessage` / `onMessage` 交换 JSON：

| 方向 | `type` | 说明 |
| --- | --- | --- |
| 页面 → 插件 | `refresh` / `ready` | 取当前文件的 `catalog`（方法列表、项目信息、绑定状态、设置） |
| 页面 → 插件 | `targets` | 重新 `jps` 扫描并校验当前绑定，必要时自动绑定，回 `targets` |
| 页面 → 插件 | `bind` / `unbind` / `rebind` | 绑定指定 PID（可带 `manual: true`）/ 解绑并 `stop` Agent / 校验会话并在失效时重绑 |
| 页面 → 插件 | `preview` | 只构造不发送（`tab` 为 `"jvm"` 或 `"http"`），回 `preview`（`url`/`curl` 或 `command`/`target`/`consumed`） |
| 页面 → 插件 | `invoke` | 真正执行，回 `result`（回显 `tab`/`methodId`；`value` 为 Agent 返回文本，`display` 为美化后文本，`json: true` 表示已格式化 JSON，可带 `via` 实例来源） |
| 插件 → 页面 | `catalog` / `targets` / `bound` / `preview` / `result` | 页面按 `type` 更新对应区域；无法识别的消息直接忽略 |

`src/tests.rs` 使用 SDK 的 `MockHost` 驱动 `handle` / `run_command` / `gutter_actions` / `render`，覆盖方法解析与模板、HTTP 构造、结构化进程内调用参数、令牌鉴权请求头与 stdin 透传、令牌不进 `bound_json`/URL/body、忽略 `arthasJar` 工程设置、Agent jar 固定 SHA-256 与源码版本同步、多窗口端口隔离与外部 Agent 端口避让不停止、绑定失效重换令牌、业务异常不重试、超时断点提示等。仓库源码还在真实 JVM 上做过端到端验证（普通 JVM 无 Jackson 与 Spring 上下文带 Jackson 两种进程、401/404/405/停止鉴权、重新挂载令牌轮换后旧令牌立即 401、业务异常透传与超时中断）。

## 构建、测试与打包

需要 Rust（edition 2024）与 `wasm32-wasip2` 目标；复现 Agent jar 另需 JDK 9+ 的 `javac`（产物仍为 Java 8 字节码）和 Python 3：

```sh
rustup target add wasm32-wasip2
python3 scripts/build_agent.py --check
python3 scripts/test_trace_e2e.py             # attach 真实 JVM，验证 Trace 调用点与调用后字节码恢复
cargo test                                   # 107 个 Rust 单元测试（MockHost）
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/dbin_debug_tools.wasm dist/plugin.wasm
openidea-plugin check .
openidea-plugin link                         # 链接进本地 IDE，Settings › Plugins › Reload 生效
```

若本机拉取 GitHub git 依赖较慢，但已有 `openidea` SDK 源码 checkout，可离线测试与编译（gutter-actions 使用 v0.1.63 SDK 源码）：

```sh
PATCH='patch."https://github.com/l0ng-ai/openidea".openidea-plugin.path="/path/to/openidea/sdk/rust/openidea-plugin"'
cargo test --offline --config "$PATCH"
cargo build --release --target wasm32-wasip2 --offline --config "$PATCH"
cp target/wasm32-wasip2/release/dbin_debug_tools.wasm dist/plugin.wasm
```

日常未签名打包用 `scripts/pack.py`（只依赖 Python 标准库）：

```sh
python3 scripts/pack.py           # 打包现有 dist/plugin.wasm（输出 dbin.debug-tools-0.3.11.oiplugin）
python3 scripts/pack.py --build   # 先普通 cargo build --release --target wasm32-wasip2 再打包
```

`assets/dbin-agent.jar` 已通过 `include_bytes!` 嵌入 `dist/plugin.wasm`，因此 `.oiplugin` 压缩包内**只有** `plugin.toml`、`dist/plugin.wasm`、`icons/icon.svg`、`webview/` 三件套、`settings.schema.json`、`README.md`、`LICENSE`（签名包另有 `SIGNATURE.json`），没有内嵌其它独立 jar。

签名打包与市场校验（发布者 `dbin`，`--publisher` 必须与插件 id 前缀一致）：

```sh
openidea-plugin pack . --key allen.key --publisher dbin
openidea-plugin check dbin.debug-tools-0.3.11.oiplugin
openidea-plugin pack .   # 不带 --key 生成未签名包
```

- `--key` 与 `--publisher` 必须成对出现；签名内容是 Ed25519 的 `openidea-plugin/1\n<id>\n<version>\n<digest>`。
- `allen.key` 已在 `.gitignore`（`*.key`）中忽略，绝不提交。
- 也可在 IDE 中 **Settings › Plugins › Install Plugin from Package File…** 直接安装 `.oiplugin`。

## 已知限制

- 只解析 Java 源文件（轻量文本解析，不是完整编译器）：不支持继承来的映射注解和运行时动态注册的路径。
- 存活实例优先取第一个实例；非 Spring Bean 回退 `newInstance` 不做字段依赖注入（`createBean` 路径有依赖注入）。
- 目标 JVM 与 Agent 端口均假定在本机 `127.0.0.1`；远程进程不在范围内。外部会话或其它窗口占用的端口不会被抢占，而是自动顺延端口。
- 复杂对象返回值的 JSON 序列化在目标 classpath 有 Jackson 时效果最好；没有 Jackson 时用内置字段序列化器（深度限制 6 层）。
- 项目配置静态识别不加载远端配置中心，但绑定后运行期会从 Spring `Environment` 读到 Nacos/Apollo/`-D` 覆盖后的实际值。

## Licence

插件本体为 **MIT**；内置 Agent 中复用的上游 `VmTool` 源码与 JNI 小库遵循 **Apache License 2.0**（许可证与 NOTICE 见 `tools/agent/licenses/` 及 jar 内 `META-INF/`）。
