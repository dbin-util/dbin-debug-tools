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
import java.net.HttpURLConnection;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.security.SecureRandom;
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
import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;

/**
 * Loopback-only HTTP server running inside the target JVM.
 *
 * Serves only POST /api and knows exactly two request shapes:
 *  1. Unauthenticated, secret-free pre-flight handshake:
 *     {"action":"challenge","nonce":"<32 lower hex>"} -> returns HMAC-SHA256 proof of
 *     ("server\n<pid>\n<nonce>") keyed by kSrv plus the JVM pid. This lets the client
 *     prove it is talking to the attached agent BEFORE sending any invocation data.
 *  2. Sealed, authenticated envelopes for every real action (version, stop,
 *     springProperty, jacksonReady, invoke):
 *     {"sealed":true,"nonce":"<32 hex>","data":"<hex ciphertext>","mac":"<64 hex>"}.
 *     Method names, arguments and the session token travel only inside the ciphertext,
 *     encrypted under kEnc (SHA-256 counter keystream XOR) with HMAC-SHA256 integrity
 *     under kMac. The inner JSON must carry the session token (checked against the
 *     SHA-256 retained in memory) and this JVM's PID. Responses are likewise sealed
 *     with a fresh server nonce and bound to the request nonce.
 *
 * Only the SHA-256 of the session token is retained in memory (keys are derived from
 * that hash); raw tokens and plaintext payloads are never logged. There are no other
 * endpoints, no Telnet listener and no outbound HTTP/version checks.
 */
final class AgentServer {
    private static final List<AgentServer> ACTIVE = new ArrayList<AgentServer>();
    private static final int MAX_BODY_BYTES = 16 * 1024 * 1024;
    private static final SecureRandom RANDOM = new SecureRandom();
    private static final char[] HEX = "0123456789abcdef".toCharArray();

    private final HttpServer server;
    private final ExecutorService httpPool;
    private final ExecutorService workerPool;
    private final byte[] tokenHash;
    private final byte[] kSrv;
    private final byte[] kMac;
    private final byte[] kEnc;
    private final String pid;
    private volatile boolean stopped;

    private AgentServer(HttpServer server, String token) {
        this.server = server;
        this.tokenHash = sha256(token.getBytes(StandardCharsets.UTF_8));
        this.kSrv = derive("dbin-srv-v1:", tokenHash);
        this.kMac = derive("dbin-mac-v1:", tokenHash);
        this.kEnc = derive("dbin-enc-v1:", tokenHash);
        String runtime = ManagementFactory.getRuntimeMXBean().getName();
        this.pid = runtime.contains("@") ? runtime.substring(0, runtime.indexOf('@')) : runtime;
        this.httpPool = Executors.newFixedThreadPool(4, daemonFactory("dbin-agent-http"));
        this.workerPool = Executors.newCachedThreadPool(daemonFactory("dbin-agent-invoke"));
    }

    private static byte[] derive(String label, byte[] keySeed) {
        byte[] l = label.getBytes(StandardCharsets.US_ASCII);
        byte[] in = new byte[l.length + keySeed.length];
        System.arraycopy(l, 0, in, 0, l.length);
        System.arraycopy(keySeed, 0, in, l.length, keySeed.length);
        return sha256(in);
    }

    private static byte[] sha256(byte[] value) {
        try {
            return MessageDigest.getInstance("SHA-256").digest(value);
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException("SHA-256 unavailable", e);
        }
    }

    private static byte[] hmac(byte[] key, byte[] value) {
        try {
            Mac mac = Mac.getInstance("HmacSHA256");
            mac.init(new SecretKeySpec(key, "HmacSHA256"));
            return mac.doFinal(value);
        } catch (Exception e) {
            throw new IllegalStateException("HmacSHA256 unavailable", e);
        }
    }

    private static String hmacHex(byte[] key, String value) {
        return toHex(hmac(key, value.getBytes(StandardCharsets.US_ASCII)));
    }

    private static String toHex(byte[] data) {
        char[] out = new char[data.length * 2];
        for (int i = 0; i < data.length; i++) {
            int v = data[i] & 0xff;
            out[i * 2] = HEX[v >>> 4];
            out[i * 2 + 1] = HEX[v & 0x0f];
        }
        return new String(out);
    }

    private static byte[] fromHex(String s) {
        if (s == null || (s.length() & 1) != 0) return null;
        int n = s.length() / 2;
        byte[] out = new byte[n];
        for (int i = 0; i < n; i++) {
            int hi = Character.digit(s.charAt(i * 2), 16);
            int lo = Character.digit(s.charAt(i * 2 + 1), 16);
            if (hi < 0 || lo < 0) return null;
            out[i] = (byte) ((hi << 4) | lo);
        }
        return out;
    }

    private static boolean isLowerHex(String s, int len) {
        if (s == null || s.length() != len) return false;
        for (int i = 0; i < len; i++) {
            char c = s.charAt(i);
            if (!((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'))) return false;
        }
        return true;
    }

    private static String randomNonce() {
        byte[] b = new byte[16];
        RANDOM.nextBytes(b);
        return toHex(b);
    }

    /**
     * 校验 127.0.0.1:port 上确实是在 expectedPid 进程内、使用本次会话令牌启动的 Agent。
     * 与业务请求相同的零秘密 challenge + kSrv 证明，不发送任何令牌明文。
     * 仅由启动器在跨 JDK 版本挂载返回码存在歧义时调用，用来区分“Agent 已成功加载”
     * 与“加载失败”（JDK 8 目标的返回码恒为 0，失败只会写目标 JVM 的 stderr）。
     */
    static boolean challengeVerified(int port, String token, String expectedPid) {
        HttpURLConnection conn = null;
        try {
            byte[] serverKey = derive("dbin-srv-v1:", sha256(token.getBytes(StandardCharsets.UTF_8)));
            String nonce = randomNonce();
            byte[] body = ("{\"action\":\"challenge\",\"nonce\":\"" + nonce + "\"}")
                    .getBytes(StandardCharsets.UTF_8);
            conn = (HttpURLConnection) new URL("http://127.0.0.1:" + port + "/api").openConnection();
            conn.setConnectTimeout(1500);
            conn.setReadTimeout(2000);
            conn.setRequestMethod("POST");
            conn.setDoOutput(true);
            conn.setRequestProperty("Content-Type", "application/json");
            OutputStream out = conn.getOutputStream();
            try {
                out.write(body);
            } finally {
                out.close();
            }
            if (conn.getResponseCode() != 200) {
                return false;
            }
            String text;
            InputStream in = conn.getInputStream();
            try {
                ByteArrayOutputStream buf = new ByteArrayOutputStream();
                byte[] chunk = new byte[512];
                int n;
                while ((n = in.read(chunk)) != -1 && buf.size() < 8192) {
                    buf.write(chunk, 0, n);
                }
                text = new String(buf.toByteArray(), StandardCharsets.UTF_8);
            } finally {
                in.close();
            }
            Object parsed = Json.parse(text);
            if (!(parsed instanceof Map)) {
                return false;
            }
            Map<?, ?> answer = (Map<?, ?>) parsed;
            if (!"SUCCEEDED".equals(answer.get("state")) || !"dbin-agent".equals(answer.get("agent"))) {
                return false;
            }
            if (!(answer.get("pid") instanceof Number)) {
                return false;
            }
            String pid = Long.toString(((Number) answer.get("pid")).longValue());
            if (expectedPid != null && !expectedPid.isEmpty() && !expectedPid.equals(pid)) {
                return false;
            }
            String proof = answer.get("proof") instanceof String ? (String) answer.get("proof") : "";
            String expected = hmacHex(serverKey, "server\n" + pid + "\n" + nonce);
            return constantTimeEquals(proof, expected);
        } catch (Throwable ignored) {
            return false;
        } finally {
            if (conn != null) {
                conn.disconnect();
            }
        }
    }

    private static boolean constantTimeEquals(String a, String b) {
        if (a == null || b == null || a.length() != b.length()) {
            return false;
        }
        int diff = 0;
        for (int i = 0; i < a.length(); i++) {
            diff |= a.charAt(i) ^ b.charAt(i);
        }
        return diff == 0;
    }

    /** Keystream = SHA-256(kEnc || nonceRaw16 || counterBE8) blocks, XORed with data. */
    private static byte[] xorStream(byte[] data, byte[] key, String nonceHex) throws Exception {
        byte[] nonce = fromHex(nonceHex);
        if (nonce == null || nonce.length != 16) throw new IllegalArgumentException("bad nonce");
        byte[] out = new byte[data.length];
        long counter = 0;
        for (int off = 0; off < data.length; off += 32) {
            byte[] ctr = new byte[8];
            for (int j = 0; j < 8; j++) ctr[7 - j] = (byte) (counter >>> (8 * j));
            counter++;
            byte[] input = new byte[key.length + nonce.length + 8];
            System.arraycopy(key, 0, input, 0, key.length);
            System.arraycopy(nonce, 0, input, key.length, nonce.length);
            System.arraycopy(ctr, 0, input, key.length + nonce.length, 8);
            byte[] stream = sha256(input);
            int limit = Math.min(32, data.length - off);
            for (int j = 0; j < limit; j++) out[off + j] = (byte) (data[off + j] ^ stream[j]);
        }
        return out;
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
        try {
            // TraceSpy 必须先进入 bootstrap，随后 TraceEngine 才能安全链接其 Handler 接口。
            TraceBootstrap.install(inst);
            // 初始化只注册回调和检查重转换能力，不会在未开启 Trace 时增强任何业务类。
            TraceEngine.initialize(inst);
        } catch (Throwable t) {
            // Trace 是可选诊断能力，初始化失败不能阻止原有结构化调用服务启动。
            TraceEngine.disable("Trace 初始化失败：" + safeMsg(t));
        }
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
            System.out.println("[dbin-agent] listening on http://127.0.0.1:" + port + "/api (loopback only, challenge + sealed envelopes)");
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
                respond(exchange, 405, fail("仅支持 POST /api"), false);
                return;
            }
            String path = exchange.getRequestURI().getPath();
            if (!"/api".equals(path)) {
                respond(exchange, 404, fail("未知路径（请使用 POST /api）"), false);
                return;
            }
            byte[] bytes = readAll(exchange.getRequestBody(), MAX_BODY_BYTES);
            Object parsed;
            try {
                parsed = Json.parse(new String(bytes, StandardCharsets.UTF_8));
            } catch (Throwable t) {
                respond(exchange, 400, fail("请求 JSON 解析失败"), false);
                return;
            }
            if (!(parsed instanceof Map<?, ?>)) {
                respond(exchange, 400, fail("请求必须是 JSON 对象"), false);
                return;
            }
            @SuppressWarnings("unchecked")
            Map<String, Object> outer = (Map<String, Object>) parsed;

            String action0 = outer.get("action") == null ? "" : String.valueOf(outer.get("action"));
            if ("challenge".equals(action0) && !Boolean.TRUE.equals(outer.get("sealed"))) {
                // Secret-free server authentication handshake. Returns only an HMAC
                // proof under kSrv (derived from the session key); leaks nothing that
                // helps an attacker forge a session or decrypt envelopes.
                String nonce = outer.get("nonce") instanceof String ? (String) outer.get("nonce") : "";
                if (!isLowerHex(nonce, 32)) {
                    respond(exchange, 400, fail("nonce 格式不正确"), false);
                    return;
                }
                String proof = hmacHex(kSrv, "server\n" + pid + "\n" + nonce);
                Map<String, Object> out = ok();
                out.put("agent", "dbin-agent");
                out.put("version", AgentEntry.VERSION);
                out.put("pid", Long.valueOf(pid));
                out.put("proof", proof);
                respond(exchange, 200, out, false);
                return;
            }

            // Every real action requires a sealed envelope; no plaintext Bearer token
            // is ever accepted or required on the wire.
            String reqNonce = outer.get("nonce") instanceof String ? (String) outer.get("nonce") : "";
            String dataHex = outer.get("data") instanceof String ? (String) outer.get("data") : "";
            String macHex = outer.get("mac") instanceof String ? (String) outer.get("mac") : "";
            if (!Boolean.TRUE.equals(outer.get("sealed"))
                    || !isLowerHex(reqNonce, 32)
                    || !isLowerHex(macHex, 64)
                    || dataHex.isEmpty()
                    || (dataHex.length() & 1) != 0) {
                respond(exchange, 401, unauthorized(), true);
                return;
            }
            String expectedMac = hmacHex(kMac, "req\n" + reqNonce + "\n" + dataHex);
            if (!MessageDigest.isEqual(expectedMac.getBytes(StandardCharsets.US_ASCII),
                    macHex.getBytes(StandardCharsets.US_ASCII))) {
                respond(exchange, 401, unauthorized(), true);
                return;
            }
            byte[] cipher = fromHex(dataHex);
            Map<String, Object> req;
            try {
                byte[] plain = xorStream(cipher, kEnc, reqNonce);
                Object innerObj = Json.parse(new String(plain, StandardCharsets.UTF_8));
                if (!(innerObj instanceof Map<?, ?>)) {
                    respond(exchange, 401, unauthorized(), true);
                    return;
                }
                @SuppressWarnings("unchecked")
                Map<String, Object> inner = (Map<String, Object>) innerObj;
                req = inner;
            } catch (Throwable t) {
                respond(exchange, 401, unauthorized(), true);
                return;
            }

            String presentedToken = req.get("token") instanceof String ? (String) req.get("token") : "";
            String presentedPid = req.get("pid") == null ? "" : String.valueOf(req.get("pid"));
            if (!isLowerHex(presentedToken, 64)
                    || !MessageDigest.isEqual(tokenHash, sha256(presentedToken.getBytes(StandardCharsets.UTF_8)))
                    || !pid.equals(presentedPid)) {
                respond(exchange, 401, unauthorized(), true);
                return;
            }
            req.remove("token");
            req.remove("pid");

            Object actionObj = req.get("action");
            String action = actionObj == null ? "" : String.valueOf(actionObj);

            Map<String, Object> response;
            try {
                response = dispatch(action, req, this);
            } catch (Throwable t) {
                response = fail(errorText(t));
            }

            // Seal the response and bind its MAC to the request nonce so a port
            // replacement cannot replay a recorded response or forge results.
            String respNonce = randomNonce();
            String respData = toHex(xorStream(
                    Json.stringify(response).getBytes(StandardCharsets.UTF_8), kEnc, respNonce));
            String respMac = hmacHex(kMac, "resp\n" + reqNonce + "\n" + respNonce + "\n" + respData);
            Map<String, Object> sealed = new LinkedHashMap<String, Object>();
            sealed.put("sealed", Boolean.TRUE);
            sealed.put("nonce", respNonce);
            sealed.put("data", respData);
            sealed.put("mac", respMac);
            respond(exchange, 200, sealed, false);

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
                respond(exchange, 200, fail(errorText(t)), false);
            } catch (Throwable ignored) {
                exchange.close();
            }
        }
    }

    private static Map<String, Object> unauthorized() {
        Map<String, Object> m = fail("未授权：缺少或错误的会话认证信封");
        m.put("code", "unauthorized");
        m.put("agent", "dbin-agent");
        return m;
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

    private static void respond(HttpExchange exchange, int status, Map<String, Object> body, boolean challengeHeader) throws IOException {
        byte[] payload = Json.stringify(body).getBytes(StandardCharsets.UTF_8);
        Headers headers = exchange.getResponseHeaders();
        headers.set("Content-Type", "application/json; charset=utf-8");
        headers.set("Connection", "close");
        if (status == 401) {
            headers.set("WWW-Authenticate", "HMAC-SHA256 realm=\"dbin-agent\"");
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
