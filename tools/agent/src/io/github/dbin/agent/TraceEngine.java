package io.github.dbin.agent;

import io.dbin.trace.asm.ClassReader;
import io.dbin.trace.asm.ClassWriter;
import io.dbin.trace.asm.Opcodes;
import io.dbin.trace.asm.Type;
import io.dbin.trace.asm.tree.AbstractInsnNode;
import io.dbin.trace.asm.tree.ClassNode;
import io.dbin.trace.asm.tree.InsnList;
import io.dbin.trace.asm.tree.InsnNode;
import io.dbin.trace.asm.tree.JumpInsnNode;
import io.dbin.trace.asm.tree.LabelNode;
import io.dbin.trace.asm.tree.LdcInsnNode;
import io.dbin.trace.asm.tree.LineNumberNode;
import io.dbin.trace.asm.tree.MethodInsnNode;
import io.dbin.trace.asm.tree.MethodNode;
import io.dbin.trace.asm.tree.TryCatchBlockNode;
import io.github.dbin.trace.spy.TraceSpy;

import java.lang.instrument.ClassFileTransformer;
import java.lang.instrument.IllegalClassFormatException;
import java.lang.instrument.Instrumentation;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.security.ProtectionDomain;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Deque;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.ThreadFactory;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;

/**
 * 执行单次调用点 Trace；临时增强最终选中的方法，并在调用结束或 watchdog 到期后恢复字节码。
 */
final class TraceEngine {
    /** 被增强代码调用的 bootstrap Spy 内部类名；用于跳过追踪自身钩子。 */
    private static final String SPY_OWNER = "io/github/dbin/trace/spy/TraceSpy";
    /** 当前 JVM 唯一活动 Trace；类重转换是全局行为，因此不允许并发增强。 */
    private static final AtomicReference<TraceSession> ACTIVE = new AtomicReference<TraceSession>();
    /** 当前 Agent 请求的 Trace 配置和结果；只在执行 invoke 的工作线程中存在。 */
    private static final ThreadLocal<RequestContext> REQUEST = new ThreadLocal<RequestContext>();
    /** 当前真正采集中的 Trace 会话；普通应用线程没有该值，不会被记录。 */
    private static final ThreadLocal<TraceSession> CURRENT = new ThreadLocal<TraceSession>();
    /** 到期后强制撤销增强；即使业务方法忽略中断，也不会让增强永久驻留。 */
    private static final ScheduledExecutorService WATCHDOG = Executors.newSingleThreadScheduledExecutor(
            daemonFactory("dbin-agent-trace-watchdog"));
    /** Spy 使用的唯一 Handler；静态复用可避免重复 attach 时覆盖 bootstrap 状态。 */
    private static final TraceHandler HANDLER = new TraceHandler();

    /** Agent attach 提供的 Instrumentation；为空时 Trace 自动降级为普通调用。 */
    private static volatile Instrumentation instrumentation;
    /** 初始化失败原因；业务调用仍可继续，但 Trace 结果会明确报告不可用。 */
    private static volatile String initializationError;

    /** 禁止实例化追踪引擎；所有状态按 JVM 或当前请求线程集中管理。 */
    private TraceEngine() {
    }

    /**
     * 初始化追踪引擎；注册 bootstrap Handler，并记录重转换能力是否可用。
     */
    static synchronized void initialize(Instrumentation inst) {
        instrumentation = inst;
        initializationError = null;
        if (inst == null || !inst.isRetransformClassesSupported()) {
            initializationError = "当前 JVM 不支持类重转换，无法启用 Trace";
            return;
        }
        try {
            // Handler 只注册一次，所有增强调用都通过 bootstrap TraceSpy 回到当前 Agent。
            if (!TraceSpy.install(HANDLER)) {
                initializationError = "TraceSpy 已被其它会话占用";
            }
        } catch (Throwable t) {
            initializationError = "TraceSpy 初始化失败：" + AgentServer.safeMsg(t);
        }
    }

    /**
     * 禁用追踪引擎并记录可展示原因；bootstrap Spy 安装失败时仍允许普通调用服务启动。
     */
    static synchronized void disable(String message) {
        initializationError = message == null || message.isEmpty() ? "Trace 初始化失败" : message;
    }

    /**
     * 建立一次 invoke 请求的追踪上下文；从结构化 trace 配置读取边界并绑定当前线程。
     */
    static void beginRequest(Object rawTrace, long timeoutMs) {
        // 每个 Agent 请求都创建独立配置，避免上一次失败留下 ThreadLocal 状态。
        REQUEST.set(new RequestContext(TraceOptions.parse(rawTrace, timeoutMs)));
    }

    /**
     * 把本次 Trace 结果附加到 Agent 响应并清理线程上下文；普通调用不会增加响应字段。
     */
    static void finishRequest(Map<String, Object> response) {
        RequestContext context = REQUEST.get();
        try {
            if (context != null && context.options.enabled && context.result != null) {
                // Trace 结果与业务返回分离，增强失败不会覆盖成功的业务调用结果。
                response.put("trace", context.result);
            }
        } finally {
            // 请求处理完成后必须移除 ThreadLocal，避免缓存线程复用时串到下一次调用。
            REQUEST.remove();
            CURRENT.remove();
        }
    }

    /**
     * 调用最终选中的反射方法；Trace 关闭时完全沿用原始 Method.invoke 行为。
     */
    static Object invoke(Method method, Object target, Object[] arguments)
            throws InvocationTargetException, IllegalAccessException {
        RequestContext context = REQUEST.get();
        if (context == null || !context.options.enabled) {
            // 未开启 Trace 时不安装 transformer，保持现有调用路径和性能。
            return method.invoke(target, arguments);
        }
        if (initializationError != null) {
            context.result = failure(initializationError);
            return method.invoke(target, arguments);
        }

        Method traceMethod = resolveTraceMethod(method, target);
        String unsupported = unsupportedReason(traceMethod);
        if (unsupported != null) {
            context.result = failure(unsupported);
            return method.invoke(target, arguments);
        }

        TraceSession session = new TraceSession(traceMethod, context.options);
        if (!ACTIVE.compareAndSet(null, session)) {
            context.result = failure("当前 JVM 正在执行另一个 Trace，本次仅执行普通调用");
            return method.invoke(target, arguments);
        }
        boolean invocationStarted = false;
        try {
            // 增强只覆盖选中的实际方法，失败时自动降级为普通反射调用。
            if (!session.install()) {
                context.result = failure(session.failureMessage);
                return method.invoke(target, arguments);
            }
            CURRENT.set(session);
            session.startRoot();
            // watchdog 与客户端超时使用同一上限，确保断连后增强也会自动撤销。
            session.watchdog = WATCHDOG.schedule(new Runnable() {
                @Override
                public void run() {
                    session.expire();
                }
            }, context.options.maxDurationMs, TimeUnit.MILLISECONDS);
            try {
                // 在增强生效且当前线程上下文就绪后执行原始目标方法。
                invocationStarted = true;
                Object value = method.invoke(target, arguments);
                session.finishRoot(null);
                return value;
            } catch (InvocationTargetException error) {
                // 记录业务异常但保持原异常传播语义，由 Invoker 继续生成原有错误响应。
                session.finishRoot(error.getCause());
                throw error;
            } finally {
                CURRENT.remove();
                // 无论业务成功、异常或中断，都立即撤销 transformer 并恢复目标类。
                session.cleanup(false);
                context.result = session.toMap();
            }
        } catch (InvocationTargetException error) {
            throw error;
        } catch (IllegalAccessException error) {
            throw error;
        } catch (Throwable error) {
            // 安装后任何非业务异常都要先撤销增强，再降级执行，避免 transformer 残留。
            session.cleanup(false);
            if (invocationStarted) {
                // 目标方法已经进入后绝不能为了 Trace 内部错误重复执行有副作用的业务逻辑。
                throw new IllegalStateException("业务方法已执行，但 Trace 收尾失败：" + AgentServer.safeMsg(error), error);
            }
            context.result = failure("Trace 执行失败，本次已降级为普通调用：" + AgentServer.safeMsg(error));
            return method.invoke(target, arguments);
        } finally {
            // 只有当前会话所有者可以释放全局 Trace 锁，避免误清理后来启动的会话。
            ACTIVE.compareAndSet(session, null);
        }
    }

    /**
     * 选择可增强的实际方法；CGLIB 代理优先增强业务父类，普通类保持原 Method。
     */
    private static Method resolveTraceMethod(Method method, Object target) {
        Class<?> owner = method.getDeclaringClass();
        if (target == null || !target.getClass().getName().contains("$$")) {
            return method;
        }
        Class<?> current = target.getClass().getSuperclass();
        while (current != null && current != Object.class) {
            try {
                // CGLIB 代理最终会调用父类实现，增强父类可避开生成代理方法的转发噪声。
                return current.getDeclaredMethod(method.getName(), method.getParameterTypes());
            } catch (NoSuchMethodException ignored) {
                current = current.getSuperclass();
            }
        }
        return method;
    }

    /**
     * 判断方法是否适合第一版调用点增强；接口、抽象、native 和 JDK 动态代理明确降级。
     */
    private static String unsupportedReason(Method method) {
        Class<?> owner = method.getDeclaringClass();
        if (owner.isInterface() || Modifier.isAbstract(method.getModifiers())) {
            return "最终方法没有可增强的方法体（接口或抽象方法），本次仅执行普通调用";
        }
        if (Modifier.isNative(method.getModifiers())) {
            return "native 方法没有 Java 字节码，本次仅执行普通调用";
        }
        if (java.lang.reflect.Proxy.isProxyClass(owner)) {
            return "JDK 动态代理方法暂不支持调用点 Trace，本次仅执行普通调用";
        }
        Instrumentation inst = instrumentation;
        if (inst == null || !inst.isModifiableClass(owner)) {
            return "目标类不可重转换，本次仅执行普通调用：" + owner.getName();
        }
        return null;
    }

    /**
     * 生成 Trace 失败结果；保持统一字段，便于 Rust 和 WebView 稳定展示。
     */
    private static Map<String, Object> failure(String message) {
        Map<String, Object> out = new LinkedHashMap<String, Object>();
        out.put("ok", Boolean.FALSE);
        out.put("error", message == null || message.isEmpty() ? "Trace 不可用" : message);
        return out;
    }

    /**
     * 创建 daemon 线程工厂；watchdog 不应阻止目标 JVM 正常退出。
     */
    private static ThreadFactory daemonFactory(final String name) {
        return new ThreadFactory() {
            @Override
            public Thread newThread(Runnable runnable) {
                Thread thread = new Thread(runnable, name);
                thread.setDaemon(true);
                return thread;
            }
        };
    }

    /** 单次 Agent 请求状态；保存解析后的配置和最终 Trace 响应。 */
    private static final class RequestContext {
        /** 当前请求解析后的 Trace 边界配置。 */
        final TraceOptions options;
        /** 当前请求最终返回给调用方的结构化 Trace 结果。 */
        Map<String, Object> result;

        /** 创建请求上下文；保存已经完成边界收敛的 Trace 配置。 */
        RequestContext(TraceOptions options) {
            this.options = options;
        }
    }

    /** Trace 边界配置；第一版只开放节点数、最小耗时和总时长限制。 */
    private static final class TraceOptions {
        /** 是否为本次调用启用 Trace。 */
        final boolean enabled;
        /** 单次 Trace 最多记录的调用节点数。 */
        final int maxNodes;
        /** 页面可见调用点的最小耗时阈值，单位纳秒。 */
        final long minCostNanos;
        /** watchdog 自动撤销增强的最长持续时间，单位毫秒。 */
        final long maxDurationMs;

        /** 创建 Trace 配置；保存 Agent 端已经限制过的安全边界。 */
        TraceOptions(boolean enabled, int maxNodes, long minCostNanos, long maxDurationMs) {
            this.enabled = enabled;
            this.maxNodes = maxNodes;
            this.minCostNanos = minCostNanos;
            this.maxDurationMs = maxDurationMs;
        }

        /**
         * 解析结构化 Trace 配置；所有数值都在 Agent 端再次收敛，不能信任页面输入。
         */
        static TraceOptions parse(Object raw, long timeoutMs) {
            if (!(raw instanceof Map<?, ?>)) {
                return new TraceOptions(false, 300, 100000L, boundedDuration(timeoutMs));
            }
            Map<?, ?> map = (Map<?, ?>) raw;
            boolean enabled = Boolean.TRUE.equals(map.get("enabled"));
            int maxNodes = boundedInt(map.get("maxNodes"), 300, 20, 1000);
            long minCostNanos = boundedLong(map.get("minCostNanos"), 100000L, 0L, 1000000000L);
            return new TraceOptions(enabled, maxNodes, minCostNanos, boundedDuration(timeoutMs));
        }

        /**
         * 收敛 Trace 总时长；与 invoke 超时一致且避免零值导致 watchdog 立即清理。
         */
        private static long boundedDuration(long timeoutMs) {
            return Math.max(500L, Math.min(timeoutMs, 3600000L));
        }

        /**
         * 读取有界整数；非法输入回退默认值，防止超大节点数拖垮目标 JVM。
         */
        private static int boundedInt(Object raw, int fallback, int min, int max) {
            if (!(raw instanceof Number)) {
                return fallback;
            }
            int value = ((Number) raw).intValue();
            return Math.max(min, Math.min(value, max));
        }

        /**
         * 读取有界长整数；非法输入回退默认值，避免负耗时或溢出配置。
         */
        private static long boundedLong(Object raw, long fallback, long min, long max) {
            if (!(raw instanceof Number)) {
                return fallback;
            }
            long value = ((Number) raw).longValue();
            return Math.max(min, Math.min(value, max));
        }
    }

    /** 一次实际 Trace 会话；管理 transformer、调用树、watchdog 和恢复状态。 */
    private static final class TraceSession {
        /** 最终被选中并作为 Trace 根边界的反射方法。 */
        final Method method;
        /** 需要临时重转换并在调用后恢复的目标类。 */
        final Class<?> targetClass;
        /** 当前 Trace 的节点、耗时和时长限制。 */
        final TraceOptions options;
        /** 代表目标方法本身的 Trace 根节点。 */
        final TraceNode root;
        /** 当前调用线程尚未退出的调用点栈。 */
        final Deque<TraceFrame> stack = new ArrayDeque<TraceFrame>();
        /** 会话是否仍接受 bootstrap Spy 事件。 */
        final AtomicBoolean active = new AtomicBoolean(true);
        /** transformer 和目标类是否已经执行过恢复清理。 */
        final AtomicBoolean cleaned = new AtomicBoolean(false);
        /** 只负责当前目标类和准确方法描述符的临时 transformer。 */
        final TraceTransformer transformer;

        /** 安装或增强失败时展示给调用方的原因。 */
        volatile String failureMessage;
        /** 字节码恢复异常时随 Trace 结果返回的警告。 */
        volatile String cleanupWarning;
        /** 节点达到上限后是否丢弃了后续调用点。 */
        volatile boolean truncated;
        /** watchdog 是否已经因超时停止采集。 */
        volatile boolean expired;
        /** 当前已经创建的非根调用节点数量。 */
        volatile int nodeCount;
        /** 当前会话的 watchdog 任务句柄。 */
        volatile ScheduledFuture<?> watchdog;

        /** 创建 Trace 会话；绑定最终方法并准备根节点和精确 transformer。 */
        TraceSession(Method method, TraceOptions options) {
            this.method = method;
            this.targetClass = method.getDeclaringClass();
            this.options = options;
            this.root = new TraceNode(targetClass.getName(), method.getName(), Type.getMethodDescriptor(method), -1);
            this.transformer = new TraceTransformer(targetClass, method);
        }

        /**
         * 安装 transformer 并重转换目标类；只有确认命中目标方法后才执行业务调用。
         */
        boolean install() {
            Instrumentation inst = instrumentation;
            if (inst == null) {
                failureMessage = "Instrumentation 不可用";
                return false;
            }
            try {
                // 可重转换 transformer 仅在本次会话存活，调用完成后必定移除。
                inst.addTransformer(transformer, true);
                inst.retransformClasses(targetClass);
                if (!transformer.transformed) {
                    cleanup(false);
                    failureMessage = transformer.failure == null
                            ? "没有在目标类中找到准确的方法字节码" : transformer.failure;
                    return false;
                }
                return true;
            } catch (Throwable t) {
                failureMessage = "目标类增强失败：" + AgentServer.safeMsg(t);
                cleanup(false);
                return false;
            }
        }

        /** 开始根方法计时；根节点由反射调用边界创建，不依赖额外字节码钩子。 */
        void startRoot() {
            root.startedNanos = System.nanoTime();
        }

        /**
         * 结束根方法计时；补齐尚未关闭的调用节点并记录业务异常类型。
         */
        void finishRoot(Throwable throwable) {
            long now = System.nanoTime();
            while (!stack.isEmpty()) {
                TraceFrame frame = stack.pop();
                if (frame.node != null) {
                    frame.node.costNanos = Math.max(0L, now - frame.startedNanos);
                    if (throwable != null && frame.node.throwable == null) {
                        frame.node.throwable = throwableText(throwable);
                    }
                }
            }
            root.costNanos = Math.max(0L, now - root.startedNanos);
            if (throwable != null) {
                root.throwable = throwableText(throwable);
            }
        }

        /**
         * watchdog 到期处理；立即停采并恢复字节码，但不尝试强杀仍在运行的业务线程。
         */
        void expire() {
            expired = true;
            active.set(false);
            cleanup(true);
        }

        /**
         * 移除 transformer 并重转换恢复原始字节码；使用原子标记保证并发清理幂等。
         */
        void cleanup(boolean fromWatchdog) {
            if (!cleaned.compareAndSet(false, true)) {
                return;
            }
            active.set(false);
            ScheduledFuture<?> timer = watchdog;
            if (!fromWatchdog && timer != null) {
                // 正常结束时取消未触发的 watchdog，避免稍后重复进入清理路径。
                timer.cancel(false);
            }
            Instrumentation inst = instrumentation;
            if (inst == null) {
                return;
            }
            try {
                // 先移除 transformer，再 retransform，JVM 会恢复到其它 transformer 组成的原字节码。
                inst.removeTransformer(transformer);
                if (inst.isModifiableClass(targetClass)) {
                    inst.retransformClasses(targetClass);
                }
            } catch (Throwable t) {
                cleanupWarning = "Trace 字节码恢复失败：" + AgentServer.safeMsg(t);
            }
        }

        /**
         * 记录调用开始；达到节点上限时仍压入空 Frame 维持 enter/exit 配对。
         */
        void enter(String owner, String methodName, String descriptor, int lineNumber) {
            if (!active.get()) {
                return;
            }
            long started = System.nanoTime();
            TraceNode node = null;
            if (nodeCount < options.maxNodes) {
                node = new TraceNode(owner.replace('/', '.'), methodName, descriptor, lineNumber);
                TraceNode parent = nearestParent();
                parent.children.add(node);
                nodeCount++;
            } else {
                truncated = true;
            }
            stack.push(new TraceFrame(node, started));
        }

        /** 记录调用成功退出；关闭最近一个 Frame 并计算独立调用耗时。 */
        void exit() {
            if (!active.get()) {
                // watchdog 停采后忽略迟到的退出事件，避免与已经冻结的调用栈错配。
                return;
            }
            closeFrame(null);
        }

        /** 记录调用异常退出；关闭最近一个 Frame 并保存异常类与简短消息。 */
        void error(Throwable throwable) {
            if (!active.get()) {
                // watchdog 停采后不再改写 Trace 树，原业务异常仍由增强字节码继续抛出。
                return;
            }
            closeFrame(throwable);
        }

        /**
         * 关闭最近调用节点；额外 exit 不影响业务，仅忽略不完整事件。
         */
        private void closeFrame(Throwable throwable) {
            if (stack.isEmpty()) {
                return;
            }
            TraceFrame frame = stack.pop();
            if (frame.node == null) {
                return;
            }
            frame.node.costNanos = Math.max(0L, System.nanoTime() - frame.startedNanos);
            if (throwable != null) {
                frame.node.throwable = throwableText(throwable);
            }
        }

        /**
         * 取得最近仍被采集的父节点；被节点上限跳过的 Frame 不改变树形归属。
         */
        private TraceNode nearestParent() {
            for (TraceFrame frame : stack) {
                if (frame.node != null) {
                    return frame.node;
                }
            }
            return root;
        }

        /**
         * 序列化追踪结果；按最小耗时过滤节点，并附带截断、超时和清理提示。
         */
        Map<String, Object> toMap() {
            Map<String, Object> out = new LinkedHashMap<String, Object>();
            out.put("ok", Boolean.TRUE);
            out.put("className", root.className);
            out.put("methodName", root.methodName);
            out.put("descriptor", root.descriptor);
            out.put("costNanos", Long.valueOf(root.costNanos));
            out.put("children", root.childrenToMaps(options.minCostNanos));
            out.put("instrumentedCalls", Integer.valueOf(transformer.instrumentedCalls));
            out.put("truncated", Boolean.valueOf(truncated));
            if (root.throwable != null) {
                out.put("throwable", root.throwable);
            }
            if (expired) {
                out.put("warning", "Trace 已到达超时上限并撤销增强；目标业务方法可能仍在运行");
            } else if (cleanupWarning != null) {
                out.put("warning", cleanupWarning);
            }
            return out;
        }
    }

    /** 调用栈帧；允许 node 为空以保持超过上限后的 enter/exit 配对。 */
    private static final class TraceFrame {
        /** 当前调用点节点；超过节点上限时允许为空。 */
        final TraceNode node;
        /** 当前调用点进入时的单调时钟纳秒值。 */
        final long startedNanos;

        /** 创建调用栈帧；保存可选节点与开始时间以配对退出事件。 */
        TraceFrame(TraceNode node, long startedNanos) {
            this.node = node;
            this.startedNanos = startedNanos;
        }
    }

    /** Trace 树节点；保存调用点、耗时、异常和递归调用产生的子节点。 */
    private static final class TraceNode {
        /** 调用点所属类的二进制名称。 */
        final String className;
        /** 调用点的方法名称。 */
        final String methodName;
        /** 调用点的 JVM 方法描述符。 */
        final String descriptor;
        /** 调用点对应的源码行号；不可用时为负数。 */
        final int lineNumber;
        /** 当前调用点内部采集到的同步子调用。 */
        final List<TraceNode> children = new ArrayList<TraceNode>();

        /** 根节点开始执行时的单调时钟纳秒值。 */
        long startedNanos;
        /** 当前节点从进入到退出的总耗时，单位纳秒。 */
        long costNanos;
        /** 当前调用异常的类型与简短消息；正常返回时为空。 */
        String throwable;

        /** 创建 Trace 节点；保存稳定的调用点标识和源码位置。 */
        TraceNode(String className, String methodName, String descriptor, int lineNumber) {
            this.className = className;
            this.methodName = methodName;
            this.descriptor = descriptor;
            this.lineNumber = lineNumber;
        }

        /**
         * 转换当前节点；字段保持稳定，便于前端按树形递归展示。
         */
        Map<String, Object> toMap(long minCostNanos) {
            Map<String, Object> out = new LinkedHashMap<String, Object>();
            out.put("className", className);
            out.put("methodName", methodName);
            out.put("descriptor", descriptor);
            out.put("lineNumber", Integer.valueOf(lineNumber));
            out.put("costNanos", Long.valueOf(costNanos));
            List<Map<String, Object>> visibleChildren = childrenToMaps(minCostNanos);
            if (!visibleChildren.isEmpty()) {
                out.put("children", visibleChildren);
            }
            if (throwable != null) {
                out.put("throwable", throwable);
            }
            return out;
        }

        /**
         * 按最小耗时过滤并转换子节点；异常节点无论耗时多少都保留。
         */
        List<Map<String, Object>> childrenToMaps(long minCostNanos) {
            List<Map<String, Object>> out = new ArrayList<Map<String, Object>>();
            for (TraceNode child : children) {
                if (child.costNanos >= minCostNanos || child.throwable != null) {
                    out.add(child.toMap(minCostNanos));
                }
            }
            return out;
        }
    }

    /** bootstrap TraceSpy 回调；只读取当前线程会话，不采集其它应用请求。 */
    private static final class TraceHandler implements TraceSpy.Handler {
        /** 把调用开始事件写入当前线程 Trace；普通线程没有会话时直接忽略。 */
        @Override
        public void enter(String owner, String method, String descriptor, int lineNumber) {
            TraceSession session = CURRENT.get();
            if (session != null) {
                session.enter(owner, method, descriptor, lineNumber);
            }
        }

        /** 把调用成功事件写入当前线程 Trace；保持与 enter 的栈顺序一致。 */
        @Override
        public void exit() {
            TraceSession session = CURRENT.get();
            if (session != null) {
                session.exit();
            }
        }

        /** 把调用异常事件写入当前线程 Trace；原异常仍由增强代码继续抛出。 */
        @Override
        public void error(Throwable throwable) {
            TraceSession session = CURRENT.get();
            if (session != null) {
                session.error(throwable);
            }
        }
    }

    /** 只增强一个类的一个方法；在每个非构造方法调用点织入 enter/exit/error 钩子。 */
    private static final class TraceTransformer implements ClassFileTransformer {
        /** 唯一允许转换的已加载目标类对象。 */
        final Class<?> targetClass;
        /** 唯一允许转换的方法名称。 */
        final String methodName;
        /** 唯一允许转换的方法 JVM 描述符。 */
        final String methodDescriptor;

        /** transformer 是否已经成功生成过目标类字节码。 */
        volatile boolean transformed;
        /** 目标方法中实际织入的同步调用点数量。 */
        volatile int instrumentedCalls;
        /** 字节码查找或生成失败时的简短原因。 */
        volatile String failure;

        /** 创建精确 transformer；使用类对象、方法名和描述符共同锁定增强目标。 */
        TraceTransformer(Class<?> targetClass, Method method) {
            this.targetClass = targetClass;
            this.methodName = method.getName();
            this.methodDescriptor = Type.getMethodDescriptor(method);
        }

        /**
         * 转换目标类字节码；使用 class 对象锁定 ClassLoader，避免同名类被误增强。
         */
        @Override
        public byte[] transform(ClassLoader loader, String className, Class<?> classBeingRedefined,
                                ProtectionDomain protectionDomain, byte[] classfileBuffer)
                throws IllegalClassFormatException {
            if (classBeingRedefined != targetClass) {
                return null;
            }
            try {
                ClassReader reader = new ClassReader(classfileBuffer);
                ClassNode node = new ClassNode(Opcodes.ASM9);
                reader.accept(node, ClassReader.EXPAND_FRAMES);
                MethodNode target = null;
                for (MethodNode candidate : node.methods) {
                    if (methodName.equals(candidate.name) && methodDescriptor.equals(candidate.desc)) {
                        target = candidate;
                        break;
                    }
                }
                if (target == null) {
                    failure = "目标方法字节码不存在：" + targetClass.getName() + "#" + methodName + methodDescriptor;
                    return null;
                }
                // 只改写最终方法，调用点之外的类和方法保持原字节码。
                instrumentedCalls = instrument(target);
                SafeClassWriter writer = new SafeClassWriter(reader,
                        ClassWriter.COMPUTE_FRAMES | ClassWriter.COMPUTE_MAXS, loader);
                node.accept(writer);
                transformed = true;
                return writer.toByteArray();
            } catch (Throwable t) {
                failure = "Trace 字节码生成失败：" + AgentServer.safeMsg(t);
                throw new IllegalClassFormatException(failure);
            }
        }

        /**
         * 给目标方法的同步调用点织入钩子；构造器调用因未初始化对象校验限制暂不增强。
         */
        private int instrument(MethodNode method) {
            int count = 0;
            int lineNumber = -1;
            List<MethodInsnNode> calls = new ArrayList<MethodInsnNode>();
            Map<MethodInsnNode, Integer> lines = new LinkedHashMap<MethodInsnNode, Integer>();
            for (AbstractInsnNode current = method.instructions.getFirst(); current != null; current = current.getNext()) {
                if (current instanceof LineNumberNode) {
                    lineNumber = ((LineNumberNode) current).line;
                } else if (current instanceof MethodInsnNode) {
                    MethodInsnNode call = (MethodInsnNode) current;
                    if (!"<init>".equals(call.name) && !SPY_OWNER.equals(call.owner)) {
                        calls.add(call);
                        lines.put(call, Integer.valueOf(lineNumber));
                    }
                }
            }
            for (MethodInsnNode call : calls) {
                // 每个调用点使用独立 try/catch，异常记录后在原位置重新抛出，保持外层控制流。
                weaveCall(method, call, lines.get(call).intValue());
                count++;
            }
            return count;
        }

        /**
         * 织入一个调用点；成功路径保留返回值栈，异常路径记录后继续抛给原有 catch。
         */
        private void weaveCall(MethodNode method, MethodInsnNode call, int lineNumber) {
            InsnList before = new InsnList();
            before.add(new LdcInsnNode(call.owner));
            before.add(new LdcInsnNode(call.name));
            before.add(new LdcInsnNode(call.desc));
            before.add(new LdcInsnNode(Integer.valueOf(lineNumber)));
            before.add(new MethodInsnNode(Opcodes.INVOKESTATIC, SPY_OWNER, "enter",
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;I)V", false));
            LabelNode start = new LabelNode();
            before.add(start);
            method.instructions.insertBefore(call, before);

            LabelNode end = new LabelNode();
            LabelNode handler = new LabelNode();
            LabelNode done = new LabelNode();
            InsnList after = new InsnList();
            after.add(end);
            after.add(new MethodInsnNode(Opcodes.INVOKESTATIC, SPY_OWNER, "exit", "()V", false));
            after.add(new JumpInsnNode(Opcodes.GOTO, done));
            after.add(handler);
            after.add(new InsnNode(Opcodes.DUP));
            after.add(new MethodInsnNode(Opcodes.INVOKESTATIC, SPY_OWNER, "error", "(Ljava/lang/Throwable;)V", false));
            after.add(new InsnNode(Opcodes.ATHROW));
            after.add(done);
            method.instructions.insert(call, after);
            // 内层异常处理器必须排在原处理器前，记录后在原 try 范围内重抛以保持业务 catch 生效。
            method.tryCatchBlocks.add(0, new TryCatchBlockNode(start, end, handler, "java/lang/Throwable"));
        }
    }

    /** ClassWriter 公共父类解析兜底；目标 ClassLoader 无法加载类型时退回 Object。 */
    private static final class SafeClassWriter extends ClassWriter {
        /** 用于解析目标应用类型层次的类加载器。 */
        final ClassLoader loader;

        /** 创建安全 ClassWriter；保留目标类读取器并绑定其类加载器。 */
        SafeClassWriter(ClassReader reader, int flags, ClassLoader loader) {
            super(reader, flags);
            this.loader = loader;
        }

        /**
         * 计算栈帧公共父类；优先使用目标类加载器，失败时返回 Object 保证增强可恢复。
         */
        @Override
        protected String getCommonSuperClass(String left, String right) {
            try {
                ClassLoader use = loader == null ? ClassLoader.getSystemClassLoader() : loader;
                Class<?> leftClass = Class.forName(left.replace('/', '.'), false, use);
                Class<?> rightClass = Class.forName(right.replace('/', '.'), false, use);
                if (leftClass.isAssignableFrom(rightClass)) {
                    return left;
                }
                if (rightClass.isAssignableFrom(leftClass)) {
                    return right;
                }
                if (leftClass.isInterface() || rightClass.isInterface()) {
                    return "java/lang/Object";
                }
                do {
                    leftClass = leftClass.getSuperclass();
                } while (leftClass != null && !leftClass.isAssignableFrom(rightClass));
                return leftClass == null ? "java/lang/Object" : leftClass.getName().replace('.', '/');
            } catch (Throwable ignored) {
                return "java/lang/Object";
            }
        }
    }

    /**
     * 压缩异常文本；只暴露类型和单行消息，避免 Trace 输出携带完整堆栈造成过大响应。
     */
    private static String throwableText(Throwable throwable) {
        if (throwable == null) {
            return null;
        }
        String message = throwable.getMessage();
        if (message == null || message.isEmpty()) {
            return throwable.getClass().getName();
        }
        String oneLine = message.replace('\n', ' ').replace('\r', ' ');
        if (oneLine.length() > 300) {
            oneLine = oneLine.substring(0, 300) + "...";
        }
        return throwable.getClass().getName() + ": " + oneLine;
    }
}
