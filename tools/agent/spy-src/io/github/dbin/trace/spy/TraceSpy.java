package io.github.dbin.trace.spy;

/**
 * 向被增强业务类暴露稳定的 bootstrap 钩子；通过可替换 Handler 把事件转发给 Agent。
 */
public final class TraceSpy {
    /** 当前 Agent 注册的追踪处理器；为空时所有增强调用都快速返回。 */
    private static volatile Handler handler;

    /** 禁止实例化 bootstrap 工具类；所有增强入口均通过静态方法调用。 */
    private TraceSpy() {
    }

    /**
     * 定义 Agent 侧追踪回调；只传递调用点元数据、耗时边界和异常信息。
     */
    public interface Handler {
        /** 记录一个同步方法调用开始；由 Agent 使用线程上下文创建调用节点。 */
        void enter(String owner, String method, String descriptor, int lineNumber);

        /** 记录最近一次同步方法调用成功结束；由 Agent 计算耗时并关闭节点。 */
        void exit();

        /** 记录最近一次同步方法调用异常结束；由 Agent 保存异常类型并关闭节点。 */
        void error(Throwable throwable);
    }

    /**
     * 注册唯一追踪处理器；通过原子同步避免多个 Agent 会话相互覆盖。
     */
    public static synchronized boolean install(Handler candidate) {
        if (candidate == null) {
            return false;
        }
        if (handler == null) {
            // 首次 attach 时登记 Agent 处理器，后续增强事件统一转发给该实例。
            handler = candidate;
        }
        // 同一 Agent 重绑会复用静态处理器，视为幂等成功；其它处理器仍不得覆盖。
        return handler == candidate;
    }

    /**
     * 移除指定追踪处理器；只允许所有者清理，避免误删其它会话注册的处理器。
     */
    public static synchronized void remove(Handler candidate) {
        if (handler == candidate) {
            handler = null;
        }
    }

    /**
     * 转发调用开始事件；处理器异常被吞掉，保证追踪代码永不改变业务语义。
     */
    public static void enter(String owner, String method, String descriptor, int lineNumber) {
        Handler current = handler;
        if (current == null) {
            return;
        }
        try {
            // 追踪属于辅助能力，任何采集异常都不能中断原业务方法。
            current.enter(owner, method, descriptor, lineNumber);
        } catch (Throwable ignored) {
        }
    }

    /**
     * 转发调用成功事件；处理器异常被吞掉，避免影响原始返回值和操作数栈。
     */
    public static void exit() {
        Handler current = handler;
        if (current == null) {
            return;
        }
        try {
            // 成功退出只关闭当前线程最近的调用节点，不跨线程共享采集状态。
            current.exit();
        } catch (Throwable ignored) {
        }
    }

    /**
     * 转发调用异常事件；保留原异常对象并由增强字节码继续抛出。
     */
    public static void error(Throwable throwable) {
        Handler current = handler;
        if (current == null) {
            return;
        }
        try {
            // 仅记录异常类型和消息，原异常仍由被增强方法按照原控制流处理。
            current.error(throwable);
        } catch (Throwable ignored) {
        }
    }
}
