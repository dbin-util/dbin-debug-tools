package io.github.dbin.agent;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.lang.instrument.Instrumentation;
import java.util.jar.JarFile;

/**
 * 安装 bootstrap TraceSpy；从 Agent 内嵌资源释放独立 JAR 并加入 bootstrap 搜索路径。
 */
final class TraceBootstrap {
    /** 保持 bootstrap JAR 打开；Instrumentation 在 JVM 生命周期内持续从该文件加载 Spy。 */
    private static JarFile spyJar;

    /** 禁止实例化 bootstrap 安装器；Spy 在 JVM 维度只需安装一次。 */
    private TraceBootstrap() {
    }

    /**
     * 确保 TraceSpy 对所有业务 ClassLoader 可见；重复挂载时复用已经安装的 bootstrap JAR。
     */
    static synchronized void install(Instrumentation instrumentation) throws IOException {
        if (spyJar != null) {
            return;
        }
        if (instrumentation == null) {
            throw new IOException("Instrumentation 不可用，无法启用 Trace");
        }

        // Spy 独立放入 bootstrap，避免 Spring Boot 或容器 ClassLoader 看不到 Agent 类。
        InputStream input = TraceBootstrap.class.getResourceAsStream("/trace/trace-spy.jar");
        if (input == null) {
            throw new IOException("内置 trace-spy.jar 缺失");
        }
        File file = File.createTempFile("dbin-trace-spy-", ".jar");
        file.deleteOnExit();
        try {
            // 资源只来自签名 Agent JAR，释放到随机临时文件后立即交给 Instrumentation。
            copy(input, file);
        } finally {
            // 输入流来自当前 Agent JAR，构建完成后及时关闭避免持有额外文件句柄。
            input.close();
        }
        // JarFile 必须在 bootstrap 搜索期间保持打开，因此保存为静态字段到 JVM 退出。
        spyJar = new JarFile(file);
        instrumentation.appendToBootstrapClassLoaderSearch(spyJar);
    }

    /**
     * 复制 Spy 资源到临时文件；使用固定缓冲区避免把嵌套 JAR 整体驻留内存。
     */
    private static void copy(InputStream input, File file) throws IOException {
        FileOutputStream output = new FileOutputStream(file);
        try {
            byte[] buffer = new byte[8192];
            int count;
            while ((count = input.read(buffer)) != -1) {
                // 按实际读取长度写入，保证嵌套 JAR 字节不被填充数据污染。
                output.write(buffer, 0, count);
            }
        } finally {
            // 无论复制成功与否都关闭输出流，避免 Windows 上临时文件长期被锁定。
            output.close();
        }
    }
}
