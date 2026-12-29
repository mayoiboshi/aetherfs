// Request IDs also protect A → B → A, where checking only the ID is insufficient.
let workspaceRequest = 0;

function loadedWorkspace(id) {
  return !!id && state.selectedWsId === id && state.detailResp?.detail?.workspace?.ws_id === id;
}

/** @typedef {{workspace: {ws_id:string}, git_repos: Array<object>}} WorkspaceDetail */
/** @param {{detail:WorkspaceDetail, managed:boolean, active_session:?object}} response */
function acceptWorkspace(id, response, ctx, versions) {
  const deliveries = versions?.deliveries || [];
  if (response?.detail?.workspace?.ws_id !== id || (ctx && ctx.ws_id !== id) ||
      deliveries.some(d => d.ws_id !== id)) {
    throw new Error(L("工作区数据不匹配，请重试", "Workspace mismatch. Retry."));
  }
  return {detailResp: response, contextResp: ctx, deliveriesData: deliveries};
}

async function refreshWorkspaceData() {
  const wsId = state.selectedWsId;
  if (!wsId) return false;
  const seq = ++workspaceRequest;
  let responses;
  try {
    responses = await Promise.all([
    apiFetch("/api/workspaces/" + encodeURIComponent(wsId)),
    apiFetch("/api/workspaces/" + encodeURIComponent(wsId) + "/context").catch(() => null),
    apiFetch("/api/workspaces/" + encodeURIComponent(wsId) + "/deliveries").catch(() => ({ deliveries: [] }))
    ]);
    if (state.selectedWsId !== wsId || seq !== workspaceRequest) return false;
    const [detailRes, ctxRes, delivRes] = responses;
    const accepted = acceptWorkspace(wsId, detailRes, ctxRes, delivRes);
    Object.assign(state, accepted, { workspaceError: null, repoCheckedAt: Date.now(), recovery:null });
  } catch (err) {
    if (state.selectedWsId !== wsId || seq !== workspaceRequest) return false;
    state.detailResp = state.contextResp = null;
    state.deliveriesData = [];
    state.workspaceError = localizeError(err);
    throw err;
  }
  const detailRes = state.detailResp;

  if (detailRes.detail && detailRes.detail.workspace && detailRes.detail.workspace.project_id) {
    apiFetch("/api/projects/" + encodeURIComponent(detailRes.detail.workspace.project_id))
      .then(pd => { if (seq === workspaceRequest && state.selectedWsId === wsId) { state.projectDetailCache = pd; if (state.activeTab === "space") refreshCurrentView(); } })
      .catch(() => {});
  }
  return true;
}

async function selectWorkspace(wsId, opts) {
  const options = opts || {};
  if (state.modal) closeModal({clearStack: true, restoreFocus: false});
  workspaceRequest++;
  state.review = null;
  state.workspaceError = null;
  state.detailResp = state.contextResp = null;
  state.lastPollFingerprint = null;
  state._lastCtxPollFp = null;
  if (wsId) state._explicitLedger = false;
  state.selectedWsId = wsId;
  state.recovery = null;
  if (!options.keepTab) state.activeTab = options.tab || "task";
  if (wsId && state.activeTab === "space") loadLedger();
  state.previewCache = {};
  state.previewError = null;
  resetComparison();
  state.diffFrom = "";
  state.diffTo = "live";
  state.activeDiffFrom = null;
  state.lastMaterialized = null;
  state.wsInfoOpen = false;
  state.noticeOpen = false;
  state.histDiffOpen = false;
  state.selectedFile = null;
  state.draftPreviewPublished = false;
  state.selectedDeliveryId = null;
  state.selectedDeliveryDetail = null;
  state.deliveryDetailLoading = false;
  state.deliveryDetailError = null;
  deliveryDetailRequest++;
  state.deliveriesData = [];
  state.lastMaterializedDelivery = null;
  state.artifactVersions = [];
  state.selectedVersionId = null;
  state.versionPreview = null;
  state.versionCompareDraft = null;
  state.projectDetailCache = null;
  resetCodeViewState(false);
  state.docsView = { loadedKey: null, root: "docs", loading: false, error: null, tree: null, search: "", collapsed: {}, selectedPath: null, focusedPath: null, fileLoading: false, fileError: null, file: null, viewMode: "rendered" };
  state.inputsView = { loadedKey: null, root: "inputs", loading: false, error: null, tree: null, search: "", collapsed: {}, selectedPath: null, focusedPath: null, fileLoading: false, fileError: null, file: null, viewMode: "rendered" };
  state.artifactsView = { loadedKey: null, root: "artifacts", loading: false, error: null, tree: null, search: "", collapsed: {}, selectedPath: null, focusedPath: null, fileLoading: false, fileError: null, file: null, viewMode: "rendered" };
  overviewAssetsSeq++;
  state.overviewAssets = { wsId: null, loading: false, sessions: [], artifactsTree: null, docsTree: null };
  if (state.briefDrawerOpen) closeBriefDrawer(false);
  state.lastPromotedInfo = null;
  ["docsView", "inputsView", "artifactsView"].forEach(k => {
    state["_" + k + "TreeSeq"] = (state["_" + k + "TreeSeq"] || 0) + 1;
    state["_" + k + "FileSeq"] = (state["_" + k + "FileSeq"] || 0) + 1;
  });
  closeDrawer(false);
  if (!options.fromRoute) syncRouteHash(false);
  render();

  if (!wsId) {
    state.detailResp = null;
    state.contextResp = null;
    render();
    return;
  }
  try {
    if (!await refreshWorkspaceData()) return;
  } catch {
    // The destination-specific error and retry action replace the old content.
  }
  render();

  if (state.selectedWsId === wsId && state.detailResp) {
    if (state.activeTab === "deliveries") {
      ensureDeliveryDetailLoaded();
      if (state.selectedFile) loadFilePreview(state.selectedFile);
      ensureFolderTreeLoaded("artifactsView");
    } else if (state.activeTab === "code") {
      ensureCodeTreeLoaded();
    } else if (state.activeTab === "docs") {
      ensureDocsTreeLoaded();
    } else if (state.activeTab === "inputs") {
      ensureFolderTreeLoaded("inputsView");
    } else if (state.activeTab === "history") {
      loadArtifactVersions();
    }
  }
}


function ledgerTime() {
  if (state.ledgerBusy) return L("正在测量…", "Measuring…");
  if (state.ledgerError) return state.ledgerError;
  const measured = globalSpace().measured_at;
  return measured ? fmtDate(measured) : L("查看用量", "Measure usage");
}

let ledgerRequest = 0;
async function loadLedger(force = false) {
  if (state.ledgerBusy && !force) return;
  const seq = ++ledgerRequest;
  state.ledgerBusy = true;
  state.ledgerError = null;
  try {
    const result = await apiFetch("/api/status");
    if (state.authed && seq === ledgerRequest) state.ledger = result;
  } catch (e) {
    if (seq === ledgerRequest) state.ledgerError = localizeError(e);
  } finally {
    if (seq !== ledgerRequest) return;
    state.ledgerBusy = false;
    if (state.authed) {
      if (state.activeTab === "space") render();
      else renderSidebar();
      if (state.modal?.kind === "ledger") renderModal();
      else if (state.modal?.kind === "scratch") refreshScratchTable(state.modal);
    }
  }
}

async function pollIdleState() {
  const idle = () => state.authed && !document.hidden && !state.modal && !state.refreshing &&
    !document.activeElement?.matches("input,textarea,select,[contenteditable]");
  if (state.polling || !idle()) return;
  const before = state.status, seq = workspaceRequest, id = state.selectedWsId;
  state.polling = true;
  try {
    const next = await apiFetch("/api/activity", { keepAuthState: true });
    if (!idle() || before !== state.status || seq !== workspaceRequest || id !== state.selectedWsId) return;
    if (JSON.stringify(before) === JSON.stringify(next)) return;
    const current = data => data?.workspaces?.find(w => w.ws_id === id);
    state.status = next;
    renderSidebar();
    if ((id && !current(next)) || (!id && !state._explicitLedger && activeWorkspaces().length)) {
      await selectWorkspace(defaultWorkspaceCandidate(), {keepTab:true});
    } else if (id && JSON.stringify(current(before)) !== JSON.stringify(current(next))) {
      if (await refreshWorkspaceData()) {
        render();
        if (state.activeTab === "code") await ensureCodeTreeLoaded(true);
        if (state.activeTab === "task") ensureOverviewAssetsLoaded(true);
        if (state.activeTab === "deliveries") ensureDeliveryDetailLoaded(true);
        if (state.activeTab === "history") loadArtifactVersions();
        if (state.activeTab === "docs") ensureFolderTreeLoaded("docsView", true);
        if (state.activeTab === "inputs") ensureFolderTreeLoaded("inputsView", true);
      }
    } else render();
  } catch (e) {
    if (!state.detailResp && state.workspaceError) render();
  } finally {
    state.polling = false;
  }
}

// Local Git tools can update main without touching the workspace or /activity.
// Only re-read the visible workspace when returning to a live repository view.
let repoRefreshSeq = 0;
async function recheckVisibleRepos(fromFocus = false) {
  const tab = state.activeTab, id = state.selectedWsId, before = state.detailResp;
  const live = () => tab === "space" || (tab === "code" && state.codeView.sourceKind === "live");
  if (!live() || !loadedWorkspace(id) || !before.repo_changes?.length || state.modal ||
      document.hidden || !state.authed || state.refreshing ||
      (!fromFocus && Date.now() - (state.repoCheckedAt || 0) < 1500)) return;
  const seq = ++repoRefreshSeq, request = workspaceRequest;
  try {
    const next = await apiFetch("/api/workspaces/" + encodeURIComponent(id), {keepAuthState:true});
    if (seq !== repoRefreshSeq || request !== workspaceRequest || state.detailResp !== before ||
        tab !== state.activeTab || !live() || state.modal || !loadedWorkspace(id) ||
        next.detail?.workspace?.ws_id !== id || !Array.isArray(next.repo_changes)) return;
    state.repoCheckedAt = Date.now();
    const changed = gitFacts(before.repo_changes) !== gitFacts(next.repo_changes);
    if (!changed) {
      before.repo_changes=next.repo_changes;
      updateEvidenceTimes(next.repo_changes);
    } else {
      state.detailResp = next;
      if (tab === "code" && state.codeView.filterMode === "since_delivery" &&
          !next.repo_changes.some(r => r.delivery_id)) state.codeView.filterMode = "all";
      refreshCurrentView();
    }
    if (tab === "code" && (changed || fromFocus)) await ensureCodeTreeLoaded(true);
  } catch (_) {
    // Retain the last successful response. Explicit refresh reports failures.
  }
}
let repoFocusTimer;
function onRepoFocus() {
  clearTimeout(repoFocusTimer);
  if (!document.hidden && ["space", "code"].includes(state.activeTab)) {
    repoFocusTimer = setTimeout(() => recheckVisibleRepos(true), 100);
  }
}
window.addEventListener("focus", onRepoFocus);
document.addEventListener("visibilitychange", onRepoFocus);
