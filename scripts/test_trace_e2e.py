#!/usr/bin/env python3
"""真实 JVM Trace 集成测试：attach Agent、加密调用、验证调用点树和恢复。"""
from __future__ import annotations

import hashlib
import hmac
import json
import secrets
import shutil
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
AGENT_JAR = ROOT / "assets" / "dbin-agent.jar"
PORT = 18763

TARGET_SOURCE = r"""
package tracefixture;

public final class TraceTarget {
    public static void main(String[] args) throws Exception {
        System.out.println("READY");
        System.out.flush();
        while (true) {
            Thread.sleep(1000L);
        }
    }

    public static String run(String name) {
        String normalized = normalize(name);
        return decorate(normalized);
    }

    private static String normalize(String value) {
        return value.trim().toUpperCase();
    }

    private static String decorate(String value) {
        return "HELLO " + value;
    }
}
"""


def sha256(value: bytes) -> bytes:
    """计算协议 SHA-256；与 Rust 和 Java Agent 的密钥派生保持一致。"""
    return hashlib.sha256(value).digest()


def session_keys(token: str) -> tuple[bytes, bytes, bytes]:
    """派生服务端证明、消息认证和加密密钥；标签与生产协议完全一致。"""
    seed = sha256(token.encode("utf-8"))
    # 域分离防止同一会话密钥在证明、MAC 和加密用途间交叉复用。
    return tuple(sha256(label + seed) for label in (
        b"dbin-srv-v1:", b"dbin-mac-v1:", b"dbin-enc-v1:"))


def xor_stream(data: bytes, key: bytes, nonce_hex: str) -> bytes:
    """执行协议计数器密钥流异或；用于生成请求密文并解开响应密文。"""
    nonce = bytes.fromhex(nonce_hex)
    output = bytearray(len(data))
    for offset in range(0, len(data), 32):
        # 每个分组使用递增 64 位大端计数器，逐字节对齐 AgentServer 实现。
        counter = (offset // 32).to_bytes(8, "big")
        block = sha256(key + nonce + counter)
        chunk = data[offset:offset + 32]
        output[offset:offset + len(chunk)] = bytes(a ^ b for a, b in zip(chunk, block))
    return bytes(output)


def post_json(payload: dict, timeout: float = 10.0) -> dict:
    """向回环 Agent 发送 JSON；使用短连接模拟插件宿主的 HTTP 行为。"""
    request = urllib.request.Request(
        f"http://127.0.0.1:{PORT}/api",
        data=json.dumps(payload, separators=(",", ":")).encode("utf-8"),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    # 响应必须是 JSON 对象，协议格式错误直接让集成测试失败。
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.loads(response.read().decode("utf-8"))


def call_api(token: str, pid: int, payload: dict) -> dict:
    """完成零秘密挑战和加密请求；验证响应 MAC 后返回解密的业务对象。"""
    key_server, key_mac, key_enc = session_keys(token)
    challenge_nonce = secrets.token_hex(16)
    challenge = post_json({"action": "challenge", "nonce": challenge_nonce})
    proof_text = f"server\n{pid}\n{challenge_nonce}".encode("ascii")
    expected_proof = hmac.new(key_server, proof_text, hashlib.sha256).hexdigest()
    if challenge.get("pid") != pid or not hmac.compare_digest(challenge.get("proof", ""), expected_proof):
        raise RuntimeError(f"Agent 身份证明不匹配：{challenge}")

    inner = dict(payload)
    inner["token"] = token
    inner["pid"] = str(pid)
    request_nonce = secrets.token_hex(16)
    plain = json.dumps(inner, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    data_hex = xor_stream(plain, key_enc, request_nonce).hex()
    mac_text = f"req\n{request_nonce}\n{data_hex}".encode("ascii")
    envelope = {
        "sealed": True,
        "nonce": request_nonce,
        "data": data_hex,
        "mac": hmac.new(key_mac, mac_text, hashlib.sha256).hexdigest(),
    }
    response = post_json(envelope)
    response_nonce = response["nonce"]
    response_data = response["data"]
    response_mac_text = f"resp\n{request_nonce}\n{response_nonce}\n{response_data}".encode("ascii")
    expected_mac = hmac.new(key_mac, response_mac_text, hashlib.sha256).hexdigest()
    if not hmac.compare_digest(response.get("mac", ""), expected_mac):
        raise RuntimeError("Agent 响应 MAC 校验失败")
    # 只有 MAC 通过后才解密和解析业务响应，避免把伪造数据当成测试结果。
    decoded = xor_stream(bytes.fromhex(response_data), key_enc, response_nonce)
    return json.loads(decoded.decode("utf-8"))


def wait_ready(process: subprocess.Popen[str]) -> None:
    """等待目标 JVM 完成启动；避免 attach 时主类尚未进入稳定等待状态。"""
    deadline = time.time() + 10
    while time.time() < deadline:
        line = process.stdout.readline() if process.stdout else ""
        if line.strip() == "READY":
            return
        if process.poll() is not None:
            raise RuntimeError("目标 JVM 提前退出")
    raise TimeoutError("等待目标 JVM 启动超时")


def main() -> None:
    """构建测试类并完成 Trace 与恢复断言；结束时总是停止 Agent 和目标 JVM。"""
    java = shutil.which("java")
    javac = shutil.which("javac")
    if not java or not javac:
        raise SystemExit("需要 PATH 中可用的 java 和 javac")
    if not AGENT_JAR.is_file():
        raise SystemExit("assets/dbin-agent.jar 不存在，请先运行 scripts/build_agent.py")

    token = secrets.token_hex(32)
    target = None
    with tempfile.TemporaryDirectory() as temp:
        temp_path = Path(temp)
        source = temp_path / "tracefixture" / "TraceTarget.java"
        source.parent.mkdir(parents=True)
        source.write_text(TARGET_SOURCE, encoding="utf-8")
        # 测试类保持 Java 8 字节码，覆盖 Agent 声明支持的最低目标版本。
        subprocess.run([javac, "--release", "8", "-d", temp, str(source)], check=True)
        target = subprocess.Popen(
            [java, "-cp", temp, "tracefixture.TraceTarget"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            # 先确认目标进程稳定，再通过 Agent 启动器执行真实 JDK Attach。
            wait_ready(target)
            attached = subprocess.run(
                [java, "-jar", str(AGENT_JAR), str(target.pid), str(PORT)],
                input=token,
                text=True,
                capture_output=True,
                timeout=20,
            )
            if attached.returncode != 0:
                raise RuntimeError(f"Agent attach 失败：{attached.stdout}\n{attached.stderr}")

            traced = call_api(token, target.pid, {
                "action": "invoke",
                "className": "tracefixture.TraceTarget",
                "beanName": "",
                "method": "run",
                "isStatic": True,
                "args": [" codex "],
                "useJackson": False,
                "timeoutMs": 10000,
                "trace": {"enabled": True, "maxNodes": 100, "minCostNanos": 0},
            })
            if traced.get("state") != "SUCCEEDED" or traced.get("value") != "HELLO CODEX":
                raise AssertionError(f"Trace 调用返回异常：{traced}")
            trace = traced.get("trace") or {}
            children = trace.get("children") or []
            methods = [child.get("methodName") for child in children]
            if not trace.get("ok") or "normalize" not in methods or "decorate" not in methods:
                raise AssertionError(f"未捕获预期调用点：{trace}")

            plain = call_api(token, target.pid, {
                "action": "invoke",
                "className": "tracefixture.TraceTarget",
                "beanName": "",
                "method": "run",
                "isStatic": True,
                "args": [" again "],
                "useJackson": False,
                "timeoutMs": 10000,
            })
            if plain.get("value") != "HELLO AGAIN" or "trace" in plain:
                raise AssertionError(f"普通调用或字节码恢复异常：{plain}")

            # 停止后重新 attach 同一 JVM，验证 bootstrap Spy 重复安装是幂等的且 Trace 不会失效。
            stopped = call_api(token, target.pid, {"action": "stop"})
            if stopped.get("state") != "SUCCEEDED":
                raise AssertionError(f"停止 Agent 失败：{stopped}")
            time.sleep(0.3)
            token = secrets.token_hex(32)
            reattached = subprocess.run(
                [java, "-jar", str(AGENT_JAR), str(target.pid), str(PORT)],
                input=token,
                text=True,
                capture_output=True,
                timeout=20,
            )
            if reattached.returncode != 0:
                raise RuntimeError(f"Agent 重挂载失败：{reattached.stdout}\n{reattached.stderr}")
            traced_after_rebind = call_api(token, target.pid, {
                "action": "invoke",
                "className": "tracefixture.TraceTarget",
                "beanName": "",
                "method": "run",
                "isStatic": True,
                "args": [" rebound "],
                "useJackson": False,
                "timeoutMs": 10000,
                "trace": {"enabled": True, "maxNodes": 100, "minCostNanos": 0},
            })
            if not (traced_after_rebind.get("trace") or {}).get("ok"):
                raise AssertionError(f"重挂载后 Trace 不可用：{traced_after_rebind}")
            print(f"ok: captured {methods}, restored class, reattached trace, agent={trace.get('instrumentedCalls')} call sites")
        finally:
            if target is not None and target.poll() is None:
                try:
                    # 使用认证 stop 释放 Agent 监听器，再结束仅用于测试的目标 JVM。
                    call_api(token, target.pid, {"action": "stop"})
                except Exception:
                    pass
                target.terminate()
                try:
                    target.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    target.kill()


if __name__ == "__main__":
    main()
