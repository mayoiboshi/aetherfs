function storageTabs(cleanup) {
  return `<div class="seg-toggle storage-tabs" role="group" aria-label="${esc(L("空间用量","Storage"))}">
    <button type="button" data-scratch-action="ledger" class="${cleanup?"":"active"}" aria-pressed="${!cleanup}">${L("空间概览","Overview")}</button>
    <button type="button" data-scratch-action="list" class="${cleanup?"active":""}" aria-pressed="${cleanup}">${L("清理 scratch","Clean scratch")}</button>
  </div>`;
}

function scratchEntry(ws) {
  return `<button type="button" class="btn btn-sm" data-scratch-action="${ws?"one":"list"}" data-scratch-id="${esc(ws)}">
    ${icon(ws?"trash":"drive",13)} ${ws ? L("清理本区 scratch…","Clean this scratch…") : L("管理所有工作区…","Manage all workspaces…")}</button>`;
}

function scratchReason(status) {
  return ({
    empty:L("已为空","Empty"), archived:L("已归档","Archived"), unmanaged:L("非托管目录","Not managed"),
    keep_marker:L("含 .afs-keep 保留标记","Protected by .afs-keep"),
    repository:L("含 Git 仓库","Contains Git repo"), busy:L("使用中","In use"),
    recovery:L("有文件待核对","Review retained files"),
    busy_unknown:L("无法确认占用","Usage check failed"), identity_review:L("需核对标识","Review identity"),
    missing:L("无此目录","No folder"), read_only:L("只读目录","Read-only folder"),
    special:L("含特殊文件","Special files")
  })[status] || L("暂不可清理","Unavailable");
}

function scratchProject(row) {
  return getProjects().find(p => p.project_id === row.project_id)?.name || L("独立工作区","Standalone");
}
function scratchVisible(m) {
  const q = m.query.trim().toLowerCase();
  return m.rows.filter(row => (!m.eligible || row.status === "ready") &&
    (!q || [row.name,row.ws_id,scratchProject(row)].some(s => s.toLowerCase().includes(q))));
}
function scratchSize(rows) {
  return fmtBytes(rows.reduce((n,row) => n+(row.usage?.logical_bytes || 0),0));
}
function scratchRows(m) {
  const totals = new Map((state.ledger?.workspaces || []).map(w => [w.ws_id,w.space_accounting]));
  const rows = scratchVisible(m);
  return rows.map(row => {
    const ready = row.status === "ready", id = esc(row.ws_id);
    const total = totals.get(row.ws_id), s = row.usage;
    const title = row.name || row.ws_id;
    const label = L("清理 ","Clean ") + title;
    return `<li class="scratch-row" data-scratch-row="${id}">
      <input type="checkbox" data-scratch-select="${id}" aria-label="${esc(L("选择 ","Select ")+title)}"
        ${ready?"":"disabled"} ${m.selected.has(row.ws_id)?"checked":""}>
      <div class="scratch-name"><strong>${esc(title)}</strong><small>${esc(scratchProject(row))} · ${id}</small>
        ${(row.recovery||[]).map(p=>`<small class="scratch-recovery">${esc(formatHomeDisplayPath(p))}</small>`).join("")}</div>
      <div class="scratch-total num"><span>${L("工作区总量","Workspace")}</span>
        ${!total && state.ledgerBusy ? "…" : fmtBytes(total?.logical_bytes)}</div>
      <div class="scratch-bytes num"><span>scratch</span> ${fmtBytes(s?.logical_bytes)}</div>
      <div class="scratch-private num"><span>${L("临时文件独占","Private")}</span> ${fmtBytes(s?.private_bytes)}</div>
      <div class="scratch-command">${ready ? `<button type="button" class="btn btn-sm" data-scratch-action="one"
        data-scratch-id="${id}" aria-label="${esc(label)}">${L("清理…","Clean…")}</button>` :
        `<small>${esc(scratchReason(row.status))}</small>`}</div>
    </li>`;
  }).join("") || `<li class="empty-note">${L("没有符合条件的工作区","No matching workspaces")}</li>`;
}

function updateScratchSelection(m) {
  const all = root_query("#scratchAll");
  if (!all || state.modal !== m || m.phase !== "list") return;
  const ready = scratchVisible(m).filter(r => r.status === "ready");
  const count = ready.filter(r => m.selected.has(r.ws_id)).length;
  all.checked = !!ready.length && count === ready.length;
  all.indeterminate = count > 0 && !all.checked;
  all.disabled = !ready.length;
  const selected = m.rows.filter(r => m.selected.has(r.ws_id));
  root_query("#scratchSelected").textContent = L("已选 "+selected.length+" 个工作区",selected.length+" selected") +
    " · " + scratchSize(selected);
  root_query('[data-scratch-action="preview"]').disabled = !selected.length;
  root_query('[data-scratch-action="clear-selection"]').hidden = !selected.length;
}
function refreshScratchTable(m) {
  const list = root_query(".scratch-list");
  if (!list || m.phase !== "list" || state.modal !== m) return;
  const active = document.activeElement?.dataset?.scratchSelect;
  list.innerHTML = scratchRows(m);
  updateScratchSelection(m);
  if (active) root_query('[data-scratch-select="'+cssAttrVal(active)+'"]')?.focus({preventScroll:true});
}

function scratchSummary(p) {
  return `<ul class="scratch-review">${p.items.map(row => {
    const u = row.usage;
    const files = u ? u.file_count + u.symlink_count : 0;
    return `<li><div class="scratch-name"><strong>${esc(row.name || row.ws_id)}</strong>
      <small>${esc(scratchProject(row))} · ${esc(row.ws_id)}</small></div>
      <small>${row.status === "ready" ? L(files+" 个文件或链接",files+" files or links") : esc(scratchReason(row.status))}</small>
      <strong class="num">${fmtBytes(u?.logical_bytes)}</strong></li>`;
  }).join("")}</ul>`;
}

function renderScratchModal(m) {
  const btn = (action, label, style="") => `<button type="button" class="btn ${style}" data-scratch-action="${action}" ${m.busy?"disabled":""}>${esc(label)}</button>`;
  const close = `<button type="button" class="btn" data-action="close-modal" ${m.busy?"disabled":""}>${esc(t("close"))}</button>`;
  const back = btn("back",L("返回列表","Back to list"));
  let title = L("清理 scratch","Clean scratch"), body = "", foot = close;
  if (m.phase === "list" || m.phase === "loading") {
    title = t("ledgerModalTitle");
    body = storageTabs(true);
    if (m.phase === "loading") {
      body += `<p role="status">${L("正在测量临时目录并检查占用…","Measuring scratch folders and checking use…")}</p>`;
    } else {
      body += `<div class="scratch-controls">
        <input id="scratchFilter" type="search" class="input" placeholder="${L("搜索项目或工作区","Find project or workspace")}" value="${esc(m.query)}"
          aria-label="${L("搜索项目或工作区","Find project or workspace")}">
        <label><input id="scratchEligible" type="checkbox" ${m.eligible?"checked":""}> ${L("仅可清理","Eligible only")}</label>
        <button type="button" class="icon-btn" data-scratch-action="reload" aria-label="${esc(t("refreshAll"))}">${icon("refresh",15)}</button></div>
        <div class="scratch-table"><div class="scratch-row scratch-head">
          <input id="scratchAll" type="checkbox" aria-label="${L("全选当前可清理项","Select all eligible results")}">
          <span>${L("工作区","Workspace")}</span><span class="scratch-total">${L("工作区总量","Workspace size")}</span>
          <span class="scratch-bytes">scratch ↓</span><span class="scratch-private">${L("临时文件独占","Private scratch")}</span>
          <span class="scratch-command">${L("操作","Action")}</span>
        </div><ul class="scratch-list">${scratchRows(m)}</ul></div>
        <p class="muted scratch-footnote">${L("工作区总量含工作目录和输出目录，scratch 已计入其中。两列均为逻辑大小，独占量为估算值，实际释放量可能不同。",
          "Workspace size includes work and outputs, including scratch. Both sizes are logical. Private size is an estimate and actual space freed can differ.")}</p>
        ${m.rows.some(r=>r.status==="identity_review") ? `<p class="muted scratch-footnote">${L("设备号变化的目录需先在对应工作区设置中核对存储标识。","Review storage identities in the affected workspace settings before clearing a folder with a changed device number.")}</p>`:""}`;
      foot = `<div class="scratch-checks"><span id="scratchSelected" role="status" class="num"></span>
        <button class="link-btn" data-scratch-action="clear-selection" hidden>${L("取消全选","Clear selection")}</button></div>
        <div class="scratch-actions">${close}${btn("preview",L("预览清理","Review cleanup"),"btn-primary")}</div>`;
    }
  } else if (m.phase === "checking") {
    body = `<p role="status">${L("正在核对所选目录…","Checking selected folders…")}</p>`;
  } else if (m.phase === "review") {
    const p = m.preview;
    title = p.confirmation ? L("确认清理临时文件？","Clear temporary files?") : L("请重新选择工作区","Review your selection");
    const measured=p.items.every(row=>row.usage?.private_bytes!=null);
    const privateBytes=measured?p.items.reduce((n,row)=>n+row.usage.private_bytes,0):null;
    const estimate=measured?lifeBytes(privateBytes):L("待核实","Unknown");
    body = scratchSummary(p) + (p.confirmation?'<p class="life-hint">'+esc(L("预计可释放 ","Estimated release "))+estimate+
      ' · '+esc(L("只估算 APFS 独占空间。共享副本或升级备份仍可能保留数据。","Only APFS private bytes count. Clones or upgrade backups may still hold data."))+'</p>':"") + (p.reviews||[]).map(r=>'<p>'+esc(r.ws_id)+'</p>'+storageEvidence(r)).join("") + (p.confirmation
      ? `<p class="scratch-warning">${L("将永久删除以上工作区中 scratch/ 的内容，保留目录本身。临时文件无法从 AFS 存档恢复。请确认无需保留，并停止使用这些文件。",
        "Permanently remove the contents of these scratch folders, keeping the folders themselves. AFS checkpoints cannot restore temporary files. Stop using them before continuing.")}</p>`
      : `<p>${L("所选目录中有不可清理项，尚未删除任何文件。","Some folders cannot be cleared. Nothing was removed.")}</p>`);
    const total = p.items.length;
    foot = `<span class="num">${L(total+" 个工作区",total+" workspace"+(total===1?"":"s"))} · ${scratchSize(p.items)}</span>
      <div class="scratch-actions">${m.single ? btn("cancel",t("cancel")) : back}
      ${p.confirmation ? btn("confirm",m.busy ? L("清理中…","Cleaning…") : L("确认清理","Clear scratch"),"btn-danger-solid") : btn("reload",L("刷新","Refresh"))}</div>`;
  } else if (m.phase === "result") {
    const r = m.result;
    title = r.retained.length ? L("部分内容仍被保留","Some files were retained") : L("清理完成","Cleanup complete");
    body = `<p role="status">${esc(L("已清理 "+r.cleaned.length+" 个工作区", "Cleared "+r.cleaned.length+" workspace(s)"))} ·
      ${esc(L("移除内容的逻辑大小","Logical size removed"))} ${fmtBytes(r.removed_logical_bytes)}</p>
      ${r.retained.map(([id,path])=>`<p>${esc(id)} · ${L("剩余文件已保留，请核对","Review remaining files")} <code>${esc(path)}</code></p>`).join("")}`;
    foot = back + close;
  } else {
    body = renderInlineError(m.error,L("清理未完成","Cleanup incomplete"),null) +
      (m.error?.data?.code==="SCRATCH_RECOVERY_REQUIRED" ? `<p class="scratch-recovery">${esc(m.error.data.recovery)}</p>` : "");
    foot = btn("reload",L("刷新列表","Refresh list")) + close;
  }
  return modalShell(title,"",`<div class="scratch-pane" aria-busy="${!!m.busy}">${body}</div>`,foot,m.phase==="list" || m.phase==="loading");
}

async function showScratchList(m) {
  m.phase = "loading";
  m.preview = null;
  m.selected.clear();
  const request = ++m.request;
  renderModal();
  if (!state.ledger) loadLedger();
  try {
    const rows = await apiFetch("/api/scratch");
    if (state.modal !== m || request !== m.request) return;
    m.rows = rows.sort((a,b)=>(b.usage?.logical_bytes??-1)-(a.usage?.logical_bytes??-1));
    m.phase = "list";
  } catch (err) {
    if (request !== m.request) return;
    m.error = err;
    m.phase = "error";
  }
  if (state.modal === m) renderModal();
}

async function handleScratch(button) {
  const action = button.dataset.scratchAction;
  let m = state.modal;
  if (m?.busy) return;
  if (action==="ledger") {
    if (m?.kind !== "ledger") {
      state.modal = {kind:"ledger"};
      if (!state.ledger) loadLedger();
      renderModal();
    }
    return;
  }
  if (action==="list" || action==="one") {
    if (action==="list" && m?.kind==="scratch") return;
    if (m?.kind!=="scratch") {
      rememberModalTrigger();
      state.modal = m = {kind:"scratch",rows:[],selected:new Set(),query:"",eligible:false,request:0};
    }
    if (action==="list") return showScratchList(m);
  }
  if (m?.kind!=="scratch") return;
  if (action==="cancel") { closeModal(); return; }
  if (action==="clear-selection") {
    m.selected.clear();
    refreshScratchTable(m);
    return;
  }
  if (action==="reload" || action==="back") {
    if (action==="back" && m.phase==="review" && m.rows.length && m.preview?.confirmation) {
      m.phase="list"; m.preview=null; renderModal(); return;
    }
    if (action==="reload") loadLedger(true);
    return showScratchList(m);
  }
  if (action==="one" || action==="preview") {
    const ids = action==="one" ? [button.dataset.scratchId] : [...m.selected];
    if (!ids.length || ids.some(id=>!id)) return;
    m.single = action==="one" && !m.rows.length;
    m.phase="checking";
    renderModal();
    try {
      const data = await apiPost("/api/scratch/preview",{ws_ids:ids});
      if (state.modal !== m) return;
      if (data.items.length!==ids.length || !ids.every(id=>data.items.some(r=>r.ws_id===id))) throw new Error(t("loadFailed"));
      m.preview=data;
      m.phase="review";
    } catch (err) { m.phase="error"; m.error=err; }
    if (state.modal===m) renderModal();
    return;
  }
  if (action!=="confirm" || m.phase!=="review" || !m.preview?.confirmation) return;
  const ids=m.preview.items.map(r=>r.ws_id);
  m.busy=true;
  renderModal();
  try {
    m.result=await apiPost("/api/scratch/clean",{ws_ids:ids,confirm:m.preview.confirmation});
    m.phase="result";
  } catch (err) {m.phase="error";m.error=err;}
  m.preview=null;
  m.busy=false;
  if (state.modal===m) renderModal();
  state.ledger=null;
  loadLedger(true);
  if (ids.includes(state.selectedWsId)) {
    try {
      if (await refreshWorkspaceData()) {
        resetCodeViewState(true);
        render();
      }
    } catch (_) { toast(L("请刷新工作区状态。","Refresh workspace status."),"info"); }
  }
}

document.addEventListener("input", e=>{
  const m=state.modal;
  if (m?.kind!=="scratch" || m.phase!=="list" || e.target.id!=="scratchFilter") return;
  m.query=e.target.value;
  refreshScratchTable(m);
});
document.addEventListener("change", e=>{
  const m=state.modal, el=e.target;
  if (m?.kind!=="scratch" || m.phase!=="list") return;
  if (el.id==="scratchEligible") {
    m.eligible=el.checked;
    refreshScratchTable(m);
    return;
  }
  if (el.id==="scratchAll") {
    for (const row of scratchVisible(m)) {
      if (row.status==="ready") el.checked ? m.selected.add(row.ws_id) : m.selected.delete(row.ws_id);
    }
    refreshScratchTable(m);
  } else if (el.dataset.scratchSelect) {
    const id=el.dataset.scratchSelect;
    el.checked ? m.selected.add(id) : m.selected.delete(id);
    updateScratchSelection(m);
  }
});
