function getProjects() { return (state.status && state.status.projects) || []; }
function getWorkspaces() { return ((state.status && state.status.workspaces) || []).filter(w => w.state !== "removed"); }

function defaultWorkspaceCandidate() {
  const ws = getWorkspaces();
  if (!ws.length) return null;
  const projects = getProjects();
  for (const p of projects) {
    const def = p.default_ws_id;
    if (def && ws.some(w => w.ws_id === def)) return def;
  }
  const active = ws.find(w => w.state === "active");
  return (active || ws[0]).ws_id;
}

function globalSpace() {
  return state.ledger?.space_accounting || {};
}

function globalFootprintBytes() {
  return globalSpace().estimated_physical_footprint_bytes;
}

function wsStatusBadge(w, compact) {
  const h = (w && w.health) || (w && w.detail && w.detail.health) || {};
  const st = wsPrimaryStatus(w, h);
  return '<span class="pill ' + st.cls + '">' + (st.key === "active" ? '<span class="dot dot-green"></span>' : "") + '<span>' + esc(st.label) + "</span></span>";
}

function wsRepoLabel(w, reposOverride, gitReposOverride) {
  const wr = reposOverride || w.workspace_repos || [];
  const gitRepos = gitReposOverride || w.git_repos || [];
  const n = wr.length;
  if (n >= 2 || (w.mode === "git" && n > 1)) return t("gitReposCount", { n: Math.max(n, 1) });
  if (n === 1) {
    const br = gitRepos.find(r => r.rel_path === wr[0].rel_path)?.branch || wr[0].base_ref || w.current_branch || "—";
    return "Git · " + br;
  }
  if (w.mode === "git") return "Git · " + (w.current_branch || "main");
  return t("dirWorkspace");
}

function renderSidebar() {
  const sidebar = document.getElementById("sidebar");
  const anchor = captureSidebarFocus();
  sidebar.style.display = state.authed ? "flex" : "none";
  if (!state.authed) { restoreSidebarFocus(anchor); return; }

  document.getElementById("brandLogo").innerHTML = '<svg width="32" height="32" viewBox="0 0 32 32" aria-hidden="true"><defs><linearGradient id="navBlue" x2=".7" y2="1"><stop stop-color="#6ccfff"/><stop offset="1" stop-color="#1254ed"/></linearGradient></defs><rect x="1" y="1" rx="8" width="30" height="30" fill="url(#navBlue)"/><path fill="#fff" opacity=".43" d="m5 20 11-6 11 6-11 6z"/><path fill="#fff" opacity=".68" d="m5 15.6 11-6 11 6-11 6z"/><path fill="#fff" d="m5 11 11-6 11 6-11 6z"/></svg>';
  document.getElementById("brandSubPill").textContent = t("brandSub");
  const refreshBtn = document.getElementById("globalRefreshBtn");
  refreshBtn.innerHTML = icon("refresh", 15);
  refreshBtn.title = t("refreshAll");
  refreshBtn.setAttribute("aria-label", t("refreshAll"));
  refreshBtn.classList.toggle("spin", state.refreshing);

  document.getElementById("sidebarCreateActions").innerHTML =
    '<div class="sidebar-create-row">' +
      '<button type="button" class="btn btn-sm sidebar-create-btn" data-action="open-create-ws" aria-label="' + esc(t("newWsBtn")) + '">' + icon("plus", 13) + " <span>" + esc(t("newWsShort")) + "</span></button>" +
      '<button type="button" class="btn btn-sm sidebar-create-btn" data-action="open-create-project" aria-label="' + esc(t("newProjectBtn")) + '">' + icon("folder", 13) + " <span>" + esc(t("newProjectShort")) + "</span></button>" +
      '<button type="button" class="icon-btn sidebar-info-btn" data-action="toggle-sidebar-concept" aria-label="' + esc(t("sidebarConceptAria")) + '" title="' + esc(t("sidebarConceptAria")) + '" aria-expanded="' + (state.sidebarConceptOpen ? "true" : "false") + '"' + (state.sidebarConceptOpen ? ' aria-controls="sidebarConceptPopover"' : "") + ">" + icon("info", 14) + "</button>" +
    "</div>" +
    (state.sidebarConceptOpen
      ? '<div id="sidebarConceptPopover" class="sidebar-concept-popover" role="region" aria-label="' + esc(t("sidebarConceptTitle")) + '">' +
          '<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:6px">' +
            '<strong style="font-size:12.5px">' + esc(t("sidebarConceptTitle")) + "</strong>" +
            '<button type="button" class="icon-btn" style="width:24px;height:24px" data-action="toggle-sidebar-concept" aria-label="' + esc(t("closeDialog")) + '" title="' + esc(t("closeDialog")) + '">' + icon("close", 12) + "</button>" +
          "</div>" +
          '<p class="sidebar-concept-row" style="margin-top:0"><strong>' + esc(L("项目：", "Project: ")) + "</strong>" + esc(t("sidebarConceptProject")) + "</p>" +
          '<p class="sidebar-concept-row"><strong>' + esc(L("独立工作区：", "Standalone: ")) + "</strong>" + esc(t("sidebarConceptWs")) + "</p>" +
          '<p class="sidebar-concept-same">' + esc(t("sidebarConceptSame")) + "</p>" +
        "</div>"
      : "");

  document.getElementById("sidebarStorageCard").innerHTML =
    '<button class="storage-compact" data-action="open-ledger-modal" title="' + esc(ledgerTime()) + '">' +
    icon("drive",16) + '<span>' + esc(L("空间用量","Storage")) + '</span><small>' +
    esc(state.ledger ? fmtBytes(globalFootprintBytes()) : "") + '</small>' + icon("chevron",12) + '</button>';

  const allWs = getWorkspaces();
  const archivedCount = allWs.filter(w => w.state === "dehydrated").length;
  const activeCount = allWs.filter(w => w.state !== "dehydrated").length;
  if (archivedCount === 0 && state.wsFilter === "dehydrated") state.wsFilter = "all";
  if (activeCount === 0 && state.wsFilter === "active" && allWs.length > 0) state.wsFilter = "all";

  if (state.wsFilter !== "all") {
    const hits = allWs.filter(w => state.wsFilter === "active" ? w.state !== "dehydrated" : w.state === "dehydrated").length;
    if (!hits) state.wsFilter = "all";
  }
  const filterPills = [];
  const showFilterSeg = allWs.length >= 3 || archivedCount > 0;
  if (showFilterSeg) {
    filterPills.push('<button type="button" data-filter="all" aria-pressed="' + (state.wsFilter === "all" ? "true" : "false") + '" class="' + (state.wsFilter === "all" ? "active" : "") + '">' + esc(t("filterAll")) + "</button>");
    filterPills.push('<button type="button" data-filter="active" aria-pressed="' + (state.wsFilter === "active" ? "true" : "false") + '" class="' + (state.wsFilter === "active" ? "active" : "") + '">' + esc(t("filterActive")) + "</button>");
    if (archivedCount > 0) filterPills.push('<button type="button" data-filter="dehydrated" aria-pressed="' + (state.wsFilter === "dehydrated" ? "true" : "false") + '" class="' + (state.wsFilter === "dehydrated" ? "active" : "") + '">' + esc(t("filterDehydrated")) + "</button>");
  }
  const segCols = Math.max(1, filterPills.length);

  document.getElementById("sidebarTreeControls").innerHTML =
    '<div class="ws-controls" style="padding-top:6px">' +
      '<div class="search-box">' + icon("search", 14) +
        '<input type="search" id="wsSearchInput" aria-label="' + esc(t("searchWorkspaces")) + '" placeholder="' + esc(t("searchPlaceholder")) + '" value="' + esc(state.wsSearch) + '">' +
      "</div>" +
      (showFilterSeg ? '<div class="filter-seg" id="wsFilterSeg" style="grid-template-columns:repeat(' + segCols + ',1fr)">' + filterPills.join("") + "</div>" : "") +
    "</div>";
  const searchInput = document.getElementById("wsSearchInput");
  if (searchInput) {
    const hintPh = isNarrowViewport() ? t("searchPlaceholder") : L("搜索工作区… (⌘K)", "Search… (⌘K)");
    searchInput.placeholder = hintPh;
    searchInput.title = L("快捷键：⌘K 或 / 快速聚焦搜索", "Shortcut: ⌘K or / to focus search");
  }

  renderSidebarTree();

  const nextLangLabel = state.lang === "zh-CN" ? "EN" : "中";
  const isDark = state.theme === "dark";
  document.getElementById("sidebarFooter").innerHTML =
    '<button type="button" class="footer-btn" data-action="open-shortcuts-modal" aria-label="' + esc(t("shortcutsTitle")) + '" title="' + esc(t("shortcutsTitle")) + ' (?)">' + icon("help", 13) + "<span>" + esc(L("帮助", "Help")) + "</span></button>" +
    '<div style="display:flex;gap:4px">' +
      '<button class="footer-btn" data-action="toggle-lang" title="中 / EN">' + icon("globe", 13) + "<span>" + nextLangLabel + "</span></button>" +
      '<button class="footer-btn" data-action="toggle-theme" title="' + esc(isDark ? t("themeLight") : t("themeDark")) + '">' + icon(isDark ? "sun" : "moon", 13) + "<span>" + esc(isDark ? L("浅色", "Light") : L("深色", "Dark")) + "</span></button>" +
    "</div>";
  restoreSidebarFocus(anchor);
}

function captureSidebarFocus() {
  const sidebar = document.getElementById("sidebar");
  const el = document.activeElement;
  if (!sidebar || !el || !sidebar.contains(el)) return null;
  let sel = null;
  if (el.id) sel = "#" + cssAttrVal(el.id).replace(/\s/g, "\\ ");
  else if (el.dataset) {
    for (const k of ["projectToggle", "projectTool", "projectConfig", "filter", "projectNewTask", "delWs", "delProject", "selectWs", "action"]) {
      if (el.dataset[k]) {
        const attr = k.replace(/[A-Z]/g, c => "-" + c.toLowerCase());
        sel = "[" + "data-" + attr + '="' + cssAttrVal(el.dataset[k]) + '"]';
        if (k === "projectTool" && el.dataset.forProject) sel += '[data-for-project="' + cssAttrVal(el.dataset.forProject) + '"]';
        break;
      }
    }
  }
  const out = { sel, isSearch: el.id === "wsSearchInput", selStart: el.selectionStart, selEnd: el.selectionEnd };
  if (out.isSearch) out.el = el;
  return out;
}

function restoreSidebarFocus(anchor) {
  if (!anchor) return;
  if (anchor.isSearch) {
    // Search input lives in #sidebarTreeControls; it was just replaced by innerHTML above
    const search = document.getElementById("wsSearchInput");
    if (search) {
      search.focus({ preventScroll: true });
      try { search.setSelectionRange(anchor.selStart, anchor.selEnd); } catch (_) {}
    }
    return;
  }
  if (!anchor.sel) return;
  let found = null;
  try { found = document.querySelector("#sidebar " + anchor.sel); } catch (_) {}
  if (found) { try { found.focus({ preventScroll: true }); } catch (_) { found.focus(); } }
}

function wsMatchesFilter(w, projectName) {
  if (state.wsFilter === "dehydrated" && w.state !== "dehydrated") return false;
  if (state.wsFilter === "active" && w.state === "dehydrated") return false;
  const q = state.wsSearch.trim().toLowerCase();
  if (!q) return true;
  return String(w.name || "").toLowerCase().includes(q) ||
    String(w.ws_id || "").toLowerCase().includes(q) ||
    String(projectName || "").toLowerCase().includes(q);
}

function renderWsTreeRow(w, defaultWsId) {
  const active = state.selectedWsId === w.ws_id && !state._explicitLedger;
  const isDefault = defaultWsId && defaultWsId === w.ws_id;
  const st = wsPrimaryStatus(w, w.health || {});
  const allActive = getWorkspaces().filter(x => x.state !== "dehydrated");
  const wName = String(w.name || L("未命名工作区", "Untitled"));
  const dupCount = allActive.filter(x => String(x.name || "") === String(w.name || "")).length;
  let disambig = "";
  if (dupCount > 1) {
    const originBase = w.origin_path ? pathBasename(w.origin_path) : "";
    disambig = [w.ws_id, w.current_branch || originBase].filter(Boolean).join(" · ");
  }
  const isManaged = !!(w.managed || (w.active_session && w.active_session.pid));
  const defaultSubLabel = w.project_id ? L("★ 项目默认", "★ Project default") : L("★ 常用", "★ Default");
  const baseSub = st.key !== "active"
    ? st.label
    : (isManaged ? t("managedSessionRunning") : (isDefault ? defaultSubLabel : t("stateActive")));
  const subText = disambig || (isManaged || isDefault || st.key !== "active" ? baseSub + " · " : "") +
    w.ws_id.slice(-8) + (w.updated_at ? " · " + fmtRelativeTime(w.updated_at) : "");
  const delTitle = L("删除工作区", "Delete workspace");
  const delAria = L("删除工作区 " + wName, "Delete workspace " + wName);
  const href = "#/ws/" + encodeURIComponent(w.ws_id) + "/" + encodeURIComponent(state.activeTab || "task");
  return '<div class="ws-row' + (active ? " active" : "") + '">' +
    '<a class="ws-row-btn ws-row-clean' + (active ? " active" : "") + '" data-select-ws="' + esc(w.ws_id) + '" href="' + href + '"' + (active ? ' aria-current="page"' : "") + ' style="color:var(--text);text-decoration:none">' +
    '<div class="ws-row-top">' +
      '<span class="nav-symbol' + (isManaged ? " managed" : "") + '">' + icon(st.key === "archived" ? "archive" : isManaged ? "terminal" : w.project_id ? "branch" : "workspace", 16) + '</span>' +
      '<span class="ws-row-name" title="' + esc(wName) + '">' + esc(wName) + "</span>" +
    "</div>" +
    '<div class="ws-row-sub">' + esc(subText) + "</div>" +
    "</a>" +
    '<button type="button" class="ws-del-btn" data-del-ws="' + esc(w.ws_id) + '" title="' + esc(delTitle) + '" aria-label="' + esc(delAria) + '">' + icon("trash", 13) + "</button>" +
  "</div>";
}

let lastSidebarTreeMarkup = null;
function renderSidebarTree() {
  // An asynchronous storage/activity response can land between pointerdown
  // and the first move. Replacing the handle here would lose pointer capture.
  if (sidebarOrder.drag?.handle.isConnected) {
    sidebarOrder.pendingTree = true;
    return;
  }
  sidebarOrder.pendingTree = false;
  const anchor = captureSidebarFocus();
  const allWs = getWorkspaces();
  const projects = orderedProjects();
  const projIds = new Set(projects.map(p => p.project_id));
  const blocks = [];

  blocks.push(projectTreeHeading(projects));
  projects.forEach(p => {
    const q = state.wsSearch.trim().toLowerCase();
    const children = allWs.filter(w => w.project_id === p.project_id && wsMatchesFilter(w, p.name));
    const pMatches = !q || String(p.name).toLowerCase().includes(q) || String(p.description || "").toLowerCase().includes(q);
    if (q && !pMatches && !children.length) return;
    if (sidebarOrder.arranging) { blocks.push(arrangeProjectRow(p,projects)); return; }
    const collapsed = !!projectFolds()[p.project_id];
    const delProjLabel = L("删除项目 " + p.name, "Delete project " + p.name);
    const newWsForProjLabel = L("在「" + p.name + "」下新建工作区", "New workspace in " + p.name);
    const childrenId = "proj-children-" + esc(p.project_id);
    blocks.push('<div class="proj-block" data-project-block="' + esc(p.project_id) + '">' +
      '<div class="proj-row proj-row-wrap">' +
        '<button type="button" class="proj-row-toggle" data-drag-project="' + esc(p.project_id) + '" data-project-toggle="' + esc(p.project_id) + '" aria-expanded="' + (!collapsed ? "true" : "false") + '" aria-controls="' + childrenId + '">' +
          '<span class="proj-caret" style="transform:rotate(' + (collapsed ? -90 : 0) + 'deg)">' + icon("chevron", 12) + "</span>" +
          '<span class="project-icon-slot" aria-hidden="true"></span>' +
          '<span class="proj-name" title="' + esc(p.name) + '">' + esc(p.name) + "</span>" +
        "</button>" +
        projectPinButton(p, false) +
        '<button type="button" class="proj-del-btn" data-del-project="' + esc(p.project_id) + '" title="' + esc(delProjLabel) + '" aria-label="' + esc(delProjLabel) + '">' + icon("trash", 12) + "</button>" +
        '<button type="button" class="proj-cfg-btn" data-project-config="' + esc(p.project_id) + '" title="' + esc(L("配置项目仓库模板", "Configure project repo template")) + '" aria-label="' + esc(L("配置项目「" + p.name + "」的仓库模板", "Configure repository template for project " + p.name)) + '">' + icon("sliders", 12) + "</button>" +
        '<button type="button" class="proj-new-ws-btn" data-project-new-task="' + esc(p.project_id) + '" title="' + esc(newWsForProjLabel) + '" aria-label="' + esc(newWsForProjLabel) + '">' + icon("plus", 13) + "</button>" +
      "</div>" +
      (collapsed ? "" : '<div class="proj-children" id="' + childrenId + '">' +
        (children.length ? children.map(w => renderWsTreeRow(w, p.default_ws_id)).join("") :
          '<div class="soft" style="font-size:12px;padding:4px 8px">' + (allWs.some(w => w.project_id === p.project_id) ? esc(t("noMatched")) : esc(L("暂无工作区", "No workspaces yet"))) + "</div>") +
      "</div>") +
    "</div>");
  });

  const standalone = sidebarOrder.arranging ? [] : allWs.filter(w => (!w.project_id || !projIds.has(w.project_id)) && wsMatchesFilter(w, ""));
  if (standalone.length || !projects.length) {
    blocks.push('<div class="tree-section-label" style="font-size:12px"><span>' + esc(t("standaloneTitle")) + '</span></div>');
  }
  if (standalone.length) {
    blocks.push(standalone.map(w => renderWsTreeRow(w, null)).join(""));
  } else if (!allWs.length && !projects.length) {
    blocks.push('<div class="empty-note" style="padding:14px 8px;font-size:12px">' + esc(t("noWorkspacesMini")) + "</div>");
  } else if (!standalone.length && !projects.length) {
    blocks.push('<div class="soft" style="padding:2px 8px 8px;font-size:12px">' + esc(t("noMatched")) + "</div>");
  }
  const pending = (state.status?.pending_deletions || []).map(b => {
    const label = b.status==="needs_review" ? L("需要核对", "Review required") :
      b.committed ? L("已提交，待清理", "Committed, cleanup pending") : L("尚未提交", "Not committed");
    const itemRow = item => {
      const issue=item.issue;
      const labels={pending:L("等待处理","Pending"),staged:L("已暂移","Staged"),restored:L("已还原","Restored"),
        cleaned:L("已清理","Cleaned"),pending_cleanup:L("待清理","Pending cleanup"),needs_review:L("需核对","Review")};
      const reasons={identity_changed:L("目录身份不一致","Directory replaced"),content_changed:L("内容已变化","Contents changed"),
        legacy_unverified:L("旧记录缺少内容摘要","Missing legacy digest"),database_write_failed:L("无法保存进度","Could not save progress"),
        filesystem_error:L("文件操作失败","File operation failed")};
      const where = !issue ? "" : '<p>'+esc((issue.stage==="restore"?L("还原","Restore"):L("清理","Cleanup"))+" · "+
        (reasons[issue.reason] || issue.reason))+'</p><code>'+esc(issue.original || "—")+'</code><br><code>'+esc(issue.quarantine || "—")+'</code>';
      return '<li>'+esc(item.ws_id+" · "+(labels[item.progress] || item.progress))+where+'</li>';
    };
    return '<details class="retention-group" style="font-size:12px;margin:0 12px"><summary>'+esc(b.name+" · "+label)+'</summary>'+
      '<p>'+esc(b.committed ? L("项目记录已移除。","Project records removed.") : L("项目记录仍保留。","Project records retained."))+'</p>'+
      '<code>'+esc(b.batch_id)+'</code><ul>'+b.items.map(itemRow).join("")+'</ul>'+
      '<p>'+esc(L("核对后用 afs repair 继续恢复。","Review the batch before running afs repair."))+'</p></details>';
  });
  const container = document.getElementById("sidebarTree");
  const markup = pending.join("") + blocks.join("");
  // Measuring storage often refreshes just the footer. Keep the same project
  // handles between hover and pointerdown, even before a drag has started.
  if (markup !== lastSidebarTreeMarkup || !container.firstElementChild) {
    container.innerHTML = markup;
    lastSidebarTreeMarkup = markup;
  }
  restoreSidebarFocus(anchor);
}

function projectForWorkspace(w) {
  if (!w || !w.project_id) return (state.contextResp && state.contextResp.project) || null;
  const found = getProjects().find(p => p.project_id === w.project_id);
  return found || (state.contextResp && state.contextResp.project && state.contextResp.project.project_id === w.project_id ? state.contextResp.project : null);
}

function renderWorkspaceShell() {
  const d = state.detailResp.detail;
  const w = d.workspace;
  const health = d.health || w.health || {};
  const proj = projectForWorkspace(w);
  const deliveries = sortedDeliveries();
  const historyCount = sortedDeliveries(true).length;
  const hasFrozen = deliveries.length > 0;
  const currentDelivery = (state.activeTab === "task" && deliveries.find(d => d.delivery_id === state.review?.source)) || deliveries[0];
  const primaryLabel = deliveryStage(currentDelivery)==="applied" ? L("查看交付","View delivery") : deliveryAction(currentDelivery);
  const st = wsPrimaryStatus(w, health);
  const repoCount = d.workspace_repos?.length || 0;
  const originPath = w.origin_path || (d.workspace_repos && d.workspace_repos[0] && d.workspace_repos[0].origin_path) || "";
  const sessionState = state.detailResp.managed
    ? L("托管会话运行中（通过 afs run 管理）", "Managed session active (via afs run)")
    : (wsHasExternalEdits(w, health) ? t("unmanaged") + " · " + t("externalEditShort") : t("unmanaged"));

  const infoRows = [
    ...(d.shortcut_path ? [[t("shortcutPathLabel"), '<div class="mono" style="margin-bottom:4px">' + esc(formatHomeDisplayPath(d.shortcut_path)) + '</div><button type="button" class="link-btn" data-copy-path="' + esc(d.shortcut_path) + '" aria-label="' + esc(t("copyShortcutPath")) + '" title="' + esc(d.shortcut_path) + '">' + icon("copy", 11) + " " + esc(t("copyPath")) + "</button>"]] : []),
    [L("工作区编号", "Workspace ID"), '<span class="mono">' + esc(w.ws_id) + '</span>'],
    [L("所属项目", "Project"), esc(proj ? proj.name : L("独立工作区（无项目）", "Standalone (no project)"))],
    [L("代码仓库数", "Repositories"), String(repoCount)],
    [L("来源位置", "Source Folder"), originPath ? ('<div class="mono" style="margin-bottom:4px">' + esc(originPath) + '</div><button type="button" class="link-btn" data-copy-path="' + esc(originPath) + '" aria-label="' + esc(L("复制源路径", "Copy source path")) + '">' + icon("copy", 11) + " " + esc(t("copyPath")) + "</button>") : "—"],
    [L("运行方式", "Session Mode"), esc(sessionState)],
    [L("目录位置", "Workspace Folder"), '<div class="mono" style="margin-bottom:4px">' + esc(d.paths.root) + '</div><button type="button" class="link-btn" data-copy-path="' + esc(d.paths.root) + '" aria-label="' + esc(L("复制工作目录路径", "Copy workspace folder path")) + '">' + icon("copy", 11) + " " + esc(t("copyPath")) + "</button>"],
    [w.base_commit ? L("起始版本", "Base Commit") : "", w.base_commit ? '<span class="mono">' + esc(w.base_commit) + "</span>" : ""].filter(Boolean)
  ].filter(r => r.length === 2);

  const infoPopover = state.wsInfoOpen
    ? '<div class="ws-info-popover" id="wsInfoPopover" role="region" aria-label="' + esc(t("wsInfoAria")) + '">' +
        '<div style="display:flex;align-items:center;justify-content:space-between;margin-bottom:6px">' +
          '<strong style="font-size:13.5px">' + esc(t("wsInfoAria")) + "</strong>" +
          '<button type="button" class="icon-btn" style="width:28px;height:28px" data-action="toggle-ws-info" title="' + esc(t("closeDialog")) + '" aria-label="' + esc(t("closeDialog")) + '">' + icon("close", 13) + "</button>" +
        "</div>" +
        infoRows.map(r => '<div class="info-row"><span class="info-k">' + esc(r[0]) + '</span><span class="info-v">' + r[1] + "</span></div>").join("") +
      "</div>"
    : "";

  const mainTabs = ["task", "code", "docs", "inputs", "deliveries", "history", "space"];
  const wsId = w.ws_id;
  const tabHref = tb => "#/ws/" + encodeURIComponent(wsId) + "/" + encodeURIComponent(tb);
  const freezeDisabled = w.state !== "active";
  const isDehydrated = w.state === "dehydrated";

  const head = '<div class="ws-topbar"><div class="ws-topbar-inner">' +
    '<div class="ws-title-row">' +
      '<div class="ws-title-left">' +
        '<button type="button" class="icon-btn mobile-nav-btn" data-action="toggle-drawer" aria-label="' + esc(t("openNavDrawer")) + '" aria-expanded="' + (state.drawerOpen ? "true" : "false") + '">' + icon("menu", 16) + "</button>" +
        (proj ? '<span class="project-crumb">' + esc(proj.name) + ' <span>/</span></span>' : "") +
        '<h1 class="ws-title" tabindex="-1" title="' + esc(w.name || "") + '">' + esc(w.name || L("未命名工作区", "Untitled")) + "</h1>" +
        '<span class="workspace-mode">' + esc(state.detailResp.managed ? L("托管中","Managed") :
          (st.key === "active" ? w.ws_id : st.label)) + '</span>' +
        '<div class="ws-popover-wrap">' +
          '<button type="button" class="icon-btn" style="width:28px;height:28px" data-action="toggle-ws-info" aria-label="' + esc(t("wsInfoAria")) + '" title="' + esc(t("wsInfoAria")) + '" aria-expanded="' + (state.wsInfoOpen ? "true" : "false") + '"' + (state.wsInfoOpen ? ' aria-controls="wsInfoPopover"' : "") + '>' + icon("info", 16) + "</button>" +
          infoPopover +
        "</div>" +
      "</div>" +
      '<div class="ws-actions">' +
        '<button type="button" class="btn" data-open-action="finder" data-path="' + esc(d.paths.root) + '" title="' + esc(t("openInFinder")) + '" aria-label="' + esc(t("openInFinder")) + '">' + icon("folder", 14) + "<span>" + esc(t("openInFinder")) + "</span></button>" +
        '<button type="button" class="btn" data-action="open-launch-agent" ' + (isDehydrated || state.detailResp.managed ? 'disabled aria-disabled="true"' : "") + ' title="' + esc(t("launchAgentTitle")) + '">' + icon("terminal", 13) + " <span>" + esc(t("launchAgentBtn")) + "</span></button>" +
        (state.activeTab !== "deliveries" ? '<button type="button" class="btn" data-action="open-latest-apply" ' + (hasFrozen ? "" : 'disabled aria-disabled="true"') + ' title="' + esc(hasFrozen ? primaryLabel : t("noFrozenDeliveriesDisabledHint")) + '">' + icon("arrowRight", 13) + "<span>" + esc(primaryLabel) + "</span></button>" : "") +
        '<button type="button" class="btn btn-primary" data-action="open-create-delivery" ' + (freezeDisabled ? "disabled" : "") + '>' + icon("lock", 13) + "<span>" + esc(t("freezeDeliveryBtn")) + "</span></button>" +
      "</div>" +
    "</div>" +
    '<nav class="tabs-row" aria-label="' + esc(L("工作区视图", "Workspace views")) + '">' +
      '<div class="tabs-primary">' +
        mainTabs.map((tb, idx) => {
          let countHtml = "";
          if (tb === "deliveries" && historyCount) countHtml = '<span class="count-pill">' + historyCount + "</span>";
          const tabTitle = t(TAB_LABEL_KEYS[tb]) + " (" + (idx + 1) + ")";
          return '<a data-tab="' + tb + '" href="' + tabHref(tb) + '"' + (state.activeTab === tb ? ' aria-current="page"' : "") + ' title="' + esc(tabTitle) + '" class="' + (state.activeTab === tb ? "active" : "") + '">' + icon(TAB_ICONS[tb],14) + "<span>" + esc(t(TAB_LABEL_KEYS[tb])) + "</span>" + countHtml + "</a>";
        }).join("") +
      "</div>" +
    "</nav>" +
  "</div></div>";

  let body = "";
  if (state.activeTab === "task") body = renderCurrentTaskTab();
  else if (state.activeTab === "code") body = renderCodeViewTab();
  else if (state.activeTab === "docs") body = renderDocsViewTab();
  else if (state.activeTab === "inputs") body = renderInputsTab();
  else if (state.activeTab === "deliveries") body = renderDeliveriesWorkbenchTab();
  else if (state.activeTab === "history") body = renderHistoryTab();
  else if (state.activeTab === "space") body = renderSpaceAdminTab();

  return head + body;
}
