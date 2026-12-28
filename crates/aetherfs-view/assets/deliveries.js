function deliveryArtifactPreviewHtml(wsId, art, revoked) {
  if (!art) return '<div class="empty-note">' + esc(L("选择左侧文档查看定稿内容", "Select a document to preview its finalized content")) + "</div>";
  const vid = art.version_id;
  if (state.delivArtifactError) {
    return renderInlineError(state.delivArtifactError, t("previewFailed"), "retry-deliv-artifact");
  }
  if (state.delivArtifactLoading || !state.delivArtifactCache[vid]) {
    return '<div class="empty-note">' + esc(L("正在加载内容…", "Loading content…")) + "</div>";
  }
  const data = state.delivArtifactCache[vid];
  return '<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;margin-bottom:10px">' +
      '<div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap">' +
        '<span class="muted">' + icon("lock", 11) + " " + esc(revoked ? L("历史副本", "Historical copy") : t("immutableCasTag")) + (data.version_num ? " · v" + data.version_num : "") + "</span>" +
      "</div>" +
      '<div style="display:flex;gap:6px">' +
        '<button class="btn btn-sm" data-copy-text="' + esc(data.content || "") + '">' + icon("copy", 12) + "<span>" + esc(t("copyContent")) + "</span></button>" +
        '<a class="btn btn-sm" href="' + esc(rawVersionUrl(wsId, vid)) + '" target="_blank" rel="noopener noreferrer">' + icon("open", 12) + "<span>" + esc(L("原始文件", "Raw file")) + "</span></a>" +
      "</div>" +
    "</div>" + renderPreviewContentHtml(data, rawVersionUrl(wsId, vid), art.title || pathBasename(art.rel_path) || art.rel_path);
}

function renderFrozenDeliveryDetail(wsId, dd) {
  const del = dd.delivery || {};
  const revoked = deliveryStage(del) === "revoked";
  const did = del.delivery_id;
  const evidence = parseJsonArray(del.evidence_json);
  const selectedArt = (dd.artifacts || []).find(a => a.version_id === state.selectedDelivArtifactId) || (dd.artifacts || [])[0] || null;
  const verNumFor = (vid) => {
    const cached = state.delivArtifactCache[vid];
    if (cached && cached.version_num) return "v" + cached.version_num;
    const found = (state.artifactVersions || []).find(v => v.version_id === vid);
    return found ? "v" + found.version_num : "";
  };

  const allRepos = dd.repos || [];
  const changedRepos = allRepos.filter(r => Number(r.commits_ahead || 0) > 0 || parseJsonArray(r.changed_files_json).length > 0);
  const unchangedRepos = allRepos.filter(r => !(Number(r.commits_ahead || 0) > 0 || parseJsonArray(r.changed_files_json).length > 0));
  const reposRows = changedRepos.map(r => {
    const files = parseJsonArray(r.changed_files_json);
    const summaryTxt = repoDeliveredSummaryText(r.commits_ahead, files.length);
    return "<tr>" +
      '<td style="font-weight:600"><span class="mono">' + esc(r.rel_path === "." ? L("根目录仓库", "Root repo") : String(r.rel_path).split("/").pop()) + "</span>" +
        "</td>" +
      '<td class="num" style="font-weight:500">' + esc(summaryTxt) + (r.had_uncommitted ? '<div class="soft" style="font-size:12px">' + esc(L("含未提交改动补交", "Includes uncommitted edits")) + "</div>" : "") + "</td>" +
      "<td>" + (files.length ? advFold(L("文件 (" + files.length + ")", "Files (" + files.length + ")"), '<div class="mono" style="font-size:12px;max-width:260px;overflow-wrap:anywhere">' + esc(files.join("\n")) + "</div>") : '<span class="soft">—</span>') + "</td>" +
    "</tr>";
  }).join("");

  let plansHtml = "";
  if ((dd.plans || []).length) {
    const rows = dd.plans.slice().sort((a,b)=>String(b.updated_at).localeCompare(String(a.updated_at))).map(p => {
      const label=revoked && p.status==="planned" ? L("预检已失效","Preflight expired") :
        p.status==="planned" && p.plan_id!==del.progress?.latest_attempt?.plan_id ?
        L("仅预检，未执行","Preflight only, not executed") : planLabel(p.status);
      const mode = p.mode === "git" ? L("本地审阅分支","Review branch") : L("目录导出","Folder export");
      return `<tr><td>${esc(mode)}</td><td>${esc(label)}</td>
        <td class="mono ds-history-target">${esc(planTarget(p)||"—")}</td>
        <td class="num">${esc(fmtDate(p.updated_at||p.created_at))}</td></tr>`;
    }).join("");
    plansHtml = advFold(L("预检与交付记录（"+dd.plans.length+"）", "Preflight and delivery history ("+dd.plans.length+")"),
      '<div class="table-wrap table-flat"' + tableScrollAttrs() + '><table class="data-table"><thead><tr>' +
      [L("方式","Method"),L("结果","Result"),L("目标","Target"),L("更新时间","Updated")].map(x=>"<th>"+esc(x)+"</th>").join("") +
      "</tr></thead><tbody>" + rows + "</tbody></table></div>");
  }

  const techBody = '<div class="kv-grid">' +
    '<div class="kv-item"><span class="kv-k">delivery_id</span><span class="kv-v mono">' + esc(did || "—") + "</span></div>" +
    '<div class="kv-item"><span class="kv-k">snapshot_id</span><span class="kv-v mono">' + esc(del.snapshot_id || "—") + "</span></div>" +
    "</div>" +
    ((dd.artifacts || []).length ? '<div class="mono" style="font-size:12px;margin-top:6px;overflow-wrap:anywhere">' + (dd.artifacts || []).map(a => esc("version_id: " + a.version_id)).join("<br>") + "</div>" : "") +
    ((dd.repos || []).length ? '<div class="table-wrap" style="margin-top:8px"><table class="data-table"><thead><tr><th>' + esc(t("colRepo")) + "</th><th>base_commit</th><th>candidate_commit</th><th>origin_path</th></tr></thead><tbody>" +
      (dd.repos || []).map(r => "<tr><td class=\"mono\">" + esc(r.rel_path) + "</td><td>" + shaChip(r.base_commit) + "</td><td>" + shaChip(r.candidate_commit) + "</td><td class=\"mono\" style=\"font-size:12px\">" + esc(r.origin_path || "—") + "</td></tr>").join("") +
      "</tbody></table></div>" : "");

  return '<div class="card card-pad section-stack" style="min-width:0">' +
    (state.lastMaterializedDelivery && state.lastMaterializedDelivery.delivery_id === did
      ? '<div class="alert alert-green" style="margin-bottom:0">' + icon("checkCircle", 16) + '<div class="alert-body"><div>' + esc(L("只读代码目录已准备好", "Read-only code folder is ready")) + '</div><div style="margin-top:6px"><button class="btn btn-sm" data-open-action="finder" data-path="' + esc(state.lastMaterializedDelivery.path) + '">' + icon("folder", 12) + "<span>" + esc(t("openInFinder")) + "</span></button></div></div></div>"
      : "") +
    "<div>" +
      '<div class="ds-title"><h3>'+esc(del.title || L("未命名版本","Untitled version"))+'</h3>' +
        '<time>'+esc(L("定稿于 ","Finalized ")+fmtDate(del.created_at))+'</time></div>' +
      deliveryReceipt(dd) +
      (del.summary ? '<p class="ds-summary">' + esc(del.summary) + "</p>" : "") +
      '<div style="display:flex;gap:8px;flex-wrap:wrap">' +
        (revoked ? "" :
          '<button class="btn btn-sm btn-primary" data-apply-delivery="' + esc(did) + '">' + icon("arrowRight", 13) + "<span>" + esc(deliveryAction(del)) + "</span></button>") +
        '<button class="btn btn-sm" data-view-delivery-code="' + esc(did) + '">' + icon("code", 13) + "<span>" + esc(t("viewDeliveryCodeBtn")) + "</span></button>" +
        '<button class="btn btn-sm" data-materialize-delivery="' + esc(did) + '" ' + (state.materializingDeliveryCode ? "disabled" : "") + ">" + icon("folder", 13) + "<span>" + esc(state.materializingDeliveryCode ? t("materializingCode") : t("materializeDeliveryCodeBtn")) + "</span></button>" +
        (del.progress?.can_revoke ? '<button type="button" class="btn btn-sm btn-ghost" data-revoke-delivery="' +
          esc(did) + '">' + esc(L("撤销定稿…","Revoke…")) + '</button>' : "") +
      "</div>" +
      techDetail(L("技术明细", "Technical Details"), techBody) +
      artifactMatrix(dd.artifact_review, false) +
    "</div>" +

    "<div><div class=\"card-title\" style=\"margin-bottom:6px\">" + icon("shield", 14) + " " + esc(t("evidenceTitle")) + "</div>" +
      (evidence.length ? '<ul class="brief-list">' + evidence.map(ev => "<li>" + esc(ev) + "</li>").join("") + "</ul>" : '<div class="muted" style="font-size:12px">' + esc(t("noEvidence")) + "</div>") +
    "</div>" +

    "<div><div class=\"card-title\" style=\"margin-bottom:8px\">" + icon("git", 14) + " " + esc(L("代码改动", "Code Changes")) + ' <span class="count-pill">' + changedRepos.length + "</span></div>" +
      (changedRepos.length
        ? '<div class="table-wrap table-flat"' + tableScrollAttrs() + '><table class="data-table"><thead><tr><th>' + esc(L("仓库", "Repository")) + '</th><th>' + esc(L("改动摘要", "Summary")) + '</th><th>' + esc(L("明细", "Details")) + "</th></tr></thead><tbody>" + reposRows + "</tbody></table></div>" +
          (unchangedRepos.length ? '<div class="muted" style="font-size:12px;margin-top:6px">' + esc(L("另有 " + unchangedRepos.length + " 个仓库未改动（", "Plus " + unchangedRepos.length + " unchanged repo(s) (")) + unchangedRepos.map(r => esc(r.rel_path)).join("、") + esc(L("），保持原基线不产生新提交。", ") kept at baseline.")) + "</div>" : "")
        : '<div class="muted" style="font-size:12px">' + esc(allRepos.length ? L("本次定稿各仓库均无代码改动，仅包含下方文档与产物。", "No code changes in repositories for this delivery; documents & artifacts below.") : L("该交付未包含 Git 仓库改动，仅含文档与产物。", "This delivery contains documents and artifacts only.")) + "</div>") +
    "</div>" +

    "<div><div class=\"card-title\" style=\"margin-bottom:8px\">" + icon("doc", 14) + " " + esc(t("frozenArtifactsTitle")) + ' <span class="count-pill">' + (dd.artifacts || []).length + "</span></div>" +
      ((dd.artifacts || []).length
        ? '<div style="display:grid;grid-template-columns:minmax(180px,240px) minmax(0,1fr);gap:12px;align-items:start" class="art-ver-split">' +
            '<div>' + (dd.artifacts || []).map(a =>
              '<button class="unpub-item' + (selectedArt && selectedArt.version_id === a.version_id ? " active" : "") + '" style="align-items:flex-start;flex-direction:column;padding:8px 10px" data-deliv-art-version="' + esc(a.version_id) + '">' +
                '<div style="font-weight:600;font-size:13.5px;color:var(--text);overflow-wrap:anywhere">' + esc(a.title || pathBasename(a.rel_path) || a.rel_path) + "</div>" +
                '<div class="soft" style="font-size:12px">' + esc(fmtBytes(a.size_bytes)) + (verNumFor(a.version_id) ? " · " + verNumFor(a.version_id) : "") + "</div>" +
              "</button>").join("") + "</div>" +
            '<div style="padding:2px 0 2px 14px;border-left:1px solid var(--border);border-radius:0;background:transparent;min-width:0;max-height:480px;overflow:auto">' +
              (selectedArt ? '<div style="font-weight:600;font-size:12px;margin-bottom:8px;color:var(--muted)">' + esc(selectedArt.title || pathBasename(selectedArt.rel_path)) + "</div>" : "") +
              deliveryArtifactPreviewHtml(wsId, selectedArt, revoked) +
            "</div>" +
          "</div>"
        : '<div class="muted" style="font-size:12px">' + esc(L("该交付未绑定产物文件。", "No artifact files bound to this delivery.")) + "</div>") +
    "</div>" +
    plansHtml +
  "</div>";
}

function liveDraftPreviewHtml(wsId, files) {
  const queryPath = state.selectedFile;
  const info = files.find(f => (f.query_path || f.rel_path) === queryPath || f.rel_path === queryPath) || null;
  const isPubMode = state.draftPreviewPublished;
  const key = wsId + ":" + (queryPath || "") + ":" + (isPubMode ? "pub" : "draft");
  const data = state.previewCache[key];
  const absPath = info && !isPubMode ? info.abs_path : null;

  let contentHtml = "";
  if (state.previewError && state.previewErrorKey === key) {
    const isMissingPub = state.previewErrorStatus === 404;
    contentHtml = isMissingPub && isPubMode
      ? '<div class="alert alert-amber">' + icon("info", 16) + '<div class="alert-body">' + esc(t("noPublishedForFile")) + '<div style="margin-top:6px"><button class="link-btn" data-draft-preview-mode="draft">' + esc(L("返回当前草稿 →", "Back to Current Draft →")) + "</button></div></div></div>"
      : renderInlineError((typeof state.previewError === "object" && state.previewError) ? state.previewError : { status: state.previewErrorStatus || 500, data: { message: String(state.previewError || ""), error: "PREVIEW_ERROR" } }, L("预览加载失败", "Preview failed"), "retry-draft-preview");
  } else if (!data) {
    contentHtml = '<div class="empty-note">' + esc(L("正在加载预览…", "Loading preview…")) + "</div>";
  } else {
    contentHtml = renderPreviewContentHtml(data, isPubMode
      ? rawArtifactUrl(wsId, queryPath, true)
      : rawArtifactUrl(wsId, queryPath, false), queryPath);
  }

  const canPub = info && hasAnyPublished(wsId, info);
  const pubLink = isPubMode
    ? '<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap"><span class="pill pill-green">' + icon("lock", 11) + " " + esc(L("上次发布版本", "Last published")) + '</span><span class="muted" style="font-size:12px">' + esc(t("viewingPublishedNote")) + '</span><button class="link-btn" data-draft-preview-mode="draft">' + esc(L("返回当前草稿", "Back to Current Draft")) + "</button></div>"
    : (canPub
      ? '<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap"><button class="link-btn" data-draft-preview-mode="published">' + esc(L("上次发布 · 查看已发布内容", "Last published · View published content")) + '</button><span class="soft" style="font-size:12px">·</span><span class="muted" style="font-size:12px">' + esc(L("当前显示实时草稿", "Showing live draft")) + "</span></div>"
      : '<div class="muted" style="font-size:12px">' + esc(L("当前草稿 · 尚未发布过版本", "Current draft · Not published yet")) + "</div>");

  return '<div class="card preview-stage" style="min-height:380px">' +
    '<div class="preview-head" style="flex-direction:column;align-items:stretch;gap:8px;padding:12px 14px">' +
      '<div style="display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap">' +
        '<div style="min-width:0"><div style="font-weight:600;font-size:13.5px;overflow-wrap:anywhere">' + esc(queryPath || "—") + "</div></div>" +
        (absPath ? '<div style="display:flex;gap:6px;flex-wrap:wrap"><button class="btn btn-sm" data-open-action="quicklook" data-path="' + esc(absPath) + '">' + icon("eye", 12) + "<span>Quick Look</span></button>" +
          '<button class="btn btn-sm" data-open-action="finder" data-path="' + esc(absPath) + '">' + icon("folder", 12) + "<span>Finder</span></button></div>" : "") +
      "</div>" +
      pubLink +
    "</div>" +
    '<div class="preview-body" style="max-height:520px;padding:16px 18px">' + contentHtml + "</div>" +
  "</div>";
}

function hasAnyPublished(wsId, info) {
  if (!info) return false;
  const d = state.detailResp.detail;
  const arts = d.artifacts || [];
  return arts.some(a => a.rel_path === info.rel_path) || info.published;
}

function renderDeliveriesWorkbenchTab() {
  const wsId = state.detailResp.detail.workspace.ws_id;
  const deliveries = sortedDeliveries(true);

  if (!state.selectedDeliveryId || !deliveries.some(d => d.delivery_id === state.selectedDeliveryId)) {
    state.selectedDeliveryId = (sortedDeliveries()[0] || deliveries[0])?.delivery_id || null;
  }

  let secA = "";
  if (state.deliveryDetailError) {
    secA = renderInlineError(state.deliveryDetailError, L("加载交付详情失败", "Failed to load delivery detail"), "retry-delivery-detail");
  } else if (!deliveries.length) {
    secA = '<div class="card card-pad"><div class="empty-note" style="padding:22px 12px">' + icon("box", 28) +
      '<div style="font-weight:600;color:var(--text);margin:8px 0 4px;font-size:13.5px">' + esc(t("noFrozenDeliveries")) + "</div>" +
      '<div style="max-width:480px;margin:0 auto;font-size:12px">' + esc(t("noFrozenDeliveriesDesc")) + "</div>" +
      '<div style="margin-top:12px"><button class="btn" data-action="open-create-delivery" ' + (state.detailResp.detail.workspace.state !== "active" ? "disabled" : "") + ">" + icon("lock", 14) + "<span>" + esc(t("freezeDeliveryBtn")) + "</span></button></div>" +
    "</div></div>";
  } else {
    const dd = (state.selectedDeliveryDetail && state.selectedDeliveryDetail.delivery.delivery_id === state.selectedDeliveryId)
      ? state.selectedDeliveryDetail : null;
    secA = '<div style="display:grid;grid-template-columns:280px minmax(0,1fr);gap:14px;align-items:start" class="deliv-master-grid">' +
      '<div class="card" style="padding:10px;max-height:calc(100vh - 220px);overflow:auto">' +
        deliveries.map(deliveryMenuRow).join("") +
      "</div>" +
      (dd ? renderFrozenDeliveryDetail(wsId, dd) :
        '<div class="card card-pad"><div class="empty-note">' + esc(state.deliveryDetailLoading ? L("正在加载交付详情…", "Loading delivery…") : L("选择左侧交付查看", "Select a delivery")) + "</div></div>") +
    "</div>";
  }

  const secB = renderArtifactsDraftSection(sortedDeliveries().length);

  return '<div class="page-body section-stack">' +
    '<div class="section-heading" style="margin-bottom:0"><div><h2>' + icon("lock", 15) + " " + esc(t("frozenSectionTitle")) + ' <span class="count-pill">' + deliveries.length + "</span></h2>" +
      '<p class="card-desc">' + esc(t("frozenSectionSub")) + "</p></div></div>" +
    secA +
    secB +
  "</div>";
}

function deliverablesList(resp) {
  return (resp && (resp.deliverables_files || resp.outputs_files)) || [];
}
