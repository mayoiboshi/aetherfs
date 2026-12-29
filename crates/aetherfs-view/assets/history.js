function diffPointLabel(sid) {
  if (!sid) return t("diffAutoFrom");
  if (sid==="live") return L("当前工作区","Live workspace");
  if (sid==="empty") return L("空目录","Empty folder");
  if (sid.startsWith("git:")) {
    const last=sid.split(":").pop();
    return L("Git 初始基线","Initial Git baseline") +
      (/^[0-9a-f]{40,64}$/i.test(last) ? " "+shortSha(last) : "");
  }
  return shortSha(sid.replace(/^snap-/,""));
}
function renderDiffResultHtml() {
  if (state.diffError) return renderInlineError(state.diffError, t("diffWorkbenchTitle"), "retry-diff");
  if (state.diffLoading && !state.diffReport) return '<div class="empty-note">' + esc(t("diffRunning")) + "</div>";
  const rep = state.diffReport;
  if (!rep) {
    return '<div class="empty-note">' + icon("diff", 26) + "<div>" + esc(t("diffEmptyHint")) + "</div></div>";
  }
  const files = rep.files || [];
  let html = '<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-bottom:14px">' +
    '<span class="diff-pair">'+esc(diffPointLabel(rep.from)+" → "+diffPointLabel(rep.to))+'</span>' +
    '<span class="pill pill-green num">+' + esc(rep.total_added_lines) + "</span>" +
    '<span class="pill pill-red num">−' + esc(rep.total_removed_lines) + "</span>" +
    '<span class="muted num">' + files.length + " " + esc(L("个文件", "files")) + "</span></div>";
  if (!files.length) return html + '<div class="empty-note">' + icon("checkCircle", 24) + "<div>" + esc(t("diffNoChanges")) + "</div></div>";

  html += files.map(f => {
    const key = rep.from + "|" + rep.to + "|" + f.scope + "|" + f.rel_path;
    const collapsed = !!state.collapsedDiffFiles[key];
    const kindPill = f.kind === "added" ? "pill-green" : f.kind === "removed" ? "pill-red" : "pill-blue";
    let body = "";
    if (f.binary) {
      body = '<div style="padding:14px 16px" class="kv-grid">' +
        '<div class="kv-item"><span class="kv-k">' + esc(L("原大小", "Old Size")) + '</span><span class="kv-v num">' + fmtBytes(f.old_size) + "</span></div>" +
        '<div class="kv-item"><span class="kv-k">' + esc(L("新大小", "New Size")) + '</span><span class="kv-v num">' + fmtBytes(f.new_size) + "</span></div>" +
        '<div class="kv-item"><span class="kv-k">' + esc(L("原始内容哈希", "Old Hash")) + '</span><span class="kv-v mono soft">' + esc(f.old_hash || "—") + "</span></div>" +
        '<div class="kv-item"><span class="kv-k">' + esc(L("新哈希", "New Hash")) + '</span><span class="kv-v mono soft">' + esc(String(f.new_hash || "—").slice(0, 12)) + "</span></div></div>";
    } else {
      body = '<div style="max-height:520px;overflow:auto">' + renderSideBySideDiff(f.hunks, t("diffFromLabel"), t("diffToLabel")) + "</div>";
    }
    return '<div class="diff-file-card' + (collapsed ? " collapsed" : "") + '">' +
      '<button type="button" class="diff-file-head" aria-expanded="' + (!collapsed ? "true" : "false") + '" data-toggle-diff="' + esc(key) + '">' +
        '<span class="diff-chevron">' + icon("chevron", 13) + "</span>" +
        '<span class="mono" style="font-weight:600">' + esc(f.rel_path) + "</span>" +
        '<span class="pill ' + kindPill + '">' + esc(f.kind === "added" ? L("新增", "Added") : (f.kind === "removed" ? L("删除", "Deleted") : L("修改", "Modified"))) + "</span>" +
        '<span style="flex:1"></span>' +
        (f.binary ? '<span class="pill">binary</span>' : '<span class="mono num" style="font-size:11.5px"><span style="color:var(--green)">+' + f.added_lines + '</span> <span style="color:var(--red)">−' + f.removed_lines + "</span></span>") +
      '</button><div class="diff-file-body">' + body + "</div></div>";
  }).join("");
  return html;
}

function versionPreviewCardHtml() {
  if (!state.selectedVersionId) return "";
  let body = "";
  if (state.versionPreviewError) body = renderInlineError(state.versionPreviewError, t("versionPreviewTitle"), "retry-version-preview");
  else if (state.versionPreviewLoading || !state.versionPreview) body = '<div class="empty-note">' + esc(L("正在读取已发布内容…", "Loading published content…")) + "</div>";
  else {
    const vp = state.versionPreview;
    body = '<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;margin-bottom:10px">' +
        '<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">' +
          '<span class="pill pill-green">' + icon("lock", 11) + " v" + esc(vp.version_num) + " · " + esc(t("immutableCasTag")) + "</span>" +
        "</div>" +
        '<div style="display:flex;gap:6px">' +
          '<a class="btn btn-sm" href="' + esc(rawVersionUrl(vp.ws_id, vp.version_id)) + '" target="_blank" rel="noopener noreferrer">' + icon("open", 12) + "<span>" + esc(L("原始文件", "Raw")) + "</span></a>" +
          '<button class="btn btn-sm" data-action="compare-version-draft">' + icon("diff", 12) + "<span>" + esc(state.versionCompareDraft ? L("收起对比", "Hide Diff") : t("compareWithDraftBtn")) + "</span></button>" +
        "</div>" +
      "</div>";
    if (state.versionCompareDraft) {
      if (state.versionCompareDraft.loading) {
        body += '<div class="muted" style="padding:16px">' + esc(L("正在加载当前草稿…", "Loading current draft…")) + "</div>";
      } else if (!state.versionCompareDraft.data) {
        body += '<div class="muted" style="padding:20px">' + esc(L("该文件当前没有草稿内容。", "No current draft file for this document.")) + "</div>";
      } else {
        body += renderSideBySideDiff(
          computeLineDiffHunks(vp.content || "", state.versionCompareDraft.data.content || ""),
          L("已发布 v", "Published v") + vp.version_num,
          L("当前草稿", "Current Draft")
        );
      }
    } else {
      body += renderPreviewContentHtml(vp, rawVersionUrl(vp.ws_id, vp.version_id), vp.title || vp.rel_path || pathBasename(vp.rel_path));
    }
  }
  return '<div class="card card-pad" id="versionPreviewCard">' +
    '<div class="card-head"><h2 class="card-title">' + icon("lock", 15) + " " + esc(t("versionPreviewTitle")) + '</h2><button class="btn btn-sm" data-action="close-version-preview">' + icon("close", 12) + "<span>" + esc(t("close")) + "</span></button></div>" +
    body +
  "</div>";
}

function recoveryFor(ws, count) {
  const key = [ws.ws_id, ws.head_snapshot_id, count].join("/");
  if (state.recovery?.key === key) return state.recovery.latest;
  const pending = state.recovery = { key, wsId:ws.ws_id, latest: null };
  apiFetch("/api/workspaces/" + encodeURIComponent(ws.ws_id) + "/rollbacks").then(data => {
    if (state.recovery !== pending || data.ws_id !== ws.ws_id || !loadedWorkspace(ws.ws_id)) return;
    const entries=data.rollbacks || [];
    pending.conflict=entries.find(e=>e.preserved);
    pending.interrupted=entries.find(e=>["committed","started","prepared"].includes(e.phase));
    const last = entries.find(e=>e.phase==="completed");
    if (last?.safety_snapshot_id && !pending.interrupted && last.target_snapshot_id === ws.head_snapshot_id) {
      pending.latest = last;
    }
    if ((pending.latest || pending.interrupted || pending.conflict) && state.activeTab === "history" && !state.modal) refreshCurrentView();
  }).catch(() => { if (state.recovery===pending) state.recovery=null; });
  return null;
}

async function openRollbackPreview(snapId,undo) {
  const id=state.selectedWsId;
  if (!loadedWorkspace(id) || !snapId) return;
  rememberModalTrigger();
  const m=state.modal={kind:"rollback", wsId:id,snapId,undo,
    name:state.detailResp.detail.workspace.name,loading:true,busy:false,
    path:"/api/workspaces/"+encodeURIComponent(id)+"/snapshots/"+encodeURIComponent(snapId)+"/rollback"};
  renderModal();
  try {
    const p=await apiFetch(m.path);
    if (p.ws_id!==id || p.target_snapshot_id!==snapId || !p.confirmation) throw new Error(L("存档点不匹配，请重试。","Checkpoint mismatch. Retry."));
    m.preview=p;
  } catch(e){ m.error=e; }
  if (state.modal===m && loadedWorkspace(id)) { m.loading=false; renderModal(); }
}

async function confirmRollback() {
  const m=state.modal;
  if (m?.kind!=="rollback" || !m.preview || m.busy || !loadedWorkspace(m.wsId)) return;
  m.busy=true;
  renderModal();
  let result;
  try {
    result=await apiPost(m.path,{confirmation:m.preview.confirmation});
  } catch(e) {
    if (state.modal!==m || state.selectedWsId!==m.wsId) return;
    state.recovery=null;
    m.error=e;
    m.preview=null;
    m.needsReview=e.data?.code!=="ROLLBACK_PREVIEW_STALE";
    if (m.needsReview) {
      const receipt=await apiFetch("/api/workspaces/"+encodeURIComponent(m.wsId)+"/rollbacks").catch(()=>null);
      if (state.modal!==m || state.selectedWsId!==m.wsId) return;
      if (receipt?.ws_id===m.wsId) {
        const recent=receipt.rollbacks?.[0];
        if (recent?.target_snapshot_id===m.snapId) m.recent=recent;
      }
      await refreshWorkspaceData().catch(()=>false);
      if (state.modal!==m || state.selectedWsId!==m.wsId) return;
      refreshCurrentView();
    }
    m.busy=false;
    renderModal();
    return;
  }
  if (state.modal!==m || state.selectedWsId!==m.wsId) return;
  state.recovery=null;
  closeModal({clearStack:true});
  await selectWorkspace(m.wsId,{tab:"history"});
  if (result.preserved) {
    toast(L("已保留冲突副本，请查看历史。","Conflicting files were preserved. See History."),"error");
    return;
  }
  if (state.selectedWsId===m.wsId) toast(result.safety_snapshot_id
    ? L("已恢复，回滚前版本已保留","Restored. The previous version is saved.")
    : L("已恢复存档点","Checkpoint restored"),"success");
}

function rollbackDialog(m) {
  const p=m.preview;
  const button=(action,text,disabled,style="")=>'<button class="btn '+style+'" data-action="'+action+'" '+(disabled?"disabled":"")+'>'+esc(text)+'</button>';
  const title=m.undo?L("恢复回滚前版本","Restore pre-rollback version"):L("恢复到此存档点","Restore checkpoint");
  let body=m.loading?'<p role="status">'+esc(L("正在比对文件、暂存区和 Git 引用…","Checking files, the Git index and refs…"))+'</p>':"";
  if (m.error) {
    body+=m.error.data?.code==="ROLLBACK_PREVIEW_STALE" ? '<p role="alert">'+esc(L("工作区已变化，请重新预览。","Workspace changed. Preview again."))+'</p>' :
      renderInlineError(m.error,L("无法恢复，请检查工作区","Could not restore this workspace"));
  }
  if (m.recent) {
    body+='<p class="muted">'+esc(L("最近一笔相同目标的记录 ","Most recent receipt for this target ")+fmtDate(m.recent.updated_at)+
      (m.recent.committed ? L(" · 已提交"," · Committed") : L(" · 未提交"," · Not committed")))+'</p>';
    if (m.recent.preserved) body+='<p style="overflow-wrap:anywhere">'+esc(L("冲突副本 ","Retained copy ")+formatHomeDisplayPath(m.recent.preserved))+'</p>';
  }
  if (p) {
    const group=(label,rows)=>rows.length ? '<details class="retention-group"><summary>'+esc(label)+'</summary><ul tabindex="0" aria-label="'+esc(label)+'">'+
      rows.map(s=>'<li><code>'+esc(s)+'</code></li>').join("")+'</ul></details>':"";
    const saved=p.needs_safety_snapshot
      ? L("将先保存并验证当前文件和 Git 状态。可在历史中恢复回滚前版本。","Files and Git state will be saved and verified first. You can undo this restore in History.")
      : p.safety_snapshot_id
        ? L("回滚前版本可从此存档点恢复","The previous state is saved in")+" "+p.safety_snapshot_id
        : L("文件和 Git 状态与目标一致，无需新建保护点。","Files and Git state match. No new checkpoint needed.");
    body+='<p>'+esc(saved)+'</p>'+group(L("将变化的路径","Changed paths")+" · "+p.files_total,p.files)+
      group(L("Git 引用与索引","Git references and index"),p.git_changes)+group(L("暂存内容","Staged"),p.staged)+
      group(L("未跟踪文件","Untracked files"),p.untracked)+group(L("忽略文件","Ignored files"),p.ignored)+
      '<p class="muted">'+esc(L("每类最多列出 100 项。临时目录不受保护，恢复时将清空 ","Up to 100 entries per group. Temporary directories are excluded and will be cleared ")+p.excluded.join(", "))+'</p>';
  }
  const foot='<span></span><div class="tl-actions">'+button("close-modal",t("cancel"),m.busy)+
    (m.needsReview || m.error?.data?.code==="ROLLBACK_PENDING" ? "" : m.error ? button("retry-rollback",L("重新预览","Preview again"),false) :
    button("confirm-rollback",m.busy?L("正在恢复…","Restoring…"):title,!p||m.busy,"btn-primary"))+"</div>";
  return modalShell(title,m.name+" · "+m.wsId+" → "+m.snapId,body,foot);
}

function comparisonOption(s) {
  const label=String(s.message||"").startsWith("Before rollback to snap-")
    ? L("回滚前保护点","Safety checkpoint") : friendlySnapMessage(s.message);
  return diffPointLabel(s.snap_id)+" · "+label.slice(0,22)+" · "+fmtDate(s.created_at).slice(5,19);
}

function renderHistoryTab() {
  const d = state.detailResp.detail;
  const snaps = (d.snapshots || []).slice().reverse();
  const frozen = new Map(sortedDeliveries(true).map(del=>[del.snapshot_id,del]));
  const headId = d.workspace.head_snapshot_id;
  const health = d.health || {};
  const diffVisible = state.histDiffOpen || !!state.diffReport || !!state.diffError || state.diffLoading;

  let listHtml = '<div class="card card-pad tl-list">' +
    '<div class="card-head"><h2 class="card-title">' + icon("clock", 15) + " " + esc(t("timelineTitle")) + ' <span class="count-pill">' + snaps.length + "</span></h2>" +
      '<div class="tl-header-actions"><span class="muted" style="font-size:12px">' + esc(L("查看任意存档的变化", "Inspect changes")) + '</span><button type="button" class="link-btn" data-action="open-history-diff-picker">' + esc(L("选择存档对比", "Compare Checkpoints")) + "</button></div></div>" +
    '<p class="muted" style="margin:0 0 10px;font-size:12px;line-height:1.6">' + esc(L("目录与代码存档点（共 " + snaps.length + " 个）：保存整个工作区的目录与代码状态；下方「文档发布历史」仅记录已交付文档的发布版本。", "Directory & code checkpoints (" + snaps.length + "): capture the whole workspace files and Git state. Document versions below only track published deliverable documents.")) + "</p>" +
    '<p class="muted" style="margin:0 0 10px;font-size:12px">' + esc(L("存档点适合随时回看；需要不可修改的交付锁定版本请点击右上角「保存定稿」。", "Checkpoints are for revisiting anytime; click Save Snapshot (top right) for an immutable delivery version.")) + "</p>" +
    (state.lastMaterialized
      ? '<div class="alert alert-green" style="font-size:12px;padding:8px 10px"><div class="alert-body"><div>' + esc(L("已在 Finder 打开只读副本", "Read-only copy opened in Finder")) + '</div><div style="margin-top:6px"><button class="btn btn-sm" data-open-action="finder" data-path="' + esc(state.lastMaterialized.path) + '">' + icon("folder", 12) + "<span>" + esc(L("再次在 Finder 打开", "Open in Finder Again")) + "</span></button></div></div></div>"
      : "");

  const lastRestore = recoveryFor(d.workspace, snaps.length);
  if (state.recovery?.interrupted) listHtml+='<p role="alert">'+esc(state.recovery.interrupted.committed ?
    L("回滚已提交，需运行 afs repair 完成清理。","Rollback committed. Run afs repair to finish cleanup.") :
    L("回滚尚未提交，请先运行 afs repair。","Rollback interrupted before commit. Run afs repair first."))+'</p>';
  if (state.recovery?.conflict) listHtml+='<p role="alert" style="overflow-wrap:anywhere">'+esc(L("另存的冲突副本 ","Retained conflicting files ")+formatHomeDisplayPath(state.recovery.conflict.preserved))+'</p>';
  if (lastRestore && snaps.some(s=>s.snap_id===lastRestore.safety_snapshot_id)) {
    listHtml += '<div class="tl-actions retention-scope"><span class="muted">'+esc(L("回滚前版本 ","Previous state ")+diffPointLabel(lastRestore.safety_snapshot_id))+'</span>'+
      '<button class="btn btn-sm" data-undo-snap="'+esc(lastRestore.safety_snapshot_id)+'">'+esc(L("恢复回滚前版本","Restore pre-rollback version"))+'</button></div>';
  }
  if (!snaps.length) {
    listHtml += '<div class="empty-note" style="padding:18px">' + esc(t("noCheckpointYet")) + "</div>";
  } else {
    listHtml += snaps.map(s => {
      const meta = snapshotMetaFor(d, s.snap_id);
      const version = frozen.get(s.snap_id);
      const isLegacy = meta ? (!!meta.legacy || !meta.complete) : false;
      const busy = state.materializingSnap === s.snap_id;
      const effFrom = state.diffFrom || state.activeDiffFrom || (state.diffReport && state.diffReport.from);
      const isCompared = !!(state.histDiffOpen && effFrom && effFrom === s.snap_id);
      return '<div class="tl-row' + (isCompared ? " active-diff" : "") + '"' + (isCompared ? ' aria-current="true"' : "") + '>' +
        '<div class="tl-info">' +
          '<div style="display:flex;align-items:center;gap:6px;margin-bottom:3px;flex-wrap:wrap">' +
            '<span style="font-weight:600;font-size:13.5px">' + esc(friendlySnapMessage(s.message)) + "</span>" +
            (isLegacy ? '<span class="pill pill-amber" title="' + esc(t("legacySnapshotWarn")) + '">' + esc(t("legacySnapshot")) + "</span>" : "") +
          "</div>" +
          '<div style="display:flex;align-items:center;gap:8px;font-size:12px;color:var(--muted);flex-wrap:wrap">' +
            (version ? `<button class="link-btn ds-history-link" data-view-delivery="${esc(version.delivery_id)}" title="${L("查看交付详情","View delivery")}">${deliveryMark(deliveryStage(version))}${icon("arrowRight",12)}</button>` : "") +
            shaChip(s.snap_id, shortSha(String(s.snap_id).replace(/^snap-/, ""))) +
            (meta?.asset_ids?.length ? '<span title="' + esc(meta.asset_ids.map(id => assetTitle((state.detailResp.project_assets||[]).find(a=>a.asset_id===id)) || id).join(", ")) + '">' + icon("lock",12) + ' ' + esc(L(meta.asset_ids.length+" 份共享素材",assetUnits(meta.asset_ids.length,"shared asset"))) + '</span>' : "") +
            '<span class="num">' + esc(fmtDate(s.created_at)) + "</span><span>·</span><span>" + esc(L(s.file_count + " 个文件", s.file_count + " files")) + "</span>" +
          "</div>" +
        "</div>" +
        '<div class="tl-actions">' +
          (isLegacy ? "" : '<button class="btn btn-sm" data-restore-snap="'+esc(s.snap_id)+'">'+esc(L("恢复…","Restore…"))+'</button>') +
          '<button class="btn btn-sm" data-diff-snap="' + esc(s.snap_id) + '" title="' + esc(t("compareFromHere")) + '">' + icon("diff", 12) + '<span class="tl-full">' + esc(t("compareFromHere")) + '</span><span class="tl-short">' + esc(L("对比当前", "Compare")) + "</span></button>"  +
          '<button class="btn btn-sm btn-ghost" data-mat-snap="' + esc(s.snap_id) + '" ' + (busy ? "disabled" : "") + ' title="' + esc(t("browseReadonly")) + '">' + icon("eye", 13) + '<span class="tl-full">' + esc(busy ? t("browsing") : t("browseReadonly")) + '</span><span class="tl-short">' + esc(busy ? t("browsing") : L("打开只读副本", "Read-only copy")) + "</span></button>"  +
        "</div>" +
      "</div>";
    }).join("");
  }
  listHtml += "</div>";

  let diffCard = "";
  if (diffVisible) {
    const fromOpts = '<option value=""' + (!state.diffFrom ? " selected" : "") + ">" + esc(t("diffAutoFrom")) + "</option>" +
      snaps.map(s => '<option value="' + esc(s.snap_id) + '"' + (state.diffFrom === s.snap_id ? " selected" : "") + ">" + esc(comparisonOption(s)) + "</option>").join("");
    const toOpts = '<option value="live"' + (state.diffTo === "live" || !state.diffTo ? " selected" : "") + ">" + esc(t("diffLiveTo")) + "</option>" +
      snaps.map(s => '<option value="' + esc(s.snap_id) + '"' + (state.diffTo === s.snap_id ? " selected" : "") + ">" + esc(comparisonOption(s)) + "</option>").join("");

    const shortRef = diffPointLabel;
    const activePairLabel = (state.diffFrom || state.diffReport) ? (shortRef(state.diffFrom || (state.diffReport && state.diffReport.from)) + " → " + shortRef(state.diffTo || "live")) : "";
    diffCard = '<div class="card card-pad" id="historyDiffCard">' +
      '<div class="card-head"><h2 class="card-title">' + icon("diff", 15) + " " + esc(t("diffWorkbenchTitle")) + (activePairLabel ? ' <span class="mono muted" style="font-weight:500;font-size:12px">(' + esc(activePairLabel) + ")</span>" : "") + "</h2>" +
        '<button class="btn btn-sm" data-action="close-history-diff">' + icon("close", 12) + "<span>" + esc(L("关闭对比", "Close Diff")) + "</span></button></div>" +
      '<div class="diff-controls" style="margin-bottom:12px">' +
        '<div class="field-inline" style="flex:1;min-width:160px"><label for="diffFromSelect">' + esc(t("diffFromLabel")) + '</label><select class="input" id="diffFromSelect">' + fromOpts + "</select></div>" +
        '<div class="field-inline" style="flex:1;min-width:160px"><label for="diffToSelect">' + esc(t("diffToLabel")) + '</label><select class="input" id="diffToSelect">' + toOpts + "</select></div>" +
        '<button class="btn" data-action="run-diff" ' + (state.diffLoading ? "disabled" : "") + ">" + icon("diff", 14) + "<span>" + esc(state.diffLoading ? t("diffRunning") : t("runDiff")) + "</span></button>" +
      "</div>" + renderDiffResultHtml() +
    "</div>";
  }

  const versions = state.artifactVersions || [];
  const versionsTableInner =
    (state.artifactVersionsError
      ? renderInlineError(state.artifactVersionsError, t("historyVersionsTitle"), "retry-artifact-versions")
      : (state.artifactVersionsLoading && !versions.length
      ? '<div class="empty-note">' + esc(L("正在加载版本列表…", "Loading versions…")) + "</div>"
      : versions.length
        ? '<div class="muted" style="font-size:12px;padding:0 0 8px">' + esc(t("historyVersionsSub")) + '</div><div class="table-wrap"><table class="data-table"><thead><tr>' +
            "<th>" + esc(t("colVersion")) + "</th><th>" + esc(t("colPath")) + "</th><th>" + esc(t("colTitle")) + '</th><th class="r">' + esc(t("colSize")) + "</th><th>" + esc(t("colCreatedAt")) + "</th><th>" + esc(t("colActions")) + "</th>" +
          "</tr></thead><tbody>" +
          versions.map(v => "<tr>" +
            '<td><span class="pill pill-green">v' + esc(v.version_num) + "</span></td>" +
            '<td style="font-weight:500">' + esc(pathBasename(v.rel_path) || v.rel_path) + "</td>" +
            '<td>' + esc(v.title || "—") + "</td>" +
            '<td class="r num">' + fmtBytes(v.size_bytes) + "</td>" +
            '<td class="num muted">' + esc(fmtDate(v.created_at)) + "</td>" +
            '<td><div style="display:flex;gap:6px"><button class="btn btn-sm" data-preview-version="' + esc(v.version_id) + '">' + icon("eye", 12) + "<span>" + esc(t("previewVersionBtn")) + "</span></button>" +
              '<a class="btn btn-sm" href="' + esc(rawVersionUrl(d.workspace.ws_id, v.version_id)) + '" download="' + esc(pathBasename(v.rel_path) || "file") + '" target="_blank" rel="noopener noreferrer" aria-label="' + esc(L("下载原始文件 " + v.rel_path, "Download raw file " + v.rel_path)) + '" title="' + esc(L("下载原始文件", "Download raw")) + '">' + icon("open", 12) + "</a></div></td>" +
          "</tr>").join("") +
          "</tbody></table></div>"
        : '<div class="empty-note">' + esc(L("还没有发布过文档版本。", "No published document versions yet.")) + "</div>"));

  const versionsFold = '<details class="draft-bar" id="docVersionsFold"' + (state.docVersionsOpen ? " open" : "") + '><summary><span style="display:flex;align-items:center;gap:8px">' + icon("layers", 15) + "<span>" + esc(t("historyVersionsTitle")) + '</span><span class="count-pill">' + versions.length + '</span><span class="muted" style="font-size:12px;font-weight:400">' + esc(L("（仅文档发布版本）", "(document versions only)")) + "</span></span><span class=\"adv-caret\">" + icon("chevron", 14) + "</span></summary><div class=\"draft-bar-body\">" + versionsTableInner + "</div></details>";

  return '<div class="page-body section-stack">' +
    (diffCard
      ? '<div class="timeline-split" style="gap:14px">' + listHtml + diffCard + "</div>"
      : listHtml) +
    versionsFold +
    versionPreviewCardHtml() +
  "</div>";
}
