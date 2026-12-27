function applyKey(m) {
  return JSON.stringify([m.wsId, m.deliveryId, m.mode, m.edit,
    m.mode === "dir" ? m.targetDir.trim() : m.branch.trim()]);
}

function confirmablePlan(m) {
  return loadedWorkspace(m.wsId) && !m.picking && !m.dirtyForm && !m.previewing &&
    !m.confirming && !!m.preview?.plan_id && m.preview.confirmable &&
    m.previewKey === applyKey(m) && m.preview.ws_id === m.wsId &&
    m.preview.delivery_id === m.deliveryId;
}

async function runDeliveryApplyPreview() {
  const m = state.modal;
  if (!m || m.kind !== "apply" || m.previewing || m.confirming || m.picking || !loadedWorkspace(m.wsId)) return;
  syncModalFromDom();
  if (m.mode === "dir" && !m.targetDir.trim()) {
    m.error = null;
    toast(L("请先选择或填写目标目录", "Please select or enter a target folder first"), "error");
    const targetInput = document.getElementById("ma_targetDir");
    if (targetInput) {
      targetInput.setAttribute("aria-invalid", "true");
      targetInput.focus();
    }
    return;
  }
  if (!sortedDeliveries().some(d => d.delivery_id === m.deliveryId)) return;
  const key = applyKey(m);
  m.preview = m.previewKey = null;
  m.previewing = true;
  m.error = null;
  m.confirmResult = null;
  renderModal();
  try {
    const payload = {};
    if (m.mode === "dir") payload.target_dir = m.targetDir.trim();
    else if (m.branch.trim()) payload.branch = m.branch.trim();
    const rep = await apiPost("/api/deliveries/" + encodeURIComponent(m.deliveryId) + "/apply/preview", payload);
    if (state.modal !== m) return;
    syncModalFromDom();
    if (!loadedWorkspace(m.wsId) || key !== applyKey(m) || rep.ws_id !== m.wsId ||
        rep.delivery_id !== m.deliveryId || rep.mode !== (m.mode === "git" ? "git" : "directory") ||
        (rep.confirmable && payload.branch && rep.target_branch !== payload.branch)) {
      m.error = {status: 409, data: {message: t("dirtyPlanWarning")}};
      return;
    }
    m.previewKey = key;
    m.preview = rep;
    m.dirtyForm = false;
    m.prefilled = false;
    if (rep.plan_id && rep.confirmable) await refreshDeliveryReceipt(m.wsId,m.deliveryId);
  } catch (err) {
    if (state.modal !== m) return;
    m.error = err;
    m.preview = null;
  } finally {
    if (state.modal === m) {
      m.previewing = false;
      renderModal();
    }
  }
}

async function runDeliveryApplyConfirm() {
  const m = state.modal;
  if (!m || m.kind !== "apply" || m.confirming || m.previewing) return;
  syncModalFromDom();
  if (!confirmablePlan(m)) {
    m.error = { status: 409, data: { code: "DELIVERY_CONFIRM_REQUIRED", message: t("dirtyPlanWarning") } };
    renderModal();
    return;
  }
  const planId = m.preview.plan_id;
  const did = m.deliveryId;
  m.confirming = true;
  m.error = null;
  renderModal();
  try {
    const res = await apiPost("/api/deliveries/" + encodeURIComponent(did) + "/apply/confirm", { plan_id: planId });
    if (state.modal !== m) return;
    if (!loadedWorkspace(m.wsId) || !res.applied || res.ws_id!==m.wsId ||
        res.delivery_id!==did || res.plan_id!==planId) throw new Error(t("dirtyPlanWarning"));
    m.confirmResult = res;
    m.preview = m.previewKey = null;
    m.receipt = await refreshDeliveryReceipt(m.wsId,did);
    if (state.modal===m) toast(t("applyResultOk"), "success");
  } catch (err) {
    if (state.modal !== m) return;
    m.error = err;
    m.preview = m.previewKey = null;
    await refreshDeliveryReceipt(m.wsId,did);
  } finally {
    if (state.modal === m) {
      m.confirming = false;
      renderModal();
    }
  }
}


function artifactMatrix(rows, live) {
  if (!rows?.length) return "";
  const cells = rows.map(r => {
    const draft = r.draft_hash && r.draft_hash !== r.export_hash;
    const label = !r.draft_hash ? L("已移除", "Absent") : draft ? L("未发布", "Draft") : L("已发布", "Published");
    const cmd = live && draft ? "afs publish --ws " + shellCommandQuote(state.selectedWsId) +
      " --title " + shellCommandQuote(pathBasename(r.rel_path)) + " -- " + shellCommandQuote(r.source_dir + "/" + r.rel_path) : "";
    return '<tr><td style="overflow-wrap:anywhere">' + esc(r.rel_path) +
      (cmd ? '<button class="link-btn" data-copy-cmd="' + esc(cmd) + '" title="' + esc(cmd) + '">' +
        esc(L("复制发布命令", "Copy publish command")) + "</button>" : "") +
      '</td><td title="' + esc(r.draft_hash || "") + '">' + esc(label) +
      '</td><td title="' + esc(r.version_id || "") + '">' + (r.version_num ? "v" + r.version_num : esc(L("不导出","Excluded"))) +
      '</td><td>' + esc(r.in_git ? L("包含", "Included") : L("不包含","Excluded")) + "</td></tr>";
  }).join("");
  return '<div class="table-wrap artifact-matrix"><table class="data-table"><thead><tr>' +
    [L("文件","File"), live ? L("当前文件","Current") : L("定稿时","At freeze"), L("目录导出","Export"), "Git"]
      .map(k => "<th>" + esc(k) + "</th>").join("") + "</tr></thead><tbody>" + cells + "</tbody></table></div>";
}
