function codeApiBase() {
  const cv = state.codeView;
  if (cv.sourceKind === "delivery" && cv.sourceDeliveryId) {
    return "/api/deliveries/" + encodeURIComponent(cv.sourceDeliveryId) + "/code-view";
  }
  return "/api/workspaces/" + encodeURIComponent(state.selectedWsId) + "/code-view";
}

// The live tree and the file reader must use the very same comparison.
function codeCompareParam(cv) {
  if (cv.sourceKind === "delivery") return "";
  const mode = ["since_delivery","uncommitted"].includes(cv.filterMode) ? cv.filterMode : "cumulative";
  return "&compare=" + mode;
}

function codeComparisonTitle(cv) {
  if (cv.filterMode === "since_delivery") return L("最近定稿", "Latest freeze");
  if (cv.filterMode === "uncommitted") return L("当前提交 HEAD", "Current commit (HEAD)");
  return L("初始基线", "Initial baseline");
}

function codeFilterControl(cv, tree, isDelivery, stats) {
  const n = tree ? tree.unfiltered_files ?? tree.total_files : "…";
  const counts = {all:n, ...stats};
  if (isDelivery) counts.changed = tree?.changed_files ?? "…";
  else if (tree && cv.filterMode !== "all") counts[cv.filterMode] = tree.changed_files;
  const modes = isDelivery ? ["all","changed"] : ["all","changed","uncommitted","since_delivery"];
  return '<div class="filter-seg code-scopes" role="group" aria-label="' + esc(L("代码对比范围", "Code comparison")) + '">' +
    modes.map(mode => {
      const active = cv.filterMode === mode;
      const disabled = counts[mode] === null;
      const label = isDelivery && mode === "changed" ? L("定稿改动", "Frozen changes") : scopeLabel(mode);
      const title = isDelivery || mode === "all" ? label : scopeHint(mode, stats);
      const count = disabled ? "—" : counts[mode];
      return `<button type="button" data-code-filter="${mode}" aria-pressed="${active}" class="${active?"active":""}" title="${esc(title)}" ${disabled?"disabled":""}>${esc(label)} <span>${esc(String(count))}</span></button>`;
    }).join("") + '</div>';
}

function codeEmptyHint(cv) {
  if (cv.sourceKind === "delivery" || cv.filterMode === "all") return t("codeEmptyTitle");
  if (cv.filterMode === "uncommitted") return L("没有未提交改动", "No uncommitted changes");
  if (cv.filterMode === "since_delivery") {
    const stats = repoScopeStats(state.detailResp?.repo_changes || []);
    return stats.since_delivery === null ? scopeHint("since_delivery",stats) : L("定稿后没有新改动", "No changes since the latest freeze");
  }
  return L("与初始基线一致", "Matches the initial baseline");
}

function resetCodeViewState(preserveSource) {
  const sk = preserveSource ? state.codeView.sourceKind : "live";
  const sd = preserveSource ? state.codeView.sourceDeliveryId : "";
  state.codeView = {
    sourceKind: sk, sourceDeliveryId: sd, tree: null, loading: false, error: null,
    filterMode: "all", search: "", selectedPath: null, focusedPath: null, file: null, fileLoading: false, fileError: null,
    mode: "final", collapsed: {}, collapsedInited: false, materializing: false, lastMaterialized: null, loadedKey: null
  };
}

function initTreeCollapsedState(tree) {
  const dirs = {};
  (tree.entries || []).forEach(e => {
    const parts = e.path.split("/");
    parts.pop();
    let prefix = "";
    parts.forEach((seg, i) => {
      prefix = prefix ? prefix + "/" + seg : seg;
      if (!dirs[prefix]) dirs[prefix] = { hasChanged: false, depth: i };
      if (e.change_status) dirs[prefix].hasChanged = true;
    });
  });
  Object.keys(dirs).forEach(path => {
    state.codeView.collapsed[path] = (dirs[path].depth >= 1 && !dirs[path].hasChanged);
  });
}

async function ensureCodeTreeLoaded(force) {
  const cv = state.codeView;
  if (!state.detailResp) return;
  if (cv.sourceKind === "delivery" && !cv.sourceDeliveryId) {
    const ds = sortedDeliveries();
    if (ds.length) cv.sourceDeliveryId = ds[0].delivery_id;
  }
  const sourceKey = cv.sourceKind === "delivery" ? "delivery:" + cv.sourceDeliveryId : "live";
  const key = state.selectedWsId + ":" + sourceKey + ":" + cv.filterMode;
  force = !!force || !!cv.stale;
  if (!force && cv.loading && cv.loadingKey === key) return;
  cv.stale=false;
  if (cv.tree && cv.loadedKey === key && !force && !cv.loading) return;
  if (cv.loadedKey !== key) {
    cv.tree = null;
    cv.file = null;
    cv.fileLoading = false;
    cv.fileError = null;
    cv.collapsed = {};
    cv.collapsedInited = false;
    state._codeFileReqSeq = (state._codeFileReqSeq || 0) + 1;
  }
  cv.loadingKey = key;
  cv.loading = true;
  cv.error = null;
  const seq = (state._codeReqSeq = (state._codeReqSeq || 0) + 1);
  refreshCurrentView();
  try {
    const changedOnly = cv.filterMode === "all" ? "0" : "1";
    const tree = await apiFetch(codeApiBase() + "/tree?changed_only=" + changedOnly + codeCompareParam(cv));
    if (seq !== state._codeReqSeq || state.codeView !== cv) return;
    cv.tree = tree;
    cv.loadedKey = key;
    if (!cv.collapsedInited) {
      initTreeCollapsedState(tree);
      cv.collapsedInited = true;
    }
    const query = cv.search.trim().toLowerCase();
    const visible = query ? tree.entries.filter(e => e.path.toLowerCase().includes(query)) : tree.entries;
    const stillThere = cv.selectedPath && visible.some(e => e.path === cv.selectedPath);
    if (stillThere && (force || !cv.file)) {
      await selectCodeFile(cv.selectedPath);
    } else if (!stillThere) {
      const firstChanged = visible.find(e => e.change_status);
      const target = firstChanged || visible[0];
      if (target) {
        await selectCodeFile(target.path);
        return;
      } else {
        cv.selectedPath = null;
        cv.file = null;
      }
    }
  } catch (err) {
    if (seq !== state._codeReqSeq || state.codeView !== cv) return;
    cv.error = err;
  } finally {
    if (seq === state._codeReqSeq && state.codeView === cv) {
      cv.loading = false;
      cv.loadingKey = null;
    }
  }
  refreshCurrentView();
}

async function selectCodeFile(path) {
  const cv = state.codeView;
  cv.selectedPath = path;
  cv.focusedPath = path;
  cv.fileLoading = true;
  cv.fileError = null;
  cv.file = null;
  const reqBase = codeApiBase();
  const seq = (state._codeFileReqSeq = (state._codeFileReqSeq || 0) + 1);
  refreshCurrentView();
  try {
    const file = await apiFetch(reqBase + "/file?path=" + encodeURIComponent(path) + codeCompareParam(cv));
    if (seq !== state._codeFileReqSeq || state.codeView !== cv || cv.selectedPath !== path || reqBase !== codeApiBase()) return;
    cv.file = file;
    if (cv.mode === "diff" && !hasCodeDiff(file)) cv.mode = "final";
  } catch (err) {
    if (seq !== state._codeFileReqSeq || state.codeView !== cv || cv.selectedPath !== path) return;
    cv.fileError = err;
  } finally {
    if (seq === state._codeFileReqSeq && state.codeView === cv) cv.fileLoading = false;
  }
  refreshCurrentView();
}

function hasCodeDiff(file) {
  if (!file) return false;
  return (file.diff_hunks && file.diff_hunks.length > 0) || !!file.change_status;
}

function buildCodeTreeModel(entries) {
  const root = { name: "", path: "", type: "dir", children: new Map() };
  (entries || []).slice().sort((a, b) => a.path.localeCompare(b.path)).forEach(entry => {
    const parts = entry.path.split("/");
    let node = root, curPath = "";
    parts.forEach((part, idx) => {
      curPath = curPath ? curPath + "/" + part : part;
      if (idx === parts.length - 1) {
        node.children.set(part, { name: part, path: entry.path, type: "file", entry });
      } else {
        if (!node.children.has(part)) node.children.set(part, { name: part, path: curPath, type: "dir", children: new Map() });
        node = node.children.get(part);
      }
    });
  });
  return root;
}

function findFirstVisibleTreePath(node) {
  const items = Array.from(node.children.values()).sort((a, b) => {
    if (a.type !== b.type) return a.type === "dir" ? -1 : 1;
    return a.name.localeCompare(b.name);
  });
  return items.length ? items[0].path : null;
}

function isTreePathVisible(root, targetPath, collapsedMap, searchActive) {
  if (!targetPath) return false;
  const parts = targetPath.split("/");
  let cur = root;
  for (let i = 0; i < parts.length; i++) {
    const nextPath = parts.slice(0, i + 1).join("/");
    const child = cur.children && cur.children.get(parts[i]);
    if (!child) return false;
    if (i < parts.length - 1) {
      if (!searchActive && collapsedMap[nextPath]) return false;
      cur = child;
    }
  }
  return true;
}

function renderCodeTreeNodes(node, depth, collapsedMap, searchActive, _ctx) {
  if (!_ctx) {
    const want = state.codeView.focusedPath || state.codeView.selectedPath;
    const firstPath = findFirstVisibleTreePath(node);
    _ctx = { focusPath: isTreePathVisible(node, want, collapsedMap, searchActive) ? want : firstPath };
  }
  const items = Array.from(node.children.values()).sort((a, b) => {
    if (a.type !== b.type) return a.type === "dir" ? -1 : 1;
    return a.name.localeCompare(b.name);
  });
  let html = "";
  const statusLabels = {
    M: L("修改", "Modified"),
    A: L("新增", "Added"),
    D: L("删除", "Deleted"),
    R: L("重命名", "Renamed"),
    C: L("复制", "Copied"),
    U: L("未跟踪", "Untracked")
  };
  items.forEach(item => {
    if (item.type === "dir") {
      const collapsed = !searchActive && !!collapsedMap[item.path];
      const isTabStop = item.path === _ctx.focusPath;
      html += '<button type="button" class="tree-item" role="treeitem" tabindex="' + (isTabStop ? "0" : "-1") + '" aria-expanded="' + (!collapsed ? "true" : "false") + '" data-tree-dir="' + esc(item.path) + '" style="padding-left:' + (8 + depth * 12) + 'px">' +
        '<span class="tree-caret" style="transform:rotate(' + (collapsed ? -90 : 0) + 'deg)">' + icon("chevron", 11) + "</span>" +
        '<span class="tree-dir-icon">' + icon("folder", 14) + "</span>" +
        '<span class="tree-name">' + esc(item.name) + "</span></button>";
      if (!collapsed) html += renderCodeTreeNodes(item, depth + 1, collapsedMap, searchActive, _ctx);
    } else {
      const e = item.entry;
      const st = e.change_status ? e.change_status.charAt(0).toUpperCase() : "";
      const active = state.codeView.selectedPath === e.path;
      const stLabel = st ? (statusLabels[st] || st) : "";
      const isTabStop = item.path === _ctx.focusPath;
      html += '<button type="button" class="tree-item' + (active ? " active" : "") + '" role="treeitem" tabindex="' + (isTabStop ? "0" : "-1") + '" aria-selected="' + (active ? "true" : "false") + '" data-code-file="' + esc(e.path) + '" style="padding-left:' + (20 + depth * 12) + 'px" title="' + esc(e.path) + (stLabel ? " · " + esc(stLabel) : "") + '">' +
        '<span style="color:var(--muted);display:inline-flex">' + icon("file", 13) + "</span>" +
        '<span class="tree-name">' + esc(item.name) + "</span>" +
        (st ? '<span class="tree-status ts-' + esc(st) + '" title="' + esc(stLabel) + '" aria-label="' + esc(stLabel) + '">' + esc(st) + "</span>" : "") +
      "</button>";
    }
  });
  return html;
}

function renderCodeReaderInner() {
  const cv = state.codeView;
  const file = cv.file;
  const isDelivery = cv.sourceKind === "delivery";
  if (cv.fileLoading) return '<div class="empty-note" style="padding-top:110px">' + esc(L("正在加载文件内容…", "Loading file…")) + "</div>";
  if (cv.error) return '<div style="padding:16px"><div class="alert alert-amber" role="status">' + icon("info", 15) + '<div class="alert-body">' + esc(L("代码目录加载失败，请先点击左侧「重新加载」", "Code tree failed to load — click Reload on the left to retry.")) + "</div></div></div>";
  if (cv.fileError) return '<div style="padding:16px">' + renderInlineError(cv.fileError, L("加载文件内容失败", "Failed to load file"), "retry-code-file") + "</div>";
  if (!file) {
    if (cv.loading) return '<div class="empty-note" role="status">' + esc(L("正在读取…","Loading…")) + '</div>';
    if (cv.filterMode !== "all" && !cv.tree?.entries.length) {
      return '<div class="empty-note code-empty" role="status">' + icon("checkCircle",28) + '<div>' + esc(codeEmptyHint(cv)) + '</div></div>';
    }
    return '<div class="empty-note" style="padding:90px 24px">' + icon("code", 34) +
      '<div style="font-weight:600;color:var(--text);font-size:13.5px;margin:12px 0 6px">' + esc(t("codeEmptyTitle")) + '</div><div>' + esc(t("codeEmptyDesc")) + "</div></div>";
  }
  const canDiff = hasCodeDiff(file);
  const viewMode = cv.mode === "diff" && canDiff ? "diff" : "final";
  const crumbs = String(file.path || "").split("/").map(esc).join(" <span class='soft'>/</span> ");
  const canOpenLocal = !isDelivery && file.abs_path && !String(file.abs_path).startsWith("delivery://");

  const head = '<div class="code-reader-head">' +
    '<div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap">' +
      '<div class="code-breadcrumb">' + crumbs + "</div>" +
      '<div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">' +
        (canDiff ? '<div class="filter-seg" style="width:180px">' +
          '<button type="button" data-code-mode="final" aria-pressed="' + (viewMode === "final" ? "true" : "false") + '" class="' + (viewMode === "final" ? "active" : "") + '">' + esc(t("codeFinalMode")) + "</button>" +
          '<button type="button" data-code-mode="diff" aria-pressed="' + (viewMode === "diff" ? "true" : "false") + '" class="' + (viewMode === "diff" ? "active" : "") + '">' + esc(t("codeDiffMode")) + "</button>" +
        "</div>" : "") +
        '<button class="btn btn-sm" data-copy-text="' + esc(file.content || "") + '">' + icon("copy", 13) + "<span>" + esc(t("copyCodeBtn")) + "</span></button>" +
        (canOpenLocal ? '<button class="btn btn-sm" data-open-action="open" data-path="' + esc(file.abs_path) + '">' + icon("open", 13) + "<span>" + esc(L("编辑器打开", "Open in Editor")) + "</span></button>" : "") +
      "</div>" +
    "</div>" +
    '<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;font-size:11.5px;color:var(--muted)">' +
      '<span class="pill ' + (isDelivery ? "pill-green" : "pill-blue") + '">' + icon(isDelivery ? "lock" : "zap", 11) + " " +
        esc(isDelivery ? L("已定稿交付代码（不可变）", "Finalized delivery code") : L("当前工作区代码", "Current workspace code")) + "</span>" +
      (file.change_status ? '<span class="tree-status ts-' + esc(file.change_status.charAt(0)) + '">' + esc(file.change_status.charAt(0)) + "</span>" : "") +
      '<span class="pill">' + esc(file.language || "text") + "</span>" +
      '<span class="num">' + (file.line_count || 0) + " " + esc(L("行", "lines")) + " · " + fmtBytes(file.size_bytes) + "</span>" +
      (file.added_lines || file.removed_lines ? '<span class="mono num"><span style="color:var(--green)">+' + file.added_lines + '</span> <span style="color:var(--red)">−' + file.removed_lines + "</span></span>" : "") +
    "</div>" +
  "</div>";

  let body = "";
  if (viewMode === "diff") {
    body = '<div style="background:var(--surface)">' + renderSideBySideDiff(file.diff_hunks, codeComparisonTitle(cv), isDelivery ? L("定稿版本", "Finalized") : L("当前工作区", "Current workspace")) + "</div>";
  } else if (file.is_binary || file.content === null || file.content === undefined) {
    body = '<div class="empty-note" style="padding-top:90px">' + icon("file", 30) + "<div>" + esc(t("codeBinaryNote")) + "</div></div>";
  } else {
    body = (file.truncated ? '<div class="alert alert-amber" style="margin:10px 12px">' + icon("info", 14) + '<div class="alert-body">' + esc(t("codeTruncatedNote")) + "</div></div>" : "") +
      renderHighlightedCode(file.content, file.language, file.path);
  }
  return head + '<div class="code-reader-body">' + body + "</div>";
}

function renderCodeViewTab() {
  const cv = state.codeView;
  const deliveries = sortedDeliveries(true);
  if (cv.sourceKind === "delivery" && !cv.sourceDeliveryId && deliveries.length) cv.sourceDeliveryId = deliveries[0].delivery_id;
  const isDelivery = cv.sourceKind === "delivery";
  const tree = cv.tree;
  const stats = repoScopeStats(state.detailResp.repo_changes || []);

  const sourceOpts = ['<option value="live"' + (!isDelivery ? " selected" : "") + ">" + esc(t("codeSourceLive")) + "</option>"].concat(
    deliveries.map(dv => {
      const val = "delivery:" + dv.delivery_id;
      return '<option value="' + esc(val) + '"' + (isDelivery && cv.sourceDeliveryId === dv.delivery_id ? " selected" : "") + ">" +
        esc(t("codeSourceDelivery", { title: dv.title || L("已定稿交付", "Final Delivery") }) + " · " + stageName(deliveryStage(dv))) + "</option>";
    })
  ).join("");

  const matDisabled = cv.materializing || (!isDelivery && state.detailResp.detail.workspace.state !== "active");

  const basis = isDelivery ? L("初始基线 → 所选定稿","Initial baseline → Selected freeze") :
    codeComparisonTitle(cv) + L(" → 当前工作区", " → Working tree");
  const hint = !isDelivery && (stats.unavailable || stats.since_delivery === null || (stats.partial && cv.filterMode === "since_delivery")) ?
    '<span class="scope-note">' + esc(scopeHint("since_delivery",stats)) + '</span>' : "";
  const merged = !isDelivery && stats.merged ? '<span class="repo-signal merged">' + icon("checkCircle",14) + esc(L("已合入 main","Merged into main")) + '</span>' : "";
  const toolbar = `<div class="card code-toolbar live-code-tools">
    <div class="code-source-group">
      <label class="muted" for="codeSourceSelect">${icon(isDelivery?"lock":"code",14)} ${esc(t("codeSourceLabel"))}</label>
      <select class="input code-source-select" id="codeSourceSelect" aria-label="${esc(t("codeSourceLabel"))}">${sourceOpts}</select>
      <span class="scope-note code-basis">${esc(basis)}</span>${merged}${hint}
      <button class="btn" data-action="materialize-code" ${matDisabled?"disabled":""}>${icon("folder",14)}<span>${esc(cv.materializing?t("materializingCode"):t("materializeCodeBtn"))}</span></button>
    </div>
    <div class="code-filter-group">
      ${codeFilterControl(cv,tree,isDelivery,stats)}
      <div class="search-box">${icon("search",14)}
        <input type="search" id="codeSearchInput" aria-label="${esc(L("搜索代码文件名","Filter code files"))}" placeholder="${esc(t("codeSearchPh"))}" value="${esc(cv.search)}">
      </div>
    </div>
  </div>`;

  const legendHtml = '<div class="code-legend" style="padding:2px 6px 8px;border-bottom:1px solid var(--border);margin-bottom:4px">' +
    '<span class="code-legend-item"><span class="tree-status ts-M">M</span><span>' + esc(L("修改", "Modified")) + "</span></span>" +
    '<span class="code-legend-item"><span class="tree-status ts-A">A</span><span>' + esc(L("新增", "Added")) + "</span></span>" +
    '<span class="code-legend-item"><span class="tree-status ts-D">D</span><span>' + esc(L("删除", "Deleted")) + "</span></span>" +
  "</div>";
  let leftHtml = '<div class="tree-pane" id="codeTreePane">';
  leftHtml += legendHtml;
  leftHtml += '<div id="codeTreeList" role="tree" aria-label="' + esc(L("代码文件目录", "Code file tree")) + '">';
  if (cv.loading && !tree) {
    leftHtml += '<div class="empty-note">' + esc(L("正在扫描代码文件…", "Scanning code files…")) + "</div>";
  } else if (cv.error) {
    leftHtml += renderInlineError(cv.error, L("加载代码目录失败", "Failed to load code tree"), "retry-code-tree");
  } else if (tree && tree.entries.length) {
    const q = cv.search.trim().toLowerCase();
    const filtered = q ? tree.entries.filter(e => e.path.toLowerCase().includes(q)) : tree.entries;
    leftHtml += filtered.length ? renderCodeTreeNodes(buildCodeTreeModel(filtered), 0, cv.collapsed, q.length > 0)
      : '<div class="empty-note">' + esc(t("codeEmptyTitle")) + "</div>";
  } else {
    leftHtml += '<div class="empty-note">' + esc(codeEmptyHint(cv)) + "</div>";
  }
  leftHtml += "</div>";
  leftHtml += "</div>";

  return '<div class="page-body file-browser">' + toolbar +
    (cv.lastMaterialized ? '<div class="alert alert-green" style="margin-bottom:14px">' + icon("checkCircle", 16) +
      '<div class="alert-body"><div><strong>' + esc(L("已在 Finder 打开只读副本", "Read-only copy opened in Finder")) + '</strong></div><div class="mono muted" style="font-size:12px;margin-top:2px;overflow-wrap:anywhere">' + esc(cv.lastMaterialized.path) + '</div><div style="margin-top:8px"><button class="btn btn-sm" data-open-action="finder" data-path="' + esc(cv.lastMaterialized.path) + '">' + icon("folder", 12) + "<span>" + esc(L("再次在 Finder 打开", "Open in Finder Again")) + "</span></button></div></div></div>" : "") +
    '<div class="code-split">' + leftHtml + splitter() + '<div class="code-reader">' + renderCodeReaderInner() + "</div></div></div>";
}

const DOCS_ROOTS = ["docs", "scratch", "root"];
const FOLDER_VIEW_KEYS = ["docsView", "inputsView", "artifactsView"];

function folderViewConfig(viewKey) {
  const map = {
    docsView: {
      prefix: "docs", paneId: "docsTreePane", listId: "docsTreeList", searchId: "docsSearchInput", readerId: "docsReader",
      allowedRoots: DOCS_ROOTS, retryTreeAction: "retry-docs-tree", retryFileAction: "retry-docs-file", promote: false, inputs: false
    },
    inputsView: {
      prefix: "inputs", paneId: "inputsTreePane", listId: "inputsTreeList", searchId: "inputsSearchInput", readerId: "inputsReader",
      allowedRoots: ["inputs"], retryTreeAction: "retry-inputs-tree", retryFileAction: "retry-inputs-file", promote: false, inputs: true
    },
    artifactsView: {
      prefix: "artifacts", paneId: "artifactsTreePane", listId: "artifactsTreeList", searchId: "artifactsSearchInput", readerId: "artifactsReader",
      allowedRoots: ["artifacts"], retryTreeAction: "retry-artifacts-tree", retryFileAction: "retry-artifacts-file", promote: true, inputs: false
    }
  };
  return map[viewKey] || map.docsView;
}

function docsRootMeta(rootKey) {
  const map = {
    docs: { label: L("docs/ 正式文档", "docs/ Official Docs"), crumb: "docs", hint: L("沉淀后的正式知识库与设计文档，保留在工作区内。", "Curated knowledge base and design docs promoted into formal documentation.") },
    inputs: { label: L("inputs/ 素材", "inputs/ Inputs"), crumb: "inputs", hint: L("任何参考资料、贴图、压缩包或数据文件都可放入素材区。", "Reference assets, textures, archives, or any raw files can live here.") },
    artifacts: { label: L("artifacts/ 交付草稿", "artifacts/ Deliverables"), crumb: "artifacts", hint: L("Agent 生成或待验收的产物草稿；验收后可一键沉淀到正式 docs/。", "Generated deliverables awaiting review — promote accepted items into docs/.") },
    scratch: { label: L("scratch/ 过程草稿", "scratch/ Scratch"), crumb: "scratch", hint: L("临时笔记、实验记录与过程草稿，不纳入正式交付。", "Temporary notes, experiments and working drafts (not formal deliveries).") },
    root: { label: L("根目录说明", "Root Guides"), crumb: "root", hint: L("查看 AGENTS.md（协作规则）、STATUS.md（任务简报）与 INDEX.md（索引）。", "Read AGENTS.md, STATUS.md and INDEX.md.") }
  };
  return map[rootKey] || map.docs;
}

function formatBreadcrumbHtml(rootDisplay, relPath) {
  const cleanRoot = String(rootDisplay || "").replace(/\/+$/, "").trim();
  const relParts = String(relPath || "").split("/").map(s => s.trim()).filter(Boolean);
  const segs = [cleanRoot].concat(relParts).filter(Boolean).map(s => esc(s));
  return segs.join(' <span class="soft">/</span> ');
}

function rawWorkspaceFileUrl(wsId, root, relPath) {
  return "/api/workspaces/" + encodeURIComponent(wsId) + "/files/raw?root=" +
    encodeURIComponent(root) + "&path=" + encodeURIComponent(relPath) + (state.token ? "&token=" + encodeURIComponent(state.token) : "");
}

function resolveDocsRelativePath(baseRelPath, rawRelUrl) {
  let u = String(rawRelUrl || "").trim();
  try { u = decodeURIComponent(u); } catch (_) {}
  u = u.split("#")[0].split("?")[0].replace(/\\/g, "/");
  if (!u || u.startsWith("/") || u.startsWith("file:") || /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(u)) return null;
  const baseParts = String(baseRelPath || "").split("/").slice(0, -1);
  const stack = baseParts.filter(Boolean);
  u.split("/").forEach(seg => {
    if (!seg || seg === ".") return;
    if (seg === "..") { if (stack.length) stack.pop(); }
    else stack.push(seg);
  });
  return stack.join("/");
}

async function ensureFolderTreeLoaded(viewKey, force) {
  if (viewKey === "inputsView" && assetView(false) && !state.inputsView.local) {
    if (force) state.inputsView.loadedKey = null;
    return;
  }
  const cfg = folderViewConfig(viewKey);
  const dv = state[viewKey];
  if (!dv || !state.selectedWsId || !state.detailResp) return;
  if (cfg.allowedRoots.indexOf(dv.root) === -1) dv.root = cfg.allowedRoots[0];
  const wsId = state.selectedWsId;
  const root = dv.root;
  const key = wsId + ":" + root;
  force = !!force || !!dv.stale;
  if (!force && dv.loading && dv._loadingKey === key) return;
  dv.stale=false;
  if (!force && dv.tree && dv.loadedKey === key) return;
  if (dv.loadedKey !== key) {
    dv.tree = null;
    dv.selectedPath = null;
    dv.file = null;
  }
  dv.loading = true;
  dv.error = null;
  dv._loadingKey = key;
  const seqKey = "_" + viewKey + "TreeSeq";
  const seq = (state[seqKey] = (state[seqKey] || 0) + 1);
  refreshCurrentView();
  try {
    const tree = await apiFetch("/api/workspaces/" + encodeURIComponent(wsId) + "/files/tree?root=" + encodeURIComponent(root));
    if (seq !== state[seqKey] || state[viewKey] !== dv) return;
    dv.tree = tree;
    dv.loadedKey = key;
    const files = tree.files || [];
    const stillExists = dv.selectedPath && files.some(f => f.rel_path === dv.selectedPath);
    if (stillExists && (force || !dv.file)) {
      await selectFolderFile(viewKey, dv.selectedPath, true);
    } else if (!stillExists) {
      dv.fileError = null;
      const readable = files.find(f => f.kind === "markdown") || files.find(f => f.kind !== "binary") || files[0];
      if (readable) {
        dv.selectedPath = readable.rel_path;
        dv.focusedPath = readable.rel_path;
        await selectFolderFile(viewKey, readable.rel_path);
        return;
      } else {
        dv.selectedPath = null;
        dv.focusedPath = null;
        dv.file = null;
      }
    }
  } catch (err) {
    if (seq !== state[seqKey] || state[viewKey] !== dv) return;
    dv.error = err;
    dv.tree=null;
    dv.file=null;
  } finally {
    if (seq === state[seqKey] && state[viewKey] === dv) {
      dv.loading = false;
      dv._loadingKey = null;
    }
  }
  refreshCurrentView();
  restoreFolderTreeScroll(viewKey);
}

function ensureDocsTreeLoaded(force) { return ensureFolderTreeLoaded("docsView", force); }

async function selectFolderFile(viewKey, relPath, keepMode=false) {
  const dv = state[viewKey];
  if (!dv || !relPath || !state.selectedWsId) return;
  const wsId = state.selectedWsId;
  const root = dv.root;
  dv.selectedPath = relPath;
  dv.focusedPath = relPath;
  dv.fileLoading = true;
  dv.fileError = null;
  dv.file = null;
  if (!keepMode) dv.viewMode = "rendered";
  const seqKey = "_" + viewKey + "FileSeq";
  const seq = (state[seqKey] = (state[seqKey] || 0) + 1);
  refreshCurrentView();
  try {
    const file = await apiFetch("/api/workspaces/" + encodeURIComponent(wsId) + "/files/content?root=" + encodeURIComponent(root) + "&path=" + encodeURIComponent(relPath));
    if (seq !== state[seqKey] || state[viewKey] !== dv || dv.root !== root || dv.selectedPath !== relPath) return;
    dv.file = file;
  } catch (err) {
    if (seq !== state[seqKey] || state[viewKey] !== dv || dv.root !== root || dv.selectedPath !== relPath) return;
    dv.fileError = err;
  } finally {
    if (seq === state[seqKey] && state[viewKey] === dv) dv.fileLoading = false;
  }
  refreshCurrentView();
}

function selectDocsFile(relPath) { return selectFolderFile("docsView", relPath); }

function saveFolderTreeScroll() {
  FOLDER_VIEW_KEYS.forEach(vk => {
    const pane = document.getElementById(folderViewConfig(vk).paneId);
    if (pane && state[vk]) state[vk].scrollTop = pane.scrollTop;
  });
}
function restoreFolderTreeScroll(onlyViewKey) {
  FOLDER_VIEW_KEYS.forEach(vk => {
    if (onlyViewKey && vk !== onlyViewKey) return;
    const pane = document.getElementById(folderViewConfig(vk).paneId);
    if (pane && state[vk] && typeof state[vk].scrollTop === "number") pane.scrollTop = state[vk].scrollTop;
  });
}

function toggleFolderTreeDir(viewKey, p) {
  const dv = state[viewKey];
  if (!dv || !p) return;
  dv.focusedPath = p;
  dv.collapsed[p] = !dv.collapsed[p];
  const paneId = folderViewConfig(viewKey).paneId;
  const paneBefore = document.getElementById(paneId);
  const top = paneBefore ? paneBefore.scrollTop : (dv.scrollTop || 0);
  refreshCurrentView();
  const paneAfter = document.getElementById(paneId);
  if (paneAfter) paneAfter.scrollTop = top;
  const btn = document.querySelector("#" + folderViewConfig(viewKey).listId + ' [data-fdir="' + cssAttrVal(p) + '"]');
  if (btn) { setFolderTreeFocus(viewKey, p); btn.focus({ preventScroll: true }); }
}

function setFolderTreeFocus(viewKey, path) {
  if (!path || !state[viewKey]) return;
  state[viewKey].focusedPath = path;
  const list = document.getElementById(folderViewConfig(viewKey).listId);
  if (!list || !list.querySelectorAll) return;
  list.querySelectorAll(".tree-item").forEach(el => {
    const ep = el.getAttribute("data-fdir") || el.getAttribute("data-ffile") || "";
    el.setAttribute("tabindex", ep === path ? "0" : "-1");
  });
}

function folderFileBadgeHtml(entry) {
  const k = entry.kind;
  const ext = entry.ext ? String(entry.ext).toUpperCase() : "";
  const label = k === "markdown" ? "MD" : (ext ? ext.slice(0, 4) : (k === "image" ? "IMG" : "FILE"));
  return '<span style="font-family:var(--font-mono);font-size:10px;font-weight:600;padding:0 4px;border-radius:4px;background:var(--seg-bg);color:var(--muted);border:1px solid var(--border);line-height:16px;flex-shrink:0">' + esc(label) + "</span>";
}

function renderFolderTreeNodes(viewKey, node, depth, collapsedMap, searchActive, _ctx) {
  if (!_ctx) {
    const dv = state[viewKey];
    const want = dv.focusedPath || dv.selectedPath;
    const firstPath = findFirstVisibleTreePath(node);
    _ctx = { focusPath: isTreePathVisible(node, want, collapsedMap, searchActive) ? want : firstPath };
  }
  const items = Array.from(node.children.values()).sort((a, b) => {
    if (a.type !== b.type) return a.type === "dir" ? -1 : 1;
    return a.name.localeCompare(b.name);
  });
  let html = "";
  items.forEach(item => {
    if (item.type === "dir") {
      const collapsed = !searchActive && !!collapsedMap[item.path];
      const isTabStop = item.path === _ctx.focusPath;
      html += '<button type="button" class="tree-item" role="treeitem" tabindex="' + (isTabStop ? "0" : "-1") + '" aria-expanded="' + (!collapsed ? "true" : "false") + '" data-fview="' + esc(viewKey) + '" data-fdir="' + esc(item.path) + '" style="padding-left:' + (8 + depth * 12) + 'px">' +
        '<span class="tree-caret" style="transform:rotate(' + (collapsed ? -90 : 0) + 'deg)">' + icon("chevron", 11) + "</span>" +
        '<span class="tree-dir-icon">' + icon("folder", 14) + "</span>" +
        '<span class="tree-name" style="font-family:var(--font-sans)">' + esc(item.name) + "</span></button>";
      if (!collapsed) html += renderFolderTreeNodes(viewKey, item, depth + 1, collapsedMap, searchActive, _ctx);
    } else {
      const e = item.entry;
      const active = state[viewKey].selectedPath === e.rel_path;
      const isTabStop = item.path === _ctx.focusPath;
      const iconName = e.kind === "markdown" ? "doc" : (e.kind === "image" ? "image" : (e.kind === "video" || e.kind === "audio" ? "open" : "file"));
      const sizeTxt = e.size_bytes !== undefined ? fmtBytes(e.size_bytes) : "";
      html += '<button type="button" class="tree-item' + (active ? " active" : "") + '" role="treeitem" tabindex="' + (isTabStop ? "0" : "-1") + '" aria-selected="' + (active ? "true" : "false") + '" data-fview="' + esc(viewKey) + '" data-ffile="' + esc(e.rel_path) + '" style="padding-left:' + (20 + depth * 12) + 'px" title="' + esc(e.rel_path) + (sizeTxt ? " · " + sizeTxt : "") + '">' +
        '<span style="color:var(--muted);display:inline-flex">' + icon(iconName, 13) + "</span>" +
        '<span class="tree-name" style="font-family:var(--font-sans);font-size:12px">' + esc(e.name || item.name) + "</span>" +
        (sizeTxt && folderViewConfig(viewKey).inputs ? '<span style="font-size:10.5px;color:var(--muted);flex-shrink:0">' + esc(sizeTxt) + "</span>" : "") +
        folderFileBadgeHtml(e) +
      "</button>";
    }
  });
  return html;
}

function renderRichFilePreviewHtml(viewKey, dv, file) {
  const wsId = state.selectedWsId;
  const root = dv.root || file.root || "docs";
  const kind = file.kind || "text";
  const rawUrl = rawWorkspaceFileUrl(wsId, root, file.rel_path);
  const absPath = file.abs_path || "";
  const canOpenLocal = absPath && !String(absPath).startsWith("delivery://");
  const textVal = file.text || "";
  const mode = kind === "markdown" ? (dv.viewMode === "raw" ? "raw" : "rendered") : "rendered";

  if (kind === "image") {
    return '<div class="image-stage" style="min-height:240px;border-radius:0"><img src="' + esc(rawUrl) + '" alt="' + esc(file.name || file.rel_path) + '" style="max-height:65vh"></div>';
  }
  if (kind === "audio") {
    return '<div class="media-stage"><audio controls preload="metadata" style="width:100%" src="' + esc(rawUrl) + '"></audio></div>';
  }
  if (kind === "video") {
    return '<div class="media-stage"><video controls preload="metadata" style="max-width:100%;max-height:460px;border-radius:8px;background:#000" src="' + esc(rawUrl) + '"></video></div>';
  }
  if (kind === "pdf") {
    return '<div class="media-stage" style="align-items:stretch">' +
      '<div style="display:flex;justify-content:flex-end">' + (canOpenLocal ? '<button type="button" class="btn btn-sm" data-open-action="open" data-path="' + esc(absPath) + '">' + icon("open", 12) + "<span>" + esc(L("在默认应用打开", "Open in Default App")) + "</span></button>" : "") + "</div>" +
      '<iframe src="' + esc(rawUrl) + '" title="' + esc(file.name || file.rel_path) + '" style="width:100%;height:540px;border:1px solid var(--border);border-radius:8px;background:#fff"></iframe></div>';
  }
  if (kind === "markdown") {
    if (mode === "rendered") {
      const resolver = relUrl => {
        const resolved = resolveDocsRelativePath(file.rel_path, relUrl);
        return resolved ? rawWorkspaceFileUrl(wsId, root, resolved) : null;
      };
      return '<div style="padding:18px 24px;background:var(--surface);color:var(--text)"><div class="md-body">' + renderMarkdown(textVal, resolver) + "</div></div>";
    }
    return renderHighlightedCode(textVal, "markdown", file.rel_path || "a.md");
  }
  if (kind === "json") {
    let formatted = textVal;
    try { formatted = JSON.stringify(JSON.parse(textVal), null, 2); } catch (_) {}
    return renderHighlightedCode(formatted, "json", file.rel_path || "a.json");
  }
  if (kind === "code") {
    return renderHighlightedCode(textVal, "", file.rel_path || "");
  }
  if (kind === "text") {
    return '<div class="code-box" style="border:none;border-radius:0;min-height:0"><div style="padding:14px 16px;font-family:var(--font-mono);font-size:12.5px;line-height:1.65;white-space:pre-wrap;word-break:break-word;color:var(--text)">' + (esc(textVal) || " ") + "</div></div>";
  }
  // Any other file type (.zip, .fbx, .psd, .bin, etc.): clean file info card
  return '<div style="padding:22px;background:var(--surface)">' +
    '<div style="display:flex;align-items:flex-start;gap:12px">' + icon("file", 26) +
      '<div style="min-width:0;flex:1">' +
        '<div style="font-weight:600;font-size:14px;color:var(--text);overflow-wrap:anywhere">' + esc(file.name || pathBasename(file.rel_path) || file.rel_path) + "</div>" +
        '<div class="muted" style="font-size:12px;margin-top:4px">' + esc(fmtBytes(file.size_bytes)) + (file.mime ? " · " + esc(file.mime) : "") + "</div>" +
        '<div class="mono muted" style="font-size:12px;margin-top:8px;overflow-wrap:anywhere">' + esc(absPath || file.rel_path) + "</div>" +
        '<div style="display:flex;gap:8px;flex-wrap:wrap;margin-top:14px">' +
          (canOpenLocal ? '<button type="button" class="btn btn-sm btn-primary" data-open-action="open" data-path="' + esc(absPath) + '">' + icon("open", 12) + "<span>" + esc(L("在默认应用打开", "Open in Default App")) + "</span></button>" +
          '<button type="button" class="btn btn-sm" data-open-action="finder" data-path="' + esc(absPath) + '">' + icon("folder", 12) + "<span>" + esc(L("在 Finder 显示", "Reveal in Finder")) + "</span></button>" : "") +
        "</div>" +
      "</div>" +
    "</div>" +
  "</div>";
}

function renderFolderReaderInner(viewKey) {
  const cfg = folderViewConfig(viewKey);
  const dv = state[viewKey];
  const file = dv.file;
  if (dv.fileLoading) return '<div class="empty-note" style="padding-top:80px">' + esc(L("正在加载文件内容…", "Loading file…")) + "</div>";
  if (dv.error) return '<div style="padding:16px"><div class="alert alert-amber" role="status">' + icon("info", 15) + '<div class="alert-body">' + esc(L("文件目录加载失败，请先点击左侧「重新加载」", "Folder tree failed to load — click Reload on the left to retry.")) + "</div></div></div>";
  if (dv.fileError) return '<div style="padding:16px">' + renderInlineError(dv.fileError, L("加载文件失败", "Failed to load file"), cfg.retryFileAction) + "</div>";
  if (!file) {
    return '<div class="empty-note" style="padding:64px 20px">' + icon("folder", 30) +
      '<div style="font-weight:600;color:var(--text);font-size:13.5px;margin:10px 0 6px">' + esc(L("选择左侧文件查看详情", "Select a file on the left to inspect")) + "</div><div>" + esc(docsRootMeta(dv.root).hint) + "</div></div>";
  }
  const kind = file.kind || "text";
  const absPath = file.abs_path || "";
  const canOpenLocal = absPath && !String(absPath).startsWith("delivery://");
  const rootCrumb = (file.root || dv.root || "").replace(/\/+$/, "");
  const crumbs = formatBreadcrumbHtml(rootCrumb, file.rel_path);

  let actionsHtml = "";
  if (kind === "markdown") {
    const isRaw = dv.viewMode === "raw";
    actionsHtml += '<div class="filter-seg" style="width:auto">' +
      '<button type="button" data-fmode="rendered" data-fview="' + esc(viewKey) + '" aria-pressed="' + (!isRaw ? "true" : "false") + '" class="' + (!isRaw ? "active" : "") + '">' + esc(L("渲染预览", "Rendered")) + "</button>" +
      '<button type="button" data-fmode="raw" data-fview="' + esc(viewKey) + '" aria-pressed="' + (isRaw ? "true" : "false") + '" class="' + (isRaw ? "active" : "") + '">' + esc(L("原文源码", "Source")) + "</button>" +
    "</div>";
  }
  if (file.text !== null && file.text !== undefined) {
    actionsHtml += '<button type="button" class="btn btn-sm" data-copy-text="' + esc(file.text || "") + '">' + icon("copy", 12) + "<span>" + esc(t("copyContent")) + "</span></button>";
  }
  if (cfg.promote) {
    const rp = file.rel_path || "";
    const topFolder = rp.indexOf("/") !== -1 ? rp.split("/")[0] : "";
    actionsHtml += '<button type="button" class="btn btn-sm btn-primary" data-action="open-promote-modal" data-promote-path="' + esc(rp) + '" data-promote-is-dir="0" title="' + esc(L("沉淀到正式知识库 docs/", "Promote to docs/ knowledge base")) + '">' + icon("archive", 12) + "<span>" + esc(L("沉淀到 docs/", "Promote to docs/")) + "</span></button>";
    if (topFolder) {
      actionsHtml += '<button type="button" class="btn btn-sm" data-action="open-promote-modal" data-promote-path="' + esc(topFolder) + '" data-promote-is-dir="1">' + esc(L("将 " + topFolder + "/ 整目录沉淀到 docs/", "Promote whole " + topFolder + "/ to docs/")) + "</button>";
    }
  }
  if (canOpenLocal) {
    actionsHtml += '<button type="button" class="btn btn-sm" data-open-action="open" data-path="' + esc(absPath) + '">' + icon("open", 12) + "<span>" + esc(L("在默认应用打开", "Open in Default App")) + "</span></button>" +
      '<button type="button" class="btn btn-sm" data-open-action="finder" data-path="' + esc(absPath) + '">' + icon("folder", 12) + "<span>" + esc(t("openInFinder")) + "</span></button>";
  }
  if (cfg.inputs) {
    const rp = file.rel_path || "";
    const topFolder = rp.indexOf("/") !== -1 ? rp.split("/")[0] : "";
    actionsHtml += '<button type="button" class="btn btn-sm btn-danger" data-action="open-delete-input-modal" data-del-input-path="' + esc(rp) + '">' + icon("trash", 12) + "<span>" + esc(L("删除", "Delete")) + "</span></button>";
    if (topFolder) {
      actionsHtml += '<button type="button" class="btn btn-sm btn-ghost" data-action="open-delete-input-modal" data-del-input-path="' + esc(topFolder) + '" title="' + esc(L("删除整个 " + topFolder + "/ 目录", "Delete whole folder " + topFolder + "/")) + '">' + icon("trash", 11) + "<span>" + esc(topFolder + "/") + "</span></button>";
    }
  }

  const head = '<div class="code-reader-head" style="position:static">' +
    '<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap">' +
      '<div class="code-breadcrumb" style="font-size:12.5px">' + crumbs + "</div>" +
      '<div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">' + actionsHtml + "</div>" +
    "</div>" +
    '<div class="muted" style="font-size:12px">' + esc(fmtBytes(file.size_bytes)) + (file.line_count && (file.text !== null && file.text !== undefined) ? " · " + file.line_count + " " + esc(L("行", "lines")) : "") + (file.mime ? " · " + esc(String(file.mime).split(";")[0]) : "") + "</div>" +
  "</div>";

  const truncNote = file.truncated ? '<div class="alert alert-amber" style="margin:10px 12px 0">' + icon("info", 14) + '<div class="alert-body">' + esc(t("codeTruncatedNote")) + "</div></div>" : "";
  return head + truncNote + '<div class="code-reader-body" style="background:var(--surface)">' + renderRichFilePreviewHtml(viewKey, dv, file) + "</div>";
}

function renderFolderTreeListHtml(viewKey) {
  const cfg = folderViewConfig(viewKey);
  const dv = state[viewKey];
  const tree = dv.tree;
  if (dv.loading && !tree) return '<div class="empty-note">' + esc(L("正在扫描文件…", "Scanning files…")) + "</div>";
  if (dv.error) return renderInlineError(dv.error, L("加载目录失败", "Failed to load folder"), cfg.retryTreeAction);
  if (tree) {
    const entries = (tree.files || []).map(f => Object.assign({}, f, { path: f.rel_path }));
    const q = (dv.search || "").trim().toLowerCase();
    const filtered = q ? entries.filter(e => String(e.rel_path || "").toLowerCase().includes(q)) : entries;
    if (filtered.length) return renderFolderTreeNodes(viewKey, buildCodeTreeModel(filtered), 0, dv.collapsed, q.length > 0);
    const emptyMsg = q ? L("没有匹配的文件", "No matching files") : (tree.exists ? L("该目录还是空的", "This folder is empty") : L("该目录尚未创建（添加或保存第一个文件时自动创建）", "Folder not created yet (auto-created on first import)"));
    return '<div class="empty-note" style="padding:20px 12px;line-height:1.6">' +
      '<div style="font-weight:600;color:var(--text);margin-bottom:6px">' + esc(emptyMsg) + "</div>" +
      "<div>" + esc(docsRootMeta(dv.root).hint) + "</div>" +
    "</div>";
  }
  return '<div class="empty-note">' + esc(L("加载中…", "Loading…")) + "</div>";
}

function renderDocsViewTab() {
  const dv = state.docsView;
  const tree = dv.tree;
  const counts = (tree && tree.counts) || {};
  const rootTabs = '<div class="seg-toggle" role="group" aria-label="' + esc(L("文档目录范围", "Docs folder scope")) + '">' +
    DOCS_ROOTS.map(rk => '<button type="button" data-fview="docsView" data-froot="' + rk + '" aria-pressed="' + (dv.root === rk ? "true" : "false") + '" class="' + (dv.root === rk ? "active" : "") + '">' + esc(docsRootMeta(rk).label) + (counts[rk] !== undefined ? ' <span class="count-pill">' + counts[rk] + "</span>" : "") + "</button>").join("") +
  "</div>";
  const finderBtn = (tree && tree.exists && tree.root_abs_path)
    ? '<button type="button" class="btn" data-open-action="finder" data-path="' + esc(tree.root_abs_path) + '">' + icon("folder", 14) + "<span>" + esc(t("openInFinder")) + "</span></button>"
    : "";
  const toolbar = '<div class="card code-toolbar" style="margin-bottom:0;gap:10px">' +
    '<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap">' +
      '<div style="overflow-x:auto;max-width:100%">' + rootTabs + "</div>" + finderBtn +
    "</div>" +
    '<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap">' +
      '<div class="search-box" style="width:250px;max-width:100%">' + icon("search", 14) +
        '<input type="search" id="docsSearchInput" data-fview="docsView" aria-label="' + esc(L("搜索文档文件名", "Filter document filenames")) + '" placeholder="' + esc(L("搜索文件名…", "Filter files…")) + '" value="' + esc(dv.search || "") + '">' +
      "</div>" +
      '<span class="muted" style="font-size:12px">' + esc(docsRootMeta(dv.root).hint) + "</span>" +
    "</div>" +
  "</div>";
  return '<div class="page-body file-browser">' + toolbar +
    '<div class="code-split" style="margin-top:14px">' +
      '<div class="tree-pane" id="docsTreePane"><div id="docsTreeList" role="tree" data-fview="docsView" aria-label="' + esc(L("文档文件目录", "Document file tree")) + '">' + renderFolderTreeListHtml("docsView") + "</div></div>" +
      splitter() + '<div class="code-reader" id="docsReader">' + renderFolderReaderInner("docsView") + "</div>" +
    "</div></div>";
}

function renderLocalInputsTab() {
  const iv = state.inputsView;
  const tree = iv.tree;
  const finderBtn = (tree && tree.exists && tree.root_abs_path)
    ? '<button type="button" class="btn btn-sm" data-open-action="finder" data-path="' + esc(tree.root_abs_path) + '">' + icon("folder", 13) + "<span>" + esc(t("openInFinder")) + "</span></button>"
    : '<button type="button" class="btn btn-sm" data-action="inputs-add-files">' + icon("folder", 13) + "<span>" + esc(L("添加素材后打开 Finder", "Add files first")) + "</span></button>";
  const toolbar = '<div class="card code-toolbar" style="margin-bottom:0;gap:10px">' +
    '<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap">' +
      '<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">' +
        '<span class="muted">' + icon("folder", 14) + " " + esc(state.detailResp.detail.workspace.mode === "git"
          ? L("根仓库的 inputs/ 由项目管理，可编辑。", "This repository manages its editable inputs/ folder.")
          : L("托管 Agent 对输入素材只有读取权限。", "Inputs are read-only for managed agents.")) + "</span>" +
      "</div>" +
    "</div>" +
    '<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap">' +
      '<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">' +
        '<button type="button" class="btn btn-primary" data-action="inputs-add-files" ' + (iv.importing ? "disabled" : "") + '>' + icon("plus", 14) + "<span>" + esc(iv.importing ? L("正在导入…", "Importing…") : L("添加文件", "Add Files")) + "</span></button>" +
        '<button type="button" class="btn" data-action="inputs-add-folder" ' + (iv.importing ? "disabled" : "") + ">" + icon("folder", 14) + "<span>" + esc(L("添加文件夹", "Add Folder")) + "</span></button>" +
      "</div>" +
      '<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">' +
        '<div class="search-box" style="width:220px;max-width:100%">' + icon("search", 14) +
          '<input type="search" id="inputsSearchInput" data-fview="inputsView" aria-label="' + esc(L("搜索素材文件名", "Filter input filenames")) + '" placeholder="' + esc(L("搜索文件名…", "Filter files…")) + '" value="' + esc(iv.search || "") + '">' +
        "</div>" +
        (tree && tree.exists && tree.root_abs_path ? '<button type="button" class="btn btn-sm" data-open-action="finder" data-path="' + esc(tree.root_abs_path) + '">' + icon("folder", 13) + "<span>" + esc(t("openInFinder")) + "</span></button>" : "") +
      "</div>" +
    "</div>" +
  "</div>";
  return '<div class="page-body file-browser">' + toolbar +
    '<div class="code-split" style="margin-top:14px">' +
      '<div class="tree-pane" id="inputsTreePane"><div id="inputsTreeList" role="tree" data-fview="inputsView" aria-label="' + esc(L("素材文件目录", "Inputs file tree")) + '">' + renderFolderTreeListHtml("inputsView") + "</div></div>" +
      splitter() + '<div class="code-reader" id="inputsReader">' + renderFolderReaderInner("inputsView") + "</div>" +
    "</div></div>";
}

function renderArtifactsDraftSection(deliveriesCount) {
  const av = state.artifactsView;
  const totalFiles = av.tree ? (av.tree.files || []).length : 0;
  const autoOpen = deliveriesCount === 0 || state.draftFoldOpen;
  const openAttr = (state._draftFoldUserToggled ? state.draftFoldOpen : autoOpen) ? " open" : "";
  const promotedBanner = state.lastPromotedInfo
    ? '<div class="alert alert-green" style="margin-bottom:12px">' + icon("checkCircle", 15) + '<div class="alert-body" style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap"><span>' + esc(L("已沉淀 " + state.lastPromotedInfo.count + " 个文件到 docs/" + state.lastPromotedInfo.target, "Promoted " + state.lastPromotedInfo.count + " file(s) to docs/" + state.lastPromotedInfo.target)) + '</span><button type="button" class="link-btn" data-action="goto-docs-tab" style="font-weight:600">' + esc(L("前往「文档」查看 →", "Open Docs tab →")) + "</button></div></div>"
    : "";
  return '<details class="draft-bar" id="draftFoldBar"' + openAttr + '>' +
    '<summary><span style="display:flex;align-items:center;gap:8px">' + icon("layers", 15) + "<span>" + esc(L("artifacts/ 待验收产物草稿", "artifacts/ Draft Deliverables")) + ' <span class="count-pill">' + totalFiles + "</span></span><span class=\"adv-caret\">" + icon("chevron", 14) + "</span></summary>" +
    '<div class="draft-bar-body">' +
      promotedBanner +
      '<p class="muted" style="font-size:12px;margin:0 0 10px">' + esc(L("这里展示工作区 artifacts/ 目录中的实时产物草稿。验收满意后可一键沉淀到正式知识库 docs/，再保存定稿交付到仓库。", "Live draft deliverables in artifacts/. Promote accepted items into docs/ knowledge base, then freeze a delivery to your repo.")) + "</p>" +
      '<div class="code-split">' +
        '<div class="tree-pane" id="artifactsTreePane" style="max-height:560px">' +
          '<div class="search-box" style="margin:2px 4px 8px">' + icon("search", 13) +
            '<input type="search" id="artifactsSearchInput" data-fview="artifactsView" aria-label="' + esc(L("搜索草稿文件名", "Filter draft filenames")) + '" placeholder="' + esc(L("搜索草稿…", "Filter drafts…")) + '" value="' + esc(av.search || "") + '">' +
          "</div>" +
          '<div id="artifactsTreeList" role="tree" data-fview="artifactsView" aria-label="' + esc(L("交付草稿目录", "Artifacts draft tree")) + '">' + renderFolderTreeListHtml("artifactsView") + "</div>" +
        "</div>" +
        '<div class="code-reader" id="artifactsReader">' + renderFolderReaderInner("artifactsView") + "</div>" +
      "</div>" +
    "</div>" +
  "</details>";
}
