function identityReviewButton(id, project) {
  return `<button class="btn btn-sm" type="button" data-identity-scope="${project ? "projects" : "workspaces"}"
    data-identity-id="${esc(id)}">${icon("checkCircle",14)} ${project
      ? L("核对素材库标识…","Review Library Identities…")
      : L("核对存储标识…","Review Storage Identities…")}</button>`;
}

async function openIdentityReview(button) {
  const id = button.dataset.identityId, scope = button.dataset.identityScope;
  const library = scope === "projects";
  if (library) {
    const parent = state.modal;
    if (parent?.kind !== "projectConfig" || parent.projectId !== id || parent.assetBusy) return;
    state.modalStack.push({modal:parent, triggerEl:state.lastFocusedEl});
  } else {
    if (scope !== "workspaces" || !loadedWorkspace(id)) return;
    rememberModalTrigger();
  }
  const m = {kind:"identityReview", id, scope, library};
  state.modal = m;
  await requestIdentityReview(m, false);
}

async function requestIdentityReview(m, apply) {
  if (m?.kind !== "identityReview" || m.loading || m.busy || (!m.library && !loadedWorkspace(m.id))) return;
  const confirm = m.plan?.confirmation;
  if (apply && !confirm) return;
  Object.assign(m,{busy:apply, loading:!apply, error:null});
  renderModal();
  try {
    const data = await apiPost("/api/" + m.scope + "/" + encodeURIComponent(m.id) + "/identity-repair",
      apply ? {confirm} : {});
    if (state.modal !== m) return;
    if ((m.library ? data?.project_id !== m.id || data.ws_id != null : data?.ws_id !== m.id)
        || data.applied !== apply) throw new Error(L("返回的核对范围已变化。","Review scope changed."));
    m.plan = data;
  } catch (err) {
    m.error = err;
    m.plan = null;
  } finally {
    m.busy = m.loading = false;
    if (state.modal === m) renderModal();
  }
  if (state.modal !== m || !m.plan?.applied) return;
  // Failure to refresh after a successful commit must not invite a second write.
  if (state.selectedWsId && (!m.library || state.detailResp?.detail?.workspace?.project_id === m.id)) {
    try {
      state.noticeOpen = false;
      if (await refreshWorkspaceData()) {
        resetCodeViewState(true);
        render();
      }
    } catch (_) {
      toast(L("标识已更新，请刷新工作区状态。","Identities updated. Refresh workspace status."),"info");
    }
  }
}

function renderIdentityReview(m) {
  const p = m.plan;
  const title = m.library ? L("核对项目素材库","Review Project Library") : L("核对存储标识","Review Storage Identities");
  const busy = m.busy || m.loading;
  let body, action = "";
  if (m.error) {
    body = renderInlineError(m.error,L("核对未完成","Review incomplete"),"retry-identity");
  } else if (m.loading || !p) {
    body = `<p role="status">${L("正在检查登记和目录…","Checking registrations and folders…")}</p>`;
  } else {
    const count = p.assets.length;
    const keep = p.scratch === "preserve_as_data";
    const scratch = p.scratch === "device_changed" || p.scratch === "legacy";
    const intro = p.applied
      ? L("存储标识已更新。原文件、挂载和存档均已保留。","Storage identities updated. Files, mounts and checkpoints were preserved.")
      : !p.confirmation ? L("没有可更新的旧版标识。","No eligible legacy identities.")
      : m.library ? L("只更新项目素材登记，不处理各工作区的临时目录。","Only library registrations will change. Workspace scratch folders are separate.")
      : L("仅核对本区的挂载素材和临时目录。更新的素材登记对同项目工作区生效。","Review mounted assets and scratch here. Updated asset identities apply throughout the project.");
    body = `<p role="status">${intro}</p>`;
    if (count) {
      body += `<ul>${p.assets.map(a => `<li><div><strong>${esc(a.display_name || a.name)}</strong>
        <small>${esc(a.asset_id)} · ${a.device_changed ? L("设备号变化","Device number changed") : L("旧版标识","Legacy identity")}</small></div>
        <span>${fmtBytes(a.logical_bytes)}</span></li>`).join("")}</ul>`;
      if (!p.applied) {
        const size = fmtBytes(p.verification_bytes);
        body += `<p class="muted">${L("确认后将完整读取 " + size + "。全部校验通过才会保存，无需重新导入。",
          "Verification reads " + size + ". All checks must pass before saving. No reimport is needed.")}</p>`;
      }
    }
    if (scratch) body += `<p><code>scratch/</code> · ${p.applied
      ? L("已恢复临时目录识别。现有文件仍在，后续存档会跳过这个目录。","Recognized as temporary again. Existing files remain and future checkpoints skip this directory.")
      : L("已核对托管记录。确认后将跳过这里的临时文件，回滚或归档时会清空该目录。","Managed directory confirmed. After approval, checkpoints will skip this directory. Rollback or archival clears it.")}</p>`;
    if (keep) body += `<p><code>scratch/</code> · ${L("无法确认归属，按普通数据保留，不作为缓存清理。","Ownership is unconfirmed. Files are preserved as ordinary data.")}</p>`;
    if (p.confirmation) action = `<button class="btn btn-primary" type="button" data-action="confirm-identity" ${busy?"disabled":""}>
      ${m.busy ? L("正在核验…","Verifying…") : L("确认核验并更新","Verify and Update")}</button>`;
  }
  const footer = `<div class="identity-controls"><button type="button" class="btn" data-action="close-modal" ${m.busy?"disabled":""}>
    ${esc(t(action?"cancel":"done"))}</button>${action}</div>`;
  return modalShell(title, m.id, `<div class="identity-review" aria-busy="${!!busy}">${body}</div>`, footer);
}
