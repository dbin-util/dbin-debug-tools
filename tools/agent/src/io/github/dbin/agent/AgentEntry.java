package io.github.dbin.agent;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.lang.instrument.Instrumentation;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.net.URL;
import java.net.URLClassLoader;

/**
 * Entry point of dbin-agent.jar.
 *
 * External launcher mode (`java -jar dbin-agent.jar <pid> <httpPort>`):
 * the per-session secret token is read from standard input (never from command
 * line arguments, never logged). It is then handed to `loadAgent` through the
 * JVM Attach API's in-process agent argument string, which is not part of the
 * target process's OS command line and is not printed by jps.
 *
 * In-process agent mode (`agentmain`): starts a small JDK HttpServer bound
 * strictly to 127.0.0.1 on the requested port, serving only `/api` and
 * verifying a pre-flight HMAC challenge proof and opening HMAC-authenticated, encrypted envelopes. If no valid token is supplied the
 * agent refuses to start (fail closed). No network download, no outbound calls.
 */
public final class AgentEntry {
    public static final String VERSION = "1.1.0";

    private AgentEntry() {}

    public static void main(String[] args) {
        try {
            if (args.length < 2 || !args[0].matches("\\d+")) {
                throw new IllegalArgumentException("usage: java -jar dbin-agent.jar <pid> <httpPort> (token via stdin)");
            }
            String pid = args[0];
            int port = Integer.parseInt(args[1]);
            if (port < 1 || port > 65535) {
                throw new IllegalArgumentException("invalid http port: " + port);
            }
            String token = readToken(System.in);
            if (!isValidToken(token)) {
                throw new IllegalArgumentException("a 64-hex session token must be provided on stdin");
            }
            File selfJar = new File(AgentEntry.class.getProtectionDomain().getCodeSource().getLocation().toURI());

            // Use JDK Attach API via reflection (available on JDK 8 through current JDKs).
            // JDK 8 puts com.sun.tools.attach in <JDK>/lib/tools.jar, which is not on the
            // class path of `java -jar`; fall back to loading it from tools.jar when the
            // runtime itself does not provide the API (JDK 9+ modules do).
            Class<?> vmClass;
            try {
                vmClass = Class.forName("com.sun.tools.attach.VirtualMachine");
            } catch (ClassNotFoundException notOnClasspath) {
                URL toolsJar = locateToolsJar();
                if (toolsJar == null) {
                    throw new IllegalStateException(
                            "无法加载 Attach API：需要完整 JDK 8+（JDK 8 的 lib/tools.jar 不存在，JRE 不能挂载 Agent）",
                            notOnClasspath);
                }
                URLClassLoader toolsLoader = new URLClassLoader(new URL[] { toolsJar }, AgentEntry.class.getClassLoader());
                vmClass = Class.forName("com.sun.tools.attach.VirtualMachine", true, toolsLoader);
            }
            Method attachMethod = vmClass.getMethod("attach", String.class);
            Method loadAgentMethod = vmClass.getMethod("loadAgent", String.class, String.class);
            Method detachMethod = vmClass.getMethod("detach");
            Object vm = attachMethod.invoke(null, pid);
            Throwable loadFailure = null;
            try {
                loadAgentMethod.invoke(vm, selfJar.getAbsolutePath(), port + " " + token);
            } catch (InvocationTargetException loadError) {
                Throwable cause = unwrap(loadError);
                // JDK 8 与 JDK 9+ 的 attach 协议返回码格式不同，跨版本时目标 JVM 已成功加载
                // Agent，但启动器会在解析返回值时抛异常（新客户端读 JDK 8 目标得到
                // AgentLoadException: 0，JDK 8 客户端读新目标得到 IOException:
                // Non-numeric value found - int expected）。这类有歧义的结果不能只看异常，
                // 必须用本次会话令牌完成 challenge 证明，确认 Agent 确实已在目标 PID 的
                // 本次端口上监听，才算挂载成功；否则保留原始错误。
                boolean verified = false;
                if (isCrossVersionAmbiguous(cause)) {
                    try {
                        verified = AgentServer.challengeVerified(port, token, pid);
                    } catch (Throwable ignored) {
                        // 精简运行时可能缺少 jdk.httpserver，无法验证则保留原始错误。
                        verified = false;
                    }
                }
                if (!verified) {
                    loadFailure = cause;
                }
            } finally {
                try {
                    detachMethod.invoke(vm);
                } catch (Throwable ignored) {
                    // best effort detach
                }
            }
            if (loadFailure != null) {
                throw loadFailure;
            }
            System.out.println("dbin-agent attached to pid " + pid + " on 127.0.0.1:" + port);
        } catch (Throwable t) {
            Throwable cause = unwrap(t);
            System.err.println("dbin-agent attach failed: " + cause.getClass().getName()
                    + (cause.getMessage() != null ? ": " + cause.getMessage() : ""));
            System.exit(1);
        }
    }

    public static void agentmain(String args, Instrumentation inst) {
        startInProcess(args, inst);
    }

    public static void premain(String args, Instrumentation inst) {
        startInProcess(args, inst);
    }

    private static void startInProcess(String args, Instrumentation inst) {
        try {
            String trimmed = args == null ? "" : args.trim();
            String[] parts = trimmed.split("\\s+");
            if (parts.length != 2 || !parts[0].matches("\\d+")) {
                throw new IllegalArgumentException("expected '<httpPort> <64-hex token>' agent args");
            }
            int port = Integer.parseInt(parts[0]);
            String token = parts[1];
            if (port < 1 || port > 65535) {
                throw new IllegalArgumentException("invalid http port: " + port);
            }
            if (!isValidToken(token)) {
                throw new IllegalArgumentException("invalid session token");
            }
            AgentServer.start(port, token, inst);
        } catch (Throwable t) {
            Throwable cause = unwrap(t);
            System.err.println("dbin-agent start failed: " + cause.getClass().getName()
                    + (cause.getMessage() != null ? ": " + cause.getMessage() : ""));
        }
    }

    private static boolean isValidToken(String token) {
        if (token == null || token.length() != 64) return false;
        for (int i = 0; i < token.length(); i++) {
            char c = token.charAt(i);
            boolean ok = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
            if (!ok) return false;
        }
        return true;
    }

    private static String readToken(InputStream in) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream(128);
        byte[] buf = new byte[256];
        int n;
        while ((n = in.read(buf)) != -1) {
            out.write(buf, 0, n);
            if (out.size() > 4096) break;
        }
        return new String(out.toByteArray(), java.nio.charset.StandardCharsets.UTF_8).trim();
    }

    private static Throwable unwrap(Throwable t) {
        while (t instanceof InvocationTargetException && t.getCause() != null) {
            t = t.getCause();
        }
        return t;
    }

    /**
     * JDK 8 的 Attach API 位于 &lt;JDK&gt;/lib/tools.jar（java -jar 时不在类路径上）。
     * java.home 在 JDK 8 下指向 &lt;JDK&gt;/jre，因此优先查 ../lib/tools.jar。
     */
    private static URL locateToolsJar() {
        String javaHome = System.getProperty("java.home", "");
        if (javaHome.isEmpty()) {
            return null;
        }
        File home = new File(javaHome);
        File[] candidates = new File[] {
            new File(home, "../lib/tools.jar"),
            new File(home, "lib/tools.jar"),
        };
        for (File candidate : candidates) {
            if (candidate.isFile()) {
                try {
                    return candidate.getCanonicalFile().toURI().toURL();
                } catch (Exception ignored) {
                    // try next candidate
                }
            }
        }
        return null;
    }

    /**
     * 是否为 JDK 8 与 JDK 9+ 之间 attach 返回码格式差异造成的歧义异常。
     * 命中时目标 JVM 可能已经成功加载 Agent，必须再用 challenge 证明确认。
     */
    private static boolean isCrossVersionAmbiguous(Throwable cause) {
        if (cause == null) {
            return false;
        }
        String className = cause.getClass().getName();
        String message = cause.getMessage() == null ? "" : cause.getMessage().trim();
        if ("com.sun.tools.attach.AgentLoadException".equals(className)) {
            // 新客户端读取 JDK 8 目标：旧协议只回整数返回码，成功即 "0"（目标总是回 0，
            // 失败信息只打印在目标 JVM 的 stderr），新客户端不识别该格式而当作错误文本。
            return "0".equals(message);
        }
        // JDK 8 客户端读取新目标：readInt 无法解析 "return code: 0" 文本行。
        return "java.io.IOException".equals(className) && message.contains("Non-numeric value found");
    }
}
