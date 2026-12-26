package io.github.dbin.agent;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.lang.instrument.Instrumentation;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;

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
    public static final String VERSION = "1.0.2";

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
            Class<?> vmClass = Class.forName("com.sun.tools.attach.VirtualMachine");
            Method attachMethod = vmClass.getMethod("attach", String.class);
            Method loadAgentMethod = vmClass.getMethod("loadAgent", String.class, String.class);
            Method detachMethod = vmClass.getMethod("detach");
            Object vm = attachMethod.invoke(null, pid);
            try {
                loadAgentMethod.invoke(vm, selfJar.getAbsolutePath(), port + " " + token);
            } finally {
                try {
                    detachMethod.invoke(vm);
                } catch (Throwable ignored) {
                    // best effort detach
                }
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
}
