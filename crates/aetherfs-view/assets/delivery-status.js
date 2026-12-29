// Delivery progress belongs to a frozen version. A successful apply is a
// historical fact. Containment in local main is a separate live observation.
function isDelivered(status) {
  return status === "applied" || status === "completed";
}
function deliveryStage(del) {
  if (del?.status === "superseded") return "revoked";
  return del?.progress?.stage || (isDelivered(del?.status) ? "applied" : "frozen");
}
function stageName(stage) {
  if (stage === "revoked") return L("已撤销","Revoked");
  if (stage === "applied") return L("已交付","Delivered");
  if (stage === "planned") return L("已预检","Preflight passed");
  return L("已定稿","Finalized");
}
function planLabel(status) {
  if (isDelivered(status)) return stageName("applied");
  if (status === "planned") return L("已预检，待确认","Preflight passed, awaiting confirmation");
  if (status === "applying") return L("交付中，结果待核实","Applying, result pending");
  if (status === "compensated") return L("交付未完成，已撤销写入","Delivery incomplete, writes reverted");
  if (status === "failed") return L("交付失败，需重新预检","Delivery failed, run preflight again");
  return L("结果待核实","Result unknown");
}
function planTarget(plan) {
  return plan?.mode === "directory" ? plan.target_dir : plan?.target_branch;
}
function deliveryMark(stage) {
  if (stage === "revoked") return '<span class="ds-status" data-stage="revoked">' + icon("clock",13) + esc(stageName(stage)) + '</span>';
  return `<span class="ds-status" data-stage="${stage}">${icon(stage==="applied"?"checkCircle":stage==="planned"?"check":"lock",13)}${esc(stageName(stage))}</span>`;
}
function deliveryMenuRow(dv) {
  const prog = dv.progress || {}, stage = deliveryStage(dv);
  const current = state.selectedDeliveryId === dv.delivery_id;
  const target = planTarget(prog.primary);
  const main = current && state.selectedDeliveryDetail?.delivery?.delivery_id===dv.delivery_id
    ? mainSummary(state.selectedDeliveryDetail) : "";
  const note = prog.latest_attempt && (stage==="applied" || prog.latest_attempt.status!=="planned")
    ? planLabel(prog.latest_attempt.status) : "";
  return `<button class="deliv-list-item ds-version${current?" active":""}" data-select-delivery="${esc(dv.delivery_id)}"
      ${current?'aria-current="true"':""}>
    <strong>${esc(dv.title || L("未命名版本","Untitled version"))}</strong>
    <span class="ds-version-line">${deliveryMark(stage)}${stage==="planned"?esc(L("待确认","Pending")):""}</span>
    ${target ? `<span class="ds-preview-target" title="${esc(target)}">${icon(prog.primary.mode==="git"?"branch":"folder",12)}
      <span>${esc(formatHomeDisplayPath(target))}</span>${prog.applied_count>1?"+"+(prog.applied_count-1):""}</span>`:""}
    ${main?`<span class="ds-list-main">${main}</span>`:""}
    ${note?`<span class="ds-version-note">${esc(note)}</span>`:""}
    ${dv.summary?`<span class="ds-excerpt">${esc(dv.summary)}</span>`:""}
    <time>${esc(fmtDate(dv.created_at))}</time>
  </button>`;
}
function primaryPlan(dd) {
  const key=dd.delivery.progress?.primary?.plan_id;
  return (dd.plans || []).find(p=>p.plan_id===key) || dd.delivery.progress?.primary;
}
function mainText(status,tree) {
  if (status==="not_merged" && tree==="identical") return L("当前内容一致，main 未包含原提交","Same tree, original commit absent from main");
  switch(status) {
    case "merged": return L("已合入 main","Merged into main");
    case "not_merged": return L("本地 main 未包含原提交","Original commit absent from local main");
    case "no_main": return L("无本地 main 分支","No local main branch");
    default: return L("无法核实 main","Cannot verify main");
  }
}
function mainHelp() {
  return L("按本地 main 的提交历史判断。压缩合并或变基后，原提交可能不在历史中。未查询远端。",
    "Checks the original commit in local main history. Squash or rebase may rewrite it. Remotes are not queried.");
}
// Timestamps are observations, not changes. Do not reset scroll, selection
// or expanded controls merely because a check ran again.
function gitFacts(value) {
  return JSON.stringify(value,(key,v)=>key==="checked_at" ? undefined : v);
}
function proofKey(repo) {
  return JSON.stringify([repo.rel_path,repo.target_branch]);
}
function updateEvidenceTimes(rows) {
  const times = new Map(rows.filter(r=>r.checked_at).map(r=>[proofKey(r),r.checked_at]));
  for (const mark of document.querySelectorAll(".repo-proof time[data-proof-key]")) {
    const checked = times.get(mark.dataset.proofKey);
    if (!checked) continue;
    mark.dateTime = checked;
    mark.textContent = L("核验于 ","Checked ")+fmtDate(checked);
  }
}
function mainEvidence(repo,includeHistory=false,showBranch=false) {
  if (!repo?.checked_at) return "";
  const bits=[];
  if (includeHistory) bits.push(mainText(repo.main_status,repo.tree_status));
  if (repo.main_status!=="not_merged" || repo.tree_status!=="identical") {
    bits.push(repo.tree_status==="identical" ? L("当前内容一致","Same tree") :
      repo.tree_status==="different" ? L("当前内容有差异","Trees differ") :
      L("当前内容未核实","Tree unverified"));
  }
  if (showBranch && repo.target_branch) bits.push(repo.target_branch);
  bits.push(repo.branch_status==="missing" ? L("审阅分支现已不存在","Review branch no longer exists") :
    repo.branch_status==="moved" ? L("审阅分支已移动","Review branch moved") :
    repo.branch_status==="unchanged" ? L("审阅分支仍在","Review branch present") :
    L("审阅分支未核实","Review branch unverified"));
  return '<div class="repo-proof" data-tree="'+esc(repo.tree_status)+'" data-branch="'+esc(repo.branch_status)+'" title="'+esc(mainHelp())+'">' +
    bits.map(line=>'<span>'+esc(line)+'</span>').join("")+
    '<time data-proof-key="'+esc(proofKey(repo))+'" datetime="'+esc(repo.checked_at)+'">'+esc(L("核验于 ","Checked ")+fmtDate(repo.checked_at))+'</time></div>';
}
function mainMark(status,tree) {
  return `<span class="ds-merge" data-main="${esc(status||"unknown")}" data-content="${esc(tree||"unknown")}" title="${esc(mainHelp())}">
    ${icon(status==="merged"?"merge":status==="not_merged"?"branch":"info",14)}${esc(mainText(status,tree))}</span>`;
}
function targetCopy(value, path, label) {
  if (!value) return "";
  const text = label || (path ? t("copyPath") : L("复制分支名","Copy branch"));
  return `<button class="icon-btn ds-copy" type="button" data-copy-path="${esc(value)}"
     title="${esc(text)}" aria-label="${esc(text)}">${icon("copy",13)}</button>`;
}

function deliveryAction(del) {
  const prog = del?.progress;
  if (prog?.latest_attempt?.status === "planned") return L("复核交付","Review preflight");
  if (deliveryStage(del)==="applied") return L("交付到其他目标","Deliver elsewhere");
  return t("previewAndApplyDeliveryBtn");
}
function targetPath(path) {
  return `<div class="ds-location"><code title="${esc(path)}">${esc(formatHomeDisplayPath(path))}</code>${targetCopy(path,true)}</div>`;
}
function gitDestination(repo, applied, compact) {
  const title=repo.rel_path==="." ? pathBasename(repo.origin_path || "") : repo.rel_path;
  const candidate=repo.candidate_commit || "";
  return `<div class="ds-repo">
    <div class="ds-repo-head">
      <span class="ds-repo-name">${icon("git",14)}${esc(title || L("源仓库","Source repository"))}</span>
      ${applied?mainMark(repo.main_status,repo.tree_status):""}
    </div>
    ${repo.origin_path ? targetPath(repo.origin_path):""}
    ${applied && !compact ? `<div class="ds-commits">
      <span>${L("定稿提交","Candidate")} <code title="${esc(candidate)}">${esc(shortSha(candidate))}</code></span>
      ${repo.main_commit ? `<span>main <code title="${esc(repo.main_commit)}">${esc(shortSha(repo.main_commit))}</code></span>` : ""}
    </div>` : ""}
    ${applied ? mainEvidence(repo) : ""}
  </div>`;
}
function deliveryTarget(plan,compact) {
  const applied=isDelivered(plan.status);
  const dir=plan.mode==="directory";
  const target=planTarget(plan);
  const title=dir ? (applied?L("已导出到","Exported to"):L("目标目录","Target folder"))
    : (applied?L("本地审阅分支","Local review branch"):L("目标分支","Target branch"));
  return `<div class="ds-target" data-plan="${esc(plan.plan_id)}" data-mode="${esc(plan.mode)}">
    <div class="ds-target-head">
      <span>${icon(dir?"folder":"branch",14)} ${esc(title)}</span>
      <time>${esc(fmtDate(plan.updated_at))}</time>
    </div>
    ${target ? (dir ? targetPath(target) : `<div class="ds-branch"><code>${esc(target)}</code>${targetCopy(target,false)}</div>`)
      : `<span class="ds-caution">${L("未记录交付目标","Destination unavailable")}</span>`}
    ${dir?"":plan.git_targets?.length ? plan.git_targets.map(r=>gitDestination(r,applied,compact)).join("")
      : (applied ? mainMark("unknown"):"")}
  </div>`;
}
function deliveryMilestones(dd) {
  const del=dd.delivery, stage=deliveryStage(del), primary=primaryPlan(dd);
  const level=stage==="applied"?2:stage==="planned"?1:0;
  const steps=[
    ["lock",stageName("frozen"),del.created_at],
    ["check",level>=1?stageName("planned"):L("待预检","Preflight"),primary?.created_at],
    ["checkCircle",level===2?stageName("applied"):L("待交付","Delivery"),primary?.updated_at]
  ];
  return `<ol class="ds-milestones" aria-label="${L("交付进度","Delivery progress")}">${steps.map(([glyph,name,when],i)=>
    `<li class="${i<=level?"done":""}" ${i===level?'aria-current="step"':""} title="${i<=level&&when?esc(fmtDate(when)):""}">${icon(glyph,14)}${esc(name)}</li>`
  ).join("")}</ol>`;
}
function deliveryReceipt(dd,compact=false,planId=null) {
  const del=dd.delivery, prog=del.progress||{}, stage=deliveryStage(del);
  if (stage === "revoked") {
    return '<div class="ds-receipt" data-stage="revoked">' + deliveryMark(stage) +
      '<p class="ds-hint">' + esc(L("存档和文件仍可查看。此版本已停止交付，原预检已失效。",
        "The checkpoint and files remain available. This version cannot be delivered and its previews have expired.")) + '</p></div>';
  }
  const plans=dd.plans||[];
  const applied=plans.filter(p=>isDelivered(p.status)&&(!planId||planId===p.plan_id))
    .sort((a,b)=>String(b.updated_at).localeCompare(String(a.updated_at)) || String(b.plan_id).localeCompare(String(a.plan_id)));
  const attempt=planId ? null : plans.find(p=>p.plan_id===prog.latest_attempt?.plan_id);
  const checked=applied.some(p=>p.mode==="git");
  // Keep the latest branch visible even if files were exported later.
  const show=compact ? applied.filter((p,i)=>applied.findIndex(v=>v.mode===p.mode)===i) : applied;
  const pending=attempt?.status==="planned";
  const refresh=planId ? "" : `<button class="icon-btn ds-refresh" type="button" data-refresh-delivery="${esc(del.delivery_id)}"
    title="${L("刷新交付状态与本地 main","Refresh delivery and local main")}" aria-label="${L("刷新交付状态","Refresh delivery status")}">${icon("refresh",14)}</button>`;
  return `<div class="ds-receipt${compact?" compact":""}" data-stage="${stage}" aria-live="polite">
    <div class="ds-top">${compact?deliveryMark(stage):deliveryMilestones(dd)}${refresh}</div>
    ${show.map(p=>deliveryTarget(p,compact)).join("")}
    ${stage==="applied"&&!applied.length ? `<p class="ds-caution">${L("交付已记录，目标信息不可用。","Delivery recorded, destination unavailable.")}</p>`:""}
    ${compact&&applied.length>show.length?`<button class="link-btn" data-view-delivery="${esc(del.delivery_id)}">${esc(L("查看全部 "+applied.length+" 个交付目标","View all "+applied.length+" destinations"))}</button>`:""}
    ${!compact && checked ? `<p class="ds-hint" title="${esc(mainHelp())}">${esc(L("分别核对本地 main 的提交历史与当前文件树。内容一致也可能来自压缩合并或变基。未查询远端。","Local main history and trees are checked separately. Squash or rebase can preserve a tree. Remotes are not queried."))}</p>`:""}
    ${attempt ? `<div class="ds-attempt">
      <p class="${pending?"ds-hint":"ds-caution"}">${esc(pending
        ? (stage==="applied"?L("另有预检待确认，尚未写入新目标。","Another preflight awaits confirmation. No new writes yet."):L("预检通过，待确认。尚未写入目标。","Awaiting confirmation. Nothing written yet."))
        : planLabel(attempt.status))}</p>
      ${deliveryTarget(attempt,compact)}
    </div>` : ""}
    ${stage==="frozen"&&!attempt ? `<p class="ds-hint">${L("已保存存档。尚未预检或交付。","Checkpoint saved. No preflight or delivery yet.")}</p>`:""}
  </div>`;
}

function mainSummary(dd) {
  const git=(dd?.plans||[]).filter(p=>isDelivered(p.status)&&p.mode==="git");
  if (!git.length) return "";
  if (git.some(p=>!p.git_targets?.length)) return mainMark("unknown");
  const repos=git.flatMap(p=>p.git_targets);
  const statuses=new Set(repos.map(r=>r.main_status));
  if (statuses.size===1) return mainMark(repos[0].main_status,repos.every(r=>r.tree_status==="identical") ? "identical" : null);
  const mixed=statuses.has("merged") && statuses.has("not_merged");
  return `<span class="ds-merge" data-main="mixed">${icon("split",13)}${esc(mixed
    ? L("部分已合入 main","Partially merged into main") : L("分仓查看 main","Check main per repo"))}</span>`;
}

function deliveryGlance(dd) {
  if (!dd?.delivery) return "";
  const target=planTarget(primaryPlan(dd));
  return `<button class="ds-glance" data-view-delivery="${esc(dd.delivery.delivery_id)}">
    ${deliveryMark(deliveryStage(dd.delivery))}
    <span>${esc(target?formatHomeDisplayPath(target):dd.delivery.title)}</span>
    ${mainSummary(dd)}
    ${icon("chevron",12)}
  </button>`;
}

// Tie every fetch to one immutable version row, not just its ID. This also
// handles switching workspaces A → B → A while the older request is in flight.
const deliveryFlights = new WeakMap();
function fetchDeliveryReceipt(wsId,did,force=false) {
  const row = state.deliveriesData.find(d=>d.delivery_id===did && d.ws_id===wsId);
  if (!row || !loadedWorkspace(wsId)) return Promise.resolve(null);
  const pending=deliveryFlights.get(row);
  if (pending && !force) return pending;
  const current=()=>deliveryFlights.get(row)===request && loadedWorkspace(wsId) && state.deliveriesData.includes(row);
  const request=apiFetch("/api/deliveries/"+encodeURIComponent(did)).then(dd=>{
    if (!current()) return null;
    if (dd?.delivery?.ws_id!==wsId || dd.delivery.delivery_id!==did ||
        (dd.plans||[]).some(p=>p.ws_id!==wsId||p.delivery_id!==did)) throw new Error(t("loadFailed"));
    Object.assign(row,dd.delivery);
    if (state.selectedDeliveryId===did) {
      state.selectedDeliveryDetail=dd;
      state.deliveryDetailError=null;
    }
    const review=state.review;
    if (review?.id===wsId && (review.source||sortedDeliveries()[0]?.delivery_id)===did) {
      review.frozen=dd;
      review.loadError=null;
    }
    return dd;
  }).catch(err=>{
    if (!current()) return null;
    throw err;
  }).finally(()=>{
    if (deliveryFlights.get(row)===request) deliveryFlights.delete(row);
  });
  deliveryFlights.set(row,request);
  return request;
}

async function refreshDeliveryReceipt(wsId,did,button) {
  if (button) { button.disabled=true; button.setAttribute("aria-busy","true"); }
  try {
    const dd=await fetchDeliveryReceipt(wsId,did,true);
    if (dd && loadedWorkspace(wsId)) refreshCurrentView();
    return dd;
  } catch(err) {
    if (loadedWorkspace(wsId)) toast(L("交付状态刷新失败，请重试。","Could not refresh delivery status. Retry."),"error");
    return null;
  } finally {
    if (button) { button.disabled=false; button.removeAttribute("aria-busy"); }
  }
}

function prepareApplyTarget(m,did) {
  const last=sortedDeliveries().find(d=>d.delivery_id===did)?.progress?.latest_attempt;
  const pending=last?.status==="planned" ? last : null;
  m.deliveryId=did;
  m.mode=pending?.mode==="directory"?"dir":"git";
  m.branch=pending?.target_branch||"";
  m.targetDir=pending?.target_dir||"";
  m.prefilled=!!pending;
  // A stored preflight is history, never a live confirmation token.
  m.preview=m.previewKey=m.confirmResult=m.receipt=m.error=null;
  m.dirtyForm=false;
}

function renderDeliveredResult(m,del) {
  const result=m.confirmResult;
  const path=result.target_dir, branch=result.target_branch||result.branch;
  const idempotent=result.already_applied ? `<p class="ds-hint">${L("此前已交付，本次未重复写入。","Previously delivered. No additional writes.")}</p>`:"";
  const receipt=m.receipt?.plans?.some(p=>p.plan_id===result.plan_id&&isDelivered(p.status))
    ? deliveryReceipt(m.receipt,false,result.plan_id)
    : `<div class="ds-target"><strong>${path?L("导出目录","Export folder"):L("本地审阅分支","Local review branch")}</strong>
       ${path?targetPath(path):`<div class="ds-branch"><code>${esc(branch)}</code>${targetCopy(branch,false)}</div>`}
       ${!path?`<p class="ds-hint">${L("AFS 没有合并或推送。请在交付详情核对 main。","AFS did not merge or push. Check main in delivery details.")}</p>`:""}</div>`;
  return modalShell(L("已交付","Delivered"),m.wsId,
    `<div class="ds-dialog-title">${esc(del?.title||m.deliveryId)}</div>${receipt}${idempotent}` +
    techDetail(L("技术明细","Technical details"),`<code>${esc(result.plan_id)}</code>`),
    `<button class="link-btn" data-receipt-detail="${esc(m.deliveryId)}">${L("查看交付详情","View delivery")}</button>
     <button class="btn btn-primary" data-action="close-modal">${esc(t("done"))}</button>`,true);
}

// Recheck just the visible version when the user returns from an external
// Git tool. Do not run Git in the periodic sidebar activity poll.
let lastDeliveryFocus = 0;
async function checkVisibleDelivery() {
  if (document.hidden || !state.authed || state.modal || state.refreshing ||
      document.activeElement?.matches("input,textarea,select,[contenteditable]")) return;
  const wsId=state.selectedWsId;
  const visible=()=>state.activeTab==="task" ? state.review?.frozen :
    state.activeTab==="deliveries" ? state.selectedDeliveryDetail : null;
  const old=visible(), did=old?.delivery?.delivery_id;
  const row=state.deliveriesData.find(d=>d.delivery_id===did && d.ws_id===wsId);
  if (!row || deliveryFlights.has(row) || !loadedWorkspace(wsId)) return;
  if (Date.now()-lastDeliveryFocus<800) return;
  lastDeliveryFocus=Date.now();
  try {
    const dd=await fetchDeliveryReceipt(wsId,did);
    if (dd && visible()===dd && !state.modal &&
        (JSON.stringify(old.delivery.progress)!==JSON.stringify(dd.delivery.progress) ||
         gitFacts(old.plans.map(p=>p.git_targets))!==gitFacts(dd.plans.map(p=>p.git_targets)))) {
      refreshCurrentView();
    } else if (dd && visible()===dd && !state.modal) {
      updateEvidenceTimes(dd.plans.flatMap(p=>p.git_targets || []));
    }
  } catch (_) {
    // Keep the last receipt visible. An explicit recheck reports failures.
  }
}
window.addEventListener("focus",checkVisibleDelivery);
document.addEventListener("visibilitychange",checkVisibleDelivery);

// The menu becomes horizontal on small screens. Move only the menu, without
// scrolling the page away from the details or disturbing keyboard focus.
function revealCurrentDelivery() {
  const selected=document.querySelector(".ds-version[aria-current=true]");
  if (!selected) return;
  const parent=selected.parentElement;
  const clip=parent.getBoundingClientRect(), target=selected.getBoundingClientRect();
  if (target.left<clip.left || target.right>clip.right) {
    parent.scrollLeft+=target.left-clip.left;
  }
  if (target.top<clip.top || target.bottom>clip.bottom) {
    parent.scrollTop+=target.top-clip.top;
  }
}
