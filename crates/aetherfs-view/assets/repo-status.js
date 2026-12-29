// Each comparison is a separate set of paths. In particular, a dirty file
// can already be in the last delivery, or cancel an earlier committed edit.
function repoScopeStats(repos) {
  const git = repos.filter(r => r.is_git !== false);
  const frozen = git.filter(r => r.delivery_id);
  const unavailable = git.some(r => r.comparison_unavailable);
  const sum = key => git.reduce((total,r) => total + Number(r[key] || 0), 0);
  const changed = git.filter(r => r.changed_files || r.commits_ahead || r.since_delivery_files || r.uncommitted_files || r.main_status);
  return {
    changed: sum("changed_files"), uncommitted: sum("uncommitted_files"),
    since_delivery: frozen.length && !unavailable ? sum("since_delivery_files") : null,
    unavailable, partial: frozen.length > 0 && frozen.length < git.length,
    merged: !unavailable && changed.length > 0 && changed.every(r => r.main_status === "merged" && r.since_delivery_files === 0)
  };
}

function scopeLabel(mode) {
  if (mode === "uncommitted") return L("未提交", "Uncommitted");
  if (mode === "since_delivery") return L("定稿后", "Since freeze");
  if (mode === "changed") return L("累计改动", "Cumulative");
  return L("全部代码", "All code");
}

function scopeHint(mode, stats) {
  if (mode === "uncommitted") return L("相对当前提交 HEAD，含暂存、未暂存和未跟踪文件", "Against HEAD, including staged, unstaged and untracked files");
  if (mode === "since_delivery") {
    if (stats.unavailable) return L("无法读取定稿，暂时无法对比", "Frozen comparison unavailable");
    if (stats.since_delivery === null) return L("尚无可对比的定稿", "No frozen version to compare");
    return stats.partial ? L("仅比较最近有效定稿中包含的仓库", "Only repositories in the latest active delivery") :
      L("最近有效定稿与当前工作区的内容差异，包含之后的提交", "Changes since the latest active freeze, including subsequent commits");
  }
  return L("相对工作区初始基线，含已经提交和合入的改动", "Against the initial workspace baseline, including merged changes");
}

function renderRepoStatus(r) {
  if (!r.is_git) return '<span class="muted">' + esc(L("仓库不可用", "Repository unavailable")) + '</span>';
  const stats = repoScopeStats([r]);
  const hasBaseline = !!r.base_commit;
  const ahead = Number(r.commits_ahead || 0);
  let title, style = "", symbol = "";
  if (stats.unavailable) {
    title = L("定稿对比不可用", "Frozen comparison unavailable");
  } else if (stats.since_delivery > 0) {
    title = L("定稿后有新改动", "Changed since freeze");
    style = "pending";
  } else if (stats.merged) {
    title = L("已合入 main", "Merged into main");
    symbol = icon("checkCircle", 14);
    style = "merged";
  } else if (stats.since_delivery === 0) {
    title = r.main_status === "not_merged" ? mainText(r.main_status,r.tree_status) :
      r.main_status === "unknown" || r.main_status === "no_main" ? L("已定稿，无法确认合并", "Frozen, merge unverified") :
      L("已定稿，无新改动", "Frozen, no new changes");
  } else if (stats.uncommitted) {
    title = L("有未提交改动", "Uncommitted changes");
    style = "pending";
  } else if (ahead || stats.changed) {
    title = L("已提交，尚未定稿", "Committed, not frozen");
  } else {
    title = L("工作树干净", "Clean working tree");
  }
  const bits = [];
  if (hasBaseline) {
    bits.push([L("累计 " + ahead + " 个提交 · " + stats.changed + " 个文件", "Cumulative " + ahead + (ahead===1?" commit":" commits") + " · " + stats.changed + (stats.changed===1?" file":" files")),scopeHint("changed", stats)]);
  }
  bits.push([scopeLabel("uncommitted") + " " + stats.uncommitted,scopeHint("uncommitted", stats)]);
  bits.push([stats.since_delivery === null ? (stats.unavailable ? L("定稿后 —", "Since freeze —") : L("尚无定稿", "No freeze")) :
    scopeLabel("since_delivery") + " " + stats.since_delivery,scopeHint("since_delivery", stats)]);
  const prior = r.main_status === "merged" && stats.since_delivery > 0 ?
    '<small>' + esc(L("上次已合入 main", "Previous freeze merged into main")) + '</small>' : "";
  return '<div class="repo-status" data-repo-status="' + esc(r.rel_path) + '">' +
    '<div class="repo-signal '+style+'">' + symbol + esc(title) + prior + '</div>' +
    '<div class="repo-breakdown">' + bits.map(([label,hint]) => '<span title="'+esc(hint)+'">'+esc(label)+'</span>').join("") + '</div>' +
    mainEvidence(r,stats.since_delivery!==0 || stats.unavailable || r.main_status==="no_main",true) + '</div>';
}
