function renderSpaceAdminTab() {
  const d = state.detailResp.detail;
  const sa = globalSpace();
  const wsa = d.space_accounting || {};
  const st = state.ledger?.storage_stats || {};
  const privB = wsa.private_bytes;
  const cowB = wsa.cow_shared_bytes;
  const casSaved = sa.cas_saved_bytes ?? st.cas_saved_bytes ?? 0;
  const casSavedPct = typeof sa.cas_savings_pct === "number" ? sa.cas_savings_pct : (Number(sa.cas_logical_bytes || st.cas_logical_bytes || 0) > 0 ? (casSaved / Number(sa.cas_logical_bytes || st.cas_logical_bytes) * 100) : 0);
  const casCompCount = st.cas_compressed_blob_count || 0;
  const casDedupText = casSaved > 0
    ? L("净节省 ", "Saved ") + fmtBytes(casSaved) + "（" + Number(casSavedPct || 0).toFixed(1) + "%）"
    : L("小文件块对齐开销，无需额外压缩", "Block alignment overhead; no extra compression needed");

  // Card 1: Disk usage summary + honest breakdown fold
  const breakdownRows = [
    [L("内容库实际占用磁盘", "Content store disk usage"), fmtBytes(sa.cas_allocated_bytes ?? st.cas_allocated_bytes), L("写入 CAS 后在磁盘上实际分配的物理空间", "Physical disk blocks allocated in the content store")],
    [L("内容库去重后数据量", "Unique content logical size"), fmtBytes(sa.cas_logical_bytes ?? st.cas_logical_bytes ?? 0), L("相同文件只存一份后的原始文件总大小", "Combined size of unique file contents before block overhead")],
    [L("唯一对象压缩与分配差额", "Unique object allocation difference"), casDedupText, casSaved > 0 ? L("唯一对象逻辑大小减分配量", "Logical minus allocated bytes for unique blobs") : L("文件已按块对齐存放，未做有损处理", "Files are stored with block alignment and intact")]
  ];
  if (casCompCount > 0) {
    breakdownRows.push([L("已压缩对象磁盘占用", "Compressed objects disk usage"), fmtBytes(sa.cas_compressed_bytes || st.cas_compressed_bytes || 0), L("已压缩内容在磁盘上实际占用的字节数（非原始大小）", "Actual on-disk footprint of compressed objects (not uncompressed size)")]);
  }
  breakdownRows.push(
    [L("项目共享素材", "Project assets"), fmtBytes(sa.assets_allocated_bytes ?? st.assets_allocated_bytes ?? 0),
      L("按库中分配量统计一次，挂载和存档只保留引用", "Counted once. Mounts and checkpoints store references.")],
    [L("环境与仓库公共底座", "Shared environment & Git bases"), fmtBytes((sa.env_bases_allocated_bytes ?? st.env_allocated_bytes ?? 0) + (sa.git_bases_allocated_bytes ?? st.git_bases_allocated_bytes ?? 0)), L("运行环境底座池与代码仓库基础副本占用", "Disk used by shared environment bases and Git base repos")],
    [L("已定稿交付独立保存占用", "Frozen deliveries storage"), fmtBytes(sa.deliveries_allocated_bytes ?? st.deliveries_allocated_bytes ?? 0), L("为永久保留的定稿版本额外保留的数据", "Extra blocks retained exclusively for immutable deliveries")],
    [L("各工作区新增占用之和", "Sum of per-workspace new data"), fmtBytes(sa.sum_workspace_private_bytes || 0), L("每个工作区相对公共底座新增且独占的数据块合计", "Total disk blocks unique to individual workspaces")],
    [L("快照复用", "Snapshot reuse"), fmtBytes(sa.snapshot_logical_reused_bytes), L("按相同内容引用计算的逻辑字节", "Repeated logical references")],
    [L("数据库与 WAL", "Database and WAL"), fmtBytes(sa.metadata_allocated_bytes + sa.wal_allocated_bytes), L("包含快照清单和索引", "Includes snapshot manifests and indexes")],
    [L("远端镜像", "Remote mirrors"), fmtBytes(sa.remote_mirrors_allocated_bytes), "Git"],
    [L("其他目录", "Other directories"), fmtBytes(sa.other_managed_allocated_bytes), L("缓存、视图、日志与备份", "Caches, views, journals and backups")],
    [t("globalFootprintTitle"), fmtBytes(globalFootprintBytes()), L("估计值，共享块可能影响精度", "Estimate affected by shared blocks")]
  );
  const explainNote = L(
    "口径说明：各工作区之间通过 APFS 写时复制（COW）共享相同的数据块。「本工作区新增」只计算独占块，「与其他工作区共享」由多个工作区共同映射，不会重复累加进总占用。内容库（CAS）按实际物理分配计一次，因此即使某工作区新增为 0 B，也绝不代表整套存储零占用。",
    "Accounting note: workspaces share identical blocks via APFS copy-on-write (COW). New in This Workspace counts only unshared extents, while Shared with Other Workspaces is mapped by multiple workspaces and never double-counted. The content store is counted once at physical allocation, so 0 B new data never means 0 B total disk usage."
  );
  const spaceFoldBody =
    '<div class="table-wrap table-flat" style="margin-bottom:8px"><table class="data-table"><thead><tr><th>' + esc(L("项目", "Item")) + "</th><th>" + esc(L("数值", "Value")) + "</th><th>" + esc(L("说明", "Description")) + "</th></tr></thead><tbody>" +
      breakdownRows.map(r => "<tr><td>" + esc(r[0]) + '</td><td class="num" style="font-weight:600;white-space:nowrap">' + esc(r[1]) + '</td><td class="muted" style="font-size:12px">' + esc(r[2]) + "</td></tr>").join("") +
    "</tbody></table></div>" +
    '<p class="muted" style="font-size:12px;margin:0 0 6px;line-height:1.6">' + esc(explainNote) + "</p>" +
    (sa.note ? '<p class="soft" style="font-size:12px;margin:0;line-height:1.5">' + esc(sa.note) + "</p>" : "") +
    '<div style="margin-top:8px"><button class="btn btn-sm" data-action="open-ledger-modal">' + icon("drive", 12) + "<span>" + esc(L("打开全局空间明细（含排行与底座池）", "Open Global Storage Breakdown")) + "</span></button></div>";

  const spaceCard = !state.ledger ? '<div role="status">' + esc(state.ledgerError ||
    L("正在测量磁盘用量…", "Measuring disk usage…")) + '</div>' : '<div class="card card-pad">' +
    '<div class="card-head"><h2 class="card-title">' + icon("drive", 15) + " " + esc(t("estPhysical")) + "</h2><span class=\"pill pill-blue\">" + esc(ledgerTime()) + "</span></div>" +
    '<p style="margin:0;font-size:13.5px;line-height:1.65">' +
      esc(L("本工作区新增 ", "New here ")) + '<strong class="num">' + esc(fmtBytes(privB)) + "</strong>" +
      " · " + esc(L("与其他工作区共享 ", "Shared ")) + '<strong class="num">' + esc(fmtBytes(cowB)) + "</strong>" +
      " · " + esc(L("全局占用 ", "Total ")) + '<strong class="num" style="color:var(--accent)">' + esc(fmtBytes(globalFootprintBytes())) + "</strong>" +
    "</p>" +
    advFold(L("查看详细空间账本与口径说明", "View Detailed Storage Ledger & Accounting Notes"), spaceFoldBody) +
  "</div>";

  // Card 2: Code repositories — Chinese headers + branch/status/origin, tech fold for baseline/paths
  const baselines = d.workspace_repos || [];
  const gitLive = d.git_repos || [];
  const repoChanges = (state.detailResp && state.detailResp.repo_changes) || [];
  const mergedRepoNames = [];
  baselines.forEach(b => { if (!mergedRepoNames.includes(b.rel_path)) mergedRepoNames.push(b.rel_path); });
  repoChanges.forEach(r => { if (!mergedRepoNames.includes(r.rel_path)) mergedRepoNames.push(r.rel_path); });
  gitLive.forEach(r => { if (!mergedRepoNames.includes(r.rel_path)) mergedRepoNames.push(r.rel_path); });

  const wsRepoTableRows = mergedRepoNames.map(rel => {
    const b = baselines.find(x => x.rel_path === rel) || {};
    const ch = repoChanges.find(x => x.rel_path === rel) || {};
    const gl = gitLive.find(x => x.rel_path === rel) || {};
    const branch = gl.branch || b.base_ref || (d.workspace.current_branch && rel === "." ? d.workspace.current_branch : "") || "—";
    const statusHtml = renderRepoStatus(ch);
    return "<tr>" +
      '<td style="font-weight:600">' + esc(rel === "." ? L("根目录", "Root folder") : rel) + "</td>" +
      '<td class="mono">' + esc(branch) + "</td>" +
      "<td>" + statusHtml + "</td>" +
      '<td class="soft" style="font-size:12px;max-width:240px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="' + esc(b.origin_path || "") + '">' + esc(formatRepoSourceDisplay(b.origin_path, b.origin_url)) + "</td>" +
    "</tr>";
  }).join("");

  const repoTechBody = (mergedRepoNames.length
    ? '<div class="table-wrap"><table class="data-table"><thead><tr><th>rel_path</th><th>origin_path</th><th>base_commit</th><th>inherited_local</th><th>env_id</th></tr></thead><tbody>' +
      mergedRepoNames.map(rel => {
        const b = baselines.find(x => x.rel_path === rel) || {};
        return "<tr><td class=\"mono\">" + esc(rel) + '</td><td class="mono" style="font-size:12px">' + esc(b.origin_path || "—") + "</td><td>" + (b.base_commit ? shaChip(b.base_commit) : "—") + "</td><td>" + (b.inherited_local ? "true" : "false") + '</td><td class="mono">' + esc(b.env_id || "—") + "</td></tr>";
      }).join("") + "</tbody></table></div>"
    : '<div class="muted">' + esc(L("暂无基线记录", "No baseline records")) + "</div>");

  const proj = projectForWorkspace(d.workspace);
  let projBindBtn = "";
  if (proj) {
    projBindBtn = '<button class="btn btn-sm" data-action="open-project-config" data-project-id="' + esc(proj.project_id) + '">' + icon("sliders", 12) + "<span>" + esc(L("管理项目模板", "Manage Project Template")) + "</span></button>";
  }

  const repoCard = '<div class="card">' +
    '<div class="card-pad" style="padding-bottom:8px"><div class="section-heading" style="margin-bottom:8px"><div><h2>' + icon("git", 15) + " " + esc(t("wsBaselinesTitle")) + "</h2>" +
      (proj ? '<p class="card-desc">' + esc(L("所属项目：", "Project: ")) + esc(proj.name) + "</p>" : "") + "</div>" +
      '<div style="display:flex;gap:6px;flex-wrap:wrap">' +
        '<button class="btn btn-sm" data-action="open-move-ws">' + icon("folder", 12) + "<span>" + esc(L("移动工作区…", "Move Workspace…")) + "</span></button>" + projBindBtn +
        '<button class="btn btn-sm" data-action="open-bind-repo" ' + (d.workspace.state !== "active" ? "disabled" : "") + ">" + icon("plus", 12) + "<span>" + esc(t("bindRepoBtn")) + "</span></button>" +
      "</div></div></div>" +
    (mergedRepoNames.length
      ? '<div class="table-wrap"' + tableScrollAttrs() + '><table class="data-table repo-status-table"><thead><tr><th>' + esc(L("仓库目录", "Folder")) + "</th><th>" + esc(L("当前分支", "Branch")) + "</th><th>" + esc(L("状态", "Status")) + "</th><th>" + esc(L("来源", "Source")) + "</th></tr></thead><tbody>" + wsRepoTableRows + "</tbody></table></div>"
      : '<div class="empty-note" style="padding:14px">' + esc(L("尚未添加 Git 仓库（当前为普通目录工作区）。点击「添加仓库」可从本地目录或 Git 链接添加。", "No Git repositories added yet. Click Add Repository to add from a local folder or Git URL.")) + "</div>") +
    '<div style="padding:0 16px 12px">' + advFold(L("查看底层基线与路径明细", "View Baseline & Path Details"), repoTechBody) + "</div>" +
  "</div>";

  // Card 3: Directory & Index — 1 path row + folds
  const work = d.paths.work;
  const entries = [
    { rel: "AGENTS.md", desc: L("协作规则与边界约定", "Rules and safety boundaries for agents") },
    { rel: "STATUS.md", desc: L("任务简报：目标、进度与下一步", "Task brief: goal, progress, next steps") },
    { rel: "inputs/", desc: L("外部输入资料（只读参考）", "External input materials (read-only)") },
    { rel: "docs/", desc: L("设计文档与调研笔记", "Design docs and research notes") },
    { rel: "repos/", desc: L("代码仓库目录", "Code repositories") },
    { rel: "artifacts/", desc: L("交付物目录（草稿与定稿来源）", "Deliverables folder (drafts & deliverables)") },
    { rel: "scratch/", desc: L("临时实验目录（不纳入存档与对比）", "Scratch space (excluded from checkpoints/diffs)") }
  ];
  const layoutFoldBody = '<div class="table-wrap"><table class="data-table"><thead><tr><th>' + esc(L("目录 / 文件", "Entry")) + "</th><th>" + esc(L("用途", "Purpose")) + "</th><th>" + esc(L("操作", "Actions")) + "</th></tr></thead><tbody>" +
    entries.map(e => {
      const abs = work + "/" + e.rel.replace(/\/$/, "");
      return "<tr><td class=\"mono\" style=\"font-weight:600\">" + esc(e.rel) + '</td><td style="font-size:12px">' + esc(e.desc) + '</td><td><div style="display:flex;gap:6px">' +
        '<button class="btn btn-sm" data-open-action="finder" data-path="' + esc(abs) + '" aria-label="' + esc(t("openInFinder") + " " + e.rel) + '">' + esc(t("openInFinder")) + "</button>" +
        '<button class="btn btn-sm btn-ghost" data-copy-path="' + esc(abs) + '" aria-label="' + esc(t("copyPath") + " " + e.rel) + '" title="' + esc(t("copyPath")) + '">' + icon("copy", 12) + "</button></div></td></tr>";
    }).join("") + "</tbody></table></div>";

  const indexMdInner = state.detailResp.index_md
    ? renderMarkdown(state.detailResp.index_md)
    : '<span class="muted" style="font-size:12px">—</span>';

  const dirCard = '<div class="card card-pad">' +
    '<div class="card-head identity-heading"><h2 class="card-title">' + icon("folder", 15) + " " + esc(L("目录与索引", "Folder & Index")) + "</h2>" +
      (d.workspace.state === "active" ? identityReviewButton(d.workspace.ws_id, false) : "") + "</div>" +
    (d.shortcut_path
      ? '<div style="margin-bottom:12px;padding-bottom:12px;border-bottom:1px solid var(--border)">' +
          '<div class="muted" style="font-size:12px;margin-bottom:6px">' + esc(t("shortcutPathLabel")) + " · " + esc(L("粘贴到 Codex 桌面端即可直接打开", "Paste into Codex Desktop to open directly")) + "</div>" +
          '<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap">' +
            '<div class="path-string" style="margin:0;flex:1" title="' + esc(d.shortcut_path) + '">' + esc(formatHomeDisplayPath(d.shortcut_path)) + "</div>" +
            '<div style="display:flex;gap:6px;flex-shrink:0">' +
              '<button type="button" class="btn btn-sm btn-primary" data-copy-path="' + esc(d.shortcut_path) + '" aria-label="' + esc(t("copyShortcutPath")) + '">' + icon("copy", 12) + "<span>" + esc(L("复制路径", "Copy Path")) + "</span></button>" +
              '<button type="button" class="btn btn-sm" data-open-action="finder" data-path="' + esc(d.shortcut_path) + '">' + icon("folder", 12) + "<span>" + esc(t("openInFinder")) + "</span></button>" +
            "</div>" +
          "</div>" +
        "</div>"
      : "") +
    renderShortcutsDirSection() +
    '<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap">' +
      '<div class="path-string" style="margin:0;flex:1" title="' + esc(work) + '">work/ <span class="muted" style="font-family:var(--font-sans)">· ' + esc(L("工作区主目录（完整路径点复制或查看右侧信息）", "Workspace main directory")) + "</span></div>" +
      '<div style="display:flex;gap:6px;flex-shrink:0">' +
        '<button class="btn btn-sm" data-open-action="finder" data-path="' + esc(work) + '">' + icon("folder", 12) + "<span>" + esc(t("openInFinder")) + "</span></button>" +
        '<button class="btn btn-sm" data-copy-path="' + esc(work) + '" aria-label="' + esc(t("copyPath")) + '">' + icon("copy", 12) + "<span>" + esc(t("copyPath")) + "</span></button>" +
      "</div>" +
    "</div>" +
    advFold(L("标准 7 项目录说明", "Standard 7-Item Folder Guide"), '<div class="mono muted" style="font-size:12px;margin-bottom:8px;overflow-wrap:anywhere">' + esc(work) + "</div>" + layoutFoldBody) +
    advFold(t("indexMdTitle"), indexMdInner) +
  "</div>";

  const authConfigured = !!(state.authInfo && state.authInfo.configured);
  const accountCard = '<div class="card card-pad">' +
    '<div class="card-head"><h2 class="card-title">' + icon("key", 15) + " " + esc(L("账号与安全", "Account & Security")) + "</h2>" +
      '<span class="pill ' + (authConfigured ? "pill-green" : "pill-amber") + '">' + esc(authConfigured ? L("已启用固定账号", "Account Enabled") : L("临时 Token 访问", "Temporary Token")) + "</span></div>" +
    '<div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap">' +
      '<div style="min-width:0">' +
        (authConfigured
          ? '<div style="font-weight:600;font-size:13px">' + esc(L("当前账号：", "Account: ") + (state.authInfo.username || "admin")) + '</div><div class="muted" style="font-size:12px;margin-top:3px">' + esc(state.authInfo.auth_method === "cookie" ? L("已启用持久化登录（重启服务不断线，30 天免重登）", "Persistent login enabled — stays signed in across server restarts (30 days).") : L("当前通过 Token 认证", "Currently authenticated via Token")) + "</div>"
          : '<div class="muted" style="font-size:12.5px">' + esc(L("当前使用临时 Token 访问，重启服务后会失效", "Signed in with a temporary Token — it will expire when the service restarts.")) + "</div>") +
      "</div>" +
      '<div style="display:flex;gap:8px;flex-wrap:wrap">' +
        '<button type="button" class="btn btn-sm ' + (authConfigured ? "" : "btn-primary") + '" data-action="open-change-password">' + icon("key", 12) + "<span>" + esc(authConfigured ? L("修改账号/密码", "Change Account / Password") : L("设置固定账号密码", "Set Permanent Account & Password")) + "</span></button>" +
        (authConfigured ? '<button type="button" class="btn btn-sm" data-action="auth-logout">' + icon("open", 12) + "<span>" + esc(L("退出登录", "Sign Out")) + "</span></button>" : "") +
      "</div>" +
    "</div>" +
  "</div>";

  const build = state.status?.build;
  const buildLine = !build ? "" : '<details class="muted" data-build-info style="font-size:12px;line-height:1.7;overflow-wrap:anywhere">' +
    '<summary>AetherFS ' + esc(build.version) + ' · ' +
    esc(build.channel === "development" ? L("开发配置", "Development") : L("正式配置", "Stable")) +
    ' · ' + esc(String(build.commit).slice(0,12)) + ' · ' + L("数据库 ", "Database ") + esc(build.database_schema) + '</summary>' +
    L("可直接读取 ", "Readable ") + esc(build.schema_min) + '–' + esc(build.schema_max) + ' · ' +
    L("可升级自 ", "Upgrades from ") + esc(build.migrates_from.join("–")) + '<br>' +
    L("提交 ", "Commit ") + '<code>' + esc(build.commit) + '</code><br>' +
    L("源码摘要 ", "Source digest ") + '<code>' + esc(build.source_id) + '</code></details>';

  const dangerCard = '<div class="card card-pad danger-zone-card" style="display:flex;align-items:center;justify-content:space-between;gap:16px;flex-wrap:wrap">' +
    '<div style="min-width:0;flex:1">' +
      '<h2 class="card-title" style="margin:0 0 4px;color:var(--red)">' + esc(L("删除工作区", "Delete Workspace")) + "</h2>" +
      '<p class="muted" style="margin:0;font-size:12px;line-height:1.5">' + esc(L("只会删除 AetherFS 内的隔离副本，绝不会影响原始目录或远程仓库。", "Only the isolated AetherFS copy is deleted. Your original folder and remote repos are never touched.")) + "</p>" +
    "</div>" +
    '<button type="button" class="btn btn-danger" data-action="open-delete-ws" data-ws-id="' + esc(d.workspace.ws_id) + '" style="flex-shrink:0">' + icon("trash", 14) + "<span>" + esc(L("删除此工作区", "Delete Workspace")) + "</span></button>" +
  "</div>";

  return '<div class="page-body section-stack" style="max-width:1120px">' +
    spaceCard +
    repoCard +
    dirCard +
    accountCard +
    dangerCard + buildLine +
  "</div>";
}

function setBackgroundInert(on) {
  const sidebar = document.getElementById("sidebar");
  const mainShell = document.getElementById("mainShell");
  if (sidebar) sidebar.inert = !!on;
  if (mainShell) mainShell.inert = !!on;
  document.body.style.overflow = on ? "hidden" : "";
}
