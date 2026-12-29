function renderWorkspaceFormFields(scope, form, projects) {
  const isModal = scope === "modal";
  const pfx = isModal ? "mw" : "ew";
  const gitUrlMode = form.sourceMode === "giturl";
  const remoteActive = isWsRemoteMode(form);
  const detectedInLocal = !gitUrlMode && isGitUrlText(form.sourcePath);
  const projOpts = '<option value="">' + esc(t("fieldProjectNone")) + "</option>" +
    projects.map(p => '<option value="' + esc(p.project_id) + '"' + (form.projectId === p.project_id ? " selected" : "") + ">" + esc(p.name) + "</option>").join("");
  const fieldErrors = form.fieldErrors || {};
  const errFor = key => fieldErrors[key]
    ? '<p class="field-error" id="' + pfx + "_" + key + '_err" role="alert">' + esc(fieldErrors[key]) + "</p>"
    : "";
  const errAttrs = (key, inputId) => fieldErrors[key]
    ? ' aria-invalid="true" aria-describedby="' + pfx + "_" + key + '_err"'
    : "";
  const modeSwitch = '<div class="field" style="margin-bottom:12px"><label id="' + pfx + '_sourceModeLabel">' + esc(L("来源", "Source")) + '</label>' +
    '<div class="seg-toggle">' +
      '<button type="button" data-ws-source-mode="local" data-ws-scope="' + scope + '" aria-pressed="' + (!gitUrlMode ? "true" : "false") + '" class="' + (!gitUrlMode ? "active" : "") + '" ' + (form.busy ? "disabled" : "") + ">" + esc(t("srcModeLocal")) + "</button>" +
      '<button type="button" data-ws-source-mode="giturl" data-ws-scope="' + scope + '" aria-pressed="' + (gitUrlMode ? "true" : "false") + '" class="' + (gitUrlMode ? "active" : "") + '" ' + (form.busy ? "disabled" : "") + ">" + esc(t("srcModeGitUrl")) + "</button>" +
    "</div></div>";
  const sourceField = gitUrlMode
    ? '<div class="field' + (fieldErrors.sourceUrls || fieldErrors.source ? " has-error" : "") + '" style="margin-bottom:12px"><label for="' + pfx + '_sourceUrls">' + esc(t("fieldGitUrls")) + '</label>' +
      '<textarea class="input textarea-input" rows="3" id="' + pfx + '_sourceUrls" placeholder="' + esc(t("gitUrlsPh")) + '"' + errAttrs(fieldErrors.sourceUrls ? "sourceUrls" : "source", pfx + "_sourceUrls") + ">" + esc(form.sourceUrls || "") + '</textarea>' +
      errFor(fieldErrors.sourceUrls ? "sourceUrls" : "source") +
      '<p class="muted" style="font-size:12px;margin:5px 0 0;line-height:1.5">' + esc(t("gitUrlHint")) + "</p></div>"
    : '<div class="field' + (fieldErrors.sourcePath || fieldErrors.source ? " has-error" : "") + '" style="margin-bottom:12px"><label for="' + pfx + '_sourcePath">' + esc(L("本地目录（可选，留空则创建空白工作区）", "Local Folder (optional, blank for empty workspace)")) + '</label>' +
      '<div class="input-with-btn">' +
        '<input class="input" id="' + pfx + '_sourcePath" placeholder="' + esc(L("选择目录，或粘贴路径、Git 链接、快照 ID", "Choose a folder, paste a path, Git URL or snapshot ID")) + '" value="' + esc(form.sourcePath || "") + '"' + errAttrs(fieldErrors.sourcePath ? "sourcePath" : "source", pfx + "_sourcePath") + ">" +
        '<button type="button" class="btn" data-pick-target="' + pfx + '_sourcePath" data-pick-scope="' + (isModal ? "wsModal" : "wsInline") + '" data-pick-kind="ws_source" ' + (form.picking ? "disabled" : "") + " style=\"flex-shrink:0\">" +
          icon("folder", 14) + "<span>" + esc(form.picking ? t("pickingDir") : t("pickDirBtn")) + "</span>" +
        "</button>" +
      "</div>" +
      errFor(fieldErrors.sourcePath ? "sourcePath" : "source") +
      '<p class="muted" id="' + pfx + '_urlHint" style="font-size:12px;margin:5px 0 0;color:var(--accent);' + (detectedInLocal ? "" : "display:none;") + '">' + esc(t("detectedGitUrlHint")) + "</p></div>";

  const cmdFold = '<details class="adv-fold cmd-equiv-fold"><summary><span class="adv-caret">' + icon("chevron", 12) + '</span><span>' + esc(L("等价命令", "Equivalent Command")) + '</span></summary>' +
    '<div class="adv-body" id="' + pfx + '_cmdPreview">' + terminalBlock(buildSpawnCommand(form, scope)) + "</div></details>";

  const advBody =
    '<div class="field' + (fieldErrors.rev ? " has-error" : "") + '" style="margin-bottom:10px"><label for="' + pfx + '_rev">' + esc(t("fieldRev")) + '</label><input class="input" id="' + pfx + '_rev" placeholder="HEAD" value="' + esc(form.rev || "") + '"' + errAttrs("rev", pfx + "_rev") + ">" + errFor("rev") + "</div>" +
    '<label class="check-row" for="' + pfx + '_includeLocal" style="margin-bottom:4px"><input type="checkbox" id="' + pfx + '_includeLocal" ' + (!remoteActive && form.includeLocal ? "checked" : "") + (remoteActive ? " disabled" : "") + "><span>" + esc(t("fieldIncludeLocal")) + "</span></label>" +
    '<p class="muted" id="' + pfx + '_localHint" style="font-size:12px;margin:2px 0 8px;line-height:1.5">' + esc(remoteActive ? t("gitUrlCleanHint") : t("includeLocalHint")) + "</p>" +
    '<div style="margin-top:8px;padding-top:6px;border-top:1px solid var(--border)"><div class="muted" style="font-size:12px;margin-bottom:4px">' + esc(L("在终端执行（可选）", "Run in terminal (optional)")) + "</div>" + cmdFold + "</div>";

  return (form.error ? renderInlineError(form.error, t("createWsModalTitle")) : "") +
    (projects.length ? '<div class="field" style="margin-bottom:12px"><label for="' + pfx + '_projectId">' + esc(t("fieldProject")) + '</label><select class="input" id="' + pfx + '_projectId">' + projOpts + "</select></div>" : '<input type="hidden" id="' + pfx + '_projectId" value="' + esc(form.projectId || "") + '">') +
    modeSwitch +
    sourceField +
    '<div class="field' + (fieldErrors.name ? " has-error" : "") + '" style="margin-bottom:10px"><label for="' + pfx + '_name">' + esc(t("fieldWsName")) + '</label>' +
      '<input class="input" id="' + pfx + '_name" placeholder="' + esc(wsNamePlaceholder(form)) + '" value="' + esc(form.name || "") + '"' + errAttrs("name", pfx + "_name") + ">" + errFor("name") + "</div>" +
    advFold(L("高级选项", "Advanced Options"), advBody);
}

function buildSpawnCommand(form, scope) {
  let cmd = "afs spawn";
  if (form.projectId) cmd += " --project " + shellCommandQuote(form.projectId);
  const urls = resolveWsGitUrls(form);
  if (urls !== null) {
    urls.forEach(u => { cmd += " --git-url " + shellCommandQuote(u); });
  } else if (form.sourcePath && form.sourcePath.trim()) {
    cmd += " --from " + shellCommandQuote(form.sourcePath);
  }
  if (form.name && form.name.trim()) cmd += " --name " + shellCommandQuote(form.name);
  if (form.rev && form.rev.trim()) cmd += " --ref " + shellCommandQuote(form.rev);
  if (form.includeLocal && urls === null) cmd += " --include-local";
  return cmd;
}

function buildSpawnPayload(form, scope) {
  const payload = { include_local: !!form.includeLocal };
  if (form.projectId) payload.project_id = form.projectId;
  const urls = resolveWsGitUrls(form);
  if (urls !== null) {
    payload.include_local = false;
    if (urls.length > 0) payload.source_url = urls.join("\n");
  } else if (form.sourcePath && form.sourcePath.trim()) {
    payload.source_path = form.sourcePath.trim();
  }
  if (form.name && form.name.trim()) payload.name = form.name.trim();
  if (form.rev && form.rev.trim()) payload.rev = form.rev.trim();
  return payload;
}

function wsCreateSubmitLabel(form) {
  if (form.busy) return isWsRemoteMode(form) ? t("cloningRemoteBtn") : t("creatingBtn");
  return t("createNowBtn");
}

function renderEmptyStateView() {
  const form = state.wsForm;
  return '<div class="page-body first-run">' +
    '<button type="button" class="icon-btn mobile-nav-btn" data-action="toggle-drawer" aria-label="'+esc(t("openNavDrawer"))+'">'+icon("menu",18)+'</button>' +
    '<main class="welcome-workspace"><header><div class="welcome-icon">'+icon("layers",33)+'</div><h1>'+esc(t("createWsInlineTitle"))+
    '</h1><p>'+esc(L("给每个并行任务一个独立的工作副本。可从目录、Git 仓库或快照开始。","Give each parallel task its own copy. Start with a folder, Git repository or snapshot."))+
    '</p></header>' +
    (archivedWorkspaces().length?'<p class="muted"><button type="button" class="link-btn" data-action="open-archive">'+icon("archive",14)+' '+esc(L("查看归档工作区","Browse archived workspaces"))+' ('+archivedWorkspaces().length+')</button></p>':'') +
    renderWorkspaceFormFields("inline", form, getProjects()) +
    '<div class="welcome-actions"><button class="link-btn" data-action="open-create-project">'+icon("folder",14)+' '+esc(t("newProjectShort"))+'</button>' +
    '<button class="btn btn-primary" data-action="direct-spawn-inline" ' + (form.busy ? "disabled" : "") + '>' +
    icon("plus",14) + esc(wsCreateSubmitLabel(form)) + '</button></div></main></div>';
}
