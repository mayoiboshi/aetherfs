// Only the catalog is sent to the browser. No library directory is enumerated here.
function assetView(modal) {
  if (modal) {
    const m = state.modal;
    if (m?.kind !== "projectConfig" || !m.detail) return null;
    return { pid:m.projectId, assets:m.detail.assets || [], ui:m, modal:m };
  }
  const d = state.detailResp?.detail;
  if (!loadedWorkspace(d?.workspace.ws_id) || !d.workspace.project_id) return null;
  return {
    pid:d.workspace.project_id, ws:d.workspace.ws_id, work:d.paths.work,
    editable:d.workspace.state === "active" && !state.detailResp.managed,
    assets:state.detailResp.project_assets || [], mounts:d.mounted_assets || [], ui:state.inputsView
  };
}

function renderInputsTab() {
  const v = assetView(false);
  if (!v) return renderLocalInputsTab();
  const local = !!v.ui.local;
  const switcher = `<div class="asset-switch">
    <div class="seg-toggle" role="group" aria-label="${L("素材来源","Input source")}">
      <button type="button" data-lib="shared" aria-pressed="${!local}" class="${local?"":"active"}">${L("项目素材库","Project Library")}</button>
      <button type="button" data-lib="local" aria-pressed="${local}" class="${local?"active":""}">${L("本区文件","Local Files")}</button>
    </div>
    <span class="muted">${local ? L("仅保存在当前工作区，随存档保存","Stored with this workspace and its checkpoints") :
       L("本区已挂载 " + v.mounts.length + " 项",v.mounts.length + " mounted here")}</span>
  </div>`;
  return switcher + (local ? renderLocalInputsTab() :
    `<div class="page-body asset-page">${renderLibrary(v)}</div>`);
}

function assetForm(v) {
  const draft = v.ui.draft;
  if (!draft) return "";
  const busy = v.ui.assetBusy;
  return `<fieldset class="asset-form" ${busy?"disabled":""}>
    <div class="field"><label for="libSource">${L("来源文件夹或文件","Source folder or file")}</label>
      <div class="asset-tools">
        <input id="libSource" class="input mono" autocomplete="off" placeholder="${L("粘贴路径或在右侧选择","Paste a path or choose a source")}" value="${esc(draft.path)}">
        <button class="btn" data-lib="folder">${icon("folder",14)} ${L("文件夹","Folder")}</button>
        <button class="btn" data-lib="file">${icon("file",14)} ${L("文件","File")}</button>
      </div>
    </div>
    <div class="field"><label for="libName">${L("挂载名称（可选）","Mount name (optional)")}</label>
      <input id="libName" class="input" autocomplete="off" placeholder="${L("默认沿用原名","Keep the source name")}" value="${esc(draft.name)}">
    </div>
    <div class="asset-tools">
      ${v.ws && v.editable ? `<label class="asset-auto"><input type="checkbox" id="libMount" ${draft.mount?"checked":""}> ${L("导入后挂载到本区","Mount here after import")}</label>` : ""}
      <button class="btn btn-ghost" data-lib="cancel">${L("取消","Cancel")}</button>
      <button class="btn btn-primary" data-lib="import">${busy ? L("正在处理…","Working…") : L("导入","Import")}</button>
    </div>
    ${draft.error ? `<div class="field-error" role="alert">${esc(draft.error)}</div>` : ""}
  </fieldset>`;
}

function assetUnits(n, unit) { return n+" "+unit+(n===1?"":"s"); }

function renderLibrary(v) {
  const {ui,assets,ws} = v;
  const busy = ui.assetBusy;
  const mounted = new Set((v.mounts || []).map(a=>a.asset_id));
  const items = assets.slice().sort((a,b)=>Number(mounted.has(b.asset_id))-Number(mounted.has(a.asset_id)));
  const total = assets.reduce((n,a)=>n+a.logical_bytes,0);
  return `<section class="asset-library" aria-busy="${!!busy}">
    <header class="asset-heading">
      <div><h2>${L("项目素材库","Project Library")}</h2>
      <p>${L("每份素材只导入一次。挂载后可在 inputs/ 中只读访问，存档只记录引用。","Import once. Mount read-only under inputs/. Checkpoints keep references only.")}</p></div>
      ${ui.draft ? "" : `<button class="btn btn-primary" data-lib="new" ${busy?"disabled":""}>${icon("plus",14)} ${L("导入素材","Import Asset")}</button>`}
    </header>
    ${assetForm(v)}
    ${ws && !v.editable ? `<p class="muted">${L("请在工作区处于活动状态且托管会话结束后调整挂载。","Change mounts when the workspace is active and its managed session has ended.")}</p>`:""}
    ${items.length ? `<ul class="asset-list">${items.map(a=>{
      const id=a.asset_id, on=mounted.has(id), used=a.workspace_count+a.snapshot_count>0;
      const disabled = busy || !v.editable;
      const counts=L(a.workspace_count+" 个工作区 · "+a.snapshot_count+" 个存档",assetUnits(a.workspace_count,"workspace")+" · "+assetUnits(a.snapshot_count,"checkpoint"));
      return `<li data-asset-id="${esc(id)}">
        <div class="asset-item">
          <span class="asset-symbol">${icon(a.kind==="directory"?"folder":"file",27)}</span>
          <div class="asset-description">
            <strong>${esc(a.name)}</strong>
            <span>${fmtBytes(a.logical_bytes)} · ${L(a.file_count+" 个文件",assetUnits(a.file_count,"file"))} · ${counts}</span>
            ${on ? `<div class="asset-path">${icon("lock",12)} <code>inputs/${esc(a.name)}</code>
              <button class="link-btn" data-copy-path="${esc(v.work+'/inputs/'+a.name)}">${icon("copy",12)} ${esc(t("copyPath"))}</button>
              <button class="link-btn" data-lib="reveal" ${busy?"disabled":""}>${esc(t("openInFinder"))}</button></div>`:""}
          </div>
          <div class="asset-tools">
            ${ws ? `<button class="btn btn-sm" data-lib="${on?"unmount":"mount"}" ${disabled?"disabled":""} title="${on?L("仅移除本区入口，保留素材和存档","Detach here only. Keep the asset and checkpoints."):L("在本区 inputs/ 中添加只读入口","Add a read-only link in inputs/")}">${busy===id ? L("处理中…","Working…"):on ? L("卸载","Unmount"):L("挂载到本区","Mount Here")}</button>`:""}
            <button class="icon-btn" data-lib="more" aria-expanded="${ui.more===id}" aria-label="${esc(L("管理素材 ","Manage ")+a.name)}">${icon("more",16)}</button>
          </div>
        </div>
        ${ui.more===id ? `<div class="asset-info">
          <code>${esc(id)} · BLAKE3 ${esc(a.digest)}</code>
          <div class="asset-tools">
          ${ui.remove===id ? `<span>${L("永久删除库中这份素材？来源文件不受影响。","Permanently delete this library copy? The source is unchanged.")}</span>
          <button class="btn btn-sm" data-lib="keep" ${busy?"disabled":""}>${L("取消","Cancel")}</button>
          <button class="btn btn-sm btn-danger" data-lib="delete" ${busy || used?"disabled":""}>${L("确认删除","Confirm Deletion")}</button>` :
          `<button class="btn btn-sm" data-lib="verify" ${busy?"disabled":""}>${busy===id ? L("处理中…","Working…"):L("完整校验","Verify Contents")}</button>
          <button class="btn btn-sm btn-danger" data-lib="remove" ${busy || used?"disabled":""}>${L("从库中删除","Delete from Library")}</button>
          <span>${used ? L("仍有工作区或存档引用，无法删除。","Still in use by a workspace or checkpoint.") : L("完整校验会重新读取所有文件。","Verification reads every file.")}</span>`}
          </div>
        </div>`:""}
      </li>`;
    }).join("")}</ul><p class="asset-total">${L(items.length+" 份素材",assetUnits(items.length,"asset"))} · ${fmtBytes(total)}</p>` :
    ui.draft ? "" : `<div class="asset-empty">${icon("folder",36)}<strong>${L("还没有共享素材","No shared assets yet")}</strong>
    <span>${L("导入游戏目录或其他大文件，项目内的工作区可按需挂载。","Import a game folder or a large file to use across this project.")}</span></div>`}
  </section>`;
}

document.addEventListener("input", e => {
  if (!["libName","libSource","libMount"].includes(e.target.id)) return;
  const draft = assetView(!!e.target.closest(".modal-card"))?.ui.draft;
  if (!draft) return;
  if (e.target.id === "libMount") draft.mount = e.target.checked;
  else draft[e.target.id === "libName" ? "name" : "path"] = e.target.value;
});

async function libraryClick(btn) {
  const v = assetView(!!btn.closest(".modal-card"));
  if (!v) return;
  const {ui,pid,ws,modal} = v;
  const op = btn.dataset.lib, id = btn.closest("[data-asset-id]")?.dataset.assetId;
  const current = () => modal ? state.modal === modal :
    state.inputsView === ui && loadedWorkspace(ws) && state.detailResp.detail.workspace.project_id === pid;
  const redraw = () => { if (current()) modal ? renderModal() : render(); };
  if (ui.assetBusy || btn.disabled) return;
  if (op === "manage" || op === "back") {
    if (op === "manage") syncModalFromDom();
    ui.library = op === "manage";
    redraw();
    return;
  }
  if (op === "shared" || op === "local") {
    ui.local = op === "local";
    redraw();
    if (ui.local) await ensureFolderTreeLoaded("inputsView");
    return;
  }
  if (op === "more" || op === "remove" || op === "keep") {
    if (op === "more") ui.more = ui.more === id ? null : id;
    ui.remove = op === "remove" ? id : null;
    redraw();
    return;
  }
  if (op === "new" || op === "cancel") {
    ui.draft = op === "new" ? {path:"",name:"",mount:!!v.editable} : null;
    redraw();
    if (ui.draft) btn.ownerDocument.querySelector(modal?"#modalRoot #libSource":"#appView #libSource")?.focus();
    return;
  }
  const project = "/api/projects/"+encodeURIComponent(pid)+"/assets";
  const mount = (asset,operation) => apiPost("/api/workspaces/"+encodeURIComponent(ws)+"/assets/"+encodeURIComponent(asset)+"/"+operation);
  const draft=ui.draft;
  let changed = false;
  try {
    ui.assetBusy = id || op;
    if (draft) draft.error = "";
    redraw();
    if (op === "folder" || op === "file") {
      const r = await apiPost(op === "folder" ? "/api/pick-directory" : "/api/pick-files",
        {prompt:L("选择一份项目共享素材","Choose one shared asset")});
      if (!current() || !r || r.cancelled) return;
      if (r.paths?.length>1) draft.error = L("一次请选择一个文件，或直接选择整个文件夹。","Choose one file or a whole directory.");
      else draft.path = r.path || r.paths?.[0] || draft.path;
    } else if (op === "import") {
      if (!draft.path.trim()) { draft.error=L("请先选择文件或文件夹。","Choose a file or folder first."); return; }
      const result=await apiPost(project,{source_path:draft.path.trim(),name:draft.name.trim() || undefined});
      changed=true;
      ui.draft=null;
      if (ws && draft.mount && v.editable && current()) {
        try {
          await mount(result.asset_id,"mount");
        } catch (err) {
          toast(L("已保存到素材库。挂载失败，","Saved to library. Mount failed. ")+localizeError(err),"error");
          return;
        }
        toast(result.reused ? L("已复用库中素材并挂载","Existing asset mounted") : L("已导入并挂载","Imported and mounted"));
      } else toast(result.reused ? L("已复用库中同一份素材","Existing asset reused"):L("已导入项目素材库","Imported into library"));
    } else if (id && v.assets.some(a=>a.asset_id===id)) {
      if (op === "delete" && ui.remove === id) {
        await apiFetch(project+"/"+encodeURIComponent(id),{method:"DELETE",body:JSON.stringify({confirm:id})});
        ui.more=ui.remove=null;
        toast(L("已从项目素材库删除","Removed from library"));
        changed=true;
      } else if (op === "verify") {
        await apiPost(project+"/"+encodeURIComponent(id)+"/verify");
        toast(L("完整校验通过","Verified all contents"));
      } else if (ws && ["mount","unmount","reveal"].includes(op)) {
        await mount(id,op);
        if (op !== "reveal") {
          changed=true;
          toast(op === "mount" ? L("已只读挂载到 inputs/","Mounted under inputs/"):L("已卸载，素材和历史存档均保留","Unmounted. Library and checkpoints retained."));
        }
      }
    }
  } catch (err) {
    if (current() && draft && !id) draft.error=localizeError(err);
    else toast(localizeError(err),"error");
  } finally {
    if (changed) {
      try {
        if (modal && current()) modal.detail.assets = (await apiFetch(project)).assets;
        if (state.detailResp?.detail?.workspace.project_id===pid) await refreshWorkspaceData();
      } catch (err) { toast(localizeError(err),"error"); }
    }
    ui.assetBusy=null;
    if (changed) render();
    if (modal || !changed) redraw();
  }
}
