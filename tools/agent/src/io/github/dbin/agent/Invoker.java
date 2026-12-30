package io.github.dbin.agent;

import arthas.VmTool;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.instrument.Instrumentation;
import java.lang.reflect.Array;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.lang.reflect.ParameterizedType;
import java.lang.reflect.Type;
import java.math.BigDecimal;
import java.math.BigInteger;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.time.Instant;
import java.time.LocalDate;
import java.time.LocalDateTime;
import java.time.LocalTime;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collection;
import java.util.Collections;
import java.util.Comparator;
import java.util.Date;
import java.util.HashMap;
import java.util.HashSet;
import java.util.IdentityHashMap;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.UUID;
import java.util.WeakHashMap;

/**
 * In-process method invocation engine.
 *
 * Instance acquisition order mirrors the plugin's previous OGNL pipeline:
 *   1) live instances via official VmTool (JVMTI);
 *   2) Spring ApplicationContext.getBean by bean name;
 *   3) Spring ApplicationContext.getBean by type (loaded with that context's classloader);
 *   4) Spring AutowireCapableBeanFactory.createBean on a Web (or first) context;
 *   5) plain no-arg newInstance via thread context classloader.
 *
 * Once a target object is chosen and the method itself executes, business exceptions
 * are reported back immediately and never retried against other instances.
 */
final class Invoker {
    static volatile Instrumentation instrumentation;

    private static final String APP_CONTEXT = "org.springframework.context.ApplicationContext";
    private static final String MAPPER_CLASS = "com.fasterxml.jackson.databind.ObjectMapper";
    private static volatile VmTool vmTool;

    private static final Map<ClassLoader, MapperRef> MAPPERS =
            Collections.synchronizedMap(new WeakHashMap<ClassLoader, MapperRef>());

    private Invoker() {}

    // ── Public entry points ──────────────────────────────────────────────────

    @SuppressWarnings("unchecked")
    static Map<String, Object> invoke(Map<String, Object> req) {
        String className = str(req.get("className"));
        String beanName = req.get("beanName") == null ? "" : str(req.get("beanName"));
        String method = str(req.get("method"));
        boolean isStatic = Boolean.TRUE.equals(req.get("isStatic"));
        boolean useJackson = Boolean.TRUE.equals(req.get("useJackson"));
        List<Object> args = req.get("args") instanceof List<?>
                ? (List<Object>) req.get("args") : Collections.emptyList();
        long timeoutMs = req.get("timeoutMs") instanceof Number
                ? ((Number) req.get("timeoutMs")).longValue() : 300000L;

        // Trace 配置和结果绑定当前工作线程；普通请求会创建关闭状态的轻量上下文。
        TraceEngine.beginRequest(req.get("trace"), timeoutMs);
        Map<String, Object> res = null;
        List<String> trace = new ArrayList<String>();
        try {
            res = AgentServer.ok();
            InvocationDone done;
            if (isStatic) {
                done = invokeStatic(className, method, args, useJackson, trace);
            } else {
                done = invokeInstance(className, beanName, method, args, useJackson, trace);
            }
            res.put("value", done.value);
            if (done.via != null) {
                res.put("via", done.via);
            }
        } catch (TargetError e) {
            res = AgentServer.fail(e.getMessage());
        } catch (Throwable t) {
            String extra = trace.isEmpty() ? "" : "（已尝试：" + join(trace, "；") + "）";
            res = AgentServer.fail(AgentServer.errorText(t) + extra);
        } finally {
            // 无论业务成功还是异常，都附加已经生成的 Trace 结果并清理 ThreadLocal。
            if (res == null) {
                res = AgentServer.fail("调用未产生结果");
            }
            TraceEngine.finishRequest(res);
        }
        return res;
    }

    static boolean jacksonReady() {
        ClassLoader preferred = preferredContextClassLoader();
        if (mapperFor(preferred) != null) return true;
        if (mapperFor(Thread.currentThread().getContextClassLoader()) != null) return true;
        return mapperFor(ClassLoader.getSystemClassLoader()) != null;
    }

    static Object springProperty(String key) {
        List<Object> contexts = applicationContexts(5);
        Object firstValue = null;
        for (Object ctx : contexts) {
            try {
                Object val = contextGetProperty(ctx, key);
                if (val != null && String.valueOf(val).length() > 0) {
                    if (ctx.getClass().getName().contains("Web")) {
                        return val;
                    }
                    if (firstValue == null) firstValue = val;
                }
            } catch (Throwable ignored) {
                // try next context
            }
        }
        return firstValue;
    }

    // ── Top-level strategies ─────────────────────────────────────────────────

    private static final class InvocationDone {
        final String value;
        final String via;
        InvocationDone(String value, String via) { this.value = value; this.via = via; }
    }

    private static final class TargetError extends RuntimeException {
        TargetError(String msg) { super(msg); }
    }

    private static final class ArgError extends RuntimeException {
        ArgError(String msg) { super(msg); }
    }

    private static InvocationDone invokeStatic(String className, String method, List<Object> args,
                                               boolean useJackson, List<String> trace) {
        Class<?> cls = tryFindClass(className);
        if (cls != null) {
            Object mapper = useJackson ? mapperFor(cls.getClassLoader()) : null;
            String value = runOnTarget(cls, null, method, args, cls.getClassLoader(), mapper);
            return new InvocationDone(value, null);
        }
        trace.add("直接加载类失败");

        // Fallback: Spring createBean with DI, then invoke static method on that class.
        InvocationDone beanDone = trySpringCreateBean(className, method, args, useJackson, trace);
        if (beanDone != null) return beanDone;

        String hint = trace.isEmpty() ? "" : "（" + join(trace, "；") + "）";
        throw new TargetError("无法加载或定位静态方法所属类 " + className + "，已尝试直接调用与容器实例回退" + hint);
    }

    private static InvocationDone invokeInstance(String className, String beanName, String method,
                                                 List<Object> args, boolean useJackson, List<String> trace) {
        Class<?> cls = tryFindClass(className);
        boolean classMissing = (cls == null);
        boolean instancesEmpty = false;
        if (cls != null) {
            try {
                Object[] instances = vmTool().getInstances(cls, 1);
                if (instances != null && instances.length > 0 && instances[0] != null) {
                    Object inst = instances[0];
                    ClassLoader cl = inst.getClass().getClassLoader();
                    String value = runOnTarget(inst.getClass(), inst, method, args, cl, useJackson ? mapperFor(cl) : null);
                    return new InvocationDone(value, null);
                }
                instancesEmpty = true;
            } catch (TargetError e) {
                throw e;
            } catch (Throwable t) {
                trace.add("读取存活实例失败：" + AgentServer.safeMsg(t));
            }
        } else {
            trace.add("未找到已加载类 " + className);
        }

        List<Object> ctxs = applicationContexts(5);
        // 1. by bean name
        if (!beanName.isEmpty() && !ctxs.isEmpty()) {
            for (Object ctx : ctxs) {
                try {
                    if (!contextContainsBean(ctx, beanName)) continue;
                    Object bean = contextGetBeanByName(ctx, beanName);
                    if (bean != null) {
                        ClassLoader cl = bean.getClass().getClassLoader();
                        String value = runOnTarget(bean.getClass(), bean, method, args, cl, useJackson ? mapperFor(cl) : null);
                        return new InvocationDone(value, "springBean");
                    }
                } catch (TargetError e) {
                    throw e;
                } catch (Throwable t) {
                    trace.add("按 bean 名获取失败：" + AgentServer.safeMsg(unwrap(t)));
                }
            }
        }

        // 2. by type via context classloader
        for (Object ctx : ctxs) {
            try {
                ClassLoader ctxLoader = contextClassLoader(ctx);
                Class<?> type = loadClassIn(className, ctxLoader);
                if (!contextHasBeanType(ctx, type)) continue;
                Object bean = contextGetBeanByType(ctx, type);
                if (bean != null) {
                    ClassLoader cl = bean.getClass().getClassLoader();
                    String value = runOnTarget(bean.getClass(), bean, method, args, cl, useJackson ? mapperFor(cl) : null);
                    return new InvocationDone(value, "springBean");
                }
            } catch (TargetError e) {
                throw e;
            } catch (Throwable t) {
                trace.add("按类型获取 Bean 失败：" + AgentServer.safeMsg(unwrap(t)));
            }
        }

        // 3. Spring createBean (with dependency injection)
        InvocationDone created = trySpringCreateBean(className, method, args, useJackson, trace);
        if (created != null) return created;

        // 4. pure JVM no-arg newInstance via TCCL / class loader
        try {
            ClassLoader cl = firstClassLoaderFor(className, ctxs);
            Class<?> type = loadClassIn(className, cl);
            Object inst = newInstance(type);
            String value = runOnTarget(type, inst, method, args, type.getClassLoader(), useJackson ? mapperFor(type.getClassLoader()) : null);
            return new InvocationDone(value, "newInstance");
        } catch (TargetError e) {
            throw e;
        } catch (Throwable t) {
            trace.add("默认构造新建失败：" + AgentServer.safeMsg(unwrap(t)));
        }

        String hint = classMissing
                ? "类可能尚未被 JVM 加载，或包名/类名与运行的代码不一致"
                : (instancesEmpty
                    ? "类已加载，但 JVM 中还没有它的实例（Spring Bean 可能尚未初始化，或它不是 Spring Bean）"
                    : "未能获取可用实例");
        String detail = trace.isEmpty() ? "" : "；详情：" + join(trace, "；");
        throw new TargetError(hint + "；已尝试 Spring ApplicationContext 获取 Bean 与新建实例仍失败" + detail);
    }

    private static InvocationDone trySpringCreateBean(String className, String method, List<Object> args,
                                                     boolean useJackson, List<String> trace) {
        List<Object> ctxs = applicationContexts(5);
        if (ctxs.isEmpty()) {
            trace.add("无 Spring ApplicationContext");
            return null;
        }
        Object ctx = preferredContext(ctxs);
        try {
            ClassLoader ctxLoader = contextClassLoader(ctx);
            Class<?> type = loadClassIn(className, ctxLoader);
            Object bean = contextCreateBean(ctx, type);
            ClassLoader cl = bean != null ? bean.getClass().getClassLoader() : type.getClassLoader();
            String value = runOnTarget(bean != null ? bean.getClass() : type, bean, method, args, cl, useJackson ? mapperFor(cl) : null);
            return new InvocationDone(value, "newInstance");
        } catch (TargetError e) {
            throw e;
        } catch (Throwable t) {
            trace.add("容器 createBean 失败：" + AgentServer.safeMsg(unwrap(t)));
            return null;
        }
    }

    // ── Method selection, argument conversion & invocation ───────────────────

    private static String runOnTarget(Class<?> lookupClass, Object targetObj, String methodName,
                                      List<Object> args, ClassLoader cl, Object mapper) {
        List<Method> candidates = new ArrayList<Method>();
        for (Method m : lookupClass.getMethods()) {
            if (!m.getName().equals(methodName)) continue;
            if (m.getParameterTypes().length != args.size()) continue;
            if (targetObj == null && !Modifier.isStatic(m.getModifiers())) continue;
            candidates.add(m);
        }
        if (candidates.isEmpty()) {
            throw new TargetError("找不到方法 " + lookupClass.getName() + "#" + methodName + "（参数个数 " + args.size() + " 不匹配）");
        }
        Collections.sort(candidates, new Comparator<Method>() {
            @Override
            public int compare(Method a, Method b) {
                return Integer.compare(scoreTypes(a.getGenericParameterTypes(), args), scoreTypes(b.getGenericParameterTypes(), args));
            }
        });

        String lastConvErr = null;
        for (Method m : candidates) {
            Object[] converted;
            try {
                converted = convertAll(args, m.getGenericParameterTypes(), cl, mapper);
            } catch (ArgError e) {
                lastConvErr = e.getMessage();
                continue;
            }
            try {
                trySetAccessible(m);
                // 最终 Method 已确定后再进入 TraceEngine，保证重载方法只增强实际调用的描述符。
                Object result = TraceEngine.invoke(m, targetObj, converted);
                return serializeResult(result, cl, mapper);
            } catch (InvocationTargetException ite) {
                Throwable cause = unwrap(ite);
                if (cause instanceof InterruptedException) {
                    Thread.currentThread().interrupt();
                    throw new TargetError("方法执行被中断（超时或已取消）");
                }
                throw new TargetError("目标方法执行抛出异常：" + cause.getClass().getName()
                        + (cause.getMessage() != null && !cause.getMessage().isEmpty() ? ": " + cause.getMessage() : ""));
            } catch (IllegalAccessException e) {
                lastConvErr = "方法不可访问：" + e.getMessage();
            } catch (IllegalArgumentException e) {
                lastConvErr = "参数类型不匹配：" + e.getMessage();
            }
        }
        throw new TargetError("方法 " + methodName + " 参数转换失败：" + (lastConvErr == null ? "没有匹配的重载方法" : lastConvErr));
    }

    private static int scoreTypes(Type[] types, List<Object> args) {
        int total = 0;
        for (int i = 0; i < types.length; i++) {
            total += scoreOne(types[i], args.get(i));
        }
        return total;
    }

    private static int scoreOne(Type t, Object v) {
        Class<?> raw = rawClass(t);
        if (v == null) return raw.isPrimitive() ? 20 : 0;
        if (raw == String.class || raw == CharSequence.class) return v instanceof String ? 0 : 30;
        if (raw == int.class || raw == Integer.class || raw == long.class || raw == Long.class
                || raw == short.class || raw == Short.class || raw == byte.class || raw == Byte.class) {
            return v instanceof Number ? 1 : 20;
        }
        if (raw == double.class || raw == Double.class || raw == float.class || raw == Float.class) {
            return v instanceof Number ? 1 : 20;
        }
        if (raw == boolean.class || raw == Boolean.class) return v instanceof Boolean ? 0 : 20;
        if (raw == char.class || raw == Character.class) return v instanceof String && ((String) v).length() == 1 ? 0 : 25;
        if (raw.isEnum()) return v instanceof String || v instanceof Number ? 1 : 20;
        if (raw.isArray() || Collection.class.isAssignableFrom(raw)) return v instanceof List ? 0 : 25;
        if (Map.class.isAssignableFrom(raw)) return v instanceof Map ? 0 : 25;
        if (raw == Object.class) return 5;
        return v instanceof Map ? 2 : 10;
    }

    private static Object[] convertAll(List<Object> args, Type[] types, ClassLoader cl, Object mapper) {
        Object[] out = new Object[args.size()];
        for (int i = 0; i < types.length; i++) {
            try {
                out[i] = convert(args.get(i), types[i], cl, mapper, "第 " + (i + 1) + " 个参数");
            } catch (ArgError e) {
                throw new ArgError(e.getMessage());
            } catch (Throwable t) {
                throw new ArgError("第 " + (i + 1) + " 个参数转换异常：" + AgentServer.safeMsg(t));
            }
        }
        return out;
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    private static Object convert(Object val, Type type, ClassLoader cl, Object mapper, String label) {
        Class<?> raw = rawClass(type);
        if (val == null) {
            if (raw.isPrimitive()) throw new ArgError(label + " 不能为 null（基本类型 " + raw.getName() + "）");
            return null;
        }
        if (raw == Object.class) return val;
        try {
            if (raw == String.class || raw == CharSequence.class) {
                if (val instanceof String) return val;
                throw new ArgError(label + " 需要字符串");
            }
            if (raw == int.class || raw == Integer.class) return toInt(val, label);
            if (raw == long.class || raw == Long.class) return toLong(val, label);
            if (raw == short.class || raw == Short.class) return Short.valueOf(toInt(val, label).shortValue());
            if (raw == byte.class || raw == Byte.class) return Byte.valueOf(toInt(val, label).byteValue());
            if (raw == double.class || raw == Double.class) return toDouble(val, label);
            if (raw == float.class || raw == Float.class) return Float.valueOf(toDouble(val, label).floatValue());
            if (raw == boolean.class || raw == Boolean.class) {
                if (val instanceof Boolean) return val;
                if (val instanceof String && ("true".equalsIgnoreCase((String) val) || "false".equalsIgnoreCase((String) val))) {
                    return Boolean.valueOf(Boolean.parseBoolean((String) val));
                }
                throw new ArgError(label + " 需要布尔值");
            }
            if (raw == char.class || raw == Character.class) {
                if (val instanceof String && ((String) val).length() == 1) return Character.valueOf(((String) val).charAt(0));
                throw new ArgError(label + " 需要单字符字符串");
            }
            if (raw == BigDecimal.class) return new BigDecimal(val.toString().trim());
            if (raw == BigInteger.class) return new BigInteger(val.toString().trim());
            if (raw == UUID.class) return UUID.fromString(val.toString().trim());
            if (raw == LocalDate.class) return LocalDate.parse(val.toString().trim());
            if (raw == LocalDateTime.class) return LocalDateTime.parse(val.toString().trim());
            if (raw == LocalTime.class) return LocalTime.parse(val.toString().trim());
            if (raw == Instant.class) {
                if (val instanceof Number) return Instant.ofEpochMilli(((Number) val).longValue());
                return Instant.parse(val.toString().trim());
            }
            if (raw == Duration.class) {
                if (val instanceof Number) return Duration.ofMillis(((Number) val).longValue());
                return Duration.parse(val.toString().trim());
            }
            if (raw == Date.class) {
                if (val instanceof Number) return new Date(((Number) val).longValue());
                return new Date(Long.parseLong(val.toString().trim()));
            }
            if (raw.isEnum()) {
                if (val instanceof String) {
                    for (Object c : raw.getEnumConstants()) {
                        if (((Enum) c).name().equals(val)) return c;
                    }
                    throw new ArgError(label + " 的枚举值无效：" + val + "（可选 " + enumNames(raw) + "）");
                }
                if (val instanceof Number) {
                    Object[] cs = raw.getEnumConstants();
                    int idx = ((Number) val).intValue();
                    if (idx >= 0 && idx < cs.length) return cs[idx];
                    throw new ArgError(label + " 的枚举序号超出范围：" + idx);
                }
            }
            if (raw.isArray()) {
                if (!(val instanceof List)) throw new ArgError(label + " 需要 JSON 数组（" + raw.getComponentType().getSimpleName() + "[]）");
                List<?> list = (List<?>) val;
                Class<?> comp = raw.getComponentType();
                Object arr = Array.newInstance(comp, list.size());
                for (int i = 0; i < list.size(); i++) {
                    Object item = convert(list.get(i), comp, cl, mapper, label + "[" + i + "]");
                    Array.set(arr, i, item);
                }
                return arr;
            }
            if (Collection.class.isAssignableFrom(raw)) {
                if (!(val instanceof List)) throw new ArgError(label + " 需要 JSON 数组");
                Type elemType = typeArg(type, 0);
                Collection<Object> coll = newCollection(raw);
                int idx = 0;
                for (Object item : (List<?>) val) {
                    coll.add(convert(item, elemType != null ? elemType : Object.class, cl, mapper, label + "[" + (idx++) + "]"));
                }
                return coll;
            }
            if (Map.class.isAssignableFrom(raw)) {
                if (!(val instanceof Map)) throw new ArgError(label + " 需要 JSON 对象");
                Type keyType = typeArg(type, 0);
                Type valType = typeArg(type, 1);
                Map<Object, Object> map = newMap(raw);
                for (Map.Entry<?, ?> e : ((Map<?, ?>) val).entrySet()) {
                    Object k = keyType != null && keyType != String.class && !(keyType instanceof Class && ((Class) keyType).isPrimitive())
                            ? convertKey(String.valueOf(e.getKey()), keyType)
                            : e.getKey();
                    Object v = convert(e.getValue(), valType != null ? valType : Object.class, cl, mapper, label + "[" + e.getKey() + "]");
                    map.put(k, v);
                }
                return map;
            }

            // POJO / record / complex Java type: use the target's Jackson first.
            if (mapper != null) {
                return readWithJackson(mapper, Json.stringify(val), type);
            }
            return bindWithoutJackson(val, type, cl, mapper, label);
        } catch (ArgError e) {
            throw e;
        } catch (Throwable t) {
            throw new ArgError(label + " 转换失败：" + rootMessage(t));
        }
    }

    private static Object convertKey(String key, Type keyType) {
        Class<?> raw = rawClass(keyType);
        if (raw == Integer.class) return Integer.valueOf(key);
        if (raw == Long.class) return Long.valueOf(key);
        if (raw == UUID.class) return UUID.fromString(key);
        return key;
    }

    private static Integer toInt(Object val, String label) {
        if (val instanceof Number) return Integer.valueOf(((Number) val).intValue());
        try {
            return Integer.valueOf(Integer.parseInt(val.toString().trim()));
        } catch (Exception e) {
            throw new ArgError(label + " 需要整数");
        }
    }

    private static Long toLong(Object val, String label) {
        if (val instanceof Number) return Long.valueOf(((Number) val).longValue());
        try {
            return Long.valueOf(Long.parseLong(val.toString().trim()));
        } catch (Exception e) {
            throw new ArgError(label + " 需要整数");
        }
    }

    private static Double toDouble(Object val, String label) {
        if (val instanceof Number) return Double.valueOf(((Number) val).doubleValue());
        try {
            return Double.valueOf(Double.parseDouble(val.toString().trim()));
        } catch (Exception e) {
            throw new ArgError(label + " 需要数字");
        }
    }

    private static String enumNames(Class<?> enumClass) {
        StringBuilder sb = new StringBuilder();
        for (Object o : enumClass.getEnumConstants()) {
            if (sb.length() > 0) sb.append(" / ");
            sb.append(((Enum<?>) o).name());
        }
        return sb.toString();
    }

    @SuppressWarnings("unchecked")
    private static Collection<Object> newCollection(Class<?> raw) {
        if (!raw.isInterface() && !Modifier.isAbstract(raw.getModifiers())) {
            try {
                return (Collection<Object>) raw.getDeclaredConstructor().newInstance();
            } catch (Throwable ignored) {
            }
        }
        String name = raw.getName();
        if (Set.class.isAssignableFrom(raw)) {
            if (name.endsWith("TreeSet")) return new TreeSet<Object>();
            if (name.endsWith("HashSet") && !name.endsWith("LinkedHashSet")) return new HashSet<Object>();
            return new LinkedHashSet<Object>();
        }
        if (name.endsWith("LinkedList")) {
            // use java.util.LinkedList
            return new java.util.LinkedList<Object>();
        }
        return new ArrayList<Object>();
    }

    @SuppressWarnings("unchecked")
    private static Map<Object, Object> newMap(Class<?> raw) {
        if (!raw.isInterface() && !Modifier.isAbstract(raw.getModifiers())) {
            try {
                return (Map<Object, Object>) raw.getDeclaredConstructor().newInstance();
            } catch (Throwable ignored) {
            }
        }
        if (raw.getName().endsWith("TreeMap")) return new TreeMap<Object, Object>();
        if (raw.getName().endsWith("HashMap") && !raw.getName().endsWith("LinkedHashMap")) return new HashMap<Object, Object>();
        return new LinkedHashMap<Object, Object>();
    }

    private static Object bindWithoutJackson(Object val, Type type, ClassLoader cl, Object mapper, String label) throws Exception {
        if (!(val instanceof Map)) throw new ArgError(label + " 需要 JSON 对象（" + type + "）");
        Class<?> raw = rawClass(type);
        Map<?, ?> map = (Map<?, ?>) val;
        Constructor<?> noArg = null;
        try {
            noArg = raw.getDeclaredConstructor();
        } catch (NoSuchMethodException ignored) {
        }
        if (noArg != null) {
            trySetAccessible(noArg);
            Object bean = noArg.newInstance();
            for (Map.Entry<?, ?> e : map.entrySet()) {
                String name = String.valueOf(e.getKey());
                Field f = findField(raw, name);
                if (f != null) {
                    trySetAccessible(f);
                    Object v = convert(e.getValue(), f.getGenericType(), cl, mapper, label + "." + name);
                    f.set(bean, v);
                    continue;
                }
                Method setter = findSetter(raw, name);
                if (setter != null) {
                    trySetAccessible(setter);
                    setter.invoke(bean, convert(e.getValue(), setter.getGenericParameterTypes()[0], cl, mapper, label + "." + name));
                }
            }
            return bean;
        }
        // Record / immutable constructor fallback: match declared constructors by field count.
        Field[] fields = raw.getDeclaredFields();
        for (Constructor<?> c : raw.getDeclaredConstructors()) {
            if (c.getParameterTypes().length != fields.length && c.getParameterTypes().length != map.size()) continue;
            Type[] pt = c.getGenericParameterTypes();
            Object[] cargs = new Object[pt.length];
            for (int i = 0; i < pt.length; i++) {
                String fname = i < fields.length ? fields[i].getName() : ("arg" + i);
                Object rawVal = map.containsKey(fname) ? map.get(fname) : map.values().toArray()[i];
                cargs[i] = convert(rawVal, pt[i], cl, mapper, label + "." + fname);
            }
            trySetAccessible(c);
            return c.newInstance(cargs);
        }
        throw new ArgError(label + " 无法构造 " + raw.getName() + "（无可用构造器）");
    }

    private static Field findField(Class<?> cls, String name) {
        Class<?> c = cls;
        while (c != null && c != Object.class) {
            try {
                return c.getDeclaredField(name);
            } catch (NoSuchFieldException ignored) {
                c = c.getSuperclass();
            }
        }
        return null;
    }

    private static Method findSetter(Class<?> cls, String name) {
        String cap = name.isEmpty() ? name : Character.toUpperCase(name.charAt(0)) + name.substring(1);
        for (Method m : cls.getMethods()) {
            if ((m.getName().equals("set" + cap) || m.getName().equals(name)) && m.getParameterTypes().length == 1) {
                return m;
            }
        }
        return null;
    }

    // ── Result serialization ─────────────────────────────────────────────────

    private static String serializeResult(Object result, ClassLoader cl, Object mapper) {
        if (result == null) return "";
        if (result instanceof String) return (String) result;
        if (result instanceof Character || result instanceof Number || result instanceof Boolean) {
            return result.toString();
        }
        if (mapper != null) {
            try {
                MapperRef ref = refFor(mapper);
                return (String) ref.writeValueAsString.invoke(mapper, result);
            } catch (Throwable t) {
                // Fall back to built-in serializer if target Jackson rejects type.
            }
        }
        return Json.stringify(toJsonable(result, 0, new IdentityHashMap<Object, Boolean>()));
    }

    private static Object toJsonable(Object o, int depth, IdentityHashMap<Object, Boolean> seen) {
        if (o == null || o instanceof String || o instanceof Number || o instanceof Boolean) return o;
        if (o instanceof Character || o instanceof Enum<?>) return o.toString();
        if (depth > 6) return String.valueOf(o);
        if (seen.containsKey(o)) return "(circular)";
        seen.put(o, Boolean.TRUE);
        try {
            if (o instanceof Map<?, ?>) {
                Map<String, Object> m = new LinkedHashMap<String, Object>();
                for (Map.Entry<?, ?> e : ((Map<?, ?>) o).entrySet()) {
                    m.put(String.valueOf(e.getKey()), toJsonable(e.getValue(), depth + 1, seen));
                }
                return m;
            }
            if (o instanceof Iterable<?>) {
                List<Object> l = new ArrayList<Object>();
                for (Object item : (Iterable<?>) o) l.add(toJsonable(item, depth + 1, seen));
                return l;
            }
            if (o.getClass().isArray()) {
                List<Object> l = new ArrayList<Object>();
                int n = Array.getLength(o);
                for (int i = 0; i < n; i++) l.add(toJsonable(Array.get(o, i), depth + 1, seen));
                return l;
            }
            if (o instanceof Date || o instanceof UUID || o instanceof java.time.temporal.Temporal || o instanceof Duration) {
                return o.toString();
            }
            Map<String, Object> m = new LinkedHashMap<String, Object>();
            Class<?> c = o.getClass();
            while (c != null && c != Object.class) {
                for (Field f : c.getDeclaredFields()) {
                    if (Modifier.isStatic(f.getModifiers()) || f.isSynthetic() || m.containsKey(f.getName())) continue;
                    try {
                        trySetAccessible(f);
                        m.put(f.getName(), toJsonable(f.get(o), depth + 1, seen));
                    } catch (Throwable ignored) {
                    }
                }
                c = c.getSuperclass();
            }
            return m.isEmpty() ? String.valueOf(o) : m;
        } finally {
            seen.remove(o);
        }
    }

    // ── Jackson bridge (via application classloader) ─────────────────────────

    private static final class MapperRef {
        Object mapper;
        Method writeValueAsString;
        Method readValueClass;
        Method readValueJavaType;
        Object typeFactory;
        Method constructType;
    }

    private static Object mapperFor(ClassLoader cl) {
        ClassLoader loader = cl != null ? cl : Invoker.class.getClassLoader();
        MapperRef cached = MAPPERS.get(loader);
        if (cached != null) return cached.mapper;
        Class<?> mapperClass = null;
        try {
            mapperClass = Class.forName(MAPPER_CLASS, true, loader);
        } catch (Throwable ignored) {
            try {
                ClassLoader ctxCl = preferredContextClassLoader();
                if (ctxCl != null) mapperClass = Class.forName(MAPPER_CLASS, true, ctxCl);
            } catch (Throwable ignored2) {
            }
        }
        if (mapperClass == null) return null;
        try {
            Object mapper = mapperClass.getDeclaredConstructor().newInstance();
            // Register JSR310 and other modules found by this classloader (best effort).
            try {
                Method findModules = mapperClass.getMethod("findModules", ClassLoader.class);
                Object modules = findModules.invoke(null, loader);
                for (Method m : mapperClass.getMethods()) {
                    if (m.getName().equals("registerModules") && m.getParameterTypes().length == 1
                            && m.getParameterTypes()[0].isInstance(modules)) {
                        m.invoke(mapper, modules);
                        break;
                    }
                }
            } catch (Throwable ignored) {
            }
            MapperRef ref = new MapperRef();
            ref.mapper = mapper;
            ref.writeValueAsString = mapperClass.getMethod("writeValueAsString", Object.class);
            ref.readValueClass = mapperClass.getMethod("readValue", String.class, Class.class);
            ref.typeFactory = mapperClass.getMethod("getTypeFactory").invoke(mapper);
            ref.constructType = ref.typeFactory.getClass().getMethod("constructType", Type.class);
            Class<?> javaTypeClass = Class.forName("com.fasterxml.jackson.databind.JavaType", true, mapperClass.getClassLoader());
            ref.readValueJavaType = mapperClass.getMethod("readValue", String.class, javaTypeClass);
            MAPPERS.put(loader, ref);
            return mapper;
        } catch (Throwable t) {
            return null;
        }
    }

    private static MapperRef refFor(Object mapper) throws Exception {
        ClassLoader cl = mapper.getClass().getClassLoader();
        synchronized (MAPPERS) {
            for (MapperRef r : MAPPERS.values()) {
                if (r.mapper == mapper) return r;
            }
        }
        mapperFor(cl);
        synchronized (MAPPERS) {
            for (MapperRef r : MAPPERS.values()) {
                if (r.mapper == mapper) return r;
            }
        }
        throw new IllegalStateException("mapper ref missing");
    }

    private static Object readWithJackson(Object mapper, String json, Type type) throws Exception {
        MapperRef ref = refFor(mapper);
        try {
            if (type instanceof Class<?>) {
                return ref.readValueClass.invoke(mapper, json, (Class<?>) type);
            }
            Object javaType = ref.constructType.invoke(ref.typeFactory, type);
            return ref.readValueJavaType.invoke(mapper, json, javaType);
        } catch (InvocationTargetException e) {
            throw new ArgError("JSON 反序列化失败：" + rootMessage(unwrap(e)));
        }
    }

    // ── Spring reflection bridge ─────────────────────────────────────────────

    private static List<Object> applicationContexts(int limit) {
        Class<?> iface = findInterfaceDirect(APP_CONTEXT);
        if (iface == null) return Collections.emptyList();
        try {
            Object[] arr = vmTool().getInstances(iface, limit);
            if (arr == null || arr.length == 0) return Collections.emptyList();
            List<Object> out = new ArrayList<Object>();
            for (Object o : arr) {
                if (o != null) out.add(o);
            }
            return out;
        } catch (Throwable t) {
            return Collections.emptyList();
        }
    }

    private static Object preferredContext(List<Object> ctxs) {
        for (Object c : ctxs) {
            if (c.getClass().getName().contains("Web")) return c;
        }
        return ctxs.get(0);
    }

    private static ClassLoader preferredContextClassLoader() {
        List<Object> ctxs = applicationContexts(1);
        for (Object c : ctxs) {
            ClassLoader cl = contextClassLoader(c);
            if (cl != null) return cl;
        }
        List<Object> more = applicationContexts(5);
        for (Object c : more) {
            if (c.getClass().getName().contains("Web")) {
                ClassLoader cl = contextClassLoader(c);
                if (cl != null) return cl;
            }
        }
        return null;
    }

    private static Class<?> interfaceOf(Object ctx, String name) throws ClassNotFoundException {
        ClassLoader cl = ctx.getClass().getClassLoader();
        if (cl != null) return Class.forName(name, false, cl);
        return Class.forName(name, false, ClassLoader.getSystemClassLoader());
    }

    private static Method ifaceMethod(Class<?> iface, String name, Class<?>... params) throws Exception {
        Method m = iface.getMethod(name, params);
        trySetAccessible(m);
        return m;
    }

    private static Object invokeSpringMethod(Object target, Class<?> iface, String name, Class<?>[] paramTypes, Object[] args) throws Exception {
        try {
            return ifaceMethod(iface, name, paramTypes).invoke(target, args);
        } catch (InvocationTargetException e) {
            Throwable c = e.getCause();
            if (c instanceof Exception) throw (Exception) c;
            if (c instanceof Error) throw (Error) c;
            throw e;
        }
    }

    private static Object contextEnv(Object ctx) throws Exception {
        Class<?> appCtx = ctx.getClass().getClassLoader() != null
                ? Class.forName(APP_CONTEXT, false, ctx.getClass().getClassLoader()) : ctx.getClass();
        Method m = null;
        for (Method cand : appCtx.getMethods()) {
            if (cand.getName().equals("getEnvironment") && cand.getParameterTypes().length == 0) { m = cand; break; }
        }
        if (m == null) return null;
        trySetAccessible(m);
        return m.invoke(ctx);
    }

    private static Object contextGetProperty(Object ctx, String key) {
        try {
            Object env = contextEnv(ctx);
            if (env == null) return null;
            Class<?> envIface = Class.forName("org.springframework.core.env.Environment", false, env.getClass().getClassLoader());
            return invokeSpringMethod(env, envIface, "getProperty", new Class<?>[]{String.class}, new Object[]{key});
        } catch (Throwable t) {
            return null;
        }
    }

    private static boolean contextContainsBean(Object ctx, String name) throws Exception {
        Class<?> ctxIface = interfaceOf(ctx, APP_CONTEXT);
        Object r = invokeSpringMethod(ctx, ctxIface, "containsBean", new Class<?>[]{String.class}, new Object[]{name});
        return Boolean.TRUE.equals(r);
    }

    private static Object contextGetBeanByName(Object ctx, String name) throws Exception {
        Class<?> ctxIface = interfaceOf(ctx, APP_CONTEXT);
        return invokeSpringMethod(ctx, ctxIface, "getBean", new Class<?>[]{String.class}, new Object[]{name});
    }

    private static boolean contextHasBeanType(Object ctx, Class<?> type) throws Exception {
        Class<?> ctxIface = interfaceOf(ctx, APP_CONTEXT);
        Object names = invokeSpringMethod(ctx, ctxIface, "getBeanNamesForType", new Class<?>[]{Class.class}, new Object[]{type});
        return names instanceof String[] && ((String[]) names).length > 0;
    }

    private static Object contextGetBeanByType(Object ctx, Class<?> type) throws Exception {
        Class<?> ctxIface = interfaceOf(ctx, APP_CONTEXT);
        return invokeSpringMethod(ctx, ctxIface, "getBean", new Class<?>[]{Class.class}, new Object[]{type});
    }

    private static Object contextCreateBean(Object ctx, Class<?> type) throws Exception {
        Class<?> ctxIface = interfaceOf(ctx, APP_CONTEXT);
        Object factory = invokeSpringMethod(ctx, ctxIface, "getAutowireCapableBeanFactory", new Class<?>[0], new Object[0]);
        Class<?> factoryIface = Class.forName("org.springframework.beans.factory.config.AutowireCapableBeanFactory", false, ctx.getClass().getClassLoader());
        return invokeSpringMethod(factory, factoryIface, "createBean", new Class<?>[]{Class.class}, new Object[]{type});
    }

    private static ClassLoader contextClassLoader(Object ctx) {
        try {
            Class<?> ctxIface = interfaceOf(ctx, APP_CONTEXT);
            Object cl = invokeSpringMethod(ctx, ctxIface, "getClassLoader", new Class<?>[0], new Object[0]);
            if (cl instanceof ClassLoader) return (ClassLoader) cl;
        } catch (Throwable ignored) {
        }
        return ctx.getClass().getClassLoader();
    }

    private static ClassLoader firstClassLoaderFor(String className, List<Object> ctxs) {
        ClassLoader ctxCl = preferredContextClassLoader();
        if (ctxCl != null) return ctxCl;
        for (Object ctx : ctxs) {
            ClassLoader cl = contextClassLoader(ctx);
            if (cl != null) return cl;
        }
        ClassLoader tccl = Thread.currentThread().getContextClassLoader();
        return tccl != null ? tccl : ClassLoader.getSystemClassLoader();
    }

    // ── Class loading & reflection helpers ───────────────────────────────────

    private static final ThreadLocal<Boolean> IN_TRY_FIND = new ThreadLocal<Boolean>();

    private static Class<?> findInterfaceDirect(String name) {
        Instrumentation inst = instrumentation;
        if (inst != null) {
            try {
                Class<?>[] all = inst.getAllLoadedClasses();
                if (all != null) {
                    for (Class<?> c : all) {
                        if (c != null && name.equals(c.getName())) return c;
                    }
                }
            } catch (Throwable ignored) {
            }
        }
        for (ClassLoader cl : new ClassLoader[]{Thread.currentThread().getContextClassLoader(), ClassLoader.getSystemClassLoader()}) {
            if (cl == null) continue;
            try {
                return Class.forName(name, false, cl);
            } catch (Throwable ignored) {
            }
        }
        return null;
    }

    private static Class<?> tryFindClass(String name) {
        if (Boolean.TRUE.equals(IN_TRY_FIND.get())) {
            return findInterfaceDirect(name);
        }
        IN_TRY_FIND.set(Boolean.TRUE);
        try {
            return tryFindClassInner(name);
        } finally {
            IN_TRY_FIND.remove();
        }
    }

    private static Class<?> tryFindClassInner(String name) {
        // 1) Spring context classloader(s) and thread context classloader (can load lazy classes).
        for (Object ctx : applicationContexts(5)) {
            ClassLoader cl = contextClassLoader(ctx);
            if (cl != null) {
                try {
                    return Class.forName(name, true, cl);
                } catch (Throwable ignored) {
                }
            }
        }
        for (ClassLoader cl : new ClassLoader[]{Thread.currentThread().getContextClassLoader(), ClassLoader.getSystemClassLoader()}) {
            if (cl == null) continue;
            try {
                return Class.forName(name, true, cl);
            } catch (Throwable ignored) {
            }
        }
        // 2) Already loaded classes via Instrumentation (handles multi-classloader apps).
        return tryFindClassByScan(name);
    }

    private static Class<?> tryFindClassByScan(String name) {
        Instrumentation inst = instrumentation;
        if (inst != null) {
            try {
                Class<?>[] all = inst.getAllLoadedClasses();
                if (all != null) {
                    for (Class<?> c : all) {
                        if (c != null && name.equals(c.getName())) {
                            return c;
                        }
                    }
                }
            } catch (Throwable ignored) {
            }
        }
        for (ClassLoader cl : new ClassLoader[]{Thread.currentThread().getContextClassLoader(), ClassLoader.getSystemClassLoader(), Invoker.class.getClassLoader()}) {
            if (cl == null) continue;
            try {
                return Class.forName(name, false, cl);
            } catch (Throwable ignored) {
            }
        }
        return null;
    }

    private static Class<?> loadClassIn(String name, ClassLoader cl) throws ClassNotFoundException {
        if (cl != null) {
            try {
                return Class.forName(name, true, cl);
            } catch (ClassNotFoundException ignored) {
            }
        }
        Class<?> found = tryFindClassByScan(name);
        if (found != null) return found;
        throw new ClassNotFoundException(name);
    }

    private static Type typeArg(Type t, int index) {
        if (t instanceof ParameterizedType) {
            Type[] args = ((ParameterizedType) t).getActualTypeArguments();
            if (index < args.length) return args[index];
        }
        return null;
    }

    private static Class<?> rawClass(Type t) {
        if (t instanceof Class<?>) return (Class<?>) t;
        if (t instanceof ParameterizedType) return rawClass(((ParameterizedType) t).getRawType());
        return Object.class;
    }

    private static Object newInstance(Class<?> type) throws Exception {
        Constructor<?> c = type.getDeclaredConstructor();
        trySetAccessible(c);
        return c.newInstance();
    }

    @SuppressWarnings("deprecation")
    private static void trySetAccessible(java.lang.reflect.AccessibleObject ao) {
        try {
            if (!ao.isAccessible()) ao.setAccessible(true);
        } catch (Throwable ignored) {
        }
    }

    private static Throwable unwrap(Throwable t) {
        while ((t instanceof InvocationTargetException || t instanceof java.util.concurrent.ExecutionException) && t.getCause() != null) {
            t = t.getCause();
        }
        return t;
    }

    private static String rootMessage(Throwable t) {
        Throwable u = unwrap(t);
        String msg = u.getMessage();
        return u.getClass().getSimpleName() + (msg != null && !msg.isEmpty() ? ": " + msg : "");
    }

    private static String str(Object o) {
        return o == null ? "" : String.valueOf(o);
    }

    private static String join(List<String> list, String sep) {
        StringBuilder sb = new StringBuilder();
        for (String s : list) {
            if (sb.length() > 0) sb.append(sep);
            sb.append(s);
        }
        return sb.toString();
    }

    // ── Official VmTool native library bootstrap ─────────────────────────────

    private static synchronized VmTool vmTool() {
        if (vmTool != null) return vmTool;
        try {
            String os = System.getProperty("os.name", "").toLowerCase(Locale.ROOT);
            String arch = System.getProperty("os.arch", "").toLowerCase(Locale.ROOT);
            String fileName;
            if (os.contains("mac") || os.contains("darwin")) {
                fileName = "libArthasJniLibrary.dylib";
            } else if (os.contains("win")) {
                fileName = "libArthasJniLibrary-x64.dll";
            } else if (arch.contains("aarch64") || arch.contains("arm64")) {
                fileName = "libArthasJniLibrary-aarch64.so";
            } else {
                fileName = "libArthasJniLibrary-x64.so";
            }
            String suffix = fileName.substring(fileName.lastIndexOf('.'));
            File tmp = File.createTempFile("dbin-vmtool-", suffix);
            tmp.deleteOnExit();
            InputStream in = Invoker.class.getResourceAsStream("/native/" + fileName);
            if (in == null) throw new IOException("内置资源缺失 native/" + fileName);
            try {
                OutputStream out = new FileOutputStream(tmp);
                try {
                    byte[] buf = new byte[16384];
                    int n;
                    while ((n = in.read(buf)) != -1) out.write(buf, 0, n);
                } finally {
                    out.close();
                }
            } finally {
                in.close();
            }
            vmTool = VmTool.getInstance(tmp.getAbsolutePath());
            return vmTool;
        } catch (Throwable t) {
            throw new RuntimeException("内置 VmTool 原生库加载失败：" + AgentServer.errorText(t));
        }
    }
}
