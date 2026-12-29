// A template entry is identified by its project and relative directory.
// Keep the add form independent from edits, including its opt-in workspace clone.
function renderTemplateRepos(repos, busy) {
  return `<ul class="template-repos">${repos.map((r, i) => {
    const path = r.rel_path;
    const source = formatRepoSourceDisplay(r.origin_path, r.origin_url);
    const edit = L("重命名或调整基线", "Rename or change baseline");
    const remove = L("从模板移除", "Remove from template");
    const ref = r.default_ref || "HEAD";
    return `<li class="template-repo">
      <div class="template-name">
        <strong>${esc(path)}</strong>
        <span class="muted" title="${esc(r.origin_path || source)}">${L("来源","Source")} · ${esc(source)}</span>
      </div>
      <span class="template-baseline mono" title="${esc(ref)}">${icon("branch",14)}<span>${esc(ref)}</span></span>
      <div class="template-actions">
        <button type="button" class="btn btn-sm" data-template-action="edit" data-row="${i}"
          title="${esc(edit)}" aria-label="${esc(L("编辑 ","Edit ") + path + ' · ' + edit)}" ${busy?"disabled":""}>${icon("pencil",13)}${L("编辑","Edit")}</button>
        <button type="button" class="icon-btn template-remove" data-template-action="remove" data-row="${i}"
          title="${esc(remove)}" aria-label="${esc(remove + ' · ' + path)}" ${busy?"disabled":""}>${icon("trash",15)}</button>
      </div>
    </li>`;
  }).join("")}</ul>`;
}

function templateChanged(e) {
  return e.path.trim() !== e.original.rel_path || e.ref.trim() !== e.original.default_ref;
}

function renderTemplateEditor(m) {
  const e = m.repoEdit, r = e.original;
  const disabled = m.busy ? "disabled" : "";
  const title = e.remove ? L("从项目模板移除仓库？","Remove repository from template?") : L("编辑模板仓库","Edit Template Repository");
  const remote = (r.origin_path || "").includes("/bases/git-remotes/");
  const source = remote ? L("本地 Git 镜像","Local Git mirror") : formatHomeDisplayPath(r.origin_path);
  const stale = e.error?.data?.code === "PROJECT_REPO_CHANGED" || e.error?.network;
  const fe = e.fieldErrors;
  const pathLabel = L("工作区目录","Workspace folder");
  const refLabel = L("默认基线","Default Git ref");
  const form = e.remove ? `<p class="template-scope">
      ${L("新工作区将不再自动包含这个仓库。源仓库、已创建的工作区、存档和定稿都会保留。",
          "New workspaces will no longer include this repository automatically. The source, existing workspaces, checkpoints and deliveries will be kept.")}
    </p>` : `
    <div class="field">
      <label for="templateRel">${pathLabel}</label>
      <input id="templateRel" class="input mono" spellcheck="false" value="${esc(e.path)}"
        ${disabled} ${modalFieldErrAttrs(fe,"path","templateRel")}>
      ${modalFieldErrorHtml(fe,"path","templateRel")}
      <p class="muted">${L("相对路径，例如 repos/app。用 . 表示工作区根目录。","Use a relative path such as repos/app, or . for the workspace root.")}</p>
    </div>
    <div class="field">
      <label for="templateRef">${refLabel}</label>
      <div class="input-with-btn">
        <input id="templateRef" class="input mono" spellcheck="false" placeholder="HEAD" value="${esc(e.ref)}"
          ${disabled} ${modalFieldErrAttrs(fe,"ref","templateRef")}>
        <button type="button" class="btn" data-template-action="check" ${disabled}>${e.checking ? L("核对中…","Checking…") : L("核对版本","Check ref")}</button>
      </div>
      ${modalFieldErrorHtml(fe,"ref","templateRef")}
      <p class="muted">${remote
        ? L("可填 HEAD 或本地镜像已有的分支、标签、提交号。指定版本将固定为对应提交。","Use HEAD or a branch, tag or commit in the local mirror. Explicit refs are pinned to a commit.")
        : L("填 HEAD 跟随源仓库当前版本，或指定分支、标签、提交号。","Use HEAD to follow the source checkout, or enter a branch, tag or commit.")}</p>
      <output class="template-check" aria-live="polite" ${e.commit?"":"hidden"}>${e.commit ?
        icon("check",14) + esc(L("当前对应提交 ","Currently resolves to ")) + "<code>" + esc(e.commit) + "</code>" : ""}</output>
    </div>`;
  const body = `<div class="template-editor">
    <div class="template-summary">${icon("folder",20)}
      <div class="template-name"><strong>${esc(r.rel_path)}</strong><span class="muted">${esc(source)}</span></div>
      <span class="template-baseline mono">${icon("branch",14)}<span>${esc(r.default_ref)}</span></span>
    </div>
    ${form}
    ${e.error ? renderInlineError(e.error, L("模板仓库","Template Repository"), null) : ""}
  </div>`;
  const label = stale ? L("重新加载模板","Reload Template") : e.remove ? L("确认移除","Remove") : L("保存更改","Save Changes");
  const foot = `<span class="muted template-note">${L("仅影响新建工作区","Only affects new workspaces")}</span>
    <div class="template-actions">
      <button type="button" class="btn" data-template-action="cancel" ${disabled}>${esc(t("cancel"))}</button>
      <button type="button" class="btn ${e.remove && !stale?"btn-danger":"btn-primary"}" data-template-action="${stale?"reload":"save"}"
        ${m.busy || (!e.remove && !stale && !templateChanged(e))?"disabled":""}>${m.busy && !e.checking ? L("处理中…","Working…") : label}</button>
    </div>`;
  return modalShell(title, m.projectName, body, foot);
}

function changeTemplateInput(m, input) {
  const key = input.id === "templateRel" ? "path" : input.id === "templateRef" ? "ref" : null;
  if (!key || m.busy) return;
  const e = m.repoEdit;
  e[key] = input.value;
  clearInlineFieldError(e, key, input);
  e.commit = null;
  const check = root_query(".template-check");
  if (check) check.hidden = true;
  const save = root_query('[data-template-action="save"]');
  if (save) save.disabled = !templateChanged(e);
}

function closeTemplateEditor(m, path) {
  const edit = m.repoEdit;
  m.repoEdit = null;
  renderModal();
  const rows = m.detail.repos;
  const index = rows.findIndex(r => r.rel_path === (path || edit.original.rel_path));
  const next = index < 0 ? Math.min(edit.index, rows.length - 1) : index;
  const trigger = root_query('[data-template-action="edit"][data-row="' + next + '"]');
  (trigger || root_query("#mpc_origin, #mpc_url"))?.focus();
}

function cacheProjectTemplate(detail) {
  const id = detail.project.project_id;
  const summary = getProjects().find(p => p.project_id === id);
  if (summary) Object.assign(summary, {repos:detail.repos, repos_count:detail.repos.length});
  if (state.projectDetailCache?.project?.project_id === id) state.projectDetailCache = detail;
}

async function handleTemplateAction(m, button) {
  if (m.busy || m.loading || !m.detail) return;
  const action = button.dataset.templateAction;
  if (action === "add") {
    syncModalFromDom();
    m.showAdd = !m.showAdd;
    renderModal();
    if (m.showAdd) root_query("#mpc_origin, #mpc_url")?.focus();
    else root_query('[data-template-action="add"]')?.focus();
    return;
  }
  if (action === "edit" || action === "remove") {
    syncModalFromDom();
    const index = Number(button.dataset.row);
    const original = m.detail.repos[index];
    if (!original) return;
    m.repoEdit = {original, index, path:original.rel_path, ref:original.default_ref,
      remove:action === "remove", fieldErrors:{}};
    renderModal();
    const input = root_query("#templateRel");
    if (input) {
      input.focus();
      input.setSelectionRange(input.value.lastIndexOf("/") + 1, input.value.length);
    } else root_query('[data-template-action="cancel"]')?.focus();
    return;
  }
  const e = m.repoEdit;
  if (!e) return;
  if (action === "cancel") return closeTemplateEditor(m);
  if (action === "reload") {
    m.repoEdit = null;
    m.detail = null;
    const request = fetchProjectConfig(m);
    renderModal();
    return request;
  }
  const check = action === "check";
  if (!check && action !== "save") return;
  const r = e.original;
  const data = {rel_path:r.rel_path, expected:r, dry_run:check};
  e.fieldErrors = {};
  e.error = null;
  e.commit = null;
  if (!e.remove) {
    if (!e.path.trim()) e.fieldErrors.path = L("请输入工作区相对目录。","Enter a relative workspace folder.");
    if (!e.ref.trim()) e.fieldErrors.ref = L("请输入基线，或填写 HEAD。","Enter a Git ref or HEAD.");
    if (Object.keys(e.fieldErrors).length) {
      state._focusInvalidOnce = true;
      renderModal();
      return;
    }
    if (e.path.trim() !== r.rel_path) data.new_rel_path = e.path.trim();
    if (check || e.ref.trim() !== r.default_ref) data.default_ref = e.ref.trim();
    if (!check && !templateChanged(e)) return;
  }
  m.busy = true;
  e.checking = check;
  renderModal();
  try {
    const result = await apiFetch("/api/projects/" + encodeURIComponent(m.projectId) + "/repos", {
      method:e.remove ? "DELETE" : "PATCH", body:JSON.stringify(data)
    });
    if (state.modal !== m || m.repoEdit !== e) return;
    if (check) {
      e.commit = result.resolved_commit;
      return;
    }
    const repos = m.detail.repos.filter(row => row.rel_path !== r.rel_path);
    if (result.after) repos.push(result.after);
    m.detail.repos = repos.sort((a,b) => a.rel_path.localeCompare(b.rel_path));
    cacheProjectTemplate(m.detail);
    m.busy = false;
    closeTemplateEditor(m, result.after?.rel_path);
    toast(e.remove ? L("已从项目模板移除","Removed from the project template") :
      L("已更新项目模板","Project template updated"), "success");
  } catch (err) {
    if (err.data?.code === "PROJECT_REPO_CONFLICT" || err.data?.code === "USAGE_ERROR") {
      e.fieldErrors.path = err.status === 400 ? L("请使用有效的相对目录。","Use a valid relative folder.") : localizeError(err);
    } else if (err.data?.code === "PROJECT_REPO_INVALID_REF") {
      e.fieldErrors.ref = localizeError(err);
    } else {
      e.error = err;
    }
    if (Object.keys(e.fieldErrors).length) state._focusInvalidOnce = true;
  } finally {
    m.busy = false;
    e.checking = false;
    if (state.modal === m && m.repoEdit === e) renderModal();
  }
}
