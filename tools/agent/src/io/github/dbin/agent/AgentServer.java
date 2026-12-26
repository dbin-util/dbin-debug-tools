package io.github.dbin.agent;

import com.sun.net.httpserver.Headers;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpHandler;
import com.sun.net.httpserver.HttpServer;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.instrument.Instrumentation;
import java.lang.management.ManagementFactory;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.ThreadFactory;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

/**
 * Loopback-only HTTP server running inside the target JVM.
 * Serves only POST /api, and every request (including version and stop) must
 * authenticate with `Authorization: Bearer <token>`. Only the SHA-256 of the
 * token is retained in memory; tokens are never logged.
 */
final class AgentServer {
    private static final List<AgentServer> ACTIVE = new ArrayList<AgentServer>();
    private static final int MAX_BODY_BYTES = 16 * 1024 * 1024;

    private final HttpServer server;
    private final ExecutorService httpPool;
    private final ExecutorService workerPool;
    private final byte[] tokenHash;
    private volatile boolean stopped;

    private AgentServer(HttpServer server, String token) {
        this.server = server;
        this.tokenHash = sha256(token);
        this.httpPool = Executors.newFixedThreadPool(4, daemonFactory("dbin-agent-http"));
        this.workerPool = Executors.newCachedThreadPool(daemonFactory("dbin-agent-invoke"));
    }

    private static byte[] sha256(String value) {
        try {
            return java.security.MessageDigest.getInstance("SHA-256")
                    .digest(value.getBytes(StandardCharsets.UTF_8));
        } catch (java.security.NoSuchAlgorithmException e) {
            throw new IllegalStateException("SHA-256 unavailable", e);
        }
    }

    private boolean authorized(HttpExchange exchange) {
        String header = exchange.getRequestHeaders().getFirst("Authorization");
        if (header == null || !header.startsWith("Bearer ")) return false;
        String presented = header.substring(7).trim();
        if (presented.isEmpty()) return false;
        return java.security.MessageDigest.isEqual(tokenHash, sha256(presented));
    }

    private static ThreadFactory daemonFactory(final String prefix) {
        return new ThreadFactory() {
            private int seq;
            @Override
            public synchronized Thread newThread(Runnable r) {
                Thread t = new Thread(r, prefix + "-" + (++seq));
                t.setDaemon(true);
                return t;
            }
        };
    }

    static void start(int port, String token, Instrumentation inst) throws IOException {
        Invoker.instrumentation = inst;
        synchronized (ACTIVE) {
            // Replace any previous instance of our agent in this JVM so re-binding
            // or port changes never leak old HTTP listeners.
            for (AgentServer old : ACTIVE) {
                old.stopNow();
            }
            ACTIVE.clear();

            HttpServer http = HttpServer.create(new InetSocketAddress(InetAddress.getByName("127.0.0.1"), port), 16);
            AgentServer instance = new AgentServer(http, token);
            // Register only the single API endpoint; every other path is answered 404
            // by the JDK server without entering our handler.
            http.createContext("/api", new HttpHandler() {
                @Override
                public void handle(HttpExchange exchange) throws IOException {
                    instance.handle(exchange);
                }
            });
            http.setExecutor(instance.httpPool);
            http.start();
            ACTIVE.add(instance);
            System.out.println("[dbin-agent] listening on http://127.0.0.1:" + port + "/api (loopback only, bearer token required)");
        }
    }

    private void stopNow() {
        synchronized (this) {
            if (stopped) {
                return;
            }
            stopped = true;
        }
        try {
            server.stop(0);
        } catch (Throwable ignored) {
        }
        httpPool.shutdownNow();
        workerPool.shutdownNow();
    }

    private void handle(HttpExchange exchange) throws IOException {
        try {
            if (!"POST".equalsIgnoreCase(exchange.getRequestMethod())) {
                respond(exchange, 405, fail("仅支持 POST /api"));
                return;
            }
            String path = exchange.getRequestURI().getPath();
            if (!"/api".equals(path)) {
                respond(exchange, 404, fail("未知路径（请使用 POST /api）"));
                return;
            }
            if (!authorized(exchange)) {
                Map<String, Object> unauthorized = fail("未授权：缺少或错误的访问令牌");
                unauthorized.put("code", "unauthorized");
                unauthorized.put("agent", "dbin-agent");
                respond(exchange, 401, unauthorized);
                return;
            }
            byte[] bytes = readAll(exchange.getRequestBody(), MAX_BODY_BYTES);
            Object parsed;
            try {
                parsed = Json.parse(new String(bytes, StandardCharsets.UTF_8));
            } catch (Throwable t) {
                respond(exchange, 200, fail("请求 JSON 解析失败：" + safeMsg(t)));
                return;
            }
            if (!(parsed instanceof Map<?, ?>)) {
                respond(exchange, 200, fail("请求必须是 JSON 对象"));
                return;
            }
            @SuppressWarnings("unchecked")
            Map<String, Object> req = (Map<String, Object>) parsed;
            Object actionObj = req.get("action");
            String action = actionObj == null ? "" : String.valueOf(actionObj);

            Map<String, Object> response;
            try {
                response = dispatch(action, req, this);
            } catch (Throwable t) {
                response = fail(errorText(t));
            }
            respond(exchange, 200, response);

            if ("stop".equals(action)) {
                final List<AgentServer> snapshot;
                synchronized (ACTIVE) {
                    snapshot = new ArrayList<AgentServer>(ACTIVE);
                    ACTIVE.clear();
                }
                Thread closer = new Thread(new Runnable() {
                    @Override
                    public void run() {
                        try {
                            Thread.sleep(120);
                        } catch (InterruptedException ignored) {
                        }
                        for (AgentServer s : snapshot) {
                            s.stopNow();
                        }
                    }
                }, "dbin-agent-stopper");
                closer.setDaemon(true);
                closer.start();
            }
        } catch (Throwable t) {
            try {
                respond(exchange, 200, fail(errorText(t)));
            } catch (Throwable ignored) {
                exchange.close();
            }
        }
    }

    private static Map<String, Object> dispatch(String action, Map<String, Object> req, AgentServer self) {
        if ("version".equals(action)) {
            String runtime = ManagementFactory.getRuntimeMXBean().getName();
            Map<String, Object> out = ok();
            out.put("agent", "dbin-agent");
            out.put("version", AgentEntry.VERSION);
            out.put("runtimeName", runtime);
            String pidText = runtime.contains("@") ? runtime.substring(0, runtime.indexOf('@')) : "";
            if (pidText.matches("\\d+")) {
                out.put("pid", Long.valueOf(pidText));
            }
            return out;
        }
        if ("stop".equals(action)) {
            return ok();
        }
        if ("springProperty".equals(action)) {
            String key = req.get("key") == null ? "" : String.valueOf(req.get("key"));
            Object value = Invoker.springProperty(key);
            Map<String, Object> out = ok();
            out.put("value", value == null ? null : String.valueOf(value));
            return out;
        }
        if ("jacksonReady".equals(action)) {
            Map<String, Object> out = ok();
            out.put("ready", Boolean.valueOf(Invoker.jacksonReady()));
            return out;
        }
        if ("invoke".equals(action)) {
            long timeoutMs = req.get("timeoutMs") instanceof Number
                    ? ((Number) req.get("timeoutMs")).longValue() : 300000L;
            if (timeoutMs < 500) timeoutMs = 500;
            final Map<String, Object> fReq = req;
            final AgentServer server = self;
            Future<Map<String, Object>> future = self.workerPool.submit(new Callable<Map<String, Object>>() {
                @Override
                public Map<String, Object> call() {
                    return Invoker.invoke(fReq);
                }
            });
            try {
                return future.get(timeoutMs, TimeUnit.MILLISECONDS);
            } catch (TimeoutException te) {
                future.cancel(true);
                Map<String, Object> out = fail("调用等待超时（超过 " + (timeoutMs / 1000) + " 秒）");
                out.put("code", "timeout");
                return out;
            } catch (InterruptedException ie) {
                Thread.currentThread().interrupt();
                return fail("调用被中断");
            } catch (Exception e) {
                Throwable cause = e.getCause() != null ? e.getCause() : e;
                return fail(errorText(cause));
            }
        }
        return fail("不支持的 action：" + action);
    }

    private static byte[] readAll(InputStream in, int max) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buf = new byte[8192];
        int n;
        int total = 0;
        while ((n = in.read(buf)) != -1) {
            total += n;
            if (total > max) {
                throw new IOException("请求体过大");
            }
            out.write(buf, 0, n);
        }
        return out.toByteArray();
    }

    private static void respond(HttpExchange exchange, int status, Map<String, Object> body) throws IOException {
        byte[] payload = Json.stringify(body).getBytes(StandardCharsets.UTF_8);
        Headers headers = exchange.getResponseHeaders();
        headers.set("Content-Type", "application/json; charset=utf-8");
        headers.set("Connection", "close");
        if (status == 401) {
            headers.set("WWW-Authenticate", "Bearer realm=\"dbin-agent\"");
        }
        try {
            exchange.sendResponseHeaders(status, payload.length);
            OutputStream os = exchange.getResponseBody();
            os.write(payload);
            os.flush();
            os.close();
        } finally {
            exchange.close();
        }
    }

    static Map<String, Object> ok() {
        Map<String, Object> m = new LinkedHashMap<String, Object>();
        m.put("state", "SUCCEEDED");
        return m;
    }

    static Map<String, Object> fail(String message) {
        Map<String, Object> m = new LinkedHashMap<String, Object>();
        m.put("state", "FAILED");
        m.put("message", message == null || message.isEmpty() ? "执行失败" : message);
        return m;
    }

    static String safeMsg(Throwable t) {
        String msg = t.getMessage();
        return msg == null || msg.isEmpty() ? t.getClass().getSimpleName() : msg;
    }

    static String errorText(Throwable t) {
        Throwable cur = t;
        while ((cur instanceof java.lang.reflect.InvocationTargetException
                || cur instanceof java.util.concurrent.ExecutionException
                || cur instanceof java.io.IOException && cur.getCause() != null && cur.getMessage() == null)
                && cur.getCause() != null) {
            cur = cur.getCause();
        }
        String msg = cur.getMessage();
        String cls = cur.getClass().getName();
        if (msg == null || msg.isEmpty()) {
            return cls;
        }
        if (cur instanceof IllegalArgumentException && msg.startsWith("参数")) {
            return msg;
        }
        return cls + ": " + msg;
    }
}
