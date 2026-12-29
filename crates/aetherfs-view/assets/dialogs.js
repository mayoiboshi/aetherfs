function rememberModalTrigger() {
  if (!state.modal) {
    state.sidebarConceptOpen = false;
    const cur = document.activeElement;
    if (cur && cur !== document.body && cur !== document.documentElement && cur.isConnected !== false && typeof cur.focus === "function") {
      state.lastFocusedEl = cur;
    } else {
      state.lastFocusedEl = document.querySelector('.tabs-row [aria-current="page"]') || document.getElementById("globalRefreshBtn") || null;
    }
  }
  closeDrawer(false);
}

function renderShortcutsDirSection() {
  const configuredShortcutsDir = (state.status && state.status.shortcuts_dir) || "";
  const effectiveShortcutsDir = (state.status && state.status.effective_shortcuts_dir) || "";
  const busy = !!state.updatingShortcutsDir;
  const pathText = effectiveShortcutsDir ? formatHomeDisplayPath(effectiveShortcutsDir) : t("shortcutsDirNone");
  return '<div style="margin-bottom:12px;padding-bottom:12px;border-bottom:1px solid var(--border)">' +
    '<div style="font-weight:600;font-size:13px">' + esc(t("shortcutsDirLabel")) + "</div>" +
    '<div class="muted" style="font-size:12px;margin:2px 0 8px;line-height:1.5">' + esc(t("shortcutsDirDesc")) + "</div>" +
    '<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap">' +
      '<div class="path-string mono" style="margin:0;flex:1;min-width:200px;font-size:12px" title="' + esc(effectiveShortcutsDir || pathText) + '">' + esc(pathText) + "</div>" +
      '<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">' +
        '<button type="button" class="btn btn-sm" data-action="pick-shortcuts-dir" ' + (busy ? 'disabled aria-disabled="true"' : "") + '>' + icon("folder", 13) + "<span>" + esc(busy ? t("pickingDir") : t("shortcutsDirChangeBtn")) + "</span></button>" +
        (configuredShortcutsDir ? '<button type="button" class="link-btn" data-action="reset-shortcuts-dir" ' + (busy ? 'disabled aria-disabled="true"' : "") + '>' + esc(t("shortcutsDirResetBtn")) + "</button>" : "") +
        (effectiveShortcutsDir ? '<button type="button" class="btn btn-sm" data-open-action="finder" data-path="' + esc(effectiveShortcutsDir) + '">' + icon("folder", 12) + "<span>" + esc(t("openInFinder")) + "</span></button>" : "") +
      "</div>" +
    "</div>" +
  "</div>";
}

async function pickOrResetShortcutsDir(reset) {
  if (state.updatingShortcutsDir) return;
  state.updatingShortcutsDir = true;
  render();
  try {
    if (reset) {
      const upd = await apiPost("/api/config", { shortcuts_dir: null });
      await refreshAll(true);
      toast(t("shortcutsDirUnset"), "success");
    } else {
      const effectiveShortcutsDir = (state.status && state.status.effective_shortcuts_dir) || "";
      const res = await apiPost("/api/pick-directory", {
        prompt: L("选择工作区快捷总目录", "Choose workspace shortcuts folder"),
        default_path: effectiveShortcutsDir || undefined
      });
      if (res && !res.cancelled && res.path) {
        const upd = await apiPost("/api/config", { shortcuts_dir: res.path });
        await refreshAll(true);
        toast(t("shortcutsDirUpdated", { n: (upd && upd.synced_links) || 0 }), "success");
      }
    }
  } catch (err) {
    toast(localizeError(err), "error");
  } finally {
    state.updatingShortcutsDir = false;
    render();
  }
}

function closeModal(opts) {
  const restore = !opts || opts.restoreFocus !== false;
  if (opts && opts.clearStack) state.modalStack = [];
  const curKind = state.modal ? state.modal.kind : null;
  if (curKind==="removalOutcome" && state.authed) {
    queueMicrotask(()=>{ if (!state.modal && state.authed) refreshAll(true); });
  }
  if (!(opts && opts.clearStack) && state.modalStack.length > 0 && curKind !== "deleteWs") {
    const popped = state.modalStack.pop();
    if (popped && popped.modal) {
      state.modal = popped.modal;
      state.lastFocusedEl = popped.triggerEl || state.lastFocusedEl;
      if (opts && opts.refreshPreflight) {
        renderModal();
        fetchDeletePreflight(state.modal);
      } else {
        renderModal();
      }
      return;
    }
  }
  if (curKind === "deleteWs" && state.modalStack.length) state.modalStack = [];
  state.modal = null;
  const root = document.getElementById("modalRoot");
  if (root) root.innerHTML = "";
  setBackgroundInert(false);
  const last = state.lastFocusedEl;
  state.lastFocusedEl = null;
  if (restore) {
    let fallbackTarget = (last && last.isConnected && last !== document.body && typeof last.focus === "function") ? last : null;
    if (!fallbackTarget) fallbackTarget = document.querySelector('.tabs-row [aria-current="page"]') || document.getElementById("globalRefreshBtn");
    if (fallbackTarget && typeof fallbackTarget.focus === "function") {
      try { fallbackTarget.focus({ preventScroll: true }); } catch (_) { try { fallbackTarget.focus(); } catch (__) {} }
    }
  }
}

function openProjectModal() {
  rememberModalTrigger();
  state.modal = { kind: "project", name: "", root_path: "", description: "", create_default_workspace: true, busy: false, error: null, fieldErrors: null };
  renderModal();
}

function openWsModal(projectId) {
  rememberModalTrigger();
  state.modal = {
    kind: "ws",
    form: { projectId: projectId || "", sourcePath: "", sourceMode: "local", sourceUrls: "", name: "", includeLocal: false, rev: "", busy: false, picking: false, error: null, fieldErrors: null }
  };
  renderModal();
}

function openCheckpointModal(targetWsId) {
  const targetId = targetWsId || state.selectedWsId;
  if (!loadedWorkspace(targetId)) return;
  if (!state.modal) rememberModalTrigger();
  state.modal = { kind: "checkpoint", wsId: targetId, message: "", busy: false, error: null };
  loadStoragePreview(state.modal);
}

function openCreateDeliveryModal(targetWsId) {
  const targetId = targetWsId || state.selectedWsId;
  if (!loadedWorkspace(targetId)) return;
  if (!state.modal) rememberModalTrigger();
  state.modal = {
    kind: "delivery",
    wsId: targetId,
    title: "",
    summary: "",
    evidence: "",
    commit_message: "",
    branch: "",
    busy: false,
    error: null,
    hintApplyAfter: false
  };
  loadStoragePreview(state.modal);
}

function openRevokeDelivery(deliveryId) {
  const d = state.selectedDeliveryDetail?.delivery;
  if (!d || d.delivery_id !== deliveryId || !d.progress?.can_revoke || !loadedWorkspace(d.ws_id)) return;
  rememberModalTrigger();
  state.modal = {kind:"revokeDelivery", wsId:d.ws_id, deliveryId, title:d.title, busy:false, error:null};
  renderModal();
}

async function submitRevokeDelivery() {
  const m = state.modal;
  if (m?.kind !== "revokeDelivery" || m.busy || !loadedWorkspace(m.wsId)) return;
  m.busy = true;
  m.error = null;
  renderModal();
  let receipt;
  try {
    receipt = await apiPost("/api/deliveries/" + encodeURIComponent(m.deliveryId) + "/revoke", {ws_id:m.wsId});
    if (!receipt.revoked || receipt.delivery?.ws_id !== m.wsId || receipt.delivery.delivery_id !== m.deliveryId) {
      throw new Error(t("loadFailed"));
    }
  } catch (err) {
    if (state.modal !== m) return;
    m.error = err;
    m.busy = false;
    renderModal();
    return;
  }
  if (state.modal !== m || !loadedWorkspace(m.wsId)) return;
  // Invalidate in-flight detail fetches and remove all apply controls even
  // when the subsequent network refresh is unavailable.
  state.deliveriesData = state.deliveriesData.map(row =>
    row.delivery_id === m.deliveryId ? receipt.delivery : row);
  state.selectedDeliveryDetail = null;
  state.review = null;
  closeModal({clearStack:true});
  refreshCurrentView();
  toast(L("已撤销定稿，存档已保留", "Delivery revoked. Checkpoint retained."), "success");
  await refreshAll(true);
  if (loadedWorkspace(m.wsId) && state.activeTab === "deliveries") await ensureDeliveryDetailLoaded(true);
}

function openApplyDeliveryModal(deliveryId) {
  const ds = sortedDeliveries();
  const did = deliveryId || (ds.length ? ds[0].delivery_id : "");
  if (!loadedWorkspace(state.selectedWsId) || (did && !ds.some(d => d.delivery_id === did))) return;
  rememberModalTrigger();
  state.modal = {
    kind: "apply",
    wsId: state.selectedWsId,
    edit: 0,
    previewing: false,
    confirming: false,
  };
  prepareApplyTarget(state.modal,did);
  renderModal();
}

const LAUNCH_AGENT_ORDER = ["codex", "claude", "antigravity", "deepseek"];

function launchAgentFallbackName(id) {
  return {codex:"Codex", claude:"Claude Code", antigravity:"Antigravity", deepseek:"DeepSeek Harness"}[id] || "Agent";
}

function launchAgentDesktopShortName(info) {
  const p = (info && info.desktop_app_path) || "";
  if (p.indexOf("ChatGPT.app") !== -1) return "ChatGPT";
  if (p.indexOf("Codex.app") !== -1) return "Codex";
  if (p.indexOf("Claude.app") !== -1) return "Claude";
  if (p.indexOf("Antigravity.app") !== -1) return "Antigravity";
  return info && info.name ? info.name : launchAgentFallbackName(info && info.id);
}

function launchAgentCompatibleSessions(m, agentId, mode) {
  const list = (m.sessions || []).filter(s => s.agent === agentId && (mode === "desktop" ? s.resumable_desktop : s.resumable_cli));
  if (mode === "desktop" && agentId !== "codex") return [];
  return list.slice(0, 5);
}

function launchAgentPreferredMode(info) {
  return info?.cli_binaries?.length ? "sandbox_cli" : "desktop";
}

function normalizeLaunchAgentSelection(m) {
  const agents = (m.agents || []).slice();
  const ordered = LAUNCH_AGENT_ORDER.map(id => agents.find(a => a.id === id)).filter(Boolean).concat(agents.filter(a => LAUNCH_AGENT_ORDER.indexOf(a.id) === -1));
  const isAvail = a => !!(a && (a.desktop_app_installed || (a.cli_binaries && a.cli_binaries.length)));
  let info = ordered.find(a => a.id === m.selectedAgent);
  if (!isAvail(info) && !m.agentExplicit) {
    const firstAvail = ordered.find(isAvail);
    if (firstAvail) { info = firstAvail; m.selectedAgent = info.id; m._agentJustAutoPicked = true; }
  }
  if (!info) return;
  const bins = info.cli_binaries || [];
  const desktopOk = !!info.desktop_app_installed;
  if (m._agentJustAutoPicked || !m._modeInitialized) {
    m.mode = launchAgentPreferredMode(info);
    m._modeInitialized = true;
    m._agentJustAutoPicked = false;
  }
  if (m.mode === "desktop" && !desktopOk) m.mode = bins.length ? "sandbox_cli" : "desktop";
  if (m.mode === "sandbox_cli" && !bins.length && desktopOk) m.mode = "desktop";
  if (m.mode === "sandbox_cli" && bins.length && !bins.some(b => b.path === m.selectedBinaryPath)) {
    m.selectedBinaryPath = bins[0].path;
  }
  const compat = launchAgentCompatibleSessions(m, m.selectedAgent, m.mode);
  if (m.sessionAction === "resume" && (!m.selectedSessionId || !compat.some(s => s.session_id === m.selectedSessionId))) {
    m.sessionAction = "new";
    m.selectedSessionId = "";
  }
}

async function loadLaunchAgentData(m) {
  if (!m || m.kind !== "launchAgent") return;
  m.loading = true;
  m.loadError = null;
  m.error = null;
  renderModal();
  try {
    const [agentsRes, sessRes] = await Promise.all([
      apiFetch("/api/agents"),
      apiFetch("/api/workspaces/" + encodeURIComponent(m.wsId) + "/sessions").catch(() => ({ sessions: [] }))
    ]);
    if (state.modal !== m) return;
    m.agents = (agentsRes && agentsRes.agents) || [];
    m.sessions = (sessRes && sessRes.sessions) || [];
    normalizeLaunchAgentSelection(m);
    if (m.preselectSessionId) {
      const sess = m.sessions.find(s => s.session_id === m.preselectSessionId);
      if (sess) {
        const modePref = (sess.resumable_cli && (m.mode === "sandbox_cli" || !sess.resumable_desktop)) ? "sandbox_cli" : (sess.resumable_desktop ? "desktop" : (sess.resumable_cli ? "sandbox_cli" : m.mode));
        const info = (m.agents || []).find(a => a.id === sess.agent);
        if (info) {
          m.selectedAgent = sess.agent;
          m.mode = modePref;
          m._modeInitialized = true;
          m.selectedBinaryPath = (info.cli_binaries && info.cli_binaries[0] && info.cli_binaries[0].path) || m.selectedBinaryPath || "";
        }
        normalizeLaunchAgentSelection(m);
        const compat = launchAgentCompatibleSessions(m, m.selectedAgent, m.mode);
        if (compat.some(s => s.session_id === sess.session_id)) {
          m.sessionAction = "resume";
          m.selectedSessionId = sess.session_id;
        }
      }
      m.preselectSessionId = "";
    }
  } catch (err) {
    if (state.modal !== m) return;
    m.loadError = err;
  } finally {
    if (state.modal === m) {
      m.loading = false;
      renderModal();
    }
  }
}

function openLaunchAgentModal(preferredAgent, opts) {
  const wsId = state.selectedWsId;
  if (!loadedWorkspace(wsId)) return;
  if (state.briefDrawerOpen) closeBriefDrawer(false);
  rememberModalTrigger();
  const w = state.detailResp && state.detailResp.detail && state.detailResp.detail.workspace;
  const infoMode = opts && opts.mode ? opts.mode : "desktop";
  const m = {
    kind: "launchAgent",
    wsId,
    wsName: (w && w.name) || wsId,
    loading: true,
    launching: false,
    error: null,
    loadError: null,
    agents: null,
    sessions: [],
    selectedAgent: preferredAgent || "codex",
    workDir: state.detailResp.detail.paths.work,
    agentExplicit: !!preferredAgent,
    mode: infoMode,
    selectedBinaryPath: "",
    sessionAction: "new",
    selectedSessionId: "",
    isolatedHome: false,
    buildCache: false,
    preselectSessionId: (opts && opts.preselectSessionId) || ""
  };
  state.modal = m;
  renderModal();
  loadLaunchAgentData(m);
}

function launchAgentCtaLabel(m, info) {
  const agentName = (info && info.name) || launchAgentFallbackName(m.selectedAgent);
  if (m.mode === "sandbox_cli") {
    return state.lang === "zh-CN"
      ? "在终端启动沙箱 " + agentName + (m.sessionAction === "resume" ? "（接续会话）" : "")
      : ("Launch Sandboxed " + agentName + " in Terminal" + (m.sessionAction === "resume" ? " (Resume)" : ""));
  }
  if (m.selectedAgent === "deepseek") {
    return L("复制目录并打开 DeepSeek Harness", "Copy Path & Open DeepSeek Harness");
  }
  if (m.selectedAgent === "antigravity") {
    return L("唤醒 Antigravity 并复制路径", "Open Antigravity & Copy Path");
  }
  const deskName = launchAgentDesktopShortName(info);
  return state.lang === "zh-CN"
    ? ("在 " + deskName + " 桌面端" + (m.sessionAction === "resume" ? "接续会话" : "新建会话"))
    : ((m.sessionAction === "resume" ? "Resume Session in " : "New Session in ") + deskName + " Desktop");
}

async function submitLaunchAgent() {
  const m = state.modal;
  if (!m || m.kind !== "launchAgent" || m.launching || !loadedWorkspace(m.wsId)) return;
  const info = m.agents?.find(a => a.id === m.selectedAgent);
  const harness = m.selectedAgent === "deepseek";
  if (!info || m.loading || (m.mode === "desktop" ? !info.desktop_app_installed : !info.cli_binaries?.length)) return;
  if (harness && (!m.workDir || m.workDir !== state.detailResp.detail.paths.work)) return;
  m.launching = true;
  m.error = null;
  m.copyFailed = false;
  renderModal();
  try {
    // Keep the clipboard write in the user's click. After dispatch the browser
    // may no longer be focused, and the desktop app does not accept a path.
    const copied = harness && await copyText(m.workDir, { silentToast: true, inlineError: true });
    if (state.modal !== m || !loadedWorkspace(m.wsId)) return;
    const payload = {
      agent: m.selectedAgent,
      mode: m.mode,
      binary_path: m.mode === "sandbox_cli" ? (m.selectedBinaryPath || null) : null,
      session_action: m.sessionAction,
      session_id: m.sessionAction === "resume" ? (m.selectedSessionId || null) : null,
      build_cache: m.mode === "sandbox_cli" && !!m.buildCache,
      isolated_home: m.mode === "sandbox_cli" ? !!m.isolatedHome : false
    };
    const res = await apiPost("/api/workspaces/" + encodeURIComponent(m.wsId) + "/launch-agent", payload);
    if (state.modal !== m || !loadedWorkspace(m.wsId)) return;
    if (harness) {
      if (!res?.launched || res.agent !== "deepseek" || res.mode !== "desktop" ||
          res.ws_id !== m.wsId || res.work_dir !== m.workDir) {
        throw new Error(L("无法核对启动目录，请重新选择工作区。", "Could not confirm the launch folder. Reselect the workspace."));
      }
      if (!copied) {
        m.launching = false;
        m.copyFailed = true;
        renderModal();
        document.getElementById("la_work_dir")?.select();
        return;
      }
      closeModal();
      toast(L("已打开 DeepSeek Harness。请添加工作区，按 ⇧⌘G 粘贴已复制的目录。", "DeepSeek Harness opened. Add a workspace and press ⇧⌘G to paste the copied path."), "success");
      return;
    }
    if (res && res.mode === "desktop" && res.cwd_deeplink_supported === false) {
      await copyText(res.shortcut_path || res.work_dir || "", { silentToast: true });
      closeModal();
      toast(L("已唤醒 Antigravity，工作区路径已复制，请在 App 中直接打开", "Antigravity opened — workspace path copied. Paste and open it inside the app."), "success");
      return;
    }
    const agentName = (m.agents || []).find(a => a.id === m.selectedAgent);
    const label = (agentName && agentName.name) || launchAgentFallbackName(m.selectedAgent);
    let msg = "";
    if (m.mode === "desktop") {
      msg = state.lang === "zh-CN"
        ? ("已在桌面端" + (m.sessionAction === "resume" ? "接续会话" : "打开新会话") + "（" + label + "）")
        : ((m.sessionAction === "resume" ? "Resumed session" : "Opened new session") + " in desktop (" + label + ")");
    } else {
      msg = state.lang === "zh-CN"
        ? (m.sessionAction === "resume" ? "已在终端沙箱接续会话（原目录禁写保护）" : ("已在终端启动沙箱 " + label + "（原目录禁写保护）"))
        : (m.sessionAction === "resume" ? "Resumed sandboxed CLI session in Terminal (origin write-protected)" : ("Launched sandboxed " + label + " in Terminal (origin write-protected)"));
    }
    closeModal();
    toast(msg, "success");
  } catch (err) {
    if (state.modal !== m) return;
    m.error = err;
    m.launching = false;
    renderModal();
  }
}

function renderHarnessLaunch(m, info) {
  const installed = !!info.desktop_app_installed;
  const version = info.desktop_version ? " · " + info.desktop_version : "";
  const help = installed
    ? L("首次使用时，在 DeepSeek Harness 中点「添加工作区」。按 ⇧⌘G，粘贴路径并确认打开。", "For a new folder, click Add Workspace in DeepSeek Harness. Press ⇧⌘G, paste the path and confirm.")
    : L("未找到 DeepSeek Harness。请将应用放到「应用程序」文件夹后重新检测。", "DeepSeek Harness was not found. Install the app in Applications and check again.");
  return `<section class="harness-launch">
    <div class="harness-line"><strong>${icon("open",14)} ${L("桌面端","Desktop")}${esc(version)}</strong>
      ${installed ? "" : `<button class="btn btn-sm" data-action="retry-launch-agent-load">${L("重新检测","Check Again")}</button>`}
    </div>
    <p>${esc(help)}</p>
    <div class="harness-line"><label for="la_work_dir">${L("工作目录","Working folder")}</label>
      <button type="button" class="link-btn" data-copy-path="${esc(m.workDir)}">${icon("copy",12)} ${esc(t("copyPath"))}</button>
    </div>
    <textarea class="input mono" id="la_work_dir" readonly rows="2" spellcheck="false">${esc(m.workDir)}</textarea>
    ${m.copyFailed ? `<p class="field-error" role="alert">${L("已打开应用，但复制失败。请手动复制上方路径。","App opened. Copy the path above manually because the clipboard is unavailable.")}</p>` : ""}
    ${installed ? `<p class="muted">${L("应用会保留上次的会话。开始前请核对工作区编号。","The app keeps its last session. Check the workspace ID before you start.")}</p>` : ""}
    ${m.error ? renderInlineError(m.error,L("启动未完成","Launch did not complete"),null) : ""}
  </section>`;
}

function renderLaunchAgentBody(m) {
  const agents = (m.agents || []).slice().sort((a, b) => LAUNCH_AGENT_ORDER.indexOf(a.id) - LAUNCH_AGENT_ORDER.indexOf(b.id));
  const info = agents.find(a => a.id === m.selectedAgent) || agents[0] || null;
  const bins = (info && info.cli_binaries) || [];
  const desktopOk = !!(info && info.desktop_app_installed);

  const summaryBadge = a => {
    const hasD = !!a.desktop_app_installed;
    const list = a.cli_binaries || [];
    const hasBundled = list.some(b => b.origin === "desktop_bundled");
    const hasStandalone = list.some(b => b.origin !== "desktop_bundled");
    let ver = "";
    if (!hasD && list.length && list[0].version) ver = " · " + list[0].version;
    if (!hasD && !list.length) return L("未安装", "Not installed");
    if (hasD && hasBundled && !hasStandalone) return L("桌面 App + 内置 CLI", "Desktop App + Bundled CLI");
    if (hasD && hasStandalone && !hasBundled) return L("桌面 App + 独立 CLI", "Desktop App + Standalone CLI");
    if (hasD && hasBundled && hasStandalone) return L("桌面 App + 内置/独立 CLI", "Desktop App + Bundled/Standalone CLI");
    if (hasD) return L("桌面 App", "Desktop App");
    if (hasStandalone && hasBundled) return L("内置 CLI + 独立 CLI", "Bundled + Standalone CLI") + ver;
    return L("独立 CLI", "Standalone CLI") + ver;
  };

  let html = "";
  if (m.loadError) {
    html += renderInlineError(m.loadError, L("无法获取本机 Agent 列表", "Could not discover installed agents"), "retry-launch-agent-load");
  }

  // Section 1: Agent selector
  html += '<div style="margin-bottom:14px">' +
    '<div class="muted" style="font-size:12px;font-weight:600;margin-bottom:6px">' + esc(info?.id === "deepseek" ? L("选择 Agent", "Choose Agent") : L("1. 选择 Agent", "1. Choose Agent")) + "</div>" +
    '<div class="seg-toggle launch-agent-grid">' +
    agents.map(a => {
      const active = a.id === m.selectedAgent;
      return '<button type="button" id="la_agent_' + esc(a.id) + '" data-launch-agent="' + esc(a.id) + '" aria-pressed="' + (active ? "true" : "false") + '" class="' + (active ? "active" : "") + '" style="flex-direction:column;align-items:flex-start;gap:3px;padding:7px 9px !important;text-align:left;min-height:48px" ' + (m.launching ? "disabled" : "") + '>' +
        '<span style="font-weight:600;font-size:12.5px;color:' + (active ? "var(--text)" : "var(--text)") + '">' + esc(a.name || launchAgentFallbackName(a.id)) + "</span>" +
        '<span style="font-size:11px;color:var(--muted);font-weight:400;line-height:1.35">' + esc(summaryBadge(a)) + "</span>" +
      "</button>";
    }).join("") +
    "</div></div>";

  html += '<div style="border-top:1px solid var(--border);margin:14px 0"></div>';

  if (info?.id === "deepseek") return html + renderHarnessLaunch(m, info);

  // Section 2: Mode & runtime binary
  html += '<div style="margin-bottom:14px">' +
    '<div class="muted" style="font-size:12px;font-weight:600;margin-bottom:6px">' + esc(L("2. 启动方式与运行环境", "2. Launch Mode & Runtime")) + "</div>" +
    '<div class="seg-toggle" style="display:flex;width:100%;margin-bottom:8px">' +
      '<button type="button" id="la_mode_desktop" data-launch-mode="desktop" aria-pressed="' + (m.mode === "desktop" ? "true" : "false") + '" class="' + (m.mode === "desktop" ? "active" : "") + '" style="flex:1;justify-content:center" ' + (!desktopOk || m.launching ? 'disabled aria-disabled="true"' : "") + '>' + icon("open", 12) + " " + esc(L("桌面端 App（GUI）", "Desktop App (GUI)")) + "</button>" +
      '<button type="button" id="la_mode_cli" data-launch-mode="sandbox_cli" aria-pressed="' + (m.mode === "sandbox_cli" ? "true" : "false") + '" class="' + (m.mode === "sandbox_cli" ? "active" : "") + '" style="flex:1;justify-content:center" ' + (!bins.length || m.launching ? 'disabled aria-disabled="true"' : "") + '>' + icon("terminal", 12) + " " + esc(L("终端 CLI（Seatbelt 沙箱）", "Terminal CLI (Seatbelt)")) + "</button>" +
    "</div>";

  if (!desktopOk && !bins.length) {
    return html + '<div class="muted">' + esc(L("未找到可用的应用或 CLI。", "No app or CLI found.")) + '</div></div>';
  }
  if (!desktopOk) {
    html += '<div class="muted" style="font-size:12px;margin:2px 0 8px">' + icon("info", 12) + " " + esc(L("本机未安装 " + (info && info.name || launchAgentFallbackName(m.selectedAgent)) + " 桌面端，已自动选用 " + (info && info.name || launchAgentFallbackName(m.selectedAgent)) + " 独立 CLI（Seatbelt 沙箱）。", "Desktop app is not installed on this Mac — using standalone CLI (Seatbelt sandbox).")) + "</div>";
  }

  if (m.mode === "desktop") {
    let note = L("图形界面顺手，不受 Seatbelt 沙箱限制。", "Smooth GUI experience, not restricted by Seatbelt sandbox.");
    if (m.selectedAgent === "codex") note += L("自动定位工作区并直达会话（codex://）。", " Automatically locates workspace and deep-links into the session (codex://).");
    else if (m.selectedAgent === "antigravity") note += L("唤醒桌面 App 并自动复制快捷路径（暂不支持深链绑定目录）。", " Opens the desktop app and copies the quick path (deep-link folder binding not yet supported).");
    else note += L("自动打开对应工作区目录。", " Opens the workspace folder automatically.");
    html += '<div style="background:var(--surface-subtle);border-left:3px solid var(--accent);border-radius:0 8px 8px 0;padding:8px 12px;font-size:12px;color:var(--text);line-height:1.6">' + esc(note) + "</div>";
  } else {
    html += '<div class="muted" style="font-size:12px;margin-bottom:8px">' + icon("shield", 12) + " " + esc(L("macOS 内核级禁写原目录，改代码/跑测试更安全。", "macOS kernel-level write block on origin folders — safer for code edits and tests.")) + "</div>";
    if (bins.length) {
      html += '<div class="muted" style="font-size:11.5px;font-weight:600;margin:6px 0 4px">' + esc(L("选择 CLI 可执行文件来源", "Choose CLI binary source")) + "</div>";
      html += bins.map((bin, idx) => {
        const checked = bin.path === m.selectedBinaryPath;
        const originLabel = state.lang === "zh-CN" ? (bin.origin_label_zh || (bin.origin === "desktop_bundled" ? "桌面端内置 CLI" : "独立 CLI")) : (bin.origin_label_en || (bin.origin === "desktop_bundled" ? "Desktop Bundled CLI" : "Standalone CLI"));
        const appSuffix = bin.source_app && bin.origin === "desktop_bundled" ? " · " + bin.source_app : "";
        const pillCls = bin.origin === "desktop_bundled" ? "pill-blue" : "pill-green";
        return '<label class="check-row" for="la_bin_' + idx + '" style="align-items:flex-start;padding:8px 4px;border-bottom:1px solid var(--border);gap:8px">' +
          '<input type="radio" name="la_binary" id="la_bin_' + idx + '" value="' + esc(bin.path) + '" data-launch-binary="' + esc(bin.path) + '" ' + (checked ? "checked" : "") + (m.launching ? " disabled" : "") + ' style="margin-top:3px;flex-shrink:0">' +
          '<span style="flex:1;min-width:0">' +
            '<span style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap">' +
              '<span class="pill ' + pillCls + '">' + esc(originLabel + appSuffix) + "</span>" +
              (bin.version ? '<strong class="mono" style="font-size:12px;color:var(--text)">' + esc(bin.version) + "</strong>" : "") +
            "</span>" +
            '<div class="mono" style="font-size:11.5px;color:var(--muted);margin-top:4px;overflow-wrap:anywhere">' + esc(formatHomeDisplayPath(bin.path)) + "</div>" +
          "</span>" +
        "</label>";
      }).join("");
      html += '<label class="check-row" for="la_buildCache" style="margin-top:8px"><input type="checkbox" id="la_buildCache" ' +
        (m.buildCache ? "checked" : "") + '><span>' +
        esc(L("将 Cargo 构建缓存放入临时区，存档时跳过，回滚或脱水时清空", "Use disposable Cargo build storage. Excluded from checkpoints and cleared on rollback or archive.")) + '</span></label>';
      html += '<label class="check-row" for="la_isolatedHome" style="margin-top:8px"><input type="checkbox" id="la_isolatedHome" ' + (m.isolatedHome ? "checked" : "") + (m.launching ? " disabled" : "") + '><span>' + esc(L("严格隔离 HOME（不挂载个人登录态）", "Strictly isolate HOME (do not mount personal login state)")) + "</span></label>";
    } else {
      html += '<div class="alert alert-amber" style="font-size:12px;margin-bottom:0">' + esc(L("未找到可用的 CLI 可执行文件。", "No CLI binary found on this machine.")) + "</div>";
    }
  }
  html += "</div>";

  html += '<div style="border-top:1px solid var(--border);margin:14px 0"></div>';

  // Section 3: Session
  const compatSessions = launchAgentCompatibleSessions(m, m.selectedAgent, m.mode);
  html += '<div style="margin-bottom:6px">' +
    '<div class="muted" style="font-size:12px;font-weight:600;margin-bottom:6px">' + esc(L("3. 会话选择", "3. Session")) + "</div>" +
    '<label class="check-row" for="la_sess_new" style="padding:7px 4px;border-bottom:1px solid var(--border)">' +
      '<input type="radio" name="la_session" id="la_sess_new" value="new" data-launch-session-action="new" ' + (m.sessionAction !== "resume" ? "checked" : "") + (m.launching ? " disabled" : "") + ' style="flex-shrink:0"><span style="font-weight:600;color:var(--text)">' + esc(L("新建会话", "New Session")) + "</span>" +
    "</label>";
  if (m.mode === "desktop" && m.selectedAgent !== "codex") {
    html += '<div class="muted" style="font-size:12px;margin-top:6px">' + esc(L("当前桌面端模式仅支持新建会话；如需接续历史会话，请切换到「终端 CLI（Seatbelt 沙箱）」模式。", "Desktop mode supports New Session only — switch to Terminal CLI (Seatbelt) to resume a session.")) + "</div>";
  } else if (compatSessions.length) {
    html += '<div class="muted" style="font-size:11.5px;font-weight:600;margin:8px 0 4px">' + esc(L("接续本工作区历史会话（" + compatSessions.length + "）", "Resume existing session in this workspace (" + compatSessions.length + ")")) + "</div>" +
      compatSessions.map((s, idx) => {
        const checked = m.sessionAction === "resume" && m.selectedSessionId === s.session_id;
        const when = s.updated_at_ms ? fmtDate(new Date(s.updated_at_ms).toISOString()).slice(5, 16) : "";
        return '<label class="check-row" for="la_sess_item_' + idx + '" style="align-items:flex-start;padding:7px 4px;border-bottom:1px solid var(--border);gap:8px">' +
          '<input type="radio" name="la_session" id="la_sess_item_' + idx + '" data-launch-session-radio="' + esc(s.session_id) + '" ' + (checked ? "checked" : "") + (m.launching ? " disabled" : "") + ' style="margin-top:3px;flex-shrink:0">' +
          '<span style="flex:1;min-width:0">' +
            '<span style="font-weight:500;color:var(--text);display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="' + esc(s.title || "") + '">' + esc(s.title || L("未命名会话", "Untitled session")) + "</span>" +
            '<span style="font-size:11.5px;color:var(--muted);display:inline-flex;gap:6px;flex-wrap:wrap;margin-top:2px">' +
              (when ? "<span>" + esc(when) + "</span>" : "") +
              (s.git_branch ? '<span class="mono">· ' + esc(s.git_branch) + "</span>" : "") +
              (s.source ? "<span>· " + esc(s.source) + "</span>" : "") +
            "</span>" +
          "</span>" +
        "</label>";
      }).join("");
  } else {
    html += '<div class="muted" style="font-size:12px;margin-top:6px">' + esc(L("该工作区暂无此 Agent 的历史会话，将创建新会话。", "No past sessions for this Agent in this workspace yet — a new session will be created.")) + "</div>";
  }
  html += "</div>";

  if (m.error) {
    html += '<div style="margin-top:10px">' + renderInlineError(m.error, L("启动未完成", "Launch did not complete"), null) + "</div>";
  }
  return html;
}

function openBindRepoModal(scope, projectId) {
  rememberModalTrigger();
  const curWs = state.detailResp && state.detailResp.detail && state.detailResp.detail.workspace;
  const proj = (scope !== "project" && curWs) ? projectForWorkspace(curWs) : null;
  state.modal = {
    kind: "bindRepo",
    scope: scope || "workspace", // workspace | project
    projectId: projectId || "",
    wsProjectId: proj ? proj.project_id : "",
    wsProjectName: proj ? proj.name : "",
    sourceMode: "local",
    rel_path: "",
    origin_path: "",
    origin_url: "",
    rev: "",
    include_local: false,
    busy: false,
    picking: false,
    error: null,
    fieldErrors: null,
    alsoSaveToProject: true
  };
  renderModal();
}

function openProjectConfigModal(projectId) {
  if (!projectId) return;
  rememberModalTrigger();
  const proj = getProjects().find(p => p.project_id === projectId);
  const m = {
    kind: "projectConfig",
    projectId,
    projectName: (proj && proj.name) || projectId,
    loading: true,
    detail: null,
    error: null,
    busy: false,
    sourceMode: "local",
    origin_path: "",
    origin_url: "",
    rel_path: "",
    rev: "",
    alsoAddToDefaultWs: true,
    fieldErrors: {}
  };
  state.modal = m;
  renderModal();
  fetchProjectConfig(m);
}

async function fetchProjectConfig(m) {
  if (!m || m.kind !== "projectConfig") return;
  m.loading = true;
  m.error = null;
  try {
    const d = await apiFetch("/api/projects/" + encodeURIComponent(m.projectId));
    if (state.modal !== m) return;
    m.detail = d || null;
    if (m.detail) cacheProjectTemplate(m.detail);
    m.projectName = (d && d.project && d.project.name) || m.projectName;
  } catch (err) {
    if (state.modal !== m) return;
    m.error = err;
  } finally {
    if (state.modal === m) {
      m.loading = false;
      renderModal();
    }
  }
}

function projectConfigBuildPayload(m) {
  const urlMode = m.sourceMode === "giturl" || isSingleGitUrlText(m.origin_path);
  const urlVal = (urlMode && (m.origin_url || "").trim()) || (isSingleGitUrlText(m.origin_path) ? m.origin_path.trim() : "");
  const relVal = (m.rel_path || "").trim();
  const p = { rel_path: relVal || null };
  if (urlVal) p.origin_url = urlVal;
  else p.origin_path = (m.origin_path || "").trim();
  return p;
}

async function submitProjectConfigRepo() {
  const m = state.modal;
  if (!m || m.kind !== "projectConfig" || m.busy) return;
  syncModalFromDom();
  const fe = {};
  const urlMode = m.sourceMode === "giturl";
  if (urlMode) {
    if (!(m.origin_url || "").trim()) fe.origin_url = L("请填写 Git 仓库链接。", "Please enter the Git repository URL.");
  } else {
    if (!(m.origin_path || "").trim()) fe.origin_path = L("请选择或填写本地 Git 仓库目录。", "Please select or enter the local Git repository folder.");
    if (!(m.rel_path || "").trim()) fe.rel_path = L("请填写放入工作区的目录位置（例如 repos/api）。", "Please enter the folder path inside workspace (e.g. repos/api).");
  }
  m.fieldErrors = fe;
  if (Object.keys(fe).length) {
    m.error = null;
    state._focusInvalidOnce = true;
    renderModal();
    return;
  }
  m.busy = true;
  m.error = null;
  renderModal();
  try {
    const projPayload = projectConfigBuildPayload(m);
    projPayload.default_ref = (m.rev || "").trim() || null;
    m.detail = await apiPost("/api/projects/" + encodeURIComponent(m.projectId) + "/repos", projPayload);
    cacheProjectTemplate(m.detail);
    const defaultWsId = m.detail && m.detail.project && m.detail.project.default_ws_id;
    let cloneError;
    if (m.alsoAddToDefaultWs && defaultWsId) {
      const wsPayload = Object.assign({}, projPayload, { rev: (m.rev || "").trim() || null, include_local: false });
      try {
        await apiPost("/api/workspaces/" + encodeURIComponent(defaultWsId) + "/repos", wsPayload);
      } catch (err) { cloneError = err; }
    }
    if (m.alsoAddToDefaultWs && defaultWsId && state.selectedWsId === defaultWsId) {
      await refreshWorkspaceData().catch(() => {});
      resetCodeViewState(true);
    }
    m.origin_path = "";
    m.origin_url = "";
    m.rel_path = "";
    m.rev = "";
    m._relEdited = false;
    m.fieldErrors = {};
    m.showAdd = false;
    if (cloneError) {
      toast(L("模板已保存，但未能确认默认工作区已添加仓库。","Template saved. Could not confirm the repository was added to the default workspace.") + " " + localizeError(cloneError), "error");
    } else toast(L("已加入项目仓库模板", "Added to project repository template"), "success");
  } catch (err) {
    m.error = err;
  } finally {
    m.busy = false;
    if (state.modal === m) renderModal();
  }
}

function openWorkspaceMove() {
  const w = state.detailResp?.detail?.workspace;
  if (!w || !loadedWorkspace(w.ws_id)) return;
  rememberModalTrigger();
  state.modal = {
    kind: "moveWs", wsId: w.ws_id, name: w.name, from: w.project_id || null,
    targets: getProjects().filter(p => p.project_id !== w.project_id),
    to: "", preview: null, error: null, request: 0, checking: false, busy: false
  };
  renderModal();
}

function requestWorkspaceMove(m, dryRun) {
  return apiPost("/api/workspaces/" + encodeURIComponent(m.wsId) + "/move",
    {from_project_id: m.from, to_project_id: m.to, dry_run: dryRun});
}

async function previewWorkspaceMove(m, to) {
  if (m.busy) return;
  const seq = ++m.request;
  Object.assign(m, {to, preview: null, checking: !!to, error: null});
  renderModal();
  if (!to) return;
  try {
    const preview = await requestWorkspaceMove(m, true);
    if (seq === m.request) m.preview = preview;
  } catch (err) {
    if (seq === m.request) m.error = err;
  } finally {
    if (state.modal === m && seq === m.request) { m.checking = false; renderModal(); }
  }
}

async function submitWorkspaceMove() {
  const m = state.modal;
  if (m?.kind !== "moveWs" || m.busy || m.checking || !loadedWorkspace(m.wsId) ||
      !m.preview?.dry_run || m.preview.ws_id !== m.wsId || m.preview.to_project_id !== m.to) return;
  m.busy = true;
  m.error = null;
  renderModal();
  try {
    await requestWorkspaceMove(m, false);
  } catch (err) {
    m.busy = false;
    m.error = err;
    if (state.modal === m) renderModal();
    return;
  }
  if (state.modal === m) closeModal({clearStack:true});
  state.collapsedProjects[m.to] = false;
  saveProjectOrder();
  state.projectDetailCache = null;
  await refreshAll(true);
  const target = m.targets.find(p => p.project_id === m.to);
  toast(L("工作区已移至「" + target.name + "」", "Moved workspace to " + target.name), "success");
}

function renderWorkspaceMove(m) {
  const title = L("移动工作区", "Move Workspace");
  const src = getProjects().find(p => p.project_id === m.from);
  const options = m.targets.map(p => '<option value="' + esc(p.project_id) + '"' +
    (m.to === p.project_id ? " selected" : "") + ">" + esc(p.name + " · " + p.project_id) + "</option>").join("");
  const notes = [];
  if (m.checking) notes.push(L("正在检查存档与素材引用…", "Checking checkpoints and shared assets…"));
  if (m.preview && src?.default_ws_id === m.wsId) {
    const next = m.preview.source_default_ws_id;
    notes.push(next ? L("原项目的默认工作区将改为 ", "New default in source project · ") +
      (getWorkspaces().find(w => w.ws_id === next)?.name || next)
      : L("原项目将保留为空项目。", "The original project will remain empty."));
  }
  if (m.preview?.target_default_ws_id === m.wsId) {
    notes.push(L("此工作区将成为目标项目的默认工作区。", "This will be the default workspace in the destination."));
  }
  const body = '<div class="field"><label for="moveWsTarget">' + esc(L("目标项目", "Destination project")) +
    '</label><select class="input" id="moveWsTarget"' + (m.busy || !options ? " disabled" : "") + '><option value="">' +
    esc(options ? L("选择项目…", "Choose a project…") : L("请先创建其他项目", "Create another project first")) +
    "</option>" + options + "</select></div>" +
    '<p class="muted">' + esc(L("工作区编号、路径、存档和定稿保持不变。交付仍使用原有仓库和来源路径。",
      "The ID, folder, checkpoints and deliveries stay intact. Delivery keeps the original repositories and source paths.")) + "</p>" +
    '<div role="status">' + notes.map(n => "<p>" + esc(n) + "</p>").join("") + "</div>" + renderInlineError(m.error, title);
  const foot = '<span></span><div style="display:flex;gap:8px"><button class="btn" data-action="close-modal">' +
    esc(t("cancel")) + '</button><button class="btn btn-primary" data-action="submit-move-ws"' +
    (m.busy || !m.preview?.changed ? " disabled" : "") + ">" +
    esc(m.busy ? L("正在移动…", "Moving…") : L("移动", "Move")) + "</button></div>";
  return modalShell(title, (src?.name || L("未分组", "Ungrouped")) + " / " + m.name + " · " + m.wsId, body, foot);
}

function removalEvidence(pf) {
  if (!pf) return "";
  const groups = new Map();
  const labels = {
    git_local_file:L("仅在本区的 Git 配置或文件","Local Git metadata"),
    source_changed:L("来源已移走或已改写的文件","Original files moved or changed"),
    inherited_ref:L("来源不再保留的引用","Inherited refs no longer retained by the source"),
    git_ref:L("仅在本区可达的提交或引用", "Local-only commits and refs"),
    stash:L("仅在本区的 Git 暂存栈", "Local Git stashes"),
    history_only:L("仅见于历史存档", "Only in local history"),
    local_publication:L("未核实外部副本的发布版本", "Publications without a verified export"),
    unpublished_output:L("尚未独立保存的输出", "Outputs without an independent copy"),
    untracked_file:L("未跟踪的文件", "Untracked files"),
    working_tree:L("未提交的改动", "Uncommitted changes"),
    ordinary_file:L("相对导入时的改动", "Changes since import"),
    ignored_file:L("忽略文件", "Ignored files") + " · " + (pf.ignored_file_total || 0) + " · " + fmtBytes(pf.ignored_bytes || 0),
  };
  const hints = {
    preserve_git_history:L("先在独立仓库保留这些提交或暂存内容，再核实可读性。","Keep and verify these commits or stashes in another repository."),
    review_history:L("先从存档恢复需要的版本，另存到本区以外。","Restore needed versions and save them outside this workspace."),
    verify_export:L("检查外部导出位置和文件内容。","Verify exported files at their destination."),
    preserve_changes:L("把需要的文件复制到本区以外并核对内容。","Copy needed files outside the workspace and verify them."),
  };
  for (const r of pf.risks || []) {
    if (!groups.has(r.kind)) groups.set(r.kind, []);
    groups.get(r.kind).push(r);
  }
  let html = "";
  for (const [key, entries] of groups) {
    const fields = entries.map(r => (r.repo && r.repo !== "." && !r.path.startsWith(r.repo+"/") ? r.repo+" · " : "") + r.path);
    html += '<details class="retention-group" data-retention="'+esc(key)+'"' + (groups.size===1 && entries.length<=6 ? " open" : "") +
      '><summary>' + esc(labels[key] || L("无法完整核验", "Could not verify")) + '</summary>' +
      '<p>' + esc(hints[entries[0].action] || L("请检查文件和仓库后重新预检。","Check files and repositories, then preview again.")) + '</p>' +
      '<ul>' + fields.map(f=>'<li><code>'+esc(f)+'</code></li>').join("") + '</ul></details>';
  }
  if (pf.unsaved_file_total > pf.unsaved_files.length || pf.ignored_file_total > pf.ignored_files.length) {
    html += '<p class="muted">' + esc(L("改动文件与忽略文件各列出前 50 项。","Up to 50 changed and 50 ignored paths are listed.")) + '</p>';
  }
  return html;
}

function openDeleteWsModal(wsId) {
  const id = wsId || state.selectedWsId;
  if (!id) return;
  const found = getWorkspaces().find(w => w.ws_id === id);
  const name = (found && found.name) || (state.detailResp && state.detailResp.detail && state.detailResp.detail.workspace.ws_id === id ? state.detailResp.detail.workspace.name : "") || id;
  rememberModalTrigger();
  const m = {
    kind: "deleteWs",
    wsId: id,
    name,
    stage: "initial",
    preflightLoading: true,
    preflight: null,
    preflightError: null,
    forceAck: false,
    unsavedMessage: "",
    busy: false,
    error: null
  };
  state.modal = m;
  renderModal();
  fetchDeletePreflight(m);
}

function fetchDeletePreflight(m) {
  if (!m || m.kind !== "deleteWs") return;
  m.preflightLoading = true;
  m.preflightError = null;
  apiFetch("/api/workspaces/" + encodeURIComponent(m.wsId) + "/delete-preflight")
    .then(pf => {
      if (state.modal !== m) return;
      if (pf?.ws_id !== m.wsId) throw new Error(L("工作区不匹配，请重试","Workspace mismatch. Retry."));
      m.preflight = pf;
      m.stage = "initial";
      m.forceAck = false;
      m.preflightLoading = false;
      m.preflightError = null;
      renderModal();
    })
    .catch(err => {
      if (state.modal !== m) return;
      m.preflightLoading = false;
      m.preflightError = err;
      renderModal();
    });
}

function openDeleteProjectModal(projectId) {
  if (!projectId) return;
  const proj = getProjects().find(p => p.project_id === projectId);
  const name = (proj && proj.name) || projectId;
  const wsCount = proj && typeof proj.workspace_count === "number"
    ? proj.workspace_count
    : getWorkspaces().filter(w => w.project_id === projectId).length;
  rememberModalTrigger();
  state.modal = {
    kind: "deleteProject",
    projectId,
    name,
    wsCount,
    deleteWorkspaces: false,
    needForce: false,
    unsavedMessage: "",
    busyConflict: false,
    busy: false,
    error: null
  };
  fetchProjectDeletion(state.modal);
}

async function fetchProjectDeletion(m) {
  const seq = m.request = (m.request || 0) + 1;
  m.forceAck = m.needForce = m.busyConflict = false;
  m.preflight = m.error = null;
  m.preflightLoading = true;
  renderModal();
  try {
    const check = await apiFetch("/api/projects/" + encodeURIComponent(m.projectId) + "/delete-preflight?delete_workspaces="+String(m.deleteWorkspaces));
    if (state.modal !== m || m.request !== seq) return;
    if (check.project_id !== m.projectId || check.delete_workspaces!==m.deleteWorkspaces) throw new Error(L("项目范围已变，请重试。","Project scope changed. Retry."));
    m.preflight = check;
    m.wsCount = check.workspaces.length;
    m.busyConflict = check.busy;
    m.needForce = check.requires_force;
    if (m.stale) {
      const status=await apiFetch("/api/activity").catch(()=>null);
      if (status && m.request===seq) {state.status=status;renderSidebar();}
    }
  } catch(err) {
    if (state.modal !== m || m.request !== seq) return;
    m.error = err;
  }
  if (state.modal === m && m.request === seq) {
    m.preflightLoading = false;
    renderModal();
  }
}

function canRemoveProject(m) {
  return !m.busy && !m.preflightLoading && !m.busyConflict && !m.error &&
    m.preflight?.delete_workspaces===m.deleteWorkspaces && !m.preflight.asset_count &&
    (!m.deleteWorkspaces || !!m.preflight.confirmation) &&
    (m.preflight.can_delete_directly || (m.needForce && m.forceAck));
}

function pickNextWorkspaceId(remainingIds, preferredIds) {
  const active = new Set(activeWorkspaces().map(w=>w.ws_id));
  remainingIds=remainingIds.filter(id=>active.has(id));
  for (const id of preferredIds || []) {
    if (id && remainingIds.includes(id)) return id;
  }
  const def = defaultWorkspaceCandidate();
  if (def && remainingIds.includes(def)) return def;
  return remainingIds.length ? remainingIds[0] : null;
}

function clearSelectedWorkspaceView() {
  state.selectedWsId = null;
  state.detailResp = null;
  state.contextResp = null;
  state.deliveriesData = [];
  state.selectedDeliveryDetail = null;
  state._explicitLedger = false;
  render();
}

async function submitDeleteWorkspace(force) {
  const m = state.modal;
  if (!m || m.kind !== "deleteWs" || m.busy) return;
  if (!m.preflight?.confirmation || m.preflightLoading || m.preflight.busy ||
      (force ? !(m.preflight.requires_force && m.forceAck) : !m.preflight.can_delete_directly)) return;
  const wsId = m.wsId;
  const wsName = m.name;
  const beforeIds = getWorkspaces().map(w => w.ws_id);
  const idx = beforeIds.indexOf(wsId);
  const neighbors = [
    idx >= 0 ? beforeIds[idx + 1] : null,
    idx > 0 ? beforeIds[idx - 1] : null
  ].filter(Boolean);
  m.busy = true;
  m.error = null;
  renderModal();
  try {
    const result = await apiFetch("/api/workspaces/" + encodeURIComponent(wsId) + "?force=" + (force ? "true" : "false") + "&confirm=" + encodeURIComponent(m.preflight.confirmation), { method: "DELETE" });
    if (state.modal!==m) return;
    const status = await apiFetch("/api/activity").catch(()=>null);
    if (state.modal!==m) return;
    if (!status) {
      state.modal={kind:"removalResult",name:m.name,result};
      renderModal();
      return;
    }
    closeModal({ clearStack: true });
    state.status = status;
    state.authed = true;
    const remainingIds = getWorkspaces().map(w => w.ws_id);
    const nextId = pickNextWorkspaceId(remainingIds, neighbors);
    if (nextId) {
      state.selectedWsId = null;
      await selectWorkspace(nextId, { tab: "task" });
    } else {
      clearSelectedWorkspaceView();
    }
    if (result.preserved) {
      toast(L("工作区已移除，晚到的改动保留在 ","Workspace removed. Late edits retained at ")+formatHomeDisplayPath(result.preserved),"error");
      return;
    }
    toast(L("已删除工作区「", "Deleted workspace \"") + wsName + L("」", "\""), "success");
  } catch (err) {
    if (!state.modal || state.modal.kind !== "deleteWs" || state.modal.wsId !== wsId) return;
    const cur = state.modal;
    cur.busy = false;
    cur.forceAck=false;
    const code = (err.data && (err.data.code || err.data.error)) || "";
    if (code==="WORKSPACE_DELETE_COMMITTED" || code==="WORKSPACE_DELETE_PENDING" || err.network || err.status>=500) {
      state.modalStack=[];
      state.modal={kind:"removalOutcome",name:wsName,id:wsId,error:err,committed:code==="WORKSPACE_DELETE_COMMITTED"};
      renderModal();
      return;
    }
    if (err.status === 409 && ["WORKSPACE_HAS_UNSAVED_CHANGES","DELETE_PREFLIGHT_STALE"].includes(code)) {
      cur.stale = true;
      cur.forceAck = false;
      cur.preflight = null;
      fetchDeletePreflight(cur);
    } else if (err.status === 409 && code === "WORKSPACE_BUSY") {
      cur.stage = "busy";
      cur.preflight = Object.assign({}, cur.preflight || {}, { busy: true, can_delete_directly: false, requires_force: false });
      cur.error = null;
    } else {
      cur.forceAck=false;
      cur.preflight=null;
      cur.preflightError=err;
      cur.stage="initial";
      cur.error=null;
    }
    renderModal();
  }
}

async function submitDeleteProject(force) {
  const m = state.modal;
  if (!m || m.kind !== "deleteProject" || m.busy) return;
  const checkbox = document.getElementById("mdp_delete_ws");
  if (checkbox && !m.needForce) m.deleteWorkspaces = !!checkbox.checked;
  if (!m.deleteWorkspaces) m.needForce = false;
  if (!canRemoveProject(m)) return;
  const useForce = !!force && m.needForce && m.forceAck;
  const projectId = m.projectId;
  const projectName = m.name;
  const deleteWsFlag = !!m.deleteWorkspaces;
  m.busy = true;
  m.error = null;
  m.busyConflict = false;
  renderModal();
  try {
    const result = await apiFetch(
      "/api/projects/" + encodeURIComponent(projectId) +
      "?delete_workspaces=" + (deleteWsFlag ? "true" : "false") +
      "&force=" + (useForce ? "true" : "false") + (deleteWsFlag ? "&confirm="+encodeURIComponent(m.preflight.confirmation) : ""),
      { method: "DELETE" }
    );
    if (state.modal!==m) return;
    const status = await apiFetch("/api/activity").catch(()=>null);
    if (state.modal!==m) return;
    if (!status) {
      state.modal={kind:"removalResult",name:m.name,result};
      renderModal();
      return;
    }
    closeModal();
    state.status = status;
    state.authed = true;
    const remainingIds = getWorkspaces().map(w => w.ws_id);
    if (state.selectedWsId && remainingIds.includes(state.selectedWsId)) {
      const keepId = state.selectedWsId;
      await selectWorkspace(keepId, { tab: state.activeTab });
    } else {
      const nextId = pickNextWorkspaceId(remainingIds, []);
      if (nextId) {
        state.selectedWsId = null;
        await selectWorkspace(nextId, { tab: "task" });
      } else {
        clearSelectedWorkspaceView();
      }
    }
    if (result.batch && result.batch.status !== "completed") {
      toast(L("已解除项目登记，文件清理未完成。请查看侧栏的批次记录。", "Project removed. Cleanup is incomplete. See the batch in the sidebar."), "error");
    } else {
      toast(L("已删除项目「", "Deleted project \"") + projectName + L("」", "\""), "success");
    }
  } catch (err) {
    if (!state.modal || state.modal.kind !== "deleteProject" || state.modal.projectId !== projectId) return;
    const cur = state.modal;
    cur.busy = false;
    cur.forceAck=false;
    const code = (err.data && (err.data.code || err.data.error)) || "";
    if (err.status === 409 && ["WORKSPACE_HAS_UNSAVED_CHANGES","DELETE_PREFLIGHT_STALE"].includes(code)) {
      cur.stale = true;
      fetchProjectDeletion(cur);
      return;
    } else if (err.status === 409 && code === "WORKSPACE_BUSY") {
      cur.busyConflict = true;
      cur.error = null;
    } else {
      cur.error = err;
    }
    renderModal();
  }
}

function modalShell(title, sub, bodyHtml, footHtml, wide) {
  return '<div class="modal-backdrop"><div class="modal-card' + (wide ? " modal-wide" : "") + '" role="dialog" aria-modal="true" aria-labelledby="modalDialogTitle" tabindex="-1">' +
    '<div class="modal-head"><div><h2 class="modal-title" id="modalDialogTitle">' + esc(title) + "</h2>" +
      (sub ? '<p class="muted" style="margin:5px 0 0;font-size:12px">' + esc(sub) + "</p>" : "") + "</div>" +
      '<button type="button" class="icon-btn" data-action="close-modal" aria-label="' + esc(t("closeDialog")) + '" title="' + esc(t("closeDialog")) + '">' + icon("close", 16) + "</button></div>" +
    '<div class="modal-body">' + bodyHtml + "</div>" +
    (footHtml ? '<div class="modal-foot">' + footHtml + "</div>" : "") +
  "</div></div>";
}

function modalFocusableList(card) {
  if (!card || !card.querySelectorAll) return [];
  return Array.from(card.querySelectorAll('a[href],button,input,select,textarea,summary,[contenteditable="true"],[tabindex]'))
    .filter(el => el.tabIndex>=0 && !el.matches(":disabled") && !el.closest("[hidden],[inert],[aria-hidden=true]") &&
      el.getClientRects().length && getComputedStyle(el).visibility==="visible");
}

function modalFieldErrorHtml(fieldErrors, key, inputId) {
  if (!fieldErrors || !fieldErrors[key]) return "";
  return '<p class="field-error" id="' + inputId + '_err" role="alert">' + esc(fieldErrors[key]) + "</p>";
}
function modalFieldErrAttrs(fieldErrors, key, inputId) {
  return fieldErrors && fieldErrors[key] ? ' aria-invalid="true" aria-describedby="' + inputId + '_err"' : "";
}

function renderModal() {
  const root = document.getElementById("modalRoot");
  if (!root) return;
  const m = state.modal;
  if (!m) { root.innerHTML = ""; setBackgroundInert(false); return; }
  const wasOpen = !!(root.querySelector && root.querySelector(".modal-card"));
  let activeId = null, activeAction = null, activeName = null, activeScope = null, selStart = null, selEnd = null;
  const active = document.activeElement;
  if (wasOpen && active && root.contains && root.contains(active)) {
    if (active.id) activeId = active.id;
    if (active.getAttribute) {
      activeAction = active.getAttribute("data-action");
      activeName = active.getAttribute("name");
    }
    if (active.closest) {
      if (active.closest(".modal-foot")) activeScope = ".modal-foot";
      else if (active.closest(".modal-head")) activeScope = ".modal-head";
      else if (active.closest(".modal-body")) activeScope = ".modal-body";
    }
    if (typeof active.selectionStart === "number") { selStart = active.selectionStart; selEnd = active.selectionEnd; }
  }
  const focusInvalid = !!state._focusInvalidOnce;
  state._focusInvalidOnce = false;

  renderModalInner(root, m);

  setBackgroundInert(true);
  const card = root.querySelector(".modal-card");
  if (!card) return;
  let target = null;
  if (focusInvalid) {
    target = card.querySelector('[aria-invalid="true"]');
  }
  if (!target && wasOpen) {
    const scopeEl = activeScope ? card.querySelector(activeScope) : card;
    const containers = scopeEl && scopeEl !== card ? [scopeEl, card] : [card];
    for (const box of containers) {
      if (!box || target) break;
      let found = null;
      if (activeId) {
        const byId = document.getElementById(activeId);
        if (byId && card.contains(byId)) found = byId;
      }
      if (!found && activeAction) {
        found = Array.from(box.querySelectorAll('[data-action="' + cssAttrVal(activeAction) + '"]')).find(el => !el.disabled) || null;
      }
      if (!found && activeName) {
        found = box.querySelector('[name="' + cssAttrVal(activeName) + '"]:not(:disabled)');
      }
      if (found && !found.disabled) {
        target = found;
        if (selStart !== null && typeof found.setSelectionRange === "function") {
          try { found.setSelectionRange(selStart, selEnd); } catch (_) {}
        }
      }
    }
  }
  if (!target && !wasOpen) {
    if (m.kind === "rollback" || m.kind === "revokeDelivery" || m.kind === "deleteWs" || m.kind === "deleteProject" || m.kind === "ledger" || m.kind === "shortcuts") {
      target = card.querySelector('.modal-foot [data-action="close-modal"]') || card.querySelector('[data-action="close-modal"]');
    } else {
      target = Array.from(card.querySelectorAll(".modal-body input:not(:disabled), .modal-body select:not(:disabled), .modal-body textarea:not(:disabled)"))
        .find(el => el.type !== "hidden" && !el.hidden) || null;
    }
  }
  if (!target) target = card;
  try { target.focus({ preventScroll: true }); } catch (_) { try { target.focus(); } catch (__) {} }
}

function renderModalInner(root, m) {
  if (m.kind==="archive") {root.innerHTML=renderArchive(m);return;}
  if (m.kind==="retention") {root.innerHTML=renderHistoryStorage(m);return;}
  if (m.kind === "scratch") {
    root.innerHTML = renderScratchModal(m);
    updateScratchSelection(m);
    return;
  }
  if (m.kind === "identityReview") {
    root.innerHTML = renderIdentityReview(m);
    return;
  }
  if (m.kind==="removalOutcome") {
    const title=m.committed ? L("工作区已移除，待清理文件","Workspace removed, cleanup pending") : L("需要核对删除结果","Review the removal outcome");
    const ref=m.error.data?.operation_id || m.id;
    root.innerHTML=modalShell(title,m.name,
      '<div data-removal-outcome role="alert"><p>'+esc(localizeError(m.error))+'</p><code style="overflow-wrap:anywhere">'+esc(ref)+'</code>'+
      (m.committed?'<p><code>afs repair --json</code></p>':"")+'</div>',
      '<span></span><button class="btn" data-action="close-modal">'+esc(t("close"))+'</button>');
    return;
  }
  if (m.kind==="removalResult") {
    const batch=m.result.batch;
    const extra=batch?.batch_id || m.result.preserved || "";
    const message=batch && batch.status!=="completed"
      ? L("项目登记已删除，文件清理未完成。请核对批次后运行 afs repair。","Project removed. Cleanup is pending. Check the batch before running afs repair.")
      : L("删除操作已完成。","Removal completed.");
    root.innerHTML=modalShell(L("已处理，列表未刷新","Processed, list not refreshed"),m.name,
      '<p role="status">'+esc(message)+'</p><code style="overflow-wrap:anywhere">'+esc(extra)+'</code><p>'+esc(L("请刷新列表核对结果，无需再次删除。","Refresh the list to check the result. Do not submit again."))+'</p>',
      '<span></span><button class="btn" data-action="close-modal">'+esc(t("close"))+'</button>');
    return;
  }
  if (m.kind === "rollback") { root.innerHTML = rollbackDialog(m); return; }
  if (m.kind === "revokeDelivery") {
    const label = L("撤销定稿", "Revoke Delivery");
    const body = renderInlineError(m.error, label) +
      '<p>' + esc(L("撤销后，此版本不能再交付，已有预检会失效。工作区文件、存档和历史记录都会保留。",
        "Revoking disables delivery and invalidates existing previews. Workspace files, checkpoints and history are kept.")) + '</p>';
    const foot = '<span></span><div style="display:flex;gap:8px"><button class="btn" data-action="close-modal">' +
      esc(t("cancel")) + '</button><button class="btn btn-danger" data-action="submit-revoke-delivery"' +
      (m.busy ? " disabled" : "") + ">" + esc(m.busy ? L("正在撤销…", "Revoking…") : label) + "</button></div>";
    root.innerHTML = modalShell(L("撤销这份定稿？", "Revoke this delivery?"), m.title + " · " + m.deliveryId, body, foot);
    return;
  }
  if (m.kind === "moveWs") { root.innerHTML = renderWorkspaceMove(m); return; }
  if (m.kind === "project") {
    const fe = m.fieldErrors || {};
    const body =
      (m.error ? renderInlineError(m.error, t("createProjectModalTitle")) : "") +
      '<div class="field' + (fe.name ? " has-error" : "") + '" style="margin-bottom:12px"><label for="mp_name">' + esc(t("fieldProjectName")) + '</label>' +
        '<input class="input" id="mp_name" placeholder="' + esc(t("fieldProjectNamePh")) + '" value="' + esc(m.name) + '"' + modalFieldErrAttrs(fe, "name", "mp_name") + ">" + modalFieldErrorHtml(fe, "name", "mp_name") + "</div>" +
      '<div class="field" style="margin-bottom:12px"><label for="mp_root">' + esc(t("fieldProjectRoot")) + '</label>' +
        '<div class="input-with-btn"><input class="input" id="mp_root" value="' + esc(m.root_path) + '" placeholder="~/Projects/team-platform">' +
          '<button type="button" class="btn" data-pick-target="mp_root" data-pick-scope="project" data-pick-kind="project_root" style="flex-shrink:0">' + icon("folder", 14) + "<span>" + esc(t("pickDirBtn")) + "</span></button></div></div>" +
      '<div class="field" style="margin-bottom:12px"><label for="mp_desc">' + esc(t("fieldProjectDesc")) + '</label>' +
        '<textarea class="input textarea-input" id="mp_desc" placeholder="' + esc(t("fieldProjectDescPh")) + '">' + esc(m.description) + "</textarea></div>" +
      '<label class="check-row" for="mp_default_ws"><input type="checkbox" id="mp_default_ws" ' + (m.create_default_workspace ? "checked" : "") + "><span>" + esc(t("fieldCreateDefaultWs")) + "</span></label>";
    const foot = '<span></span><div style="display:flex;gap:8px">' +
      '<button class="btn" data-action="close-modal" ' + (m.busy ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
      '<button class="btn btn-primary" data-action="submit-project" ' + (m.busy ? "disabled" : "") + ">" + icon("plus", 14) + "<span>" + esc(m.busy ? t("creatingBtn") : t("createProjectSubmit")) + "</span></button></div>";
    root.innerHTML = modalShell(t("createProjectModalTitle"), t("createProjectModalSub"), body, foot);
    return;
  }

  if (m.kind === "ws") {
    const f = m.form;
    const body = renderWorkspaceFormFields("modal", f, getProjects());
    const foot = '<span class="muted" style="font-size:12px">' + icon("shield", 12) + " " + esc(L("默认干净起点 · 不修改原目录", "Clean baseline · Original folder untouched")) + '</span>' +
      '<div style="display:flex;gap:8px"><button class="btn" data-action="close-modal" ' + (f.busy ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
      '<button class="btn btn-primary" data-action="direct-spawn-modal" ' + (f.busy ? "disabled" : "") + ">" + icon("plus", 14) + "<span>" + esc(wsCreateSubmitLabel(f)) + "</span></button></div>";
    root.innerHTML = modalShell(t("createWsModalTitle"), t("createWsModalSub"), body, foot);
    return;
  }

  if (m.kind === "checkpoint") {
    const cmd = "afs checkpoint --ws " + shellCommandQuote(state.selectedWsId) + (m.message.trim() ? " -m " + shellCommandQuote(m.message) : "");
    const body = renderInlineError(m.error, t("checkpointModalTitle")) + storagePreviewSlot(m) +
      '<div class="field" style="margin-bottom:12px"><label for="mck_msg">' + esc(t("fieldCkMessage")) + '</label>' +
        '<input class="input" id="mck_msg" placeholder="' + esc(t("fieldCkMessagePh")) + '" value="' + esc(m.message) + '"></div>' +
      advFold(L("高级：在终端执行（可选）", "Advanced: Run in terminal (optional)"), '<div id="mck_cmdBox">' + terminalBlock(cmd) + "</div>");
    const foot = '<span></span><div style="display:flex;gap:8px"><button class="btn" data-action="close-modal" ' + (m.busy ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
      '<button class="btn btn-primary" data-action="submit-checkpoint" ' + (m.busy || m.storagePending ? "disabled" : "") + ">" + icon("clock", 14) + "<span>" + esc(m.busy ? L("正在创建…", "Creating…") : t("checkpointSubmit")) + "</span></button></div>";
    root.innerHTML = modalShell(t("checkpointModalTitle") + " · " + m.wsId, t("checkpointModalSub"), body, foot);
    return;
  }

  if (m.kind === "delivery") {
    const advBody =
      '<div class="field" style="margin-bottom:12px"><label for="md_evidence">' + esc(t("fieldDelivEvidence")) + '</label>' +
        '<textarea class="input textarea-input" id="md_evidence" placeholder="' + esc(t("fieldDelivEvidencePh")) + '">' + esc(m.evidence) + "</textarea></div>" +
      '<div class="field" style="margin-bottom:12px"><label for="md_commit">' + esc(t("fieldCommitMsg")) + '</label>' +
        '<input class="input" id="md_commit" placeholder="' + esc(L("留空则自动生成说明", "Auto-generated if blank")) + '" value="' + esc(m.commit_message) + '"></div>' +
      '<div class="field" style="margin-bottom:4px"><label for="md_branch">' + esc(t("fieldBranchOpt")) + '</label>' +
        '<input class="input" id="md_branch" placeholder="aetherfs/delivery" value="' + esc(m.branch) + '"></div>';

    const d = (state.detailResp && state.detailResp.detail) || null;
    const repoChanges = (state.detailResp && state.detailResp.repo_changes) || [];
    const repoStats = repoScopeStats(repoChanges);
    const draftFiles = deliverablesList(state.detailResp).filter(f => !f.published).length;
    const summaryBits = [];
    if (repoChanges.length) {
      summaryBits.push(["changed","uncommitted","since_delivery"].map(mode => {
        const count = repoStats[mode];
        const hint = scopeHint(mode,repoStats);
        return '<span class="muted" title="' + esc(hint) + '">' + esc(count === null ? hint : scopeLabel(mode) + " " + count) + '</span>';
      }).join(""));
    } else {
      summaryBits.push('<span class="pill">' + esc(L("普通目录 / 无 Git 新提交", "Folder workspace / no Git commits")) + "</span>");
    }
    const wsObj = d && d.workspace;
    const extNote = d && wsHasExternalEdits(wsObj, d.health)
      ? '<div class="muted" style="font-size:12px">' + esc(L("包含编辑器或 Finder 刚写入的本地改动。", "Includes recent edits made via editor or Finder.")) + "</div>"
      : "";
    const defaultTitle = L("交付 · ", "Delivery · ") + formatLocalDateTime(new Date());
    const includeCard = '<div style="background:var(--surface-subtle);border:1px solid var(--border);border-radius:10px;margin-bottom:12px;padding:10px 12px">' +
      '<div style="font-weight:600;font-size:12.5px;margin-bottom:6px">' + esc(L("本次定稿将包含", "What this snapshot will include")) + "</div>" +
      '<div class="chip-row" style="margin-bottom:6px">' + summaryBits.join("") + "</div>" +
      '<div class="muted" style="font-size:12px;line-height:1.5">' +
        (repoStats.uncommitted > 0 ? esc(L("未提交改动会保存在定稿副本中，工作区 Git 状态不变。", "The frozen copy includes uncommitted edits. Your Git working tree stays unchanged.")) + " " : "") +
        esc(L("目录仅导出已发布版本。未发布草稿 " + draftFiles + " 项。", "Only published versions export to folders. Unpublished drafts: " + draftFiles)) +
      "</div>" + artifactMatrix(state.detailResp.artifact_review, true) + extNote +
    "</div>";

    const body = renderInlineError(m.error, t("deliveryModalTitle")) + storagePreviewSlot(m) +
      (m.hintApplyAfter ? '<div class="alert alert-blue"><div class="alert-body" style="font-size:12px">' + esc(L("定稿完成后将自动进入「交付到仓库」预览流程。", "After finalizing, the Deliver to Repo flow will open automatically.")) + "</div></div>" : "") +
      includeCard +
      '<div class="field" style="margin-bottom:12px"><label for="md_title">' + esc(L("标题（可选）", "Title (optional)")) + '</label>' +
        '<input class="input" id="md_title" placeholder="' + esc(t("fieldDelivTitlePh")) + '" value="' + esc(m.title) + '">' +
        '<p class="muted" style="font-size:12px;margin:4px 0 0">' + esc(L("默认：", "Default: ") + defaultTitle) + "</p></div>" +
      '<div class="field" style="margin-bottom:10px"><label for="md_summary">' + esc(t("fieldDelivSummary")) + '</label>' +
        '<textarea class="input textarea-input" id="md_summary" placeholder="' + esc(t("fieldDelivSummaryPh")) + '">' + esc(m.summary) + "</textarea></div>" +
      advFold(L("高级选项", "Advanced Options"), advBody);
    const foot = '<span class="muted" style="font-size:12px">' + esc(L("定稿后内容锁定，不会被后续修改覆盖", "Finalized content is locked and immutable")) + '</span>' +
      '<div style="display:flex;gap:8px"><button class="btn" data-action="close-modal" ' + (m.busy ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
      '<button class="btn btn-primary" data-action="submit-delivery" ' + (m.busy || m.storagePending ? "disabled" : "") + ">" + icon("lock", 14) + "<span>" + esc(m.busy ? L("正在定稿…", "Finalizing…") : t("createDeliverySubmit")) + "</span></button></div>";
    root.innerHTML = modalShell(t("deliveryModalTitle") + " · " + m.wsId, t("deliveryModalSub"), body, foot);
    return;
  }

  if (m.kind === "apply") {
    const ds = sortedDeliveries();
    const did = m.deliveryId;
    let body = "";
    if (!ds.length || !did) {
      body += '<div class="empty-note">' + icon("lock", 28) + "<div style=\"margin:10px 0 16px;font-size:13.5px\">" + esc(t("applyNoDelivery")) + "</div>" +
        '<button class="btn btn-primary" data-action="freeze-then-apply" ' + (state.detailResp && state.detailResp.detail.workspace.state !== "active" ? "disabled" : "") + ">" + icon("lock", 14) + "<span>" + esc(t("freezeThenPreviewBtn")) + "</span></button></div>";
      root.innerHTML = modalShell(t("applyModalTitle") + " · " + m.wsId, t("applyModalSub"), body, '<span></span><button class="btn" data-action="close-modal">' + esc(t("cancel")) + "</button>");
      return;
    }
    if (m.confirmResult) {
      root.innerHTML=renderDeliveredResult(m,ds.find(d=>d.delivery_id===did));
      return;
    }
    const delivOpts = ds.map(dv => '<option value="' + esc(dv.delivery_id) + '"' + (dv.delivery_id === did ? " selected" : "") + ">" + esc(dv.title || L("已定稿交付", "Final Delivery")) + " · " + esc(stageName(deliveryStage(dv))) + " · " + esc(dv.delivery_id) + " · " + esc(fmtDate(dv.created_at).slice(0, 16)) + "</option>").join("");

    const stepIdx = m.preview?.confirmable && !m.dirtyForm && m.previewKey===applyKey(m) ? 2 : 1;
    body += '<div class="step-banner"><span class="step-num">' + stepIdx + '</span><span>' +
      esc(stepIdx===2
        ? L("已预检 · 待确认，尚未写入目标", "Preflight passed · Awaiting confirmation. Nothing written yet.")
        : L("第 1 步 / 共 2 步：选择交付方式与目标", "Step 1 of 2: Choose delivery mode and target")) + "</span></div>";

    if (m.prefilled && !m.preview) body += '<p class="ds-hint">'+esc(L("已填入上次预检的目标。请重新预检，核对后再确认交付。","Last preflight destination restored. Recheck it before confirming."))+'</p>';
    body += '<div class="field" style="margin-bottom:12px"><label for="ma_deliveryId">' + esc(L("选择要交付的已定稿版本", "Select Finalized Delivery")) + '</label><select class="input" id="ma_deliveryId" ' + (m.previewing || m.confirming || m.confirmResult ? "disabled" : "") + ">" + delivOpts + "</select></div>" +
      '<div class="field" style="margin-bottom:12px"><span class="field-label muted" style="font-size:12px;font-weight:500;display:block;margin-bottom:5px">' + esc(L("交付目标", "Delivery Target")) + '</span>' +
        '<div class="seg-toggle" style="margin-bottom:8px">' +
          '<button type="button" data-apply-mode="git" aria-pressed="' + (m.mode === "git" ? "true" : "false") + '" class="' + (m.mode === "git" ? "active" : "") + '" ' + (m.previewing || m.confirming || m.confirmResult ? "disabled" : "") + ">" + esc(t("applyModeGit")) + "</button>" +
          '<button type="button" data-apply-mode="dir" aria-pressed="' + (m.mode === "dir" ? "true" : "false") + '" class="' + (m.mode === "dir" ? "active" : "") + '" ' + (m.previewing || m.confirming || m.confirmResult ? "disabled" : "") + ">" + esc(t("applyModeDir")) + "</button>" +
        "</div></div>";

    if (m.mode === "git") {
      body += '<div class="field" style="margin-bottom:12px"><label for="ma_branch">' + esc(L("新分支名称（可选）", "New Branch Name (optional)")) + '</label>' +
        '<input class="input mono" id="ma_branch" placeholder="' + esc(t("applyBranchPh")) + '" value="' + esc(m.branch) + '"' + ((m.confirmResult || m.confirming) ? " disabled" : "") + '>' +
        '<p class="muted" style="font-size:12px;margin:5px 0 0">' + esc(L("只会在原仓库新建本地审阅分支，不切换分支、不合并、不推送。", "Only creates a new local review branch in each origin repo. Never checks out, merges, or pushes.")) + "</p></div>";
    } else {
      body += '<div class="field" style="margin-bottom:12px"><label for="ma_targetDir">' + esc(L("目标文件夹（不会覆盖已有同名文件）", "Target Folder (never overwrites existing files)")) + '</label>' +
        '<div class="input-with-btn"><input class="input" id="ma_targetDir" placeholder="' + esc(t("applyTargetPh")) + '" value="' + esc(m.targetDir) + '"' + ((m.confirmResult || m.confirming) ? " disabled" : "") + '>' +
        '<button type="button" class="btn" data-pick-target="ma_targetDir" data-pick-scope="applyModal" data-pick-kind="target" style="flex-shrink:0">' + icon("folder", 14) + "<span>" + esc(t("pickDirBtn")) + "</span></button></div></div>";
    }

    if (m.error) {
      const isNet = m.error && (m.error.isNetworkError || m.error.network);
      body += renderInlineError(
        m.error,
        isNet ? L("暂时无法完成检查", "Could not run check") : L("还需要调整一下才能交付", "A few things need attention before delivering"),
        null
      );
    }

    if (m.preview) {
      const p = m.preview;
      const plan = p.plan_id || "";
      const repos = p.repo_results || [];
      const activeRepos = repos.filter(r => !r.skipped_reason);
      const resolvedBranch = (activeRepos[0] && activeRepos[0].target_branch) || (m.branch && m.branch.trim()) || p.target_branch || "";
      const targetLabel = m.mode === "git"
        ? (resolvedBranch || L("审阅分支", "review branch"))
        : (p.target_dir || m.targetDir);
      body += artifactMatrix(p.artifact_review, false);
      const repoNames = activeRepos.map(r => r.rel_path === "." ? L("根仓", "root repo") : String(r.rel_path).split("/").pop()).join("、");
      const humanSummary = p.confirmable
        ? (m.mode === "git"
          ? L("将在 " + (repoNames || L("目标仓库", "target repos")) + " 新建本地审阅分支", "Will create review branch in " + (repoNames || "repos")) + " " + targetLabel + " · " +
            L("包含 " + (p.commits_ahead || 0) + " 个新提交、涉及 " + ((p.changed_files !== undefined ? p.changed_files : (p.files || []).length)) + " 个文件；不改动源工作区，不自动合并或推送。", "with " + (p.commits_ahead || 0) + " commit(s) and " + ((p.changed_files !== undefined ? p.changed_files : (p.files || []).length)) + " file(s). Source worktrees are not switched, merged, or pushed.")
          : L("将把已定稿的文件导出到 " + targetLabel + "（不覆盖已有文件），共涉及 " + ((p.files || []).length) + " 个文件。", "Will export finalized files into " + targetLabel + " without overwriting existing files (" + ((p.files || []).length) + " files)."))
        : L("发现以下需要处理的事项，处理后重新检查即可交付：", "Please resolve the items below, then re-run the check:");

      body += '<div style="margin-top:14px;border-top:1px solid var(--border);padding-top:12px">' +
        '<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:8px;flex-wrap:wrap">' +
          '<strong style="font-size:13.5px">' + esc(t("step2Heading")) + "</strong>" +
          '<span class="pill ' + (p.confirmable && plan ? "pill-green" : "pill-red") + '">' + esc(p.confirmable && plan ? t("confirmableYes") : t("confirmableNo")) + "</span>" +
        "</div>" +
        '<div class="card card-pad" style="background:var(--surface-subtle);font-size:13.5px;line-height:1.6;margin-bottom:10px">' +
          (p.confirmable && m.mode === "git" && targetLabel
            ? esc(L("将在 " + (repoNames || L("目标仓库", "target repos")) + " 新建本地审阅分支：", "Will create review branch in " + (repoNames || "repos") + ": ")) +
              '<div style="margin:6px 0;display:flex;align-items:center;gap:8px;flex-wrap:wrap"><strong class="mono" style="font-size:13px">' + esc(targetLabel) + "</strong>" +
              '<button type="button" class="btn btn-sm" data-copy-cmd="' + esc(targetLabel) + '" aria-label="' + esc(t("copyCmd")) + '">' + icon("copy", 12) + "<span>" + esc(L("复制分支名", "Copy branch")) + "</span></button></div>" +
              esc(L("包含 " + (p.commits_ahead || 0) + " 个新提交、涉及 " + (p.changed_files !== undefined ? p.changed_files : (p.files || []).length) + " 个文件；不切换原目录分支、不合并、不推送。", "Includes " + (p.commits_ahead || 0) + " commit(s) and " + (p.changed_files !== undefined ? p.changed_files : (p.files || []).length) + " file(s); never switches, merges, or pushes origin."))
            : esc(humanSummary)) +
        "</div>";

      if (repos.length) {
        body += '<div class="table-wrap" style="border:1px solid var(--border);border-radius:8px;margin-bottom:10px"><table class="data-table"><thead><tr><th>' + esc(t("colRepo")) + '</th><th>' + esc(t("colTargetBranch")) + '</th><th>' + esc(L("结果", "Result")) + "</th></tr></thead><tbody>" +
          repos.map(r => "<tr><td style=\"font-weight:500\">" + esc(r.rel_path === "." ? L("根目录仓库", "Root repo") : r.rel_path) + '</td><td class="mono" style="font-size:12px">' + esc(r.target_branch || "—") + "</td><td>" +
            (r.skipped_reason
              ? '<span class="pill pill-amber">' + esc(L("跳过", "Skipped")) + '</span><div class="muted" style="font-size:11.5px;margin-top:2px">' + esc(translateApplyConflict(r.skipped_reason)) + "</div>"
              : '<span class="pill pill-green">' + icon("check", 11) + " " + esc(L("可交付", "Ready")) + "</span>") +
          "</td></tr>").join("") + "</tbody></table></div>";
      }

      if ((p.conflicts || []).length) {
        const rawJoined = p.conflicts.join("\n");
        const hasBranchConflict = m.mode === "git" && /already exists|branch.*exist/i.test(rawJoined);
        body += '<div class="alert alert-red" role="alert" style="margin-bottom:10px"><div class="alert-body">' +
          '<div class="alert-title">' + esc(L("需要处理的事项（" + p.conflicts.length + "）", "Items to resolve (" + p.conflicts.length + ")")) + '</div>' +
          '<ul class="brief-list" style="margin:4px 0 0;padding-left:18px">' + p.conflicts.map(c => "<li>" + esc(translateApplyConflict(c)) + "</li>").join("") + "</ul>" +
          (hasBranchConflict ? '<div style="margin-top:8px"><button type="button" class="btn btn-sm" data-action="suggest-alt-branch">' + icon("refresh", 12) + "<span>" + esc(L("换一个可用分支名", "Try another branch name")) + "</span></button></div>" : "") +
        "</div></div>";
      }
      if ((p.files || []).length) {
        body += advFold(L("查看涉及文件（" + p.files.length + "）", "View Changed Files (" + p.files.length + ")"), '<div class="mono" style="font-size:12px;max-height:150px;overflow:auto">' + p.files.map(f => "<div>" + esc(f) + "</div>").join("") + "</div>");
      }

      const branchTech = repos.map(r => '<div class="mono" style="font-size:12px">' + esc(r.rel_path) + ": " + esc(r.target_branch || "—") + "</div>").join("");
      const techP = '<div class="kv-item" style="margin-bottom:6px"><span class="kv-k">' + esc(t("planIdLabel")) + '</span><span class="kv-v mono">' + esc(plan || "—") + "</span></div>" + branchTech +
        (p.summary ? '<div class="mono" style="font-size:12px;color:var(--muted);overflow-wrap:anywhere">' + esc(String(p.summary).replace(/\bdel-[a-z0-9]+\b/g, "[delivery]")) + "</div>" : "");
      body += techDetail(L("技术明细", "Technical Details"), techP);

      body += '<div id="applyDirtyHint" class="alert alert-amber" role="status" style="font-size:12px;margin-top:8px;margin-bottom:0;' + (m.preview && m.dirtyForm ? "" : "display:none") + '"><div class="alert-body">' + esc(t("dirtyPlanWarning")) + "</div></div>";
      body += "</div>";
    }

    const confirmEnabled = confirmablePlan(m);
    const confirmBtnLabel = m.mode === "git"
      ? L("确认交付到本地分支", "Confirm Delivery to Local Branch")
      : L("确认导出到目录", "Confirm Export to Folder");
    const rePreviewBtnClass = (m.preview && confirmEnabled && !m.dirtyForm) ? "btn btn-sm btn-ghost" : "btn btn-primary";
    const rePreviewBtnText = m.previewing
      ? t("step1Loading")
      : (m.preview && confirmEnabled && !m.dirtyForm
        ? L("重新检查", "Re-check")
        : (m.preview ? L("重新检查改动", "Re-check changes") : t("step1PreviewBtn")));
    const foot = '<span class="muted" style="font-size:12px">' + icon("shield", 12) + " " + esc(L("两阶段保护：只有通过预检的方案才能确认执行", "Two-phase protection: only a verified preview can be confirmed")) + "</span>" +
      '<div style="display:flex;gap:8px;flex-wrap:wrap">' +
        '<button class="btn" data-action="close-modal" ' + (m.previewing || m.confirming ? "disabled" : "") + ">" + esc(m.confirmResult ? t("done") : t("cancel")) + "</button>" +
        (!m.confirmResult
          ? '<button type="button" class="' + rePreviewBtnClass + '" data-action="apply-delivery-preview" ' + (m.previewing || m.confirming ? "disabled" : "") + ">" + icon("eye", 14) + "<span>" + esc(rePreviewBtnText) + "</span></button>"
          : "") +
        (!m.confirmResult && m.preview
          ? '<button class="btn ' + (confirmEnabled ? "btn-primary" : "") + '" data-action="apply-delivery-confirm" ' + (!confirmEnabled ? "disabled" : "") + '>' + icon("check", 14) + "<span>" + esc(m.confirming ? t("step2Confirming") : (confirmEnabled ? confirmBtnLabel : t("step2ConfirmBtn"))) + "</span></button>"
          : "") +
      "</div>";
    root.innerHTML = modalShell(t("applyModalTitle") + " · " + m.wsId, t("applyModalSub"), body, foot, true);
    return;
  }

  if (m.kind === "ledger") {
    const sa = globalSpace();
    const st = state.ledger?.storage_stats || {};
    const envs = state.ledger?.env_bases || [];
    const wsList = (state.ledger?.workspaces || []).slice().sort((a, b) =>
      (b.space_accounting?.private_bytes ?? -1) - (a.space_accounting?.private_bytes ?? -1));
    if (!state.ledger) {
      root.innerHTML = modalShell(t("ledgerModalTitle"), "", storageTabs(false) + '<p role="status">' +
        esc(state.ledgerError || L("正在测量磁盘用量…", "Measuring disk usage…")) + '</p>',
        '<button class="btn" data-action="close-modal">' + esc(t("close")) + '</button>');
      return;
    }
    const cards = [
      [t("estPhysical"), fmtBytes(globalFootprintBytes()), ledgerTime(), "var(--accent)"],
      [t("rowCasAlloc"), fmtBytes(sa.cas_allocated_bytes ?? st.cas_allocated_bytes), (sa.cas_saved_bytes || st.cas_saved_bytes || 0) > 0 ? (L("分配差额 ", "Allocation delta ") + fmtBytes(sa.cas_saved_bytes || st.cas_saved_bytes)) : L("相同内容只存一份", "Identical content stored once")],
      [L("项目共享素材", "Project assets"), fmtBytes(sa.assets_allocated_bytes ?? st.assets_allocated_bytes ?? 0), L("仅统计一份", "Counted once")],
      [L("底座占用", "Bases"), fmtBytes((sa.env_bases_allocated_bytes || 0) + (sa.git_bases_allocated_bytes || 0)), L("环境与仓库公共底座", "Shared env & git bases")],
      [L("已定稿交付", "Final Deliveries"), fmtBytes(sa.deliveries_allocated_bytes || 0), L("定稿包分配量", "Immutable finalized data")]
    ];
    const body =
      '<p class="muted">' + esc(L("快照逻辑复用 ", "Logical reuse ") + fmtBytes(sa.snapshot_logical_reused_bytes) +
        L(" · 数据库 ", " · Database ") + fmtBytes(sa.metadata_allocated_bytes) +
        " · WAL " + fmtBytes(sa.wal_allocated_bytes) + L(" · 镜像 ", " · Mirrors ") + fmtBytes(sa.remote_mirrors_allocated_bytes) +
        L(" · 其他 ", " · Other ") + fmtBytes(sa.other_managed_allocated_bytes) +
        (sa.unknown_private_workspaces ? L(" · 私有占用未知 ", " · Unknown private sizes ") + sa.unknown_private_workspaces : "")) + "</p>" +
      '<div class="kpi-grid" style="margin-bottom:12px">' + cards.map(c => '<div class="card kpi-card" style="padding:12px 14px"><div class="kpi-label">' + esc(c[0]) + '</div><div class="kpi-value" style="font-size:20px;' + (c[3] ? "color:" + c[3] : "") + '">' + esc(c[1]) + '</div><div class="kpi-sub" style="font-size:12px">' + esc(c[2]) + "</div></div>").join("") + "</div>" +
      '<p class="muted" style="font-size:12px;margin:0 0 12px;line-height:1.6">' + esc(L("说明：工作区之间通过写时复制共享底层数据块，共享部分不会重复计入「占用空间」。下方列表中的「共享」列仅供参考，请勿直接相加。", "Note: workspaces share blocks via copy-on-write. Shared columns below are non-additive and not summed into total usage.")) + "</p>" +
      '<h3 class="card-title" style="margin:10px 0 8px">' + esc(L("各工作区占用排行", "Workspace Usage Ranking")) + "</h3>" +
      '<div class="table-wrap"' + tableScrollAttrs() + ' style="border:1px solid var(--border);border-radius:8px"><table class="data-table"><thead><tr><th>' + esc(L("工作区", "Workspace")) + '</th><th class="r">' + esc(L("本工作区新增", "New")) + '</th><th class="r">' + esc(L("与其他工作区共享", "Shared")) + '</th><th class="r">' + esc(L("逻辑大小", "Logical")) + "</th></tr></thead><tbody>" +
      wsList.map(w => {
        const wsa = w.space_accounting || {};
        const priv = wsa.private_bytes;
        const dupN = wsList.filter(x => String(x.name || "") === String(w.name || "")).length > 1;
        const proj = getProjects().find(p => p.project_id === w.project_id);
        const subLabel = dupN ? ((proj && proj.name) || (w.origin_path ? pathBasename(w.origin_path) : "") || "") : "";
        return '<tr><td><button class="link-btn" style="font-weight:600;font-size:13.5px" data-ledger-select-ws="' + esc(w.ws_id) + '">' + esc(w.name || L("未命名", "Untitled")) + '</button>' +
          (subLabel ? '<div class="muted" style="font-size:11.5px">' + esc(subLabel) + "</div>" : "") +
          '</td><td class="r num" style="font-weight:600">' + fmtBytes(priv) + '</td><td class="r num muted">' + fmtBytes(wsa.cow_shared_bytes) + '</td><td class="r num muted">' + fmtBytes(wsa.logical_bytes || 0) + "</td></tr>";
      }).join("") + "</tbody></table></div>" +
      (envs.length ? advFold(L("运行环境底座池（" + envs.length + "）", "Environment Base Pool (" + envs.length + ")"), '<div class="table-wrap"><table class="data-table"><thead><tr><th>' + esc(L("类型", "Kind")) + '</th><th>' + esc(L("编号", "ID")) + '</th><th class="r">' + esc(L("逻辑大小", "Logical")) + '</th><th class="r">' + esc(L("占用空间", "Allocated")) + "</th></tr></thead><tbody>" +
        envs.map(b => "<tr><td>" + esc(b.kind) + '</td><td class="mono">' + esc(b.env_id) + '</td><td class="r num">' + fmtBytes(b.logical_bytes) + '</td><td class="r num">' + fmtBytes(b.allocated_bytes) + "</td></tr>").join("") + "</tbody></table></div>") : "");
    root.innerHTML = modalShell(t("ledgerModalTitle"), t("ledgerSub"), storageTabs(false) + body, '<span></span><button class="btn" data-action="close-modal">' + esc(t("close")) + "</button>", true);
    return;
  }

  if (m.kind === "deleteWs") {
    let body = "";
    body += '<div class="card card-pad" style="background:var(--surface-subtle);margin-bottom:12px">' +
      '<div style="font-weight:600;font-size:13.5px">' + esc(m.name) + '</div>' +
      '<div class="mono muted" style="font-size:12px;margin-top:2px">' + esc(m.wsId) + "</div>" +
    "</div>" +
    '<p class="muted" style="font-size:12.5px;line-height:1.65;margin:0 0 10px">' +
      esc(L("只会删除 AetherFS 内的隔离副本", "Only the isolated AetherFS copy is deleted")) +
      (m.preflight && ((m.preflight.snapshot_count || 0) > 0 || (m.preflight.delivery_count || 0) > 0)
        ? esc(L("，以及关联的 " + (m.preflight.snapshot_count || 0) + " 个存档点与 " + (m.preflight.delivery_count || 0) + " 个已定稿交付记录（仅已交付到源仓库审阅分支或导出到外部目录的内容会保留）。原始目录与远程仓库不受影响。",
          " along with its " + (m.preflight.snapshot_count || 0) + " checkpoint(s) and " + (m.preflight.delivery_count || 0) + " finalized delivery record(s) (only content already delivered to an origin review branch or exported outside AetherFS stays kept). Origin folders and remote repos are unaffected."))
        : esc(L("，绝不会修改或删除原始目录及远程仓库。", ". Your original folders and remote repositories are never modified or deleted."))) +
    "</p>";

    const pf = m.preflight;
    if (m.stale) body += '<p role="alert">' + esc(L("内容已变化。请核对刷新后的范围。","Contents changed. Review the updated scope.")) + '</p>';
    if (pf?.removes_scratch) body += '<p class="muted">' + esc(L("临时目录 scratch/ 会一并清除。", "Managed scratch/ will also be removed.")) + '</p>';
    const isBusyState = (pf && pf.busy) || m.stage === "busy";
    const isForceState = !isBusyState && ((pf && pf.requires_force) || m.stage === "unsaved");
    let canConfirmDirect = false;
    let forceDisabled = true;

    if (m.preflightLoading) {
      body += '<div class="alert alert-blue" role="status" style="margin-bottom:12px"><div class="alert-body">' + esc(L("正在检查工作区是否有未保存改动或正在运行的会话…", "Checking for unsaved changes and active sessions…")) + "</div></div>";
    } else if (m.preflightError) {
      body += renderInlineError(m.preflightError, L("无法完成删除前检查", "Could not run pre-delete check")) +
        '<p class="muted" style="font-size:12px">检查未完成，暂不可删除工作区。</p>';
    } else if (isBusyState) {
      const sess = pf && pf.running_session;
      const sessInfo = sess
        ? L("当前托管会话：PID " + (sess.pid || "—") + (sess.profile ? " · " + sess.profile : ""), "Active managed session: PID " + (sess.pid || "—") + (sess.profile ? " · " + sess.profile : ""))
        : "";
      body += '<div class="alert alert-red" role="alert" style="margin-bottom:12px"><div class="alert-body">' +
        '<div class="alert-title">' + esc(L("工作区正在使用中，暂时不能删除", "Workspace is currently in use")) + "</div>" +
        '<div style="font-size:12px;margin-top:4px;line-height:1.6">' + esc(L("有托管会话或后台操作正在使用此工作区，请等待运行结束后再删除。", "A managed session or operation is using this workspace. Please wait until it finishes.")) +
        (sessInfo ? '<div style="margin-top:4px">' + esc(sessInfo) + "</div>" : "") + "</div></div></div>";
    } else if (pf?.verification_complete === false) {
      body += '<p role="alert">'+esc(L("未能完整核对工作区，已停止删除。请先处理不可读取的路径，或复水后重试。","Incomplete scan. Check unreadable paths or rehydrate before retrying."))+'</p>'+removalEvidence(pf);
    } else if (isForceState) {
      const itemsHtml = removalEvidence(pf);
      body += '<div class="alert alert-amber" style="margin-bottom:10px"><div class="alert-body">' +
        '<div class="alert-title">' + esc(L("以下内容尚未核实独立副本", "Independent copies not verified")) + "</div>" +
        '<div style="margin-top:6px">' + itemsHtml + "</div></div></div>" +
        '<p>' + esc(L("先导出并核验独立副本。此处的存档和定稿也会被删除。", "Verify an independent export first. Local checkpoints and deliveries are also deleted.")) + '</p>' +
        (pf?.state === "active" ? '<div class="preserve-actions">' +
          '<button type="button" class="btn btn-sm" data-action="delete-ws-save-checkpoint">' + icon("clock",13) +
          esc(L("保存存档点","Save checkpoint")) + '</button>' +
          '<button type="button" class="btn btn-sm" data-action="delete-ws-save-delivery">' + icon("box",13) +
          esc(L("保存定稿","Freeze delivery")) + '</button></div>' : "") +
        '<label class="check-row" for="mdw_forceAck" style="margin-bottom:4px;align-items:flex-start;line-height:1.5"><input type="checkbox" id="mdw_forceAck" ' + (m.forceAck ? "checked" : "") + "><span>" + esc(L("我确认永久清除本区内容、全部存档和定稿记录，即使没有独立副本。", "Permanently remove local contents, checkpoints and deliveries, even without independent copies.")) + "</span></label>";
      forceDisabled = !(m.forceAck && !m.busy);
    } else {
      body += '<div class="alert alert-green" style="margin-bottom:12px">' + icon("checkCircle", 15) + '<div class="alert-body">' + esc(L("未检测到待保护的改动。请确认需保留的成果已独立导出。", "No pending edits detected. Check that important files have independent exports.")) + "</div></div>";
      canConfirmDirect = !m.busy;
    }

    body += renderInlineError(m.error, L("删除工作区失败", "Could not delete workspace"));

    let foot = "";
    if (m.preflightError && !m.preflightLoading) {
      foot = '<span class="muted" style="font-size:12px">' + esc(L("为保护数据安全，未确认检查结果前不执行删除", "Deletion is paused until the safety check succeeds")) + '</span><div style="display:flex;gap:8px">' +
        '<button type="button" class="btn" data-action="close-modal">' + esc(t("cancel")) + "</button>" +
        '<button type="button" class="btn btn-primary" data-action="retry-delete-preflight">' + icon("refresh", 13) + "<span>" + esc(L("重新检查", "Check Again")) + "</span></button></div>";
    } else if (isBusyState && !m.preflightLoading) {
      foot = '<span></span><div style="display:flex;gap:8px"><button type="button" class="btn" data-action="close-modal">' + esc(t("close")) + "</button></div>";
    } else if (isForceState || m.stage === "unsaved") {
      foot = '<span class="muted" style="font-size:12px">' + esc(L("原目录与远程仓库不受影响", "Original folders & remotes stay safe")) + '</span><div style="display:flex;gap:8px">' +
        '<button type="button" class="btn" data-action="close-modal" ' + (m.busy ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
        '<button type="button" class="btn btn-danger" data-action="force-delete-ws" ' + (forceDisabled ? "disabled" : "") + ">" + icon("trash", 14) + "<span>" + esc(m.busy ? L("正在删除…", "Deleting…") : L("仍然彻底删除", "Delete Permanently Anyway")) + "</span></button></div>";
    } else {
      foot = '<span class="muted" style="font-size:12px">' + esc(L("原目录与远程仓库不受影响", "Original folders & remotes stay safe")) + '</span><div style="display:flex;gap:8px">' +
        '<button type="button" class="btn" data-action="close-modal" ' + (m.busy ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
        '<button type="button" class="btn btn-danger" data-action="submit-delete-ws" ' + (!canConfirmDirect ? "disabled" : "") + ">" + icon("trash", 14) + "<span>" + esc(m.busy ? L("正在删除…", "Deleting…") : L("删除工作区", "Delete Workspace")) + "</span></button></div>";
    }
    root.innerHTML = modalShell(L("删除工作区", "Delete Workspace"), L("删除前请确认工作区内不再需要保留的草稿", "Confirm before removing this workspace copy"), body, foot);
    return;
  }

  if (m.kind === "deleteProject") {
    const scope=m.deleteWorkspaces
      ? L("将永久删除项目和全部 "+m.wsCount+" 个工作区，包括本区存档、定稿及发布记录。","Permanently delete this project and all "+m.wsCount+" workspaces, including local checkpoints, deliveries and publications.")
      : L("只解除项目分组。下属工作区及历史会作为独立工作区保留。","Remove only the grouping. Workspaces and their history remain available independently.");
    let body='<strong>'+esc(m.name)+'</strong>' +
      (m.wsCount>0 ? '<label class="check-row" style="margin:12px 0"><input type="checkbox" id="mdp_delete_ws" '+
        (m.deleteWorkspaces?"checked ":"")+(m.busy?"disabled":"")+'><span>'+
        esc(L("同时删除全部 "+m.wsCount+" 个工作区","Also delete all "+m.wsCount+" workspaces"))+'</span></label>' : "") +
      '<p class="retention-scope" data-delete-scope>'+esc(scope)+'</p>';
    if (m.stale) body+='<p role="alert">'+esc(L("项目范围或内容已变化，请重新核对。","The scope or contents changed. Review again."))+'</p>';
    if (m.preflightLoading) body+='<p role="status">'+esc(L("正在核对影响范围…","Checking the affected items…"))+'</p>';
    if (m.preflight?.asset_count) body+='<p role="alert">'+esc(L("项目仍有 "+m.preflight.asset_count+" 份共享素材，无法删除。请先检查项目素材库及历史引用。","This project still owns "+m.preflight.asset_count+" shared assets. Review the library and historical references first."))+'</p>';
    if (m.preflight?.repositories?.length) body+='<p class="muted" style="overflow-wrap:anywhere">'+esc(L("将移除的仓库登记 ","Repository registrations to remove ")+m.preflight.repositories.map(r=>r.rel_path).join(", "))+'</p>';
    if (m.deleteWorkspaces) {
      if (m.preflight?.workspaces?.some(w=>!w.verification_complete)) body += '<p role="alert">'+esc(L("部分工作区未完整核验，请先检查这些目录。","Review incomplete scans before removal."))+'</p>';
      for (const w of m.preflight?.workspaces || []) {
        body += '<section class="retention-scope"><strong>' + esc(w.name) + '</strong> · <code>' + esc(w.ws_id) + '</code><p class="muted">' +
          esc(w.snapshot_count + L(" 个存档 · ", " checkpoints · ") + w.delivery_count + L(" 个定稿", " deliveries") +
          (w.removes_scratch ? " · scratch/" : "") + (w.busy ? L(" · 正在使用", " · Busy") : "")) + '</p>' + removalEvidence(w) + '</section>';
      }
    }
    if (m.needForce) {
      body += '<label class="check-row"><input id="mdp_forceAck" type="checkbox" ' + (m.forceAck ? "checked" : "") + '><span>' +
        esc(L("确认永久清除以上所有工作区、存档和定稿，包括没有独立副本的内容。","Permanently remove every listed workspace, checkpoint and delivery, including local-only work.")) + '</span></label>';
    }
    if (m.busyConflict) {
      body += '<div class="alert alert-amber" style="margin-bottom:12px"><div class="alert-body">' +
        '<div class="alert-title">' + esc(L("有下属工作区正在运行中", "A child workspace is currently busy")) + "</div>" +
        '<div style="font-size:12px;margin-top:4px;line-height:1.6">' + esc(L("有 Agent 或操作正在使用该项目下的工作区，请等待运行结束后再删除。", "An agent or operation is using a workspace in this project. Please wait for it to finish.")) + "</div>" +
      "</div></div>";
    }
    const checkError=m.error && !m.preflight;
    body += renderInlineError(m.error,checkError ? L("未能完成删除前检查","Preflight failed") :
      L("请核对项目处理结果", "Review the outcome"),checkError ? "retry-project-preflight" : null);
    const confirmLabel = m.needForce
      ? L("仍然彻底删除", "Delete Permanently Anyway")
      : (m.deleteWorkspaces ? L("删除项目和全部工作区", "Delete Project & All Workspaces") : L("仅删除项目分组", "Remove Project Grouping"));
    const foot = '<span class="muted" style="font-size:12px">' + esc(L("原目录与远程仓库不受影响", "Original folders & remotes stay safe")) + '</span><div style="display:flex;gap:8px;flex-wrap:wrap">' +
      '<button class="btn" data-action="close-modal" ' + (m.busy ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
      '<button class="btn ' + (m.needForce || m.deleteWorkspaces ? "btn-danger-solid" : "btn-danger") + '" data-action="submit-delete-project" ' + (!canRemoveProject(m) ? "disabled" : "") + ">" + icon("trash", 14) + "<span>" + esc(m.busy ? L("正在删除…", "Deleting…") : confirmLabel) + "</span></button></div>";
    root.innerHTML = modalShell(L("删除项目", "Delete Project"), L("选择仅移除分组还是连同工作区一起删除", "Choose whether to keep or remove child workspaces"), body, foot);
    return;
  }

  if (m.kind === "bindRepo") {
    const isProj = m.scope === "project";
    const bindGitUrl = m.sourceMode === "giturl";
    const fe = m.fieldErrors || {};
    const localUrlDetected = !bindGitUrl && isSingleGitUrlText(m.origin_path);
    const bindRemote = bindGitUrl || localUrlDetected;
    const previewUrl = (bindGitUrl ? m.origin_url : m.origin_path || m.origin_url || "").trim().split(/\r?\n/)[0] || "";
    const autoRel = previewUrl ? "repos/" + repoNameFromGitUrlJs(previewUrl) : "";
    const advBody = '<div class="field" style="margin-bottom:10px"><label for="mb_rev">' + esc(t("fieldRev")) + '</label>' +
        '<input class="input mono" id="mb_rev" placeholder="HEAD" value="' + esc(m.rev) + '"></div>' +
      (!isProj ? '<label class="check-row" for="mb_inherit"><input type="checkbox" id="mb_inherit" ' + (!bindRemote && m.include_local ? "checked" : "") + (bindRemote ? " disabled" : "") + "><span>" + esc(t("fieldIncludeLocal")) + "</span></label>" : "") +
      (!isProj && bindRemote ? '<p class="muted" style="font-size:12px;margin:4px 0 0">' + esc(t("gitUrlCleanHint")) + "</p>" : "");
    const body = renderInlineError(m.error, t("bindRepoModalTitle")) +
      '<div class="seg-toggle" style="margin-bottom:12px">' +
        '<button type="button" data-bind-source-mode="local" aria-pressed="' + (!bindGitUrl ? "true" : "false") + '" class="' + (!bindGitUrl ? "active" : "") + '" ' + (m.busy ? "disabled" : "") + ">" + esc(t("srcModeLocal")) + "</button>" +
        '<button type="button" data-bind-source-mode="giturl" aria-pressed="' + (bindGitUrl ? "true" : "false") + '" class="' + (bindGitUrl ? "active" : "") + '" ' + (m.busy ? "disabled" : "") + ">" + esc(t("srcModeGitUrl")) + "</button>" +
      "</div>" +
      (bindGitUrl
        ? '<div class="field' + (fe.origin_url ? " has-error" : "") + '" style="margin-bottom:12px"><label for="mb_origin_url">' + esc(t("fieldGitUrlSingle")) + '</label>' +
          '<input class="input mono" id="mb_origin_url" placeholder="https://github.com/org/repo.git" value="' + esc(m.origin_url || "") + '"' + modalFieldErrAttrs(fe, "origin_url", "mb_origin_url") + ">" + modalFieldErrorHtml(fe, "origin_url", "mb_origin_url") + "</div>"
        : '<div class="field' + (fe.origin_path ? " has-error" : "") + '" style="margin-bottom:12px"><label for="mb_origin">' + esc(t("fieldOriginPath")) + '</label>' +
          '<div class="input-with-btn"><input class="input mono" id="mb_origin" placeholder="~/Projects/my-repo" value="' + esc(m.origin_path) + '"' + modalFieldErrAttrs(fe, "origin_path", "mb_origin") + ">" +
          '<button type="button" class="btn" data-pick-target="mb_origin" data-pick-scope="bindRepo" data-pick-kind="repo" style="flex-shrink:0">' + icon("folder", 14) + "<span>" + esc(t("pickDirBtn")) + "</span></button></div>" +
          modalFieldErrorHtml(fe, "origin_path", "mb_origin") +
          '<p class="muted" id="mb_local_url_hint" style="font-size:12px;margin:6px 0 0;color:var(--accent);' + (localUrlDetected ? "" : "display:none;") + '">' + esc(t("detectedGitUrlHint")) + "</p></div>") +
      '<div class="field' + (fe.rel_path ? " has-error" : "") + '" style="margin-bottom:10px"><label for="mb_rel">' + esc(t("fieldRelPath")) + '</label>' +
        '<input class="input" id="mb_rel" placeholder="' + esc(autoRel || t("fieldRelPathPh")) + '" value="' + esc(m.rel_path) + '"' + modalFieldErrAttrs(fe, "rel_path", "mb_rel") + ">" + modalFieldErrorHtml(fe, "rel_path", "mb_rel") +
        (bindRemote ? '<p class="muted" style="font-size:12px;margin:5px 0 0">' + esc(t("gitUrlAutoRelHint")) + "</p>" : "") + "</div>" +
      (!isProj && m.wsProjectName ? '<label class="check-row" for="mb_saveProject" style="margin-bottom:8px"><input type="checkbox" id="mb_saveProject" ' + (m.alsoSaveToProject !== false ? "checked" : "") + '><span>' + esc(L("同时保存到「" + m.wsProjectName + "」项目模板（后续新建工作区自动包含）", "Also save to project \"" + m.wsProjectName + "\" template (auto-included in future workspaces)")) + "</span></label>" : "") +
      advFold(L("高级选项", "Advanced Options"), advBody);
    const foot = '<span class="muted" style="font-size:12px">' + esc(L("支持本地目录选择与 Git 链接克隆", "Supports local folders and Git URL clone")) + '</span><div style="display:flex;gap:8px"><button class="btn" data-action="close-modal" ' + (m.busy ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
      '<button class="btn btn-primary" data-action="submit-bind-repo" ' + (m.busy ? "disabled" : "") + ">" + icon("plus", 14) + "<span>" + esc(m.busy ? (bindRemote ? t("cloningBindBtn") : t("creatingBtn")) : t("bindRepoBtn")) + "</span></button></div>";
    root.innerHTML = modalShell(t("bindRepoModalTitle") + (isProj ? "（" + L("项目", "Project") + "）" : ""), L("仓库会克隆或绑定到工作区中，并记录当前提交作为起点。", "The repository is added into the workspace with its current commit pinned as baseline."), body, foot);
    return;
  }

  if (m.kind === "projectConfig") {
    if (m.repoEdit) {
      root.innerHTML = renderTemplateEditor(m);
      return;
    }
    if (m.library && m.detail) {
      root.innerHTML = modalShell(L("项目素材库", "Project Library"), m.projectName, renderLibrary(assetView(true)),
        '<button class="btn" data-lib="back">' + esc(L("返回项目设置","Back to Settings")) + '</button>', true);
      return;
    }
    const fe = m.fieldErrors || {};
    const isGit = m.sourceMode === "giturl";
    let body = "";
    if (m.loading && !m.detail) {
      body = '<div class="empty-note">' + esc(L("正在加载项目仓库模板…", "Loading project repository template…")) + "</div>";
    } else {
      if (m.detail) body += '<button type="button" class="btn asset-config-link" data-lib="manage">' +
        '<span>' + icon("folder",14) + ' ' + esc(L("项目素材库","Project Library")) + '</span><span class="muted">' +
        (m.detail.assets || []).length + ' ' + icon("chevron",12) + '</span></button>';
      const repos = (m.detail && m.detail.repos) || [];
      const defaultWsId = m.detail && m.detail.project && m.detail.project.default_ws_id;
      const showAdd = m.showAdd || !repos.length;
      body += '<div class="template-heading"><h3>' + esc(L("模板仓库", "Repositories")) +
        ' <span class="count-pill">' + repos.length + '</span></h3>' +
        (repos.length ? '<button type="button" class="btn btn-sm" data-template-action="add" aria-expanded="' +
          !!m.showAdd + '" ' + (m.busy || m.picking ? "disabled" : "") + '>' +
          (m.showAdd ? esc(L("收起表单","Hide Form")) : icon("plus",14) + esc(L("添加仓库","Add Repository"))) +
          '</button>' : "") + '</div>';
      if (m.error && !m.loading && !m.detail) {
        body += renderInlineError(m.error, L("加载项目模板失败", "Failed to load project template"), "retry-project-config");
      } else if (!repos.length) {
        body += '<p class="muted template-note">' + esc(L("尚未添加仓库。新建工作区时将仅载入项目资料。", "No repositories yet. New workspaces will only include project files.")) + "</p>";
      } else {
        body += renderTemplateRepos(repos, m.busy || m.loading);
      }

      if (showAdd && m.detail) body += '<fieldset class="template-add" ' + (m.busy ? "disabled" : "") + '>' +
        '<h3 class="card-title" style="font-size:13.5px;margin-bottom:10px">' + esc(L("添加仓库到项目模板", "Add Repository to Project Template")) + "</h3>" +
        (m.error && m.detail ? renderInlineError(m.error, L("添加仓库未完成", "Could not add repository"), null) : "") +
        '<div class="field" style="margin-bottom:12px"><span class="muted" style="font-size:12px;font-weight:500;display:block;margin-bottom:5px">' + esc(L("来源方式", "Source Type")) + '</span>' +
          '<div class="seg-toggle">' +
            '<button type="button" data-action="mpc-mode-local" data-mpc-mode="local" aria-pressed="' + (!isGit ? "true" : "false") + '" class="' + (!isGit ? "active" : "") + '" ' + (m.busy ? "disabled" : "") + ">" + esc(t("srcModeLocal")) + "</button>" +
            '<button type="button" data-action="mpc-mode-giturl" data-mpc-mode="giturl" aria-pressed="' + (isGit ? "true" : "false") + '" class="' + (isGit ? "active" : "") + '" ' + (m.busy ? "disabled" : "") + ">" + esc(t("srcModeGitUrl")) + "</button>" +
          "</div></div>" +
        (isGit
          ? '<div class="field' + (fe.origin_url ? " has-error" : "") + '" style="margin-bottom:12px"><label for="mpc_url">' + esc(t("fieldGitUrlSingle")) + '</label>' +
            '<input class="input mono" id="mpc_url" placeholder="https://github.com/org/repo.git" value="' + esc(m.origin_url || "") + '"' + modalFieldErrAttrs(fe, "origin_url", "mpc_url") + ">" + modalFieldErrorHtml(fe, "origin_url", "mpc_url") + "</div>"
          : '<div class="field' + (fe.origin_path ? " has-error" : "") + '" style="margin-bottom:12px"><label for="mpc_origin">' + esc(t("fieldOriginPath")) + '</label>' +
            '<div class="input-with-btn"><input class="input mono" id="mpc_origin" placeholder="~/Projects/my-repo" value="' + esc(m.origin_path || "") + '"' + modalFieldErrAttrs(fe, "origin_path", "mpc_origin") + ">" +
            '<button type="button" class="btn" data-pick-target="mpc_origin" data-pick-scope="projectConfig" data-pick-kind="repo" style="flex-shrink:0">' + icon("folder", 14) + "<span>" + esc(t("pickDirBtn")) + "</span></button></div>" +
            modalFieldErrorHtml(fe, "origin_path", "mpc_origin") + "</div>") +
        '<div class="form-grid" style="grid-template-columns:1.4fr 1fr;margin-bottom:10px">' +
          '<div class="field' + (fe.rel_path ? " has-error" : "") + '"><label for="mpc_rel">' + esc(t("fieldRelPath")) + '</label>' +
            '<input class="input" id="mpc_rel" placeholder="' + esc(isGit ? t("gitUrlAutoRelHint") : "repos/app") + '" value="' + esc(m.rel_path || "") + '"' + modalFieldErrAttrs(fe, "rel_path", "mpc_rel") + ">" + modalFieldErrorHtml(fe, "rel_path", "mpc_rel") + "</div>" +
          '<div class="field"><label for="mpc_rev">' + esc(L("默认基线（可选）","Default Git ref (optional)")) + '</label>' +
            '<input class="input mono" id="mpc_rev" placeholder="HEAD" value="' + esc(m.rev || "") + '"></div>' +
        "</div>" +
        (defaultWsId ? '<label class="check-row" for="mpc_syncDefaultWs" style="margin-bottom:12px"><input type="checkbox" id="mpc_syncDefaultWs" ' + (m.alsoAddToDefaultWs ? "checked" : "") + "><span>" + esc(L("同时克隆到项目默认工作区（立刻可用）", "Also clone into the project's default workspace (ready immediately)")) + "</span></label>" : "") +
        '<div><button type="button" class="btn btn-primary" data-action="submit-project-config-repo" ' + (m.busy ? "disabled" : "") + ">" + icon("plus", 14) + "<span>" + esc(m.busy ? t("creatingBtn") : L("加入项目模板", "Add to Project Template")) + "</span></button></div>" +
      "</fieldset>";
    }
    const foot = '<span class="muted" style="font-size:12px">' + esc(L("编辑与移除仅影响新建工作区", "Edits and removals only affect new workspaces")) + '</span>' +
      '<div style="display:flex;gap:8px">' +
        '<button type="button" class="btn" data-action="close-modal">' + esc(m.detail ? t("done") : t("cancel")) + "</button>" +
      "</div>";
    root.innerHTML = modalShell(L("项目仓库模板 · ", "Project Template · ") + (m.projectName || ""), L("从项目新建工作区时，按这里的目录和基线载入仓库。", "New workspaces use the folders and Git refs set here."), body, foot);
    return;
  }

  if (m.kind === "launchAgent") {
    let body = "";
    if (m.loading && !m.agents) {
      body = '<div class="empty-note" style="padding:32px 12px">' + icon("terminal", 24) + "<div style=\"margin-top:8px\">" + esc(L("正在检测本机桌面端与 CLI 安装情况…", "Detecting desktop apps and CLI binaries on this Mac…")) + "</div></div>";
    } else {
      body = renderLaunchAgentBody(m);
    }
    const info = m.agents ? (m.agents.find(a => a.id === m.selectedAgent) || m.agents[0]) : null;
    const safeLeft = m.selectedAgent === "deepseek"
      ? icon("folder", 13) + " " + esc(L("桌面应用不受 AFS 托管沙箱限制", "Desktop runs outside the AFS managed sandbox"))
      : m.mode === "sandbox_cli"
      ? icon("shield", 13) + " " + esc(L("Seatbelt 内核禁写保护 · 原目录只读", "Seatbelt kernel write block · origin read-only"))
      : icon("folder", 13) + " " + esc(L("COW 隔离副本 · GUI 模式（不受 Seatbelt 限制）", "COW isolated workspace · GUI mode (not sandboxed by Seatbelt)"));
    const canSubmit = !m.loading && !m.launching && !!info && info.id === m.selectedAgent &&
      (m.selectedAgent !== "deepseek" || !!m.workDir) &&
      (m.mode === "desktop" ? !!info.desktop_app_installed : (info.cli_binaries && info.cli_binaries.length > 0));
    const foot = '<span class="muted" style="font-size:12px;display:inline-flex;align-items:center;gap:5px">' + safeLeft + '</span>' +
      '<div style="display:flex;gap:8px;flex-wrap:wrap">' +
        '<button type="button" class="btn" data-action="close-modal" ' + (m.launching ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
        '<button type="button" class="btn btn-primary" data-action="submit-launch-agent" ' + (!canSubmit ? 'disabled aria-disabled="true"' : "") + ">" + icon("zap", 14) + "<span>" + esc(m.launching ? L("正在启动…", "Launching…") : launchAgentCtaLabel(m, info)) + "</span></button>" +
      "</div>";
    root.innerHTML = modalShell(L("启动 Agent · ", "Launch Agent · ") + (m.wsName || "") + " · " + m.wsId, L("选择应用和启动方式。使用桌面端时请核对工作目录。", "Choose how to launch the agent. Check the working folder when using a desktop app."), body, foot, true);
    return;
  }

  if (m.kind === "changePassword") {
    const fe = m.fieldErrors || {};
    const body = renderInlineError(m.error, L("保存未完成", "Could not save account"), null) +
      (m.needCurrent
        ? '<div class="field' + (fe.curPassword ? " has-error" : "") + '" style="margin-bottom:12px"><label for="mcp_cur">' + esc(L("当前密码", "Current Password")) + '</label>' +
          '<input class="input" type="password" id="mcp_cur" autocomplete="current-password" value="' + esc(m.curPassword || "") + '"' + modalFieldErrAttrs(fe, "curPassword", "mcp_cur") + ">" + modalFieldErrorHtml(fe, "curPassword", "mcp_cur") + "</div>"
        : "") +
      '<div class="field' + (fe.newUsername ? " has-error" : "") + '" style="margin-bottom:12px"><label for="mcp_user">' + esc(L("用户名", "Username")) + '</label>' +
        '<input class="input" id="mcp_user" autocomplete="username" value="' + esc(m.newUsername || "") + '"' + modalFieldErrAttrs(fe, "newUsername", "mcp_user") + ">" + modalFieldErrorHtml(fe, "newUsername", "mcp_user") + "</div>" +
      '<div class="field' + (fe.newPassword ? " has-error" : "") + '" style="margin-bottom:12px"><label for="mcp_new">' + esc(m.isSetup ? L("设置密码", "Password") : L("新密码", "New Password")) + '</label>' +
        '<input class="input" type="password" id="mcp_new" autocomplete="new-password" placeholder="' + esc(L("至少 4 位", "At least 4 characters")) + '" value="' + esc(m.newPassword || "") + '"' + modalFieldErrAttrs(fe, "newPassword", "mcp_new") + ">" + modalFieldErrorHtml(fe, "newPassword", "mcp_new") + "</div>" +
      '<div class="field' + (fe.newPassword2 ? " has-error" : "") + '" style="margin-bottom:6px"><label for="mcp_new2">' + esc(L("确认新密码", "Confirm New Password")) + '</label>' +
        '<input class="input" type="password" id="mcp_new2" autocomplete="new-password" value="' + esc(m.newPassword2 || "") + '"' + modalFieldErrAttrs(fe, "newPassword2", "mcp_new2") + ">" + modalFieldErrorHtml(fe, "newPassword2", "mcp_new2") + "</div>";
    const foot = '<span class="muted" style="font-size:12px">' + esc(L("保存后自动写入持久 Cookie，重启不掉线", "Sets a persistent Cookie automatically")) + '</span>' +
      '<div style="display:flex;gap:8px">' +
        '<button type="button" class="btn" data-action="close-modal" ' + (m.busy ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
        '<button type="button" class="btn btn-primary" data-action="submit-change-password" ' + (m.busy ? "disabled" : "") + ">" + icon("key", 13) + "<span>" + esc(m.busy ? t("creatingBtn") : L("保存账号密码", "Save Account")) + "</span></button>" +
      "</div>";
    root.innerHTML = modalShell(m.isSetup ? L("设置固定账号密码", "Set Permanent Account") : L("修改账号 / 密码", "Change Account / Password"), L("固定账号支持收藏地址直达、服务重启保持登录", "Sign in once and stay signed in across restarts"), body, foot);
    return;
  }

  if (m.kind === "promoteToDocs") {
    const targetPath = "docs/" + m.relPath;
    const body =
      renderInlineError(m.error, L("沉淀未完成", "Could not promote to docs/"), null) +
      '<div style="background:var(--surface-subtle);border-left:3px solid var(--accent);border-radius:0 8px 8px 0;padding:10px 12px;font-size:12.5px;line-height:1.65;margin-bottom:14px">' +
        esc(L("将 artifacts/" + m.relPath + " 验收沉淀到正式知识库 " + targetPath + "（底层使用 APFS clonefile 零额外占用）。", "Promote artifacts/" + m.relPath + " into " + targetPath + " using APFS clonefile (no extra disk space).")) +
      "</div>" +
      '<div class="field"><span class="muted" style="font-size:12px;font-weight:600;display:block;margin-bottom:6px">' + esc(L("沉淀方式", "Promotion Mode")) + "</span>" +
        '<label class="check-row" for="pm_copy" style="padding:8px 0;border-bottom:1px solid var(--border)">' +
          '<input type="radio" name="promoteMove" id="pm_copy" value="0" data-promote-move="0" ' + (!m.moveSource ? "checked" : "") + (m.busy ? " disabled" : "") + '><span>' + esc(L("复制沉淀到 docs/（保留 artifacts/ 草稿，方便后续保存定稿）", "Copy into docs/ (keep artifacts/ draft for freezing a delivery)")) + "</span>" +
        "</label>" +
        '<label class="check-row" for="pm_move" style="padding:8px 0">' +
          '<input type="radio" name="promoteMove" id="pm_move" value="1" data-promote-move="1" ' + (m.moveSource ? "checked" : "") + (m.busy ? " disabled" : "") + '><span>' + esc(L("移动到 docs/（同步移除 artifacts/ 中的原草稿）", "Move into docs/ (remove original draft from artifacts/)")) + "</span>" +
        "</label>" +
      "</div>";
    const foot = '<span class="muted" style="font-size:12px">' + esc(L("不会修改原始仓库或源目录", "Origin folders and repos stay untouched")) + '</span>' +
      '<div style="display:flex;gap:8px">' +
        '<button type="button" class="btn" data-action="close-modal" ' + (m.busy ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
        '<button type="button" class="btn btn-primary" data-action="submit-promote-to-docs" ' + (m.busy ? "disabled" : "") + ">" + icon("archive", 13) + "<span>" + esc(m.busy ? L("正在沉淀…", "Promoting…") : L("确认沉淀到 docs/", "Promote to docs/")) + "</span></button>" +
      "</div>";
    root.innerHTML = modalShell(L("验收沉淀到 docs/", "Promote to docs/"), L("把满意的产物草稿转入正式知识库", "Move accepted deliverable drafts into your formal knowledge base"), body, foot);
    return;
  }

  if (m.kind === "deleteInput") {
    const body =
      renderInlineError(m.error, L("删除未完成", "Could not delete item"), null) +
      '<div style="font-weight:600;font-size:13.5px;margin-bottom:6px" class="mono">' + esc("inputs/" + m.relPath) + "</div>" +
      '<p class="muted" style="font-size:12.5px;line-height:1.65;margin:0">' +
        esc(L("将删除当前工作区 inputs/ 下的这项内容。尚未核实外部是否有副本，请先另存需要保留的内容。", "This item will be removed from the workspace inputs/ folder. Save anything you need elsewhere. No external copy has been verified.")) +
      "</p>";
    const foot = '<span class="muted" style="font-size:12px">' + esc(L("仅限本区 inputs/", "Local inputs/ only")) + '</span>' +
      '<div style="display:flex;gap:8px">' +
        '<button type="button" class="btn" data-action="close-modal" ' + (m.busy ? "disabled" : "") + ">" + esc(t("cancel")) + "</button>" +
        '<button type="button" class="btn btn-danger" data-action="submit-delete-input" ' + (m.busy ? "disabled" : "") + ">" + icon("trash", 13) + "<span>" + esc(m.busy ? L("正在删除…", "Deleting…") : L("确认删除", "Delete")) + "</span></button>" +
      "</div>";
    root.innerHTML = modalShell(L("删除本区素材？", "Delete local input?"), L("请确认位置和留存情况", "Check the path and any backups"), body, foot);
    return;
  }

  if (m.kind === "shortcuts") {
    const scRows = [
      [L("聚焦工作区搜索", "Focus workspace search"), "⌘K / Ctrl+K / /"],
      [L("切换 7 个工作台视图", "Switch workspace views"), "1 – 7"],
      [L("浏览代码文件树", "Navigate code file tree"), "↑ ↓ ← → / Home / End"],
      [L("关闭弹窗、浮层或导航抽屉", "Close dialog, popover, or drawer"), "Esc"],
      [L("打开概念与快捷键帮助", "Open concepts & shortcuts help"), "?"]
    ];
    const body =
      '<div style="background:var(--surface-subtle);border:1px solid var(--border);border-radius:10px;padding:12px 14px;margin-bottom:14px">' +
        '<div class="card-title" style="font-size:13px;margin-bottom:6px">' + esc(L("三个核心概念，一秒分清", "Three core concepts at a glance")) + "</div>" +
        '<ul class="brief-list" style="line-height:1.7">' +
          "<li><strong>" + esc(L("存档点", "Checkpoint")) + "</strong>：" + esc(L("当前目录与代码的安全备份，可随时回看或导出只读副本，不影响原仓库。", "A safety snapshot of the whole workspace you can revisit anytime; origin is untouched.")) + "</li>" +
          "<li><strong>" + esc(L("定稿版本（保存定稿）", "Immutable Delivery")) + "</strong>：" + esc(L("把当前代码与已发布文档锁定成不可修改的版本，后续草稿再改也不会影响它。", "Locks current code and published docs into a version that never changes.")) + "</li>" +
          "<li><strong>" + esc(L("交付到仓库", "Deliver to Repo")) + "</strong>：" + esc(L("基于已定稿版本先做预检，确认后只在源仓库新建本地审阅分支或导出目录，绝不自动合并或推送。", "Preflights a frozen delivery and creates only a local review branch or export folder — never auto-merges or pushes.")) + "</li>" +
        "</ul>" +
      "</div>" +
      '<div class="table-wrap table-flat" style="margin-bottom:0"><table class="data-table"><tbody>' +
        scRows.map(r => "<tr><td>" + esc(r[0]) + '</td><td class="r"><span class="mono" style="background:var(--surface-subtle);border:1px solid var(--border);border-radius:5px;padding:2px 7px;font-size:12px">' + esc(r[1]) + "</span></td></tr>").join("") +
      "</tbody></table></div>";
    root.innerHTML = modalShell(t("shortcutsTitle"), L("先分清三个概念，再用快捷键提效", "Core concepts first, keyboard shortcuts for speed"), body, '<span></span><button type="button" class="btn btn-primary" data-action="close-modal">' + esc(t("done")) + "</button>");
    return;
  }
}

function syncModalFromDom() {
  const m = state.modal;
  if (!m) return;
  const val = id => { const el = document.getElementById(id); return el ? el.value : ""; };
  const chk = id => { const el = document.getElementById(id); return el ? !!el.checked : false; };
  if (m.kind === "project") {
    m.name = val("mp_name"); m.root_path = val("mp_root"); m.description = val("mp_desc"); m.create_default_workspace = chk("mp_default_ws");
  } else if (m.kind === "ws") {
    const f = m.form;
    if (document.getElementById("mw_projectId")) f.projectId = val("mw_projectId");
    if (document.getElementById("mw_sourcePath")) f.sourcePath = val("mw_sourcePath");
    if (document.getElementById("mw_sourceUrls")) f.sourceUrls = val("mw_sourceUrls");
    if (document.getElementById("mw_name")) f.name = val("mw_name");
    if (document.getElementById("mw_rev")) f.rev = val("mw_rev");
    if (document.getElementById("mw_includeLocal")) f.includeLocal = chk("mw_includeLocal");
  } else if (m.kind === "checkpoint") {
    m.message = val("mck_msg");
  } else if (m.kind === "delivery") {
    m.title = val("md_title"); m.summary = val("md_summary"); m.evidence = val("md_evidence");
    m.commit_message = val("md_commit"); m.branch = val("md_branch");
  } else if (m.kind === "apply") {
    if (document.getElementById("ma_deliveryId")) m.deliveryId = val("ma_deliveryId");
    if (document.getElementById("ma_branch")) m.branch = val("ma_branch");
    if (document.getElementById("ma_targetDir")) m.targetDir = val("ma_targetDir");
  } else if (m.kind === "bindRepo") {
    m.rel_path = val("mb_rel"); m.origin_path = val("mb_origin"); m.rev = val("mb_rev"); m.include_local = chk("mb_inherit");
    if (document.getElementById("mb_origin_url")) m.origin_url = val("mb_origin_url");
    if (document.getElementById("mb_saveProject")) m.alsoSaveToProject = chk("mb_saveProject");
  } else if (m.kind === "projectConfig") {
    if (document.getElementById("mpc_origin")) m.origin_path = val("mpc_origin");
    if (document.getElementById("mpc_url")) m.origin_url = val("mpc_url");
    if (document.getElementById("mpc_rel")) m.rel_path = val("mpc_rel");
    if (document.getElementById("mpc_rev")) m.rev = val("mpc_rev");
    if (document.getElementById("mpc_syncDefaultWs")) m.alsoAddToDefaultWs = chk("mpc_syncDefaultWs");
  } else if (m.kind === "deleteProject") {
    if (document.getElementById("mdp_delete_ws")) m.deleteWorkspaces = chk("mdp_delete_ws");
  } else if (m.kind === "changePassword") {
    if (document.getElementById("mcp_cur")) m.curPassword = val("mcp_cur");
    m.newUsername = val("mcp_user");
    m.newPassword = val("mcp_new");
    m.newPassword2 = val("mcp_new2");
  }
}
