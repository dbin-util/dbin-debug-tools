/*
  面板行为：通过 openidea 桥接（openidea.postMessage / onMessage）与插件通信，
  保存视图状态（当前 Tab、已绑定目标、各折叠面板），渲染方法列表、参数 JSON、
  调用预览与响应，并驱动绑定 / 重新绑定 / 调用等操作。
*/
(() => {
  "use strict";

  // ── 宿主桥接 ──────────────────────────────────────────────────────────────
  // window.openidea 由 IDE 在本脚本运行前注入；在普通浏览器中直接打开页面查看时，
  // 回退到 postMessage。
  const bridge = window.openidea;
  const host = {
    send(message) {
      const text = JSON.stringify(message);
      if (bridge && typeof bridge.postMessage === "function") { bridge.postMessage(text); return; }
      if (window.parent !== window) window.parent.postMessage(message, "*");
    },
    on(handler) {
      if (bridge && typeof bridge.onMessage === "function") {
        bridge.onMessage((text) => { try { handler(JSON.parse(text)); } catch (e) { console.error(e); } });
        return;
      }
      window.addEventListener("message", (event) => {
        const data = event.data;
        if (typeof data === "string") { try { handler(JSON.parse(data)); } catch (_) {} }
        else if (data && typeof data === "object") handler(data);
      });
    },
  };

  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  };

  const PLACE_LABEL = { path: "路径参数", query: "查询参数", body: "请求体", header: "请求头", arg: "参数" };
  const PLACE_ORDER = ["path", "query", "header", "body", "arg"];
  const TABS = ["jvm", "http"];
  const tabOfMode = (mode) => (mode === "http" ? "http" : "jvm");

  const newTab = () => ({ selected: null, params: null, preview: null, previewReq: null, result: null, busy: false, previewOpen: false, traceEnabled: false, headers: [] });

  const state = {
    catalogOk: false,
    catalogError: "",
    path: "",
    file: "",
    className: "",
    methods: [],
    // Controller 方法默认通过进程内直调；HTTP 调用需手动切换。
    tab: "jvm",
    tabs: { http: newTab(), jvm: newTab() },
    bound: null,
    list: [],
    targetError: "",
    project: null,
    settings: { autoBind: true, appPort: 0, contextPath: "" },
    // 自定义请求头所绑定的目标指纹（端口 + context-path + 绑定身份）。
    httpHeadersKey: null,
    previewSeq: 0,
    portTouched: false,
    bindingPid: null,
    manualBusy: false,
    autoBusy: false,
    // 绑定目标后进程卡片折叠；用户仍可展开。
    targetsOpen: false,
    // 「方法」卡片固定在 Tab 下方；下拉框下方的内容默认折叠。
    // 参数与响应默认展开，但可折叠。
    detailOpen: false,
    paramsOpen: true,
    resultOpen: true,
  };

  let previewTimer = 0;
  let toastTimer = 0;

  const cur = () => state.tabs[state.tab];
  // HTTP Tab 只列出映射端点；进程内调用 Tab 列出所有可调用方法，
  // 包括 Controller 映射方法（通过内置 Agent 在进程内调用）。
  const methodsFor = (tab) => (tab === "http" ? state.methods.filter((m) => m.mode === "http") : state.methods);
  function optionLabel(m, tab) {
    // 在进程内调用 Tab 中，映射的 Controller 方法显示方法签名而不是 HTTP 路由，
    // 因为它是进程内调用。
    if (tab === "jvm" && m.mode === "http") {
      const sig = String(m.signature || "");
      const at = sig.indexOf("#");
      if (at >= 0) return sig.slice(at + 1);
    }
    return m.label;
  }
  function templateFor(m, tab) {
    if (!m) return "{}";
    const pick = tab === "http"
      ? m.template
      : (m.jvmTemplate !== undefined && m.jvmTemplate !== null ? m.jvmTemplate : m.template);
    return pick !== undefined && pick !== null ? String(pick) : "{}";
  }

  // ── 提示条 ────────────────────────────────────────────────────────────────
  function toast(text, ok) {
    const box = $("toast");
    if (!text) { box.hidden = true; return; }
    box.textContent = text;
    box.className = "toast" + (ok === true ? " toast--ok" : ok === false ? " toast--err" : "");
    box.hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { box.hidden = true; }, ok === false ? 7000 : 4200);
  }

  // ── 渲染：Tab ──────────────────────────────────────────────────────────────
  function renderTabs() {
    for (const tab of TABS) {
      const btn = $("tab-" + tab);
      const active = state.tab === tab;
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-selected", active ? "true" : "false");
      $("count-" + tab).textContent = String(methodsFor(tab).length);
    }
    $("preview-label").textContent = state.tab === "http" ? "请求预览" : "调用预览";
  }

  // ── 渲染：头部 + 目标进程 ──────────────────────────────────────────────────
  function renderHeader() {
    const badge = $("hd-status");
    if (state.bound) {
      badge.textContent = "PID " + state.bound.pid + " · :" + state.bound.httpPort;
      badge.className = "hd__status is-on";
      badge.title = "已绑定 " + (state.bound.app || "")
        + (state.bound.manual ? "（手动绑定）" : "") + "（已启用令牌鉴权）";
    } else {
      badge.textContent = "未绑定";
      badge.className = "hd__status";
      badge.title = "尚未绑定目标进程";
    }
  }

  function renderTargets() {
    renderHeader();
    const auto = !!state.settings.autoBind;
    $("auto-hint").textContent = auto ? "自动绑定：开" : "自动绑定：关";

    // 已绑定行
    const row = $("bound-row");
    row.textContent = "";
    if (state.bound) {
      row.appendChild(el("span", "dot dot--on"));
      row.appendChild(el("span", "bound__pid", "PID " + state.bound.pid));
      const app = el("span", "bound__app", state.bound.app || "—");
      app.title = state.bound.app || "";
      row.appendChild(app);
      if (state.bound.manual) {
        const tag = el("span", "badge badge--manual", "手动");
        tag.title = "通过 PID 手动绑定";
        row.appendChild(tag);
      }
      if (state.bound.attachedByUs) {
        const tag = el("span", "badge badge--bound", "已挂载");
        tag.title = "内置 Agent 由本插件挂载；解绑时会执行 stop 释放端口";
        row.appendChild(tag);
      }
      const toggle = el("button", "link-btn", state.targetsOpen ? "收起" : "切换进程");
      toggle.id = "btn-targets-toggle";
      toggle.title = state.targetsOpen ? "收起进程列表" : "展开进程列表，切换或手动绑定其它进程";
      toggle.addEventListener("click", () => {
        state.targetsOpen = !state.targetsOpen;
        renderTargets();
        // 展开进程列表时也顺带检查已绑定的会话是否被解绑或 Agent 是否已停止；
        // 后端会校验并在丢失时重新绑定同一 PID。
        if (state.targetsOpen && state.bound) host.send({ type: "rebind" });
      });
      row.appendChild(toggle);
      const btn = el("button", "link-btn", "解绑");
      btn.title = "解除绑定（由本插件挂载的进程会执行 stop 释放 Agent 端口）";
      btn.addEventListener("click", () => host.send({ type: "unbind" }));
      row.appendChild(btn);
    } else {
      row.appendChild(el("span", "dot"));
      row.appendChild(el("span", "bound__none", "未绑定目标进程"));
      if (state.autoBusy) {
        row.appendChild(el("span", "badge badge--pending", "自动绑定中…"));
      } else if (state.manualBusy) {
        row.appendChild(el("span", "badge badge--pending", "手动挂载中…"));
      } else if (state.bindingPid) {
        row.appendChild(el("span", "badge badge--pending", "挂载中…"));
      }
    }

    // 绑定后卡片折叠为已绑定行；展开后重新显示进程列表和手动输入 PID 的入口。
    const collapsed = !!state.bound && !state.targetsOpen;
    $("target-card").classList.toggle("is-collapsed", collapsed);

    // 进程行
    const list = $("proc-list");
    list.hidden = collapsed;
    $("manual-box").hidden = collapsed;
    list.textContent = "";
    for (const proc of state.list) {
      const isBound = state.bound && state.bound.pid === proc.pid;
      const isPending = state.bindingPid === proc.pid;
      const btn = el("button", "proc" + (isBound ? " is-bound" : "") + (isPending ? " is-pending" : ""));
      btn.title = (proc.main || "") + (proc.reason ? " · " + proc.reason : "") + "\n点击绑定这个进程";
      btn.appendChild(el("span", "dot" + (isBound ? " dot--on" : proc.matched ? " dot--warn" : "")));
      btn.appendChild(el("span", "proc__pid", proc.pid));
      btn.appendChild(el("span", "proc__main", shortMain(proc.main)));
      if (proc.matched) {
        const tag = el("span", "badge badge--match", "本项目");
        tag.title = "与当前项目匹配：" + (proc.reason || "匹配");
        btn.appendChild(tag);
      }
      if (isBound) btn.appendChild(el("span", "badge badge--bound", "已绑定"));
      else if (isPending) btn.appendChild(el("span", "badge badge--pending", "挂载中"));
      if (!isBound && !isPending) {
        btn.addEventListener("click", () => {
          state.bindingPid = proc.pid;
          state.manualBusy = false;
          renderTargets();
          host.send({ type: "bind", pid: proc.pid, app: proc.main });
        });
      }
      list.appendChild(btn);
    }
    const empty = $("proc-empty");
    if (collapsed) {
      empty.hidden = true;
    } else if (state.list.length === 0) {
      empty.hidden = false;
      empty.textContent = state.targetError || "没有扫描到 Java 进程（jps 不可用时可在下方手动输入 PID 绑定）";
    } else {
      empty.hidden = true;
    }

    const busy = state.manualBusy || state.autoBusy || !!state.bindingPid;
    const manualBtn = $("btn-manual-bind");
    manualBtn.disabled = busy;
    manualBtn.textContent = state.manualBusy ? "绑定中…" : "绑定";
    const autoBtn = $("btn-auto-bind");
    autoBtn.disabled = busy;
    autoBtn.textContent = state.autoBusy ? "自动绑定中…" : "自动绑定";
  }

  function shortMain(main) {
    if (!main) return "—";
    const parts = main.split(/[\\/]/);
    return parts[parts.length - 1] || main;
  }

  // ── 渲染：方法列表（按当前 Tab 过滤） ──────────────────────────────────────
  function renderDetailToggle() {
    const open = !!state.detailOpen;
    $("detail-chev").textContent = open ? "▾" : "▸";
    $("detail-toggle").setAttribute("aria-expanded", open ? "true" : "false");
    $("detail-toggle").title = open ? "点击收起方法签名与参数" : "点击展开方法签名与参数";
    $("method-detail").hidden = !open;
    $("detail-hint").textContent = open ? "" : "点击展开";
  }

  function renderParamsToggle() {
    const open = !!state.paramsOpen;
    $("params-chev").textContent = open ? "▾" : "▸";
    $("params-toggle").setAttribute("aria-expanded", open ? "true" : "false");
    $("params-toggle").title = open ? "点击收起参数 JSON" : "点击展开参数 JSON";
    $("params-card").hidden = !open;
    $("params-toggle-hint").textContent = open ? "" : "已折叠，点击展开";
  }

  function renderResultToggle() {
    const open = !!state.resultOpen;
    $("result-chev").textContent = open ? "▾" : "▸";
    $("result-toggle").setAttribute("aria-expanded", open ? "true" : "false");
    $("result-toggle").title = open ? "点击收起响应" : "点击展开响应";
    $("result-card").hidden = !open;
    $("result-toggle-hint").textContent = open ? "" : "已折叠，点击展开";
  }

  function renderMethods() {
    const empty = $("method-empty");
    const box = $("method-box");
    const fileLine = $("file-line");
    $("method-count").textContent = "";
    renderTabs();
    if (!state.catalogOk) {
      box.hidden = true;
      fileLine.hidden = true;
      $("params-block").hidden = true;
      $("result-block").hidden = true;
      $("preview-toggle").hidden = true;
      $("call-footer").hidden = true;
      empty.hidden = false;
      empty.textContent = state.catalogError || "当前文件无法解析";
      return;
    }
    $("file-class").textContent = state.className;
    $("file-name").textContent = state.file;
    const methods = methodsFor(state.tab);
    if (methods.length === 0) {
      box.hidden = true;
      fileLine.hidden = true;
      $("params-block").hidden = true;
      $("result-block").hidden = true;
      $("preview-toggle").hidden = true;
      $("call-footer").hidden = true;
      empty.hidden = false;
      empty.textContent = state.tab === "http"
        ? "这个类里没有 HTTP 接口方法（需要 @GetMapping / @PostMapping / @PutMapping / @DeleteMapping / @PatchMapping / @RequestMapping）"
        : "这个类里没有可进程内调用的 public 方法";
      return;
    }
    empty.hidden = true;
    fileLine.hidden = false;
    box.hidden = false;
    $("params-block").hidden = false;
    $("preview-toggle").hidden = false;
    $("call-footer").hidden = false;
    $("method-count").textContent = methods.length + " 个";
    const select = $("method");
    select.textContent = "";
    for (const m of methods) {
      const opt = el("option");
      opt.value = String(m.id);
      opt.textContent = optionLabel(m, state.tab);
      select.appendChild(opt);
    }
    select.value = String(cur().selected);
    renderDetailToggle();
    renderParamsToggle();
  }

  function renderMethodMeta() {
    const m = current();
    const meta = $("method-meta");
    const sig = $("method-sig");
    const chips = $("method-params");
    const hint = $("params-hint");
    meta.textContent = "";
    chips.textContent = "";
    if (!m) {
      sig.textContent = "";
      hint.textContent = "";
      $("port-row").hidden = true;
      return;
    }
    const isHttp = state.tab === "http" && m.mode === "http";
    if (isHttp) {
      meta.appendChild(el("span", "badge badge--verb", m.verb));
      meta.appendChild(el("span", "badge", m.verb === "GET" ? "HTTP GET · 路径参数自动识别" : "HTTP 接口"));
      $("port-row").hidden = false;
    } else {
      meta.appendChild(el("span", "badge badge--jvm", m.static ? "JVM · static" : "JVM · 实例方法"));
      meta.appendChild(el("span", "hint", m.static ? "直接调用类上的静态方法" : "优先取存活实例（或 Spring Bean）后调用，找不到时由容器新建实例"));
      $("port-row").hidden = true;
    }
    sig.textContent = m.signature;

    for (const p of m.params) {
      const place = isHttp ? p.place : "arg";
      const chip = el("span", "pchip pchip--" + place);
      chip.appendChild(el("b", "", p.key));
      chip.appendChild(document.createTextNode(" " + p.ty + " · " + (PLACE_LABEL[place] || place) + (p.required ? " · 必填" : "")));
      if (isHttp && p.default !== null && p.default !== undefined) chip.appendChild(document.createTextNode(" · 默认 " + p.default));
      chip.title = "Java 参数 " + p.name + " (" + p.ty + ") → " + (PLACE_LABEL[place] || place);
      chips.appendChild(chip);
    }
    if (m.params.length === 0) chips.appendChild(el("span", "hint", "这个方法没有参数"));

    if (isHttp) {
      const body = m.params.some((p) => p.place === "body");
      hint.textContent = "路径模板里的 {name} 会从 JSON 自动取出作为路径参数"
        + (m.verb === "GET" ? "；其余字段作为查询参数" : body ? "；其余字段作为 JSON 请求体" : "；其余字段作为查询参数");
    } else {
      hint.textContent = "按方法声明的参数类型在目标 JVM 内转换 JSON（支持基本类型、String、List/Set/Map、数组、枚举、POJO 等）";
    }
  }

  function current() {
    return state.methods.find((m) => m.id === cur().selected) || null;
  }

  // ── HTTP 自定义请求头（仅 HTTP 调用 Tab，可添加多个） ───────────────────────
  function currentHeaders() {
    return state.tabs.http.headers
      .map((r) => ({ key: String(r.key || "").trim(), value: String(r.value || "") }))
      .filter((r) => r.key !== "");
  }

  // 实际 HTTP 目标指纹，与插件侧 target_key 保持同一格式：
  //   v1|port=<端口>|ctx=<context-path>|bind=<绑定身份|none>
  // 端口取输入框（无效时回退到设置默认端口），绑定身份用 bound.id（不含令牌）。
  function httpTargetKey() {
    const entered = currentPort();
    const port = entered !== null ? entered : (Number(state.settings.appPort) || 8080);
    const ctx = state.settings.contextPath || "";
    const bind = state.bound && state.bound.id ? String(state.bound.id) : "none";
    return "v1|port=" + port + "|ctx=" + ctx + "|bind=" + bind;
  }

  // 端口、context-path 或绑定身份变化时：清空旧的自定义请求头并作废旧预览，
  // 避免把原目标（例如 A 的 Authorization）发给另一个服务。返回是否清空了请求头。
  function syncHttpTarget() {
    const key = httpTargetKey();
    if (state.httpHeadersKey === null) {
      state.httpHeadersKey = key;
      return false;
    }
    if (state.httpHeadersKey === key) return false;
    state.httpHeadersKey = key;
    const http = state.tabs.http;
    const hadHeaders = http.headers.some((r) => String(r.key || "").trim() !== "" || String(r.value || "") !== "");
    http.headers = [];
    http.preview = null;
    http.previewReq = null;
    state.previewSeq += 1;
    clearTimeout(previewTimer);
    return hadHeaders;
  }

  function clearHttpHeadersForTargetChange() {
    syncHttpTarget();
    state.httpHeadersKey = httpTargetKey();
    const http = state.tabs.http;
    http.headers = [];
    http.preview = null;
    http.previewReq = null;
    state.previewSeq += 1;
    clearTimeout(previewTimer);
  }

  function notifyHeadersCleared() {
    toast("目标已变化（应用端口或绑定进程改变），已清空旧的自定义请求头，旧预览已失效；请确认新目标后重新添加", false);
  }

  function renderHeaders() {
    const box = $("headers-block");
    const list = $("headers-list");
    const m = current();
    const show = state.tab === "http" && !!m && m.mode === "http";
    box.hidden = !show;
    if (!show) return;
    list.textContent = "";
    const rows = state.tabs.http.headers;
    rows.forEach((row, i) => {
      const line = el("div", "hdr-row");
      const key = el("input", "ctl ctl--hdr ctl--hk");
      key.type = "text";
      key.placeholder = "Header 名，如 Authorization";
      key.spellcheck = false;
      key.autocomplete = "off";
      key.value = row.key;
      key.title = "自定义请求头名称；同名（忽略大小写）会覆盖参数 JSON 里声明的 @RequestHeader 或自动 Content-Type";
      key.addEventListener("input", () => {
        rows[i].key = key.value;
        schedulePreview();
      });
      const value = el("input", "ctl ctl--hdr ctl--hv");
      value.type = "text";
      value.placeholder = "值";
      value.spellcheck = false;
      value.autocomplete = "off";
      value.value = row.value;
      value.title = "自定义请求头的值";
      value.addEventListener("input", () => {
        rows[i].value = value.value;
        schedulePreview();
      });
      const del = el("button", "hdr-del", "×");
      del.type = "button";
      del.title = "删除这个请求头";
      del.addEventListener("click", () => {
        rows.splice(i, 1);
        renderHeaders();
        schedulePreview(0);
      });
      line.appendChild(key);
      line.appendChild(value);
      line.appendChild(del);
      list.appendChild(line);
    });
    if (rows.length === 0) list.appendChild(el("div", "hint", "未添加自定义请求头；点击右上角「+ 添加」可增加多个"));
  }

  function addHeader() {
    state.httpHeadersKey = httpTargetKey();
    state.tabs.http.headers.push({ key: "", value: "" });
    renderHeaders();
    const keys = $("headers-list").querySelectorAll(".ctl--hk");
    const last = keys[keys.length - 1];
    if (last) last.focus();
  }

  function syncParamsBox() {
    const t = cur();
    $("params").value = t.params === null || t.params === undefined ? "" : t.params;
  }

  function saveParams() {
    if (cur().selected !== null) cur().params = $("params").value;
  }

  function renderAll() {
    const cleared = syncHttpTarget();
    renderTabs();
    renderMethods();
    renderMethodMeta();
    renderHeaders();
    renderPreview();
    renderResult();
    updateInvokeState();
    if (cleared) {
      notifyHeadersCleared();
      if (current()) schedulePreview(0);
    }
  }

  function selectMethod(id, resetTemplate) {
    const m = state.methods.find((x) => x.id === id);
    if (!m) return;
    const tab = state.tab;
    const t = state.tabs[tab];
    const changed = t.selected !== id;
    t.selected = id;
    // 始终用当前 Tab 中选中方法的模板填充参数框
    //（HTTP Tab 用 HTTP 模板，进程内调用 Tab 用按位置的参数模板）。
    if (resetTemplate || changed || t.params === null || t.params === undefined) {
      t.params = templateFor(m, tab);
    }
    if (changed) {
      t.result = null;
      t.busy = false;
    }
    t.preview = null;
    syncParamsBox();
    renderAll();
    schedulePreview(0);
  }

  function switchTab(tab) {
    if (tab === state.tab || !TABS.includes(tab)) return;
    saveParams();
    state.tab = tab;
    const t = cur();
    const methods = methodsFor(tab);
    const picked = t.selected === null ? null : methods.find((m) => m.id === t.selected);
    if (!picked) {
      if (methods.length > 0) {
        t.selected = methods[0].id;
        t.params = templateFor(methods[0], tab);
        t.preview = null;
      } else {
        t.selected = null;
      }
    } else if (t.params === null || t.params === undefined) {
      t.params = templateFor(picked, tab);
    }
    syncParamsBox();
    renderAll();
    if (current()) schedulePreview(0);
  }

  // ── 渲染：预览 ──────────────────────────────────────────────────────────────
  function renderPreviewToggle() {
    const t = cur();
    const open = !!t.previewOpen;
    const p = t.preview;
    const ready = !!(p && p.methodId === t.selected);
    $("preview-chev").textContent = open ? "▾" : "▸";
    $("preview-toggle").setAttribute("aria-expanded", open ? "true" : "false");
    $("preview-toggle").title = open ? "点击收起预览" : "点击展开预览";
    const hasMethod = state.catalogOk && methodsFor(state.tab).length > 0;
    $("preview-card").hidden = !open || !hasMethod;
    $("preview-hint").textContent = open ? "" : ready && !p.ok ? "预览有误，点击展开" : "点击展开";
  }

  function renderPreview() {
    renderPreviewToggle();
    const box = $("preview-box");
    const consumed = $("consumed");
    const notes = $("notes");
    box.textContent = "";
    consumed.textContent = "";
    notes.textContent = "";
    const t = cur();
    const p = t.preview;
    if (!p || p.methodId !== t.selected) {
      box.appendChild(el("div", "loading", "生成预览…"));
      return;
    }
    if (!p.ok) {
      box.appendChild(el("div", "preview-err", p.error || "无法生成请求"));
      return;
    }
    if (p.mode === "http") {
      const pre = el("pre");
      pre.className = "req";
      const line1 = el("div");
      const verbCls = "req__verb" + (p.method === "GET" ? " req__verb--get" : p.method === "POST" ? " req__verb--post" : p.method === "DELETE" ? " req__verb--delete" : "");
      line1.appendChild(el("span", verbCls, p.method));
      line1.appendChild(document.createTextNode(" "));
      line1.appendChild(el("span", "req__url", p.url));
      pre.appendChild(line1);
      for (const pair of p.headers || []) {
        pre.appendChild(el("div", "req__head", pair[0] + ": " + pair[1]));
      }
      if (p.body !== null && p.body !== undefined) {
        pre.appendChild(el("div", "req__body", prettyMaybe(p.body)));
      }
      box.appendChild(pre);
      if (p.curl) box.appendChild(el("div", "res-raw", p.curl));
    } else {
      const pre = el("pre");
      pre.className = "req";
      pre.appendChild(el("div", "req__cmd", "JVM › " + p.command));
      if (p.target) pre.appendChild(el("div", "req__head", p.target));
      box.appendChild(pre);
    }
    // 已消费参数标签
    for (const place of PLACE_ORDER) {
      const items = (p.consumed || []).filter((c) => c.place === place);
      if (items.length === 0) continue;
      if (place === "body") {
        const chip = el("span", "chip chip--body");
        chip.appendChild(document.createTextNode("请求体 "));
        chip.appendChild(el("b", "", items.length + " 个字段"));
        chip.title = items.map((c) => c.name + "=" + c.value).join("\n");
        consumed.appendChild(chip);
        continue;
      }
      for (const c of items) {
        const chip = el("span", "chip chip--" + place);
        chip.appendChild(document.createTextNode(PLACE_LABEL[place] + " "));
        chip.appendChild(el("b", "", c.name + "=" + c.value));
        chip.title = PLACE_LABEL[place] + " " + c.name + " = " + c.value;
        consumed.appendChild(chip);
      }
    }
    for (const note of p.notes || []) notes.appendChild(el("div", "note", "· " + note));
  }

  function prettyMaybe(text) {
    try {
      const value = JSON.parse(text);
      return JSON.stringify(value, null, 2);
    } catch (_) {
      return text;
    }
  }

  function updateInvokeState() {
    const t = cur();
    const m = current();
    const p = t.preview;
    const hint = $("invoke-hint");
    const btn = $("btn-invoke");
    const traceToggle = $("trace-toggle");
    const traceInput = $("trace-enabled");
    traceToggle.hidden = state.tab !== "jvm";
    traceInput.checked = !!state.tabs.jvm.traceEnabled;
    traceInput.disabled = state.tab !== "jvm" || t.busy;
    // 按钮不可用时，在按钮正上方说明原因。
    let reason = "";
    let canSwitchHttp = false;
    if (!m) {
      reason = "请先展开下方「方法」并选择一个方法";
    } else if (t.busy) {
      reason = "";
    } else if (!p || p.methodId !== t.selected) {
      reason = "正在生成调用预览…";
    } else if (!p.ok) {
      reason = p.error || "参数或请求有误，无法调用";
      canSwitchHttp = state.tab === "jvm" && m.mode === "http";
    } else if (p.mode === "jvm" && !state.bound) {
      reason = "进程内调用需要先在上方「目标进程」绑定 JVM（可在列表中点击，或手动输入 PID）";
    }
    const enabled = !!(m && p && p.ok && p.methodId === t.selected) && !t.busy && !reason;
    btn.disabled = !enabled;
    $("btn-invoke-text").textContent = t.busy
      ? (state.tab === "http" ? "请求中…" : t.traceEnabled ? "Trace 调用中…" : "调用中…")
      : (state.tab === "http" ? "发送 HTTP 请求" : t.traceEnabled ? "调用并 Trace" : "调用");
    hint.hidden = !reason;
    hint.className = "hint" + (reason ? " hint--err" : "");
    hint.textContent = "";
    if (reason) {
      hint.appendChild(document.createTextNode(reason));
      if (canSwitchHttp) {
        hint.appendChild(document.createTextNode(" "));
        const sw = el("button", "link-btn", "改用 HTTP 调用");
        sw.title = "切到 HTTP 调用 Tab，用 HTTP 请求调用这个 Spring 接口";
        sw.addEventListener("click", () => switchTab("http"));
        hint.appendChild(sw);
      }
    }
  }

  function formatTraceCost(nanos) {
    const value = Number(nanos || 0);
    if (value >= 1000000000) return (value / 1000000000).toFixed(3) + " s";
    if (value >= 1000000) return (value / 1000000).toFixed(3) + " ms";
    if (value >= 1000) return (value / 1000).toFixed(1) + " μs";
    return value + " ns";
  }

  function renderTraceNode(node, host) {
    const wrap = el("div", "trace-node");
    const line = el("div", "trace-node__line");
    line.appendChild(el("span", "trace-node__cost", formatTraceCost(node.costNanos)));
    const method = (node.className || "?") + "#" + (node.methodName || "?");
    line.appendChild(el("span", "trace-node__method", method));
    if (Number(node.lineNumber) > 0) line.appendChild(el("span", "trace-node__line-no", ":" + node.lineNumber));
    wrap.appendChild(line);
    if (node.throwable) wrap.appendChild(el("div", "trace-node__error", node.throwable));
    for (const child of node.children || []) renderTraceNode(child, wrap);
    host.appendChild(wrap);
  }

  function renderTrace(trace, body) {
    const box = el("div", "trace-tree");
    const head = el("div", "trace-tree__head");
    head.appendChild(el("span", "trace-tree__title", "调用点 Trace"));
    if (trace.ok) {
      const meta = formatTraceCost(trace.costNanos) + " · " + Number(trace.instrumentedCalls || 0) + " 个调用点";
      head.appendChild(el("span", "trace-tree__meta", meta));
      box.appendChild(head);
      const root = {
        className: trace.className,
        methodName: trace.methodName,
        descriptor: trace.descriptor,
        lineNumber: -1,
        costNanos: trace.costNanos,
        throwable: trace.throwable,
        children: trace.children || [],
      };
      renderTraceNode(root, box);
      if (trace.truncated) box.appendChild(el("div", "note", "· Trace 节点达到上限，后续调用点未继续记录"));
      if (trace.warning) box.appendChild(el("div", "res-err", trace.warning));
    } else {
      head.appendChild(el("span", "status status--warn", "未采集"));
      box.appendChild(head);
      box.appendChild(el("div", "res-err", trace.error || "Trace 失败，业务调用已按原逻辑执行"));
    }
    body.appendChild(box);
  }

  // ── 渲染：响应 ──────────────────────────────────────────────────────────────
  function renderResult() {
    const block = $("result-block");
    const head = $("result-head");
    const body = $("result-body");
    const r = cur().result;
    if (!r) {
      block.hidden = true;
      return;
    }
    block.hidden = false;
    renderResultToggle();
    head.textContent = "";
    body.textContent = "";
    const meta = el("span", "res-meta");
    if (r.ok && r.mode === "http") {
      const cls = r.status >= 200 && r.status < 300 ? "status--ok" : r.status >= 400 ? "status--bad" : "status--warn";
      head.appendChild(el("span", "status " + cls, String(r.status)));
      meta.textContent = (r.formatted ? "JSON · " : "")
        + (r.elapsedMs !== undefined ? r.elapsedMs + " ms" : "");
      head.appendChild(meta);
      body.appendChild(el("pre", "res-body", r.body === "" ? "(空响应体)" : r.body));
      if (r.truncated) body.appendChild(el("div", "res-raw", "响应过长，仅显示前 20 万字符"));
      if (r.headers && r.headers.length) {
        const raw = r.headers.map((h) => h[0] + ": " + h[1]).join("\n");
        const line = el("div", "res-raw", raw.length > 240 ? raw.slice(0, 240) + "…" : raw);
        line.title = raw;
        body.appendChild(line);
      }
    } else if (r.ok && r.mode === "jvm") {
      head.appendChild(el("span", "status status--info", "进程内调用"));
      meta.textContent = (r.json ? "JSON · " : "") + (r.elapsedMs !== undefined ? r.elapsedMs + " ms" : "");
      head.appendChild(meta);
      const shown = r.display !== undefined && r.display !== "" ? r.display : (r.value || "(无返回值)");
      body.appendChild(el("pre", "res-body", shown === "" ? "(无返回值)" : shown));
      if (r.via === "newInstance") {
        body.appendChild(el("div", "note", "· 类不是 Spring Bean 或未被容器管理：已用默认构造新建一个实例后调用，字段不会自动注入"));
      } else if (r.via === "springBean" || r.viaSpring) {
        body.appendChild(el("div", "note", "· 类尚未加载或没有实例，已通过 Spring ApplicationContext 获取 Bean 后调用"));
      }
      if (r.trace) renderTrace(r.trace, body);
      // 原始返回值与调用目标：默认折叠。
      if (r.value || r.command) {
        const more = el("details", "res-more");
        more.appendChild(el("summary", "", "调用详情"));
        if (r.value && (r.json || r.value !== r.display)) {
          more.appendChild(el("div", "res-more__label", "原始返回"));
          more.appendChild(el("div", "res-raw", r.value));
        }
        if (r.command) {
          more.appendChild(el("div", "res-more__label", "调用目标"));
          more.appendChild(el("div", "res-cmd", r.command));
        }
        body.appendChild(more);
      }
    } else {
      head.appendChild(el("span", "status status--bad", "失败"));
      head.appendChild(meta);
      body.appendChild(el("div", "res-err", r.error || "调用失败"));
      const where = r.mode === "jvm" ? r.command : (r.method && r.url ? r.method + " " + r.url : "");
      if (where) body.appendChild(el("div", "res-cmd", where));
    }
  }

  // ── 预览 / 调用操作 ─────────────────────────────────────────────────────────
  function schedulePreview(delay) {
    clearTimeout(previewTimer);
    previewTimer = setTimeout(sendPreview, delay === undefined ? 260 : delay);
  }

  function currentPort() {
    const raw = $("port").value.trim();
    const n = Number(raw);
    return raw !== "" && Number.isInteger(n) && n > 0 && n <= 65535 ? n : null;
  }

  function sendPreview() {
    const m = current();
    if (!m || !state.catalogOk) return;
    if (syncHttpTarget()) {
      renderHeaders();
      notifyHeadersCleared();
    }
    const seq = ++state.previewSeq;
    cur().previewReq = seq;
    const message = { type: "preview", method: m.id, tab: state.tab, params: $("params").value, port: currentPort(), seq };
    if (state.tab === "http") {
      message.headers = currentHeaders();
      message.headersTarget = httpTargetKey();
    }
    host.send(message);
  }

  function invoke() {
    const t = cur();
    const m = current();
    if ($("btn-invoke").disabled || t.busy || !m) return;
    // 目标在点击瞬间发生变化时先清头并中止本次发送，等待用户确认新目标后重试。
    if (state.tab === "http" && syncHttpTarget()) {
      clearHttpHeadersForTargetChange();
      renderHeaders();
      renderPreview();
      updateInvokeState();
      notifyHeadersCleared();
      schedulePreview(0);
      return;
    }
    t.busy = true;
    t.result = null;
    renderResult();
    updateInvokeState();
    const message = { type: "invoke", method: m.id, tab: state.tab, params: $("params").value, port: currentPort() };
    if (state.tab === "http") {
      message.headers = currentHeaders();
      message.headersTarget = httpTargetKey();
    }
    if (state.tab === "jvm" && t.traceEnabled) {
      message.trace = { enabled: true, maxNodes: 300, minCostNanos: 100000 };
    }
    host.send(message);
  }

  function applyPortDefault(port) {
    if (!state.portTouched && port) $("port").value = String(port);
  }

  function applySettings(settings) {
    if (!settings) return;
    state.settings = settings;
    applyPortDefault(settings.appPort);
    $("ctx-path").textContent = settings.contextPath ? "context-path " + settings.contextPath : "";
  }

  // ── 手动输入 PID 绑定 ───────────────────────────────────────────────────────
  function manualBind() {
    const input = $("manual-pid");
    const pid = input.value.trim();
    if (!/^\d+$/.test(pid)) {
      toast("请输入纯数字的 Java 进程 PID", false);
      input.focus();
      return;
    }
    if (state.manualBusy) return;
    state.manualBusy = true;
    state.bindingPid = null;
    renderTargets();
    host.send({ type: "bind", pid, manual: true });
  }

  // ── 自动绑定（按当前项目匹配唯一最佳 Java 进程并挂载） ───────────────────────
  function autoBind() {
    if (state.autoBusy || state.manualBusy || state.bindingPid) return;
    state.autoBusy = true;
    state.manualBusy = false;
    state.bindingPid = null;
    renderTargets();
    host.send({ type: "auto_bind" });
  }

  // ── 接收消息 ────────────────────────────────────────────────────────────────
  function tabOfMessage(msg) {
    if (msg.tab === "http" || msg.tab === "jvm") return msg.tab;
    const id = msg.methodId !== undefined ? msg.methodId : msg.method;
    const m = state.methods.find((x) => x.id === id);
    if (m) return tabOfMode(m.mode);
    if (msg.mode === "http") return "http";
    if (msg.mode === "jvm") return "jvm";
    return null;
  }

  function onCatalog(msg) {
    state.catalogOk = !!msg.ok;
    state.catalogError = msg.error || "";
    if (msg.bound !== undefined) state.bound = msg.bound;
    if (msg.project) state.project = msg.project;
    applySettings(msg.settings);

    if (!msg.ok) {
      state.methods = [];
      state.path = "";
      for (const tab of TABS) state.tabs[tab] = newTab();
      syncParamsBox();
      renderAll();
      return;
    }

    state.file = msg.file || "";
    state.className = msg["class"] || "";
    state.methods = Array.isArray(msg.methods) ? msg.methods : [];
    const path = msg.path || "";
    const fileChanged = path !== state.path;
    state.path = path;
    applySettings(msg.settings);

    let focusMethod = null;
    if (msg.focus !== undefined && msg.focus !== null) {
      focusMethod = state.methods.find((m) => m.id === msg.focus) || null;
    }
    if (fileChanged && !focusMethod) {
      for (const tab of TABS) state.tabs[tab] = newTab();
    }
    if (focusMethod) {
      // Controller（或其他）方法默认在进程内调用 Tab 打开：进程内调用是默认方式；
      // HTTP 调用仍可通过切换到对应 Tab 使用。
      const tab = "jvm";
      const t = state.tabs[tab];
      state.tab = tab;
      t.selected = focusMethod.id;
      t.params = templateFor(focusMethod, tab);
      t.preview = null;
      t.result = null;
      t.busy = false;
      toast("已定位到方法 " + optionLabel(focusMethod, tab) + "，确认参数后点击底部的「调用」", true);
    }

    // 若各 Tab 之前选中的方法仍存在就保留，否则选该 Tab 的第一个方法。
    for (const tab of TABS) {
      const t = state.tabs[tab];
      const avail = methodsFor(tab);
      const kept = t.selected === null ? null : avail.find((m) => m.id === t.selected);
      if (kept) {
        // 保留选中的方法和用户输入的 JSON，但自动补全缺失的模板。
        if (t.params === null || t.params === undefined) t.params = templateFor(kept, tab);
      } else if (avail.length > 0) {
        t.selected = avail[0].id;
        t.params = templateFor(avail[0], tab);
        t.preview = null;
        t.result = null;
        t.busy = false;
      } else {
        t.selected = null;
        t.preview = null;
        t.result = null;
        t.busy = false;
      }
    }

    // 只有进程内方法的文件应默认打开进程内调用 Tab，反之亦然。
    if (!focusMethod && methodsFor(state.tab).length === 0) {
      const other = state.tab === "http" ? "jvm" : "http";
      if (methodsFor(other).length > 0) state.tab = other;
    }

    syncParamsBox();
    renderAll();
    if (current()) schedulePreview(0);
  }

  function onMessage(msg) {
    if (!msg || typeof msg !== "object") return;
    switch (msg.type) {
      case "catalog": {
        onCatalog(msg);
        break;
      }
      case "targets": {
        state.list = Array.isArray(msg.list) ? msg.list : [];
        state.targetError = msg.error || "";
        if (msg.bound !== undefined) state.bound = msg.bound;
        if (msg.project) state.project = msg.project;
        applySettings(msg.settings);
        state.bindingPid = null;
        state.manualBusy = false;
        state.autoBusy = false;
        const cleared = syncHttpTarget();
        renderTargets();
        renderHeaders();
        if (current()) {
          state.tabs[state.tab].preview = null;
          schedulePreview(0);
        }
        renderPreview();
        updateInvokeState();
        if (msg.notice) toast(msg.notice.text, msg.notice.ok);
        if (cleared) notifyHeadersCleared();
        break;
      }
      case "bound": {
        state.bound = msg.bound || null;
        state.bindingPid = null;
        state.manualBusy = false;
        state.autoBusy = false;
        if (Array.isArray(msg.list)) state.list = msg.list;
        if (msg.project) state.project = msg.project;
        applySettings(msg.settings);
        if (msg.ok) $("manual-pid").value = "";
        if (msg.ok) state.targetsOpen = false;
        const cleared = syncHttpTarget();
        renderTargets();
        renderHeaders();
        if ((msg.settings || cleared) && current()) {
          state.tabs[state.tab].preview = null;
          schedulePreview(0);
        }
        renderPreview();
        updateInvokeState();
        if (msg.message) toast(msg.message, msg.ok);
        if (cleared) notifyHeadersCleared();
        break;
      }
      case "preview": {
        const tab = tabOfMessage(msg) || state.tab;
        const t = state.tabs[tab];
        if (t.selected !== msg.methodId) break;
        if (msg.seq !== undefined && msg.seq !== null && msg.seq !== t.previewReq) break;
        if (!msg.ok && msg.code === "headers_stale") {
          // 插件判定请求头属于旧目标（例如刷新前遗留的令牌）：清空并重新生成无头预览。
          clearHttpHeadersForTargetChange();
          if (state.tab === "http" || tab === "http") renderHeaders();
          renderPreview();
          updateInvokeState();
          notifyHeadersCleared();
          if (state.tab === "http" && current()) schedulePreview(0);
          break;
        }
        t.preview = msg;
        if (tab === state.tab) {
          renderPreview();
          updateInvokeState();
        }
        break;
      }
      case "result": {
        const tab = tabOfMessage(msg) || state.tab;
        const t = state.tabs[tab];
        if (msg.bound !== undefined) {
          // 对端身份/会话认证失败导致绑定失效：立即同步未绑定状态并刷新进程卡片。
          state.bound = msg.bound || null;
          const cleared = syncHttpTarget();
          renderTargets();
          renderHeaders();
          if (cleared) {
            if (msg.code === "binding_expired" && msg.error) {
              toast(msg.error + "；已清空旧的自定义请求头并作废旧预览", false);
            } else {
              notifyHeadersCleared();
            }
            if (current()) schedulePreview(0);
          } else if (msg.code === "binding_expired" && msg.error) {
            toast(msg.error, false);
          }
        }
        if (msg.methodId !== undefined && msg.methodId !== null && t.selected !== msg.methodId) {
          // 用户已切换离开的方法返回的响应：忽略。
          t.busy = false;
          if (tab === state.tab) updateInvokeState();
          break;
        }
        t.busy = false;
        t.result = msg;
        // 新响应总是自动展开响应卡片。
        state.resultOpen = true;
        if (msg.code === "headers_stale") {
          clearHttpHeadersForTargetChange();
          if (state.tab === "http") {
            renderHeaders();
            schedulePreview(0);
          }
        }
        if (tab === state.tab) {
          renderResult();
          updateInvokeState();
          const card = $("result-card");
          if (card && card.scrollIntoView) card.scrollIntoView({ block: "nearest" });
        }
        break;
      }
      default:
        break;
    }
  }

  // ── 事件绑定 ──────────────────────────────────────────────────────────────
  function init() {
    $("btn-refresh").addEventListener("click", () => {
      $("btn-refresh").classList.add("is-spin");
      setTimeout(() => $("btn-refresh").classList.remove("is-spin"), 700);
      host.send({ type: "refresh" });
      host.send({ type: "targets" });
    });
    for (const tab of TABS) {
      $("tab-" + tab).addEventListener("click", () => switchTab(tab));
    }
    $("method").addEventListener("change", (event) => {
      selectMethod(Number(event.target.value), true);
    });
    $("params").addEventListener("input", () => {
      saveParams();
      schedulePreview();
    });
    const makeToggle = (elId, key, render) => {
      const toggle = () => {
        state[key] = !state[key];
        render();
      };
      $(elId).addEventListener("click", toggle);
      $(elId).addEventListener("keydown", (event) => {
        if (event.target !== $(elId)) return;
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          toggle();
        }
      });
    };
    makeToggle("detail-toggle", "detailOpen", renderDetailToggle);
    makeToggle("params-toggle", "paramsOpen", renderParamsToggle);
    makeToggle("result-toggle", "resultOpen", renderResultToggle);
    // 重置模板按钮位于参数标题行内。
    $("btn-template").addEventListener("click", (event) => {
      event.stopPropagation();
      const m = current();
      if (!m) return;
      const tpl = templateFor(m, state.tab);
      cur().params = tpl;
      $("params").value = tpl;
      schedulePreview(0);
    });
    $("port").addEventListener("input", () => {
      state.portTouched = true;
      const cleared = syncHttpTarget();
      if (cleared) {
        renderHeaders();
        renderPreview();
        updateInvokeState();
        notifyHeadersCleared();
        schedulePreview(0);
      } else {
        schedulePreview();
      }
    });
    const togglePreview = () => {
      const t = cur();
      t.previewOpen = !t.previewOpen;
      renderPreview();
      if (t.previewOpen && $("preview-card").scrollIntoView) {
        $("preview-card").scrollIntoView({ block: "nearest" });
      }
    };
    $("preview-toggle").addEventListener("click", togglePreview);
    $("preview-toggle").addEventListener("keydown", (event) => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        togglePreview();
      }
    });
    $("btn-invoke").addEventListener("click", invoke);
    $("btn-add-header").addEventListener("click", addHeader);
    $("trace-enabled").addEventListener("change", (event) => {
      // Trace 只属于 JVM Tab 的本次调用状态，切换到 HTTP 不会发送该配置。
      state.tabs.jvm.traceEnabled = !!event.target.checked;
      updateInvokeState();
    });
    $("btn-manual-bind").addEventListener("click", manualBind);
    $("btn-auto-bind").addEventListener("click", autoBind);
    $("manual-pid").addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        manualBind();
      }
    });
    // 在 JSON 编辑器中按 Ctrl/Cmd+Enter 触发调用。
    $("params").addEventListener("keydown", (event) => {
      if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
        event.preventDefault();
        if (current()) sendPreview();
        setTimeout(invoke, 60);
      }
    });
    document.addEventListener("keydown", (event) => {
      if (event.key === "Escape" && !$("toast").hidden) $("toast").hidden = true;
    });

    host.on(onMessage);
    renderTabs();
    renderTargets();
    renderMethodMeta();
    renderHeaders();
    $("params-block").hidden = true;
    $("result-block").hidden = true;
    $("preview-toggle").hidden = true;
    $("call-footer").hidden = true;
    renderDetailToggle();
    // 请求方法列表和 JVM 列表；后者会在面板打开时立即触发工程自动绑定。
    host.send({ type: "ready" });
    host.send({ type: "targets" });
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init);
  else init();
})();
