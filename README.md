# dbin-debug-tools for OpenIDEA

在编辑器里直接调用你正在读的方法——把当前工程的 JVM 交给 Arthas 挂上，然后在侧边面板里填一段 JSON 参数，点「调用」。编辑器行号列（IDEA 折叠箭头旁）的每个方法声明行都有可点击的调用按钮（`gutter-actions` 的 `run` 图标），点击后直接打开面板、选中该方法并填入参数模板；方法行同样可通过编辑器右键 **Invoke This Method…** 定位并调用。插件已内置 **完整固定版本的 Arthas 4.3.6 运行时**（启动器 `arthas-boot.jar` 与 `arthas-core.jar`、`arthas-agent.jar`、`arthas-spy.jar`、`arthas-client.jar` 等运行文件，全部取自官方发布包并锁定 SHA-256），不需要配置本机路径，也不会联网下载 Arthas。

- **Arthas 调用** Tab（默认）：列出类里所有可调用的 public 方法——包括 Controller 里的 Spring 映射方法——通过 Arthas 在目标 JVM 进程内执行 `ognl` / `vmtool`，把返回值带回面板。在 Controller 里定位方法时**不会自动走 HTTP**。
- **HTTP 调用** Tab（可选，仅 Spring MVC 映射）：按声明的映射发出真实的 HTTP 请求；GET 路径模板里的 `{id}` 会自动从 JSON 中识别成路径参数。

两个 Tab 各自维护选中的方法、参数 JSON、预览和响应，切换时不会互相覆盖；选中方法/从编辑器定位方法时会自动把参数模板填进「参数 JSON」。自动匹配不到、或者同时匹配到多个进程时，可以在「目标进程」卡片里点击进程，或直接**手动输入 PID 绑定**。「调用」按钮**固定在面板最下方**，内容再长也不会随滚动滚走。

**面板折叠**：绑定目标进程后，「目标进程」卡片自动折叠成一行（PID、应用名、状态徽标、「切换进程」「解绑」），点「切换进程」或「收起」可展开进程列表与手动 PID 输入；点「切换进程」展开时会同时校验当前绑定是否还有效（是否被解绑、Arthas 会话是否被其它服务停止或抢占），失效时自动把同一个 PID 重新绑定回来（绑定结果只显示在面板底部提示条，不弹 IDE 通知弹窗）。**「方法」卡片固定在 Tab 下方**，方法下拉框下面是「方法签名与参数」，默认折叠、点击展开（文件、签名、参数说明都在里面）；**「参数 JSON」与「响应」默认展开**，点击各自的标题行可以折叠/展开，新响应返回时会自动展开响应。**「Arthas 命令预览」卡片固定在面板内容最底部并默认折叠**，点击标题行展开/收起（每个 Tab 各自记忆），预览有误时折叠行会提示「预览有误，点击展开」。HTTP 的「应用端口」输入框放在参数 JSON 卡片底部。

- **响应按实际格式展示**：对象/集合返回值会在 JVM 内用 Jackson 序列化成 JSON（自动注册已找到的模块，如 `LocalDateTime` → `[2026,1,2,3,4,5]`），面板里格式化缩进显示并标注「JSON」；返回的字符串本身就是 JSON 时也会自动缩进；应用没有 Jackson 时保持 Arthas 的原始输出。原始返回值和执行命令折叠在「Arthas 返回详情」中，点击展开查看。
- **调用超时可调**：设置里的「调用超时时间」（默认 300 秒）同时用于 Arthas `execTimeout`（不再受 Arthas 默认 30 秒强制中断限制）和 HTTP 请求；如果方法执行到**调试断点**导致等待超时，结果里会提示在 IDE 中 Resume 后重试。
- **HTTP 端口与 context-path 自动识别**：绑定/刷新时通过 Arthas 读取 Spring `Environment` 的 `local.server.port`（`server.port=0` 随机端口也能拿到）或 `server.port`，HTTP Tab 的预览与调用直接使用实际端口；context-path 同样优先取运行期 `server.servlet.context-path` / `server.context-path`（Spring Boot 1.x）。

整个插件由 **Rust（插件逻辑）+ 纯 HTML/CSS/JS 面板（无前端构建链）** 组成。为保证 Arthas 运行时版本完全固定、不依赖外网下载，release 版 wasm 约 18.6 MB（含内置的 148 KB `arthas-boot.jar` 与约 17.8 MB 的官方 Arthas 4.3.6 运行时文件）。

## 怎么用

1. `dbin-debug-tools › Open Invoke Panel`（工具菜单，或 `⌘⌥I` / `Ctrl+Alt+I`）打开右侧面板。
2. 打开任意一个 Java 文件，把光标放在方法里，右键 **Invoke This Method…**——面板会定位到该方法并切到 **Arthas 调用** Tab（Controller 映射方法也一样，不会自动走 HTTP）；也可以在面板的方法下拉框里换。
3. 面板顶部「目标进程」列出 `jps -lvm` 看到的所有 JVM；打开面板时会自动扫描并尝试绑定当前工程对应的那个 JVM。点击某个进程即绑定；如果自动绑定失败或进程不在列表里，在卡片底部「手动绑定」输入 PID 后按回车或点「绑定」即可。刷新按钮在「目标进程」标题右侧、「自动绑定」提示旁边。
4. 面板中部是 **Arthas 调用** / **HTTP 调用** 两个 Tab：
   - Arthas 调用：列出所有可调用的 public 方法（含 Controller 映射方法），带 static / 实例方法标记；映射方法在预览中按 OGNL / vmtool 方式调用；
   - HTTP 调用：只列出 Spring 映射方法，带 HTTP 方法和路径标签。
5. 选中方法（或从编辑器定位方法）时会按方法签名把参数模板**自动填入「参数 JSON」**；点「重置模板」可恢复。切换方法/切换 Tab 时按各自模式生成对应模板（HTTP 模板 vs 位置参数模板）。
6. 「请求预览」/「Arthas 命令预览」实时显示将要发出的 HTTP 请求（含等价的 curl）或将要执行的 Arthas 命令。
7. 点底部固定栏的「调用」/「发送 HTTP 请求」（或在 JSON 输入框里按 `⌘/Ctrl+Enter`）。按钮被禁用时会在按钮上方直接说明原因（预览报错、未绑定 JVM、正在预览等）；Arthas Tab 下 `saveUser(User u)` 这类工程 POJO 参数会按 JSON 对象自动构造（见下）；遇到确实不支持的类型时会提示原因，若该方法是 Spring 接口还提供「改用 HTTP 调用」一键切到 HTTP Tab。「响应」卡片展示状态码、耗时、美化后的 JSON / 文本、响应头；Arthas 调用会把对象返回值序列化成格式化 JSON（标注「JSON」），标量保持可读值；Arthas 的原始返回（含 `@Type[...]`）与执行命令折叠在响应卡片底部的「Arthas 返回详情」里，默认收起、点击展开。

### 自动绑定规则

面板打开、点击刷新或执行 `Bind Project JVM (auto-detect)` 时，插件先从当前工程推断身份，再与 `jps -lvm` 的输出逐项打分：

| 信号 | 来源 | 分数 |
| --- | --- | --- |
| 主类全名 | 项目里含 `static void main(` 的源文件（优先 `*Application.java`、`App.java`、`Main.java`） | 100 |
| 工程根目录出现在启动参数里 | `jps -lvm` 的 arguments | 90 |
| jar 名包含构建名 | `pom.xml` 的 `<artifactId>` / `settings.gradle(.kts)` 的 `rootProject.name` / 目录名 | 80 |
| 主类在工程包名前缀下 | `package` 声明 | 60 |
| 主类简单名与工程名相同 | 工程名 | 55 |

命中任一信号（得分 ≥ 50）的进程才会成为候选；只有**候选唯一，或最高分严格高于第二名**时才自动绑定，同分时宁可留给你手动选。`jps` 输出里的 `Jps`、`arthas-boot.jar`、`arthas-core`、`arthas-agent` 会被过滤掉。

- 打开面板时前端会同时请求当前文件的方法列表和进程列表（`ready` + `targets`），所以自动绑定在**打开面板时就会触发**，不需要再手动点刷新。
- 自动绑定失败（例如 JVM 刚启动完端口还没起来、attach 被临时拒绝）不会再记成"已尝试"，下一次刷新会重试同一个 PID；只有成功绑定或用户主动解绑后才会避免立刻重新绑定。
- 手动绑定接受任意纯数字 PID：即使 `jps` 不可用 / 被拒绝 / 没有列出该进程也能挂载，此时进程名显示为「手动绑定的 JVM」；面板会标记「手动」徽标。

绑定由 `java -jar <内置 arthas-boot-4.3.6.jar> <pid> --arthas-home <插件私有运行时目录> --target-ip 127.0.0.1 --telnet-port 3658 --http-port 8563 --attach-only` 完成。内置启动器与运行时在绑定时由插件从 wasm 释放到自己的私有数据目录（`fs.plugin_dir()`，无需额外文件权限），其中 `arthas-core.jar` 在释放时会核对固定的 SHA-256（见下文「内置 Arthas 运行时来源与校验」）。attach 退出码为 0 时以 HTTP API 探测结果为准，兼容不同版本的输出文案。

**多窗口分别绑定**：插件在 IDE 里是共享的单个实例，但绑定状态按窗口所属工程根目录隔离：两个窗口打开不同工程时，各自绑定自己的 JVM，互不影响；后绑定的窗口如果发现默认 `httpPort`/`telnetPort` 已被另一个窗口的绑定占用，会自动顺延到下一组空闲端口（如 8563/3658 → 8564/3659），并在绑定提示里显示实际端口。同一工程的多个窗口共享同一份绑定。

**抢占已绑定的进程**：如果目标 PID 已经在配置的 `httpPort` 上监听 Arthas（例如上一次会话、另一个插件实例或你自己用 `as.sh` 挂的），插件会通过 `ManagementFactory.getRuntimeMXBean().getName()` 确认这个端口属于目标 PID，然后 `stop` 旧会话并重新 attach 自己的 agent（面板显示「已抢占」徽标，解绑时会正常 `stop`）。如果端口属于**另一个** PID，则拒绝绑定并提示修改 `httpPort`，不会误停别的进程。若旧会话在默认 8563 而 `httpPort` 配成了别的端口，也会在 attach 后探测 8563 并抢占。无法确认归属的会话维持原来的行为：复用现有会话（`attachedByUs=false`，解绑不停它）。**解绑时只有本插件自己挂上去的 agent 才会收到 `stop`**。解绑过的 PID 不会被同一插件实例立刻重新自动绑定。

> 说明：插件固定使用内置的 Arthas 4.3.6 启动器与完整运行时，始终显式传入 `--arthas-home` 指向插件私有数据目录下的 `arthas-runtime-4.3.6/`。按 Arthas `Bootstrap` 的启动逻辑，只要 `--arthas-home` 非空就直接校验并进入该目录，**完全跳过** `~/.arthas/lib` 查找、远程查询最新版本（`arthas.aliyun.com`）与下载分支。插件既不读取也不修改你的 `~/.arthas` 目录，挂载过程没有任何外网访问（Arthas 监听地址也显式固定为 `--target-ip 127.0.0.1`）。

### 内置 Arthas 运行时来源与校验

所有 Arthas 文件原封不动取自官方 Maven Central 构件 **`com.taobao.arthas:arthas-packaging:4.3.6`（分类器 `bin`）**：

- 官方地址：`https://repo1.maven.org/maven2/com/taobao/arthas/arthas-packaging/4.3.6/arthas-packaging-4.3.6-bin.zip`
- zip 固定 SHA-256（与 Maven Central 官方 `.sha256` 文件一致）：`5b115d84a740073d61d456c950a357c60513ffb527df1a73e4f838627c653b97`

`assets/` 中各文件及固定 SHA-256：

| 文件 | 大小（字节） | SHA-256 |
| --- | --- | --- |
| `arthas-boot.jar` | 148,029 | `88e6c30beec6d9bb22a0e527a5d696add8a03e052d8541d58f04939b04322759` |
| `arthas-core.jar` | 17,320,234 | `08eef37c45ecc29b1de8c0c0cac9827c0d8eea1051bf69df2330a45e02ff18bf` |
| `arthas-agent.jar` | 8,541 | `fe8e41afd399652788b2fd511c889a371256ff0b473b97a54ac7f004ce93ae3f` |
| `arthas-spy.jar` | 5,872 | `9b3491e82510f52031089c4691a44136f89afeae569804b6a23cc915fc36f91e` |
| `arthas-client.jar` | 437,537 | `26fcbb608233f4989a54ae49e5affaf0e791845cf26a374304a6b39205fd9e4c` |
| `logback.xml` | 2,020 | `e038b9c097cf0fe801483c65871565f6d120c1365c4d55b65666b05d533f7445` |
| `arthas.properties` | 976 | `74b8083c189078f5f294596fbcc4014cc483db95635927b8f37691eadddf6270` |

这些文件在编译时通过 `include_bytes!` 嵌入已签名的 `dist/plugin.wasm`，因此运行时内容随插件包一起被签名保护。释放与校验流程（全部在插件私有数据目录 `fs.plugin_dir()` 内完成）：

1. `arthas-core.jar` 为 16.51 MiB，略超宿主 `fs.write-bytes` 单次 16 MiB 的写入上限，因此插件把内存中的原始字节在内存里切为两段（8 MiB + 约 8.51 MiB），分两次 `fs.write-bytes` 写到私有目录的临时分片文件。
2. 插件用已有的 `process:java` 权限执行 `java -cp <插件私有目录> ExtractArthasCore <运行时目录> <分片1> <分片2> <固定SHA-256>`：这个小工具（源码 `tools/ExtractArthasCore.java`，无任何第三方依赖、不访问网络）在私有目录内把两段拼成 `arthas-core.jar`，**只有算出的 SHA-256 等于固定值才原子重命名生效**，随后删除分片；若已有缓存的 `arthas-core.jar`，同样先核对 SHA-256 再复用。若运行时目录或缓存校验失败，绑定直接报错中止，不会退化为联网下载。
3. `arthas-agent.jar`、`arthas-spy.jar`、`arthas-client.jar`、`logback.xml`、`arthas.properties` 由 Rust 侧每次绑定时直接写入已存在的运行时目录，内容始终与内嵌固定字节一致。

可复现验证（需要 JDK 8+ 的 `javac` 与 Python 3）：

```sh
# 1) 核对并重新生成 assets/（脚本会先校验 zip 与每个成员的 SHA-256，再用 javac 编译工具类）
curl -fLO https://repo1.maven.org/maven2/com/taobao/arthas/arthas-packaging/4.3.6/arthas-packaging-4.3.6-bin.zip
python3 scripts/prepare_arthas_runtime.py arthas-packaging-4.3.6-bin.zip

# 2) 单独验证 ExtractArthasCore.class 与源码字节级一致
javac -Xlint:-options --release 8 -encoding UTF-8 -d /tmp/extract-check tools/ExtractArthasCore.java
cmp /tmp/extract-check/ExtractArthasCore.class assets/ExtractArthasCore.class
```

### 方法分类与参数规则

Rust 侧有一个轻量的 Java 词法/语法解析器，只读取当前编辑器的文本，不依赖 LSP：

- 带 `@GetMapping` / `@PostMapping` / `@PutMapping` / `@DeleteMapping` / `@PatchMapping` / `@RequestMapping` 的 public 方法 → 主模式为 **HTTP 接口**（出现在 HTTP 调用 Tab），同时也会出现在 Arthas 调用 Tab，可按 OGNL / vmtool 在进程内调用。类级 `@RequestMapping` 作为前缀与方法路径拼接；`@RequestMapping` 未写 method 时，有 `@RequestBody` 默认 POST，否则 GET。`server.servlet.context-path` / `server.context-path`（Spring Boot 1.x）会拼在路径前。
- 其他 public 非构造器方法 → **OGNL 调用**（只出现在 Arthas 调用 Tab）。

HTTP 调用的参数按注解和声明归类：

| 位置 | 识别方式 | JSON 里的处理 |
| --- | --- | --- |
| 路径参数 | 路径模板 `{userId}` / `{regexp1:[a-z-]+}`，以及 `@PathVariable` | 从 JSON 按名字取值，做 RFC 3986 编码后填入路径；**缺失或不是标量时报错**（GET 的 `{id}` 就是这样自动变成路径参数的） |
| 查询参数 | `@RequestParam` 或未注解的简单类型参数 | 标量直接编码；数组 / 对象以紧凑 JSON 作为该 key 的值。`required=false` 可省略，`defaultValue` 在缺失时生效 |
| 请求头 | `@RequestHeader` | 作为 HTTP 头发出 |
| 请求体 | `@RequestBody` | 该方法只要有 `@RequestBody`，扣除路径变量和 header 后剩下的所有字段就组成一个 JSON 对象作为请求体；方法没有 `@RequestBody` 时，这些剩余字段全部进 query string |

- 模板按类型生成样例：数字为 `0`（路径变量为 `1`）、布尔为 `false`、字符串为空串、List 为 `[]`。参数/请求体是工程里的对象类型（如 `saveUser(User u)` 的 `User`）时，会按类名在工程源码里找到该类的实例字段，把 `name`、`age` 等字段按同样规则预填进模版（HTTP 模板把它们放在顶层作为 query 字段，Arthas 模板放在参数名下一层）；有默认值的参数直接填入默认值。
- 有请求体时自动加 `Content-Type: application/json`；响应是 JSON 就格式化显示，超过 20 万字符会截断并提示。
- 请求地址固定为 `127.0.0.1`，端口优先级：面板中手动填的端口 > 设置 `appPort`（非 0）> **运行期自动探测的实际端口**（绑定时经 Arthas 读 Spring `Environment`：先 `local.server.port`，再 `server.port`，`server.port=0` 的随机端口也能识别）> 绑定 JVM 启动参数里的 `-Dserver.port=` > 项目配置（`bootstrap.yml` 的 `spring.profiles.active` 选中的 `application-{profile}.yml` 优先于基础 `application.*`，同时读取 `bootstrap.*` 与各模块 `src/main/resources/`；`server.port` 支持 `${PORT:8080}` 占位符）> 8080。绑定时应用还没启动的话，下一次刷新会重试探测，探测到后预览里的端口会自动更新（手动填过的端口优先，不会被覆盖）。context-path 优先级：运行期探测 > JVM 参数 `-Dserver.servlet.context-path=` / `-Dserver.context-path=` > 项目配置（同样按 active profile 读取，兼容 Boot 1.x 的 `server.context-path`）。

Arthas 调用的参数映射：

- JSON 对象按参数名取值，按声明类型转成 OGNL 字面量：基本类型/包装类型、`String`、`char`/`Character`、`BigDecimal`/`BigInteger`、`UUID`、`java.util.Date` 与 `LocalDate`/`LocalDateTime`/`LocalTime`/`Instant`/`Duration`、枚举（按常量名或序号）、`List<T>`、`Set`/`HashSet`/`LinkedHashSet`/`TreeSet`、`Map<K,V>`、数组（含 POJO 数组 `User[]`）、`Object`；字符串中的单引号等会转义，`Long` 加 `L` 后缀。接口里没有写 `public` 的方法（Service / Mapper / Feign 客户端）同样视为可调用方法列出。
- 静态方法：`ognl '@com.example.Foo@bar("a", 3)'`；如果类对 OGNL 类加载器不可见（Spring Boot 可执行 jar、自定义类加载器），自动回退为 `vmtool --action getInstances --className com.example.Foo --limit 1 --express 'instances[0].bar("a", 3)'`，再退到 Spring 容器创建的实例上调用。
- 实例方法：`vmtool --action getInstances --className com.example.Foo --limit 1 --express 'instances[0].bar("a", 3)'`——取该类的第一个实例（Spring 容器里的 Bean 通常就是它）。
- **类未加载 / 还没有实例时的回退**：如果 `vmtool getInstances` 报 `Can not find class by class name`（懒加载 Bean、类尚未被 JVM 加载等）、`ClassNotFoundException`，或该类的实例数组为空（`IndexOutOfBoundsException` / `Can not find any instance` 且确认实例为空），插件会自动改用 Spring `ApplicationContext` 换一种方式拿到实例再调用，顺序为：
  1. `getBean("foo")`（按默认 bean 名）；
  2. `getBean(Class.forName("com.example.Foo", true, ctx.getClassLoader()))`（按类型，同时用容器的类加载器强制加载该类）；
  3. 如果前两步都失败（类不是 Spring Bean、或没被容器管理），用 `ctx.getAutowireCapableBeanFactory().createBean(Class.forName("com.example.Foo", true, ctx.getClassLoader()))` 创建一个实例再调用方法（走 Spring 的依赖注入，`@Autowired` 字段会被注入）；
  4. 没有任何 Spring 容器（非 Spring 应用）时，用 `Class.forName("com.example.Foo", true, Thread.currentThread().getContextClassLoader()).newInstance()` 新建实例调用。
  - 存在多个 `ApplicationContext`（Spring Cloud 的 bootstrap 父上下文、Web 上下文等）时，优先选择 Web 容器上下文；Spring Boot 可执行 jar 下 `ApplicationContext.getClassLoader()` 可能为 `null`，回退表达式改用 `#this.getClassLoader()` / `getClass().getClassLoader()`。JSON 包装表达式与回退路径使用同一个类加载器。
  - 前两种成功时结果里会标注「已通过 Spring ApplicationContext 获取 Bean 后调用」；后两种成功时标注「类不是 Spring Bean 或未被容器管理：已新建一个实例后调用」（第 4 种的字段不会自动注入）。
  - 全部失败则保留 Arthas 的原始报错并附上中文排查提示（类未加载/包名不一致，或类已加载但没有实例；以及最后一次失败的原因）。
- 工程里的 POJO 参数（如 `saveUser(User u)`，模板为 `{"u": {"name": "", "age": 0}}`）在 Arthas Tab 下也能直接调用：预览会把 JSON 对象写成在目标 JVM 内用 Jackson 反序列化成该 POJO 的 OGNL 表达式（按 `Class.forName("包名.User", true, 应用类加载器)` 定位类，嵌套对象、集合、Lombok/record 都交给 Jackson 处理），要求工程里有对应源码以确定包名、且应用 classpath 上有 Jackson（Spring Boot 默认自带）。同名类跨包时按 `import` 与 `package` 声明解析全限定名；枚举字段按枚举常量名生成 `Enum.valueOf(Class.forName(...), "CONST")`（避开 OGNL 直接引用类加载不到的枚举类）；未知类型字段填 `null`；找不到源码时错误里会说明「工程里没有找到 X.java 源码」。
- 参数类型是框架注入对象（`HttpServletRequest`/`HttpServletResponse`/`HttpSession`/`Model`/`BindingResult`/`Principal`/`Authentication`/`Locale`/`MultipartFile`/`Pageable`/`Sort` 等）时无法构造字面量，预览阶段直接提示填 `null` 或改用 HTTP Tab。
- 其他确实无法构造字面量的类型（如泛型嵌套过深、工程里找不到 `Xxx.java` 源码），预览阶段会明确报「暂不支持 OGNL 直调」；如果该方法是 Spring 映射接口，错误里还会提示切到 **HTTP 调用** Tab（按钮上方同时给出「改用 HTTP 调用」入口，参数模板也已按对象字段预填），改走 HTTP 即可调用成功。

### 返回值 JSON 化与超时

- **对象返回值 → JSON**：绑定时插件会探测目标应用能否加载 Jackson（先尝试从 Spring `ApplicationContext` 的类加载器加载 `com.fasterxml.jackson.databind.ObjectMapper`，再试 Arthas 自身的类加载器）。可用时，Arthas Tab 的调用会改用一条「JSON 包装」表达式：把返回值交给 `ObjectMapper`（`registerModules(findModules(...))`）写成字符串；`String` / `Character` 等标量原样返回，不被加引号。Spring 回退路径（`getBean` / `createBean` / 新建实例）也各带对应的包装表达式。应用没有 Jackson 时探测失败，继续使用原来的命令，对象仍显示为 `@Type[...]` 可读值。
- **展示**：结果是 `{...}` 或 `[...]` 且能解析为 JSON 时缩进格式化并标注「JSON · 耗时」；`String` 返回值本身是 JSON 文本时同样格式化；普通文本保持原样。`result` 消息里的 `value` 始终是 Arthas 原始输出，`display` 是面板显示内容，`json: true` 表示已按 JSON 解析。
- **超时**：`exec` 请求会带上 `execTimeout`（取「调用超时时间」留出 1.5 秒余量，最低 500ms，例如默认 300 秒 → 298.5 秒；HTTP 客户端超时取完整值），避免 Arthas 服务端默认 30 秒强制中断。方法在断点上暂停、或执行时间超过设置时，Arthas 返回 `INTERRUPTED` / 超时字样，插件将其翻译为中文提示：在 IDE 中继续运行（Resume）后重试，或在设置里调大「调用超时时间」。HTTP Tab 遇到客户端超时会给出同样的断点提示（含请求 URL）。

## 权限（Capabilities）

`plugin.toml` 中声明、安装时会请你确认：

| 能力 | 用途 |
| --- | --- |
| `editor.read` | 读取当前编辑器文本与光标位置，用来识别类、方法和映射；不写编辑器 |
| `project.read` | 读取 `pom.xml` / `application.yml` 和源码，推断构建名、主类、端口、context-path |
| `process:jps` | 执行 `jps -lvm` 列出本机 JVM |
| `process:java` | 首次释放运行时时执行 `java -cp <私有目录> ExtractArthasCore ...`（本地拼接并校验内置 `arthas-core.jar` 的固定 SHA-256，不访问网络）；以及执行 `java -jar <内置 arthas-boot-4.3.6.jar> <pid> --arthas-home <私有运行时目录> --target-ip 127.0.0.1 ... --attach-only` 挂载 Arthas |

除此之外不访问网络、不读取工程外文件；唯一的磁盘写入是在插件自己的私有数据目录（API 1.3 `fs.plugin_dir()`，无需 `fs.*` 权限）内释放内置的 `arthas-boot-4.3.6.jar`、`ExtractArthasCore.class` 与 `arthas-runtime-4.3.6/` 运行时文件（以及释放过程中的临时分片，拼接成功后自动删除）。解绑 `stop` 通过 `127.0.0.1` 的 Arthas HTTP API 完成。

## 设置

`Settings › Plugins › dbin-debug-tools`（`settings.schema.json`，配置项标题、分组与说明均为中文）。

> 安全说明：启动器与 Arthas 运行时都固定使用插件内置的 Arthas 4.3.6（由 wasm 释放到插件私有数据目录，挂载时显式传 `--arthas-home`），**不提供"自定义 JAR 路径"设置**，也不会让 `arthas-boot` 联网查询或下载运行时。插件设置按当前工程解析，若允许工程配置指定可执行 JAR 或运行时目录，打开不可信工程时就可能以 IDE 用户权限执行任意代码。

| 设置 | 默认 | 说明 |
| --- | --- | --- |
| `autoBind` | `true` | 打开面板/刷新时是否自动绑定当前工程的 JVM（失败后可手动绑定） |
| `httpPort` | `8563` | Arthas HTTP API 端口（传给 `--http-port`，OGNL 调用发往 `http://127.0.0.1:<port>/api`） |
| `telnetPort` | `3658` | Arthas telnet 端口（传给 `--telnet-port`） |
| `appPort` | `0` | 应用端口覆盖；`0` 表示自动检测：运行期探测的 Spring 实际端口（`local.server.port` / `server.port`，含随机端口）→ `-Dserver.port=` → 项目配置文件 → 8080 |
| `invokeTimeoutSec` | `300` | 调用超时时间（秒，5–3600）。同时用于 Arthas `execTimeout` 和 HTTP 请求；程序停在调试断点时请先在 IDE 里 Resume，或调大此值 |

## 设计

```
webview/index.html      ←→  src/lib.rs (Plugin / Views / LanguageFeatures)
  + style.css + app.js        消息路由、命令与 gutter 动作、视图渲染（render 时内联样式与脚本）
                                 ├─ src/state.rs     共享状态：设置、Bound/WindowState、端口与 context-path 默认值
                                 ├─ src/binding/     【功能】进程绑定：jps 扫描、自动绑定、attach/抢占、端口分配、重绑/解绑
                                 │    └─ mod.rs
                                 ├─ src/invoke/      【功能】方法调用：面板请求处理 + 参数 JSON → HTTP / OGNL 调用
                                 │    ├─ mod.rs     Built / HttpCall / OgnlCall / Fallback，build_for
                                 │    ├─ handler.rs 方法目录、POJO/枚举解析、预览与调用执行
                                 │    ├─ http.rs    路径变量、header/query/body、curl
                                 │    ├─ ognl.rs    OGNL 字面量、静态/实例命令、JSON 包装与 Spring 回退
                                 │    └─ tests.rs   调用构造测试
                                 ├─ src/analysis/    【功能】源码与工程解析
                                 │    ├─ java.rs    Java 词法 + 轻量解析：类、注解、方法、参数类型
                                 │    ├─ spring.rs  映射注解 → Endpoint，参数归类，JSON 模板
                                 │    └─ project.rs pom/gradle 名称、主类、端口、context-path
                                 └─ src/arthas/      【功能】Arthas 交互：jps 解析与打分、attach、HTTP API 执行
                                      └─ mod.rs
```

**为什么是 Rust 做全部逻辑 + 纯 HTML 面板**：OpenIDEA 的视图页面运行在沙箱 iframe 里（没有网络与 IDE API，只能加载包内页面目录自己的文件），所以所有需要宿主能力的事情——读编辑器、读工程、执行进程、发 HTTP——都在 Rust 插件里完成；页面只负责表单和渲染，通过 `openidea.postMessage` / `onMessage` 交换 JSON 消息。`plugin.toml` 用 `web = "webview/index.html"` 声明 Web 视图，IDE 从包目录加载该页面，同目录的 `style.css`、`app.js` 以相对路径随包安装；`Views::render` 则把这两份文件内联进同一页面，作为自包含 HTML 返回。Rust 侧用 SDK 自带的 `MockHost` 做单元测试，不依赖 IDE 就能跑全部逻辑。

页面与插件之间的消息：

| 方向 | `type` | 说明 |
| --- | --- | --- |
| 页面 → 插件 | `refresh` / `ready` | 取当前文件的 `catalog`（方法列表、项目信息、绑定状态、设置） |
| 页面 → 插件 | `targets` | 重新 `jps` 扫描，必要时自动绑定，回 `targets` |
| 页面 → 插件 | `bind` / `unbind` | 绑定指定 PID（带 `manual: true` 表示手动绑定）/ 解绑，回 `bound` |
| 页面 → 插件 | `preview` | 只构造不发送（带 `tab` 与 `method`；`tab=http` 发 HTTP，`tab=arthas` 走 OGNL，映射方法两种都支持），回 `preview`（`url` / `curl` / `command` / `consumed` / 错误） |
| 页面 → 插件 | `invoke` | 真正执行（带 `tab` 与 `method`），回 `result`（回显 `tab` / `methodId`；`display` 为显示文本、`value` 为 Arthas 原始输出、`json: true` 表示已按 JSON 格式化、`formatted` 用于 HTTP 响应；回退成功时带 `via`：`springBean` 表示从 ApplicationContext 拿到的 Bean，`newInstance` 表示类不是 Spring Bean、用默认构造新建的实例） |
| 插件 → 页面 | `catalog` / `targets` / `bound` / `preview` / `result` | 页面按 `type` 更新对应区域；无法识别的消息直接忽略 |

插件主动命令 `dbin-debug-tools.invoke` 会把方法 id 放进 `focus`，下一次 `catalog` 中生效；`dbin-debug-tools.bind` 扫描并（按设置）自动绑定后把 `targets` 推给页面。`plugin.toml` 里 `activation` 声明了 `on-view:dbin-debug-tools.panel` 和 `on-command:*`，保证面板或命令先于页面加载触发。

## 构建与测试

需要 Rust（edition 2024）与 `wasm32-wasip2` 目标：

```sh
rustup target add wasm32-wasip2
cargo test                                   # 109 个单元测试，基于 SDK 的 MockHost
openidea-plugin build                        # → dist/plugin.wasm，并执行 check
openidea-plugin link                         # 把当前目录链接进 IDE，改完 Settings › Plugins › Reload
```

`dist/plugin.wasm` 已包含一份 release 构建产物（`opt-level = "s"` + LTO + strip，约 18.6 MB，含内置 Arthas 4.3.6 启动器与完整固定运行时），可以直接被 `openidea-plugin link` / IDE 读取。依赖版本固定在 `Cargo.lock`，SDK 为 `openidea-plugin = { git = "https://github.com/l0ng-ai/openidea", tag = "v0.1.39" }`；本机若拉取 GitHub 较慢，可在 `~/.cargo/config.toml` 配置镜像，或在有 SDK 源码时把依赖换成 `path`（gutter-actions 等接口需使用 v0.1.63 SDK 源码编译，仓库 `engines.openidea` 声明为 `^1.4`）。

### 打包成 `.oiplugin`

日常改完代码后重新打包，用仓库里的 `scripts/pack.py`（只依赖 Python 3 标准库）：

```sh
# 在仓库根目录执行：
python3 scripts/pack.py --build   # 编译 wasm（cargo build --release --target wasm32-wasip2）→ 复制到 dist/plugin.wasm → 打包
python3 scripts/pack.py           # 不改 Rust 代码、只改了页面/清单/README 时，直接用现有 dist/plugin.wasm 重打
```

脚本会从 `plugin.toml` 读取 `id`、`version`、`wasm`、图标、`web` 页面所在的整个目录（`webview/index.html`、`style.css`、`app.js`）和 `settings.schema.json`，额外带上 `LICENSE` 与 `README.md`，输出 `<id>-<version>.oiplugin`；同时校验所有命令/视图 id 为小写、菜单/快捷键/激活事件引用的 id 都存在，并在 `dist/plugin.wasm` 比 `src/`、`webview/`、`assets/` 或 `plugin.toml` 旧时给出警告。`assets/` 里的运行时文件已嵌入 wasm，不单独放进 zip。需要签名时用官方 CLI：

OpenIDEA 的插件包是一个 zip，文件名为 `<id>-<version>.oiplugin`，根目录直接放 `plugin.toml` 以及它引用的文件（组件 `dist/plugin.wasm`、`webview/` 目录下的页面、图标、`settings.schema.json`）和 `LICENSE` / `README.md`。用官方命令行工具：

```sh
openidea-plugin pack . --key dbin.key --publisher dbin   # → dbin.debug-tools-0.3.8.oiplugin（带签名）
openidea-plugin pack .                                     # 不带 --key 生成未签名包
openidea-plugin check dbin.debug-tools-0.3.8.oiplugin  # 按“从文件安装”的流程校验
openidea-plugin index market/ --publisher dbin --name "dbin" --key dbin.key  # 生成市场 index.json
```

- `--key` 与 `--publisher` 必须成对出现，且 `publisher` 必须是插件 id 的前缀（本插件要求发布者 `dbin`，即插件 id `dbin.debug-tools` 的前缀）。未签名包也能用“Install Plugin from Package File…”安装，IDE 会提示未签名。
- 签名内容是 Ed25519 的 `openidea-plugin/1\n<id>\n<version>\n<digest>`，`digest` 为包内文件的 BLAKE3 摘要（详见 `crates/ide-extension/src/package.rs`）。
- 不带 `--key` 直接运行 `python3 scripts/pack.py` 也会按上述结构生成未签名 `.oiplugin`（已列入 `.gitignore`，不进版本库）。
- 安装：IDE 中 **Settings › Plugins › Install Plugin from Package File…** 选择 `.oiplugin`，确认列出的权限即可；或者用 **Install from Disk…** 选择项目文件夹。

测试覆盖：Java 解析（注释/文本块/泛型/注解）、映射与路径拼接、参数分类与模板、HTTP 构造（路径变量、必填校验、query/body/header、编码）、OGNL 字面量与命令构造、映射方法在 Arthas Tab 的调用构造、Spring 回退命令（缺类 / 空实例 → 按 bean 名、按类型、`createBean` 新建实例、无 Spring 时用线程上下文类加载器新建实例；方法自身异常不重试；全部失败给出提示）、接口方法（无 `public` 修饰）列出、Set/char/UUID/时间/枚举/POJO 数组等参数字面量、框架注入参数提示、项目识别（按 active profile 读取 `application-{profile}.yml`、Boot 1.x `server.context-path`、`pom.xml` 的 `start-class`、`*Server` 主类）、运行期 context-path 探测与优先级、返回值 JSON 包装表达式（Jackson 探测成功/失败、主路径与回退路径的 `json_command`）、对象返回值 JSON 解析与字符串 JSON 格式化、运行时端口探测（`local.server.port` / `server.port` / 刷新后重试 / 端口优先级）、超时设置与 `execTimeout` 透传、超时映射为断点提示、项目信号识别、`jps` 打分与自动绑定唯一性、手动 PID 绑定（含 jps 缺失 / PID 不在列表）、自动绑定失败重试、已有 Arthas 会话的抢占与其它 PID 占用端口的拒绝、内置 Arthas 启动器与完整运行时释放、内置文件固定 SHA-256 校验、`--arthas-home` 与 `--target-ip 127.0.0.1` 参数透传、忽略工程配置里的自定义 JAR 路径、attach 成功/跳过/失败、Arthas API 错误透传、解绑只停自己的 agent、端口优先级、`tab`/`methodId` 回显等。

## 目录

```
Cargo.toml / Cargo.lock      插件 crate（cdylib + rlib，依赖 openidea-plugin、serde_json）
plugin.toml                  清单：视图、命令、菜单、快捷键、设置、能力
settings.schema.json         设置项定义
src/lib.rs                   插件入口：命令、消息路由、gutter 动作、视图渲染（内联样式与脚本）
src/state.rs                 共享状态：设置、Bound/WindowState、按窗口隔离的状态、端口与 context-path 默认值
src/binding/                 【功能目录】进程绑定
  mod.rs                     jps 扫描与自动绑定、attach/抢占、端口分配、重绑与解绑
src/invoke/                  【功能目录】方法调用
  mod.rs                     Built / HttpCall / OgnlCall / Fallback 类型，build / build_for
  handler.rs                 方法目录、POJO/枚举类型解析、预览、HTTP/Arthas 调用执行与错误格式化
  http.rs                    HTTP 调用构造（路径变量、header/query/body、curl）
  ognl.rs                    OGNL 字面量、静态/实例调用命令、JSON 包装与 Spring 回退
  tests.rs                   调用构造测试
src/analysis/                【功能目录】源码与工程解析
  mod.rs                     子模块声明
  java.rs                    Java 词法/解析
  spring.rs                  Spring 映射 → Endpoint、参数、HTTP / OGNL 双模板、bean 名
  project.rs                 项目识别（构建名、主类、端口、context-path）
src/arthas/                  【功能目录】Arthas 交互
  mod.rs                     jps/scoring/attach/HTTP API、端口 PID 识别、内置启动器与固定运行时释放校验
src/tests.rs                 端到端测试（MockHost 驱动 handle / run_command / gutter_actions / render）
webview/index.html           面板结构（Web 视图页面，相对引用同目录的 style.css / app.js）
webview/style.css            面板样式（跟随明暗主题）
webview/app.js               面板脚本（Arthas / HTTP 两个 Tab，默认 Arthas）
assets/                      内置 Arthas 4.3.6 官方运行时文件（boot/core/agent/spy/client.jar、logback.xml、
                             arthas.properties）与预编译 ExtractArthasCore.class（全部嵌入 wasm）
tools/ExtractArthasCore.java 运行时 core 分片拼接与 SHA-256 校验小工具源码（Java 8 字节码）
scripts/prepare_arthas_runtime.py  从官方 zip 校验并重建 assets/、编译工具类的脚本
scripts/pack.py              纯 Python 未签名打包脚本
icons/icon.svg               插件图标
dist/plugin.wasm             预构建产物（git 忽略）
```

## 已知限制

- 只解析 Java 源文件（文本解析，不是完整编译器）：不处理方法重载的精确区分、继承来的映射注解、运行时组合的路径（如 `WebMvcConfigurer` 里额外注册的前缀）。
- Arthas 调用（OGNL / vmtool）实例方法优先取 `--limit 1` 的第一个实例；类未加载或没有实例时依次回退：Spring `ApplicationContext` 按 bean 名、按类型查找 Bean，再退到 `createBean` 创建实例（带依赖注入），非 Spring 应用则用线程上下文类加载器 `newInstance()` 新建实例（不做依赖注入）。
- 为保证运行时版本固定且不联网下载，插件包体积约 18 MB；首次绑定会把约 17.8 MB 的内置运行时释放到插件私有数据目录（`fs.plugin_dir()`），并运行一次本地 Java 校验工具拼接 `arthas-core.jar`（需本机 PATH 中有 `java`，与 Arthas attach 的要求一致）。之后绑定会复用已校验的运行时目录。
- 目标应用和 Arthas 端口都假定在本机 `127.0.0.1`；远程进程、非 HTTP 协议不在此插件范围内。
- Arthas 端口冲突时可在设置里修改 `httpPort` / `telnetPort`；不同窗口的绑定会自动错开端口，同 PID 的已有会话会自动抢占，其它 PID 占用时会报错而不是误停。
- 对象返回值要序列化成 JSON 依赖目标应用（或其类加载器）里有 Jackson；没有时退回 Arthas 原始对象文本。`LocalDateTime` 等类型在没有注册对应模块的极简环境里会按 Jackson 默认规则序列化（例如字段数组）。
- 端口与 context-path 自动识别依赖 Spring `Environment` 的 `local.server.port` / `server.port` 与 `server.servlet.context-path` / `server.context-path`；非 Spring 应用、或端口来自自定义 `WebServerFactoryCustomizer` 而没写入这些属性时，仍按 `-Dserver.port=` / 配置文件 / 8080 或手动填写。项目配置识别是文本解析而非完整 YAML/Spring 配置加载：`spring.config.location`、Nacos/Apollo 等远端配置中心里才有的 `server.port` 识别不到，但运行期会从 Spring `Environment` 读到。

## Licence

MIT。
