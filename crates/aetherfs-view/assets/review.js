// The review reader has independent selection and request lifetimes from the
// full code and folder browsers. The inspector always identifies its delivery.
function reviewState() {
  const id = state.selectedWsId;
  if (state.review?.id !== id) {
    state.review = {id, source:"", selected:null, peer:null, loading:false, sequence:0, request:0,
      peers:[], frozen:null, file:null, error:null, limit:60, inspector:false};
  }
  return state.review;
}

function reviewRows(r) {
  if (r.source) {
    if (r.frozen?.delivery.delivery_id !== r.source) return [];
    return r.frozen.repos.flatMap(repo => parseJsonArray(repo.changed_files_json).map(file => ({
      repo, path: repo.rel_path === "." ? file : repo.rel_path + "/" + file, status:"", frozen:true
    })));
  }
  const result = (state.detailResp.repo_changes || []).flatMap(repo =>
    (repo.changes || []).map(change => ({...change,repo})));
  if (result.length) return result;
  const files = (state.detailResp.artifact_review || []).filter(f => f.source_dir).map(f => ({
    root:f.source_dir, path:f.rel_path, status:"", draft:f.export_hash !== f.draft_hash
  }));
  const docs = (state.overviewAssets?.docsTree?.files || []).map(f => ({root:"docs",path:f.rel_path}));
  return files.concat(docs);
}

function reviewEndpoint(r, row) {
  const base = "/api/workspaces/" + encodeURIComponent(r.id);
  if (row.root === "outputs") return base + "/artifact-content?path=" + encodeURIComponent("outputs/"+row.path);
  if (row.root) return base + "/files/content?root=" + row.root + "&path=" + encodeURIComponent(row.path);
  const path = r.peer?.other_path || row.path;
  const scope = r.peer ? "/api/workspaces/" + encodeURIComponent(r.peer.ws_id) :
    r.source ? "/api/deliveries/" + encodeURIComponent(r.source) : base;
  return scope + "/code-view/file?path=" + encodeURIComponent(path);
}

async function readReviewFile(r, row, peer) {
  const request = ++r.request;
  r.selected = row; r.peer = peer || null; r.file = r.error = null; r.loading = true;
  try {
    const file = await apiFetch(reviewEndpoint(r, row));
    if (state.review !== r || r.request !== request || !loadedWorkspace(r.id)) return;
    r.file = file;
  } catch(err) {
    if (state.review !== r || r.request !== request) return;
    r.error = localizeError(err);
  } finally {
    if (state.review === r && r.request === request) {
      r.loading = false;
      if (loadedWorkspace(r.id) && state.activeTab === "task") render();
    }
  }
}

async function loadReview(r) {
  const source = r.source;
  const key = ++r.sequence;
  const did = source || sortedDeliveries()[0]?.delivery_id;
  const repos = state.detailResp.repo_changes || [];
  const overlap = !source && repos.some(repo => repo.changed_files > 0) && getWorkspaces().length > 1;
  r.fetching = true;
  try {
    const [frozen, peers] = await Promise.all([
      did ? fetchDeliveryReceipt(r.id,did) : null,
      overlap ? apiFetch("/api/workspaces/" + encodeURIComponent(r.id) + "/overlaps").catch(()=>null) : null
    ]);
    if (state.review !== r || key !== r.sequence || !loadedWorkspace(r.id) || source !== r.source) return;
    if (!did || frozen) r.frozen = frozen;
    r.peers = peers?.ws_id === r.id ? peers.peers : [];
    r.peerError = overlap && !peers;
  } catch(err) {
    if (state.review === r && key === r.sequence) r.loadError = localizeError(err);
  } finally {
    if (state.review === r && key === r.sequence) {
      r.fetching = false;
      if (loadedWorkspace(r.id) && state.activeTab === "task") render();
    }
  }
}

function reviewDiff(file) {
  if (file.is_binary) return '<p class="review-note">' + esc(t("codeBinaryNote")) + '</p>';
  const hunks = file.diff_hunks || [];
  if (!hunks.length) return file.content ? renderHighlightedCode(file.content, file.language, file.path) :
    '<p class="review-note">' + esc(t("diffNoChanges")) + '</p>';
  let budget = 600;
  const rows = [];
  for (const h of hunks) {
    let left = h.old_start, right = h.new_start;
    if (rows.length) rows.push('<div class="gap-line">···</div>');
    for (const line of h.lines) {
      if (--budget < 0) break;
      const sign = line[0], add = sign === "+", del = sign === "-";
      const text = line.slice(1).replace(/\r?\n$/, "");
      rows.push(`<div class="delta-line ${add ? "added" : del ? "removed" : ""}"><span>${add?"":left++}</span><span>${del?"":right++}</span><b>${add||del ? sign : ""}</b><code>${esc(text || " ")}</code></div>`);
    }
    if (budget < 0) break;
  }
  return '<div class="delta-lines" tabindex="0">' + rows.join("") + '</div>' +
    (budget < 0 || file.truncated ? '<p class="review-note">' + esc(L("预览有截断，请在代码页查看。","Preview truncated. Open Code to inspect.")) + '</p>' : "");
}

function reviewReader(r, row) {
  const file = r.file;
  const peers = r.peers.filter(p => p.path === row.path && !row.root);
  const peerLinks = peers.length ? `<div class="compare-sources">${icon("split",14)}<span>${esc(L("共同基线","Shared base"))} ${esc(shortSha(peers[0].base_commit))}</span>
    <button data-peer="" aria-pressed="${!r.peer}">${esc(L("当前任务","This task"))}</button>
    ${peers.map(p=>`<button data-peer="${esc(p.ws_id)}" title="${esc(p.ws_id)}" aria-pressed="${r.peer?.ws_id===p.ws_id}">${esc(p.name)} · ${esc(p.ws_id.slice(-4))}</button>`).join("")}</div>` : "";
  let content = "";
  if (r.error) content = '<p class="review-note">' + esc(r.error) + '</p>';
  else if (r.loading || !file) content = '<div class="reader-pending" role="status">' + esc(L("正在读取…","Reading…")) + '</div>';
  else if (row.root === "outputs") content = renderPreviewContentHtml(file, rawArtifactUrl(r.id,row.path,false), row.path);
  else if (row.root) content = renderRichFilePreviewHtml(row.root + "View", {root:row.root}, file);
  else content = reviewDiff(file);
  return `<div class="review-reader">${peerLinks}${content}</div>`;
}

function reviewRow(r, row, i) {
  const expanded = r.selected?.path === row.path && r.selected?.root === row.root;
  const peer = !row.root && r.peers.some(p=>p.path===row.path);
  const parts = row.path.split("/"), name = parts.pop();
  const artifact = !r.source && row.path.startsWith("artifacts/") &&
    state.detailResp.artifact_review?.find(a => "artifacts/" + a.rel_path === row.path);
  const status = artifact && !artifact.in_git ? L("不进 Git","Outside Git") : row.root ? (row.root === "docs" ? L("文档","Doc") : row.draft ? L("草稿","Draft") : L("已发布","Published")) :
    row.frozen ? L("定稿内容","Frozen content") : row.uncommitted ? L("未提交","Uncommitted") : L("已提交","Committed");
  const counts = expanded && !row.root && r.file && !r.peer ?
    `<span class="delta-count"><span>+${r.file.added_lines}</span> <span>−${r.file.removed_lines}</span></span>` : "";
  return `<div class="review-item${expanded?" expanded":""}"><button class="review-row" data-review-row="${i}" aria-expanded="${expanded}" title="${esc(row.path)}">
    <span class="disclosure">${icon("chevron",12)}</span>${icon(row.root || /\.md$/.test(name) ? "doc":"file",16)}
    <span class="review-filename">${esc(name)}</span><span class="review-directory">${esc(parts.join("/") || row.root || "")}</span>
    ${peer ? '<span class="overlap-mark" title="'+esc(L("同一基线下有其他任务改动此路径","Also edited in another task"))+'">'+icon("split",14)+'</span>':""}
    ${counts}<span class="file-state">${esc(status)}</span><span class="change-letter">${esc(row.status)}</span>
    </button>${expanded?reviewReader(r,row):""}</div>`;
}

function inspectorList(rows) {
  return rows.map(([attrs,symbol,label,meta])=>`<button class="inspector-link" ${attrs} title="${esc(label)}">${icon(symbol,15)}<span>${esc(label)}</span><small>${esc(meta||"")}</small></button>`).join("");
}

function renderInspector(r, d, oa) {
  const id = r.id, ctx = state.contextResp || {}, version = r.frozen;
  const delivery = version?.delivery, evidence = parseJsonArray(delivery?.evidence_json || "[]");
  const origins = d.operation_origins || {};
  const issued = delivery && Object.hasOwn(origins, delivery.delivery_id)
    ? origins[delivery.delivery_id] || L("本机宿主","Local host") : L("未知","Unknown");
  const rows = r.source ? version?.artifact_review || [] : state.detailResp.artifact_review || [];
  const files = rows.slice(0,6).map(row=>{
    const published = row.version_num ? "v"+row.version_num : "";
    const draft = row.draft_hash && row.draft_hash !== row.export_hash;
    return [r.source || !row.source_dir ? 'data-view-delivery="'+esc(delivery?.delivery_id || "")+'"' :
       'data-overview-artifact="'+esc(row.rel_path)+'"', "doc", row.rel_path,
       [draft?L("草稿","Draft"):"",published].filter(Boolean).join(" · ")];
  });
  const snaps = (d.snapshots || []).slice(-3).reverse().map(s=>[
    'data-overview-snap="'+esc(s.snap_id)+'"',"clock",friendlySnapMessage(s.message)||s.snap_id,fmtRelativeTime(s.created_at)]);
  const sessions = (oa.sessions || []).slice(0,4).map(s=>[
    'data-overview-session="'+esc(s.session_id)+'" data-agent="'+esc(s.agent)+'"',"terminal",s.title||s.agent,fmtRelativeTime(s.updated_at_ms)]);
  const docs = (oa.docsTree?.files || []).slice(0,3).map(f=>['data-overview-doc="'+esc(f.rel_path)+'"',"doc",f.rel_path,""]);
  const commands = ["codex","claude","agy","dsh"].map(agent=>terminalBlock("afs "+agent+" "+shellCommandQuote(id))).join("") +
    terminalBlock("afs run --ws "+shellCommandQuote(id)+" --profile generic -- <command>");
  const latest = delivery ? `<button class="version-link" data-view-delivery="${esc(delivery.delivery_id)}">${icon("box",16)}${esc(delivery.title)}${icon("chevron",12)}</button>
      ${deliveryReceipt(version,true)}
      <p class="detail-caption">${esc(delivery.delivery_id)} · ${esc(fmtRelativeTime(delivery.created_at))}</p>
      <p class="detail-caption">${esc(L("定稿发起方","Initiated by"))} · ${esc(issued)}</p>
      ${delivery.summary?'<p class="version-summary">'+esc(delivery.summary)+'</p>':""}
      ${version.artifacts.map(a=>`<div class="target-ref">${icon("doc",14)}<span>${esc(a.rel_path)}</span><small>${esc(a.version_id)}</small></div>`).join("")}
      ${evidence.length?'<div class="evidence"><span>'+esc(L("提交的验证记录","Reported evidence"))+'</span>'+evidence.map(e=>'<p>'+esc(e)+'</p>').join("")+'</div>':""}
` :
    `<p class="inspector-empty">${esc(r.loadError || (r.fetching ? L("正在读取版本…","Loading…") : L("尚未定稿","No frozen delivery")))}</p>`;
  return `<aside class="review-inspector${r.inspector?" shown":""}" aria-label="${esc(L("检查器","Inspector"))}">
    <section><h3>${esc(r.source?L("选中定稿","Selected delivery"):L("最近定稿","Latest delivery"))}<button class="icon-btn inspector-close" data-review-toggle>${icon("close",14)}</button></h3>${latest}</section>
    <section><h3>${esc(r.source?L("定稿时的产物","Frozen artifacts"):L("当前产物","Working artifacts"))}<button class="link-btn" data-action="overview-goto-deliveries">${esc(L("全部","All"))}</button></h3>
      ${inspectorList(files)||'<p class="inspector-empty">'+esc(L("暂无产物","No artifacts"))+'</p>'}
      ${docs.length?'<h4>'+esc(L("文档","Documents"))+'</h4>'+inspectorList(docs):""}
      ${inspectorList([['data-review-tab="inputs"',"folder",L("输入素材","Inputs"),((oa.docsTree?.counts?.inputs||0)+(d.mounted_assets?.length||0))||""]])}</section>
    <section><h3>${esc(L("存档点","Checkpoints"))}<button class="icon-btn" data-action="open-checkpoint-modal" ${d.workspace.state!=="active"?"disabled":""} title="${esc(t("newCheckpointBtn"))}">${icon("plus",15)}</button></h3>
      ${inspectorList(snaps)||'<p class="inspector-empty">'+esc(L("暂无存档","No checkpoints"))+'</p>'}</section>
    <section><h3>${esc(L("最近会话","Recent sessions"))}</h3>${inspectorList(sessions)}
      ${ctx.managed?'<p class="detail-caption">'+esc(L("托管中","Managed"))+' · '+esc(ctx.session_id)+'</p>':""}
      ${advFold(L("终端命令","Terminal commands"),commands)}</section>
  </aside>`;
}

function renderCurrentTaskTab() {
  const response = state.detailResp, d = response.detail, w = d.workspace;
  const oa = state.overviewAssets, ctx = state.contextResp || {};
  if (oa.wsId !== w.ws_id && !oa.loading) setTimeout(() => ensureOverviewAssetsLoaded(false), 0);
  const r = reviewState();
  const versions = sortedDeliveries();
  if (r.response !== response) {
    r.request++;
    r.response = response;
    r.selected = null; r.file = null; r.error = null; r.loadError = null;
    r.frozen = null; r.peers = []; r.autoselect = true;
    if (!versions.some(v => v.delivery_id === r.source)) r.source = "";
    if (w.state !== "active" && !r.source && versions.length) r.source = versions[0].delivery_id;
    loadReview(r);
  }
  const live = !r.source;
  const repos = live ? response.repo_changes || [] : r.frozen?.repos || [];
  const files = reviewRows(r);
  const hasGit = repos.length > 0;
  const changed = files.filter(x=>!x.root);
  const ahead = repos.reduce((sum,repo)=>sum+Number(repo.commits_ahead || 0),0);
  const counts = repoScopeStats(repos);
  const overlaps = changed.filter(x=>r.peers.some(p=>p.path===x.path));
  const goal = ctx.goal && !/填写本次任务/.test(ctx.goal) ? ctx.goal : "";
  const blockers = countRealBlockers(ctx.blockers || extractStatusBlockers(ctx.status_md || response.status_md));
  if (r.autoselect && files.length && !r.fetching) {
    r.autoselect = false;
    const first = overlaps[0] || files.find(f=>f.status==="M") || files[0];
    readReviewFile(r,first);
  }
  const picker = versions.length ? `<div class="review-picker">${icon(live?"layers":"lock",14)}
    <select id="reviewSource" aria-label="${esc(L("选择审阅版本","Review version"))}">
     <option value="" ${live?"selected":""}>${esc(L("工作副本","Working copy"))}</option>
     ${versions.map(v=>`<option value="${esc(v.delivery_id)}" ${v.delivery_id===r.source?"selected":""}>${esc(v.title+" · "+stageName(deliveryStage(v))+" · "+v.delivery_id.slice(-6))}</option>`).join("")}
    </select>${icon("chevron",12)}</div>` : "";
  const statButton = (mode,n) => {
    const label = n === null ? (counts.unavailable ? L("定稿对比不可用","Comparison unavailable") : L("尚无定稿","No freeze")) : scopeLabel(mode) + " " + n;
    return `<button type="button" data-review-scope="${mode}" title="${esc(scopeHint(mode,counts))}" ${n===null?"disabled":""}>${esc(label)}</button>`;
  };
  const summary = live ?
    `<span>${icon("git",14)} ${esc(L("累计 "+ahead+" 个提交","Cumulative · "+ahead+(ahead===1?" commit":" commits")))}</span>
     ${statButton("changed",counts.changed)}${statButton("uncommitted",counts.uncommitted)}${statButton("since_delivery",counts.since_delivery)}` :
    `<span>${icon("lock",14)} ${esc(repoDeliveredSummaryText(ahead,changed.length))}</span>`;
  const stats = hasGit ? '<div class="review-stats">' + summary + '</div>' : "";
  const sourceTitle = live ? L("累计改动","Cumulative changes") : L("定稿变更","Frozen changes");
  const label = hasGit && (!files.length || changed.length) ? sourceTitle : L("文件与产物","Files & artifacts");
  const lines = [];
  let lastRepo = null;
  for (const [i,row] of files.slice(0,r.limit).entries()) {
    const repo = row.repo;
    if (repo && repo !== lastRepo) {
      lastRepo = repo;
      const rel = repo.rel_path, base = repo.base_commit || "";
      const title = rel==="." ? pathBasename(repo.origin_path || w.origin_path) || L("根仓库","Root repository") : rel;
      lines.push(`<div class="review-repo"><button data-overview-repo="${esc(rel)}">${icon("folder",15)} ${esc(title)}</button>
      <code title="${esc(base)}">${base?esc(shortSha(base))+" → ":""}${esc(shortSha(repo.candidate_commit || repo.head_commit || "") || "HEAD")}</code></div>`);
    }
    lines.push(reviewRow(r, row, i));
  }
  if (files.length > r.limit) lines.push(`<button class="link-btn" data-review-more>${esc(L("显示更多","Show more"))} (${files.length-r.limit})</button>`);
  if (!lines.length && !live && r.frozen?.artifacts.length) {
    lines.push(artifactMatrix(r.frozen.artifact_review,false),`<button class="link-btn" data-view-delivery="${esc(r.source)}">${esc(L("查看定稿文件","View delivery files"))} →</button>`);
  }
  const empty = `<div class="review-empty">${icon(hasGit?"git":"folder",36)}
    <strong>${esc(r.fetching?L("正在加载…","Loading…"):r.loadError || (hasGit?L("尚无文件变更","No file changes"):L("工作区已就绪","Workspace ready")))}</strong>
    <p>${esc(w.state!=="active"?L("此工作区已脱水，请从历史记录查看。","Archived. Browse History."):
      hasGit?L("可以浏览基线文件，或启动 Agent 继续工作。","Browse the baseline or start an agent."):L("可导入素材，或将工作成果放入 artifacts/。","Import inputs or save work under artifacts/."))}</p>
    <button class="btn" data-review-tab="${hasGit?"code":"inputs"}">${icon(hasGit?"code":"image",15)}${esc(hasGit?L("浏览代码","Browse code"):L("查看素材","View inputs"))}</button></div>`;
  return `<div class="review-layout">
    <main class="review-main">
      <div class="review-heading"><h2>${esc(label)}</h2>${picker}
        <button class="icon-btn inspector-toggle" data-review-toggle aria-label="${esc(L("检查器","Inspector"))}" aria-expanded="${r.inspector}">${icon("inspector",17)}</button></div>
      ${stats}
      ${deliveryGlance(r.frozen)}
      ${renderHealthBanners(d)}
      ${overlaps.length?`<div class="review-overlap">${icon("split",15)}<span>${esc(L(overlaps.length+" 个文件也在其他任务中修改，可展开对比。",overlaps.length+(overlaps.length===1?" file":" files")+" shared with other tasks. Expand to compare."))}</span></div>`:""}
      ${r.peerError?'<p class="review-note">'+esc(L("暂时无法比较其他任务","Other tasks unavailable"))+'</p>':""}
      <div class="review-files">${lines.join("")||empty}</div>
      <div class="review-links">
        <button class="link-btn" data-review-tab="code">${icon("code",14)}${esc(L("查看全部代码","All code"))}</button>
        <button class="link-btn" data-action="open-brief-drawer">${icon("doc",14)}${esc(goal || L("目标与进度","Task brief"))}${blockers ? " · "+blockers+" "+esc(L("项阻塞","blockers")):""}</button>
        <button class="link-btn" data-parallel>${icon("plus",14)}${esc(L("另开并行任务","New parallel task"))}</button>
      </div>
    </main>
    ${r.inspector?'<button class="inspector-mask" data-review-toggle aria-label="'+esc(t("close"))+'"></button>':""}
    ${renderInspector(r,d,oa)}
  </div>`;
}

function reviewClick(target) {
  if (!loadedWorkspace(state.selectedWsId) || state.activeTab !== "task" || state.modal) return false;
  const row = target.closest("[data-review-row]"), peer = target.closest("[data-peer]"),
    tab = target.closest("[data-review-tab]"), r = reviewState();
  const scope = target.closest("[data-review-scope]");
  if (scope) {
    switchToTab("code", {codeSourceKind:"live",filterMode:scope.dataset.reviewScope});
    return true;
  }
  if (row) {
    const item = reviewRows(r)[Number(row.dataset.reviewRow)];
    if (!item) return true;
    if (row.getAttribute("aria-expanded") === "true") { r.selected = null; ++r.request; }
    else readReviewFile(r,item);
    render();
  } else if (peer && r.selected) {
    readReviewFile(r,r.selected,r.peers.find(p=>p.path===r.selected.path && p.ws_id===peer.dataset.peer));
    render();
  } else if (tab) {
    r.inspector = false;
    switchToTab(tab.dataset.reviewTab,tab.dataset.reviewTab === "code" ?
      {codeSourceKind:r.source?"delivery":"live",deliveryId:r.source,filterMode:"all"} : {});
  } else if (target.closest("[data-review-toggle]")) {
    r.inspector = !r.inspector;
    render();
    document.querySelector(r.inspector?".inspector-close":".inspector-toggle")?.focus();
  } else if (target.closest("[data-review-more]")) {
    r.limit += 60; render();
  } else if (target.closest("[data-parallel]")) {
    const w = state.detailResp.detail.workspace;
    openWsModal(w.project_id || "");
    const form = state.modal.form;
    form.sourcePath = w.head_snapshot_id || w.origin_path || "";
    if (r.source && r.frozen?.delivery?.delivery_id === r.source) {
      form.sourcePath = r.frozen.delivery.snapshot_id;
    }
    form.name = w.name + L(" · 并行任务", " · Parallel");
    renderModal();
  } else return false;
  return true;
}

document.addEventListener("change", event=>{
  if (event.target.id !== "reviewSource" || !loadedWorkspace(state.selectedWsId)) return;
  const r = reviewState();
  r.source = event.target.value;
  r.request++; r.response = null; r.limit = 60;
  render();
});
document.addEventListener("keydown", event=>{
  if (event.key === "Escape" && state.review?.inspector && !state.modal && !state.briefDrawerOpen) {
    state.review.inspector = false; render(); document.querySelector(".inspector-toggle")?.focus();
  }
});
