// All measurements require a user action. Nothing here runs in activity polling.
function checkpointStorageEntry() {
  return '<button type="button" class="link-btn" data-lifecycle="open">'+esc(L("存档空间与保留","Storage & retention"))+'</button>';
}
function storageEvidence(r) {
  if (!r) return "";
  const policy = {
    user_data:L("现有 scratch 按普通数据存档。","Existing scratch is saved as ordinary data."),
    preserve_as_data:L("临时目录归属未确认，按普通数据存档。","Unverified scratch is treated as ordinary data."),
    identity_review:L("请先在设置中核对存储标识。","Review storage identities in Settings first."),
    missing:L("登记的临时目录缺失，请核实。","The registered scratch folder is missing.")
  };
  const kinds = {
    temp_link:L("临时链接","Temporary link"),temp_reference:L("可能依赖临时文件","Possible temporary dependency"),
    cache_path:L("缓存目录","Cache folder"),large_file:L("大文件","Large file"),
    scratch_policy:L("临时目录","Scratch")
  };
  const findings=r.findings||[];
  if (!findings.length&&!r.incomplete) return '<p class="life-hint muted">'+esc(L("已检查存储路径，未发现明显的临时依赖。","Storage paths checked. No obvious temporary dependencies."))+'</p>';
  const lines=findings.map(f=>'<li><span>'+esc(kinds[f.kind]||f.kind)+'</span><code>'+esc(f.path)+(f.line?' · L'+Number(f.line):'')+
    (f.bytes?' · '+fmtBytes(f.bytes):'')+'</code></li>').join("");
  return '<details class="life-evidence"><summary>'+esc(L("存储提醒","Storage review"))+' · '+
    esc([policy[r.scratch],r.temporary_references?L("临时引用 "+r.temporary_references+" 处",r.temporary_references+" temporary references"):"",
      r.large_files?L("大文件 "+r.large_files+" 个",r.large_files+" large files"):"",
      r.cache_paths?L("缓存 "+r.cache_paths+" 处",r.cache_paths+" cache paths"):"",
      r.incomplete?L("部分未检查","Partial scan"):""].filter(Boolean).join(" · "))+
    '</summary><p>'+esc(L("请把唯一输入和运行必需品移到持久目录。路径匹配只能提供线索，请在空缓存环境中验证重建。","Preserve unique inputs and runtime dependencies outside temporary folders. Verify with a cold build."))+
    '</p><ul>'+lines+'</ul>'+(r.incomplete?'<p>'+esc(L("扫描受限或文件不可读，请人工检查遗漏项。","Some files were unreadable or exceeded scan limits. Review omitted files."))+'</p>':'')+'</details>';
}
function storagePreviewSlot(m) {
  return '<div data-storage-review aria-live="polite">'+(m.storagePending?
    '<span class="muted">'+esc(L("正在核对存储路径…","Checking storage paths…"))+'</span>':
    m.storageError?'<p class="life-hint">'+esc(L("存储检查未完成，请核对临时依赖。","Storage check unavailable. Review temporary dependencies."))+'</p>':
    storageEvidence(m.storage))+'</div>';
}
async function loadStoragePreview(m) {
  m.storagePending=true;
  renderModal();
  try {
    const r=await apiFetch("/api/workspaces/"+encodeURIComponent(m.wsId)+"/storage-review");
    if (!r || r.ws_id!==m.wsId) throw new Error(t("loadFailed"));
    m.storage=r;
  } catch {m.storageError=true;}
  m.storagePending=false;
  if (state.modal!==m||!loadedWorkspace(m.wsId)) return;
  // Do not redraw an input or move its caret while the user is typing.
  const pane=document.querySelector("#modalRoot [data-storage-review]");
  if (pane) pane.outerHTML=storagePreviewSlot(m);
  const button=document.querySelector('#modalRoot [data-action="submit-checkpoint"],#modalRoot [data-action="submit-delivery"]');
  if (button&&!m.busy) button.disabled=false;
}

function historyReason(r) {
  const reasons={
    head:L("当前存档","Current"),delivery:L("定稿","Finalized"),delivery_parent:L("定稿父版本","Parent of final"),
    rollback:L("回滚保护","Rollback"),fork:L("派生来源","Fork source"),legacy:L("旧版存档","Legacy"),
    recent:L("最近保留","Recent"),age:L("保留期内","Within period"),pinned:L("本次保留","Pinned")
  };
  return reasons[r.protected_by]||L("保留","Keep");
}
function lifeBytes(bytes) { return fmtBytes(bytes).replace(/ /g,"\u00a0"); }
function historyControls(m) {
  function field(key,label,ph){
    return '<label><span>'+esc(label)+'</span><input type="number" class="input num" min="'+(key==="size"?"0.001":"1")+
      '" step="'+(key==="size"?"any":"1")+'" inputmode="'+(key==="size"?"decimal":"numeric")+'" data-policy="'+key+'" '+(m.busy?"disabled ":"")+'id="life_'+key+'" placeholder="'+esc(ph)+'" value="'+esc(m.fields[key])+'"></label>';
  }
  const optional=L("不限制","No limit");
  return '<div class="life-controls">'+field("last",L("至少保留（份）","Keep latest"),optional)+field("days",L("至少保留（天）","Keep days"),optional)+
    field("size",L("容量目标（GiB）","Target GiB"),optional)+'</div>'+
    '<p class="life-hint">'+esc(L("数量和天数同时保护，容量达标即停止。可单独勾选本次还要保留的存档。","Count and age both protect checkpoints. Stop at the size target. Tick additional checkpoints to keep for this review."))+'</p>';
}
function historySourceList(p) {
  if(!p.largest?.length) return "";
  const parts=p.largest.map(f=>{
    const refs=[...f.checkpoints,...f.other_workspaces,f.published?L("已发布产物","Published artifacts"):""].filter(Boolean);
    return '<li><div><code>'+esc(f.path)+'</code><small>'+esc(refs.join(" · "))+'</small></div><span class="num">'+fmtBytes(f.cas_bytes)+'</span></li>';
  });
  return '<details class="life-owners"><summary>'+esc(L("哪些内容占用最多空间？","Largest files and references"))+'</summary><ul>'+parts.join("")+
    '</ul><p class="life-hint">'+esc(L("同一内容只列一个示例路径。其他工作区和已发布产物引用的大小可能重叠。","One example path per content. Workspace and published references can overlap."))+'</p></details>';
}
function renderHistoryStorage(m){
  const p=m.plan;
  const frozen=m.phase==="confirm", done=m.phase==="done";
  const btn=(action,label,cls="")=>'<button type="button" class="btn '+cls+'" data-lifecycle="'+action+'" '+(m.busy?'disabled':'')+'>'+esc(label)+'</button>';
  const close='<button class="btn" data-action="close-modal" '+(m.busy?'disabled':'')+'>'+esc(done?L("完成","Done"):t("cancel"))+'</button>';
  const title=frozen?L("永久移除这些存档？","Remove these checkpoints permanently?"):done?L("已整理存档","History updated"):L("存档空间与保留","Storage & retention");
  let body='<div class="life-pane">'+renderInlineError(m.error,title);
  let foot=close;
  if(done){
    body+='<p>'+esc(L("已移除 "+p.selected+" 个存档，已回收 "+p.collected_blobs+" 个不再被引用的对象。","Removed "+p.selected+" checkpoints and collected "+p.collected_blobs+" unreferenced objects."))+'</p>';
    if(p.warnings.includes("gc_pending"))body+='<p>'+esc(L("存档已移除，部分对象尚待回收。请在其他写入结束后预览 afs gc。","History updated. Review afs gc after other writers finish."))+'</p>';
    if(p.warnings.includes("index_refresh_pending"))body+='<p>'+esc(L("索引尚未更新，请刷新。","Index refresh is pending."))+'</p>';
  }else if(!p){
    if(m.busy)body+='<p role="status">'+esc(L("按内容核对历史占用…","Measuring history…"))+'</p>';
    else foot+=btn("load",L("重新加载","Reload"));
  }else{
    if(!frozen) body+=historyControls(m);
    const rows=p.snapshots.slice().reverse().filter(r=>!frozen||r.selected);
    body+='<div class="life-metrics"><span>'+esc(L("存档去重后","Distinct history"))+' <strong>'+fmtBytes(p.cas_bytes)+'</strong></span>'+
      '<span>'+esc(L("其他工作区也在使用","Shared with workspaces"))+' <strong>'+fmtBytes(p.other_workspace_bytes)+'</strong></span>'+
      '<span>'+esc(L("发布历史引用","Published"))+' <strong>'+fmtBytes(p.published_bytes)+'</strong></span></div>';
    if(!frozen)body+=historySourceList(p);
    if(!m.dirty && m.previewed){
      body+='<div class="life-summary" role="status"><strong>'+esc(L("拟移除 "+p.selected+" 份","Remove "+p.selected))+'</strong> · '+
        esc(L("整理后","Remaining"))+' '+lifeBytes(p.remaining_cas_bytes)+' · '+esc(L("失去引用","Unreferenced"))+' '+lifeBytes(p.orphan_bytes)+
        ' · '+esc(L("预计释放","Estimated release"))+' '+(p.private_bytes==null?esc(L("待核实","Unknown")):lifeBytes(p.private_bytes))+'</div>';
      if(!p.budget_reached)body+='<p class="life-caution">'+esc(L("保留内容已超过目标容量，仍将保护这些存档。","Protected content exceeds this target. It will be kept."))+'</p>';
    }
    body+='<p class="life-hint">'+esc(frozen?L("这些历史版本将无法恢复。当前工作文件、定稿及共享素材保持不变。","These versions cannot be recovered. Live files, finals and shared assets remain unchanged."):
      L("以下为每份存档引用的内容。同一数据可能被多次引用。预计释放只计可确认的 APFS 独占空间，备份仍可能持有副本。","Sizes can overlap. The estimate counts APFS private bytes. Backups may still hold copies."))+'</p>';
    body+='<ul class="life-list">'+rows.map(r=>{
      const s=r.snapshot,k=s.snap_id, pinned=m.keep.has(k);
      const fixed=["head","delivery","fork","rollback","legacy","delivery_parent"].includes(r.protected_by);
      const selected=!m.dirty&&r.selected;
      const meta=[fmtDate(s.created_at),diffPointLabel(k),...r.delivery_ids,r.scratch_files?"scratch "+fmtBytes(r.scratch_bytes):"",r.asset_ids.length?L(r.asset_ids.length+" 项素材引用",r.asset_ids.length+" shared assets"):""].filter(Boolean);
      const pin=frozen?"":'<input type="checkbox" data-history-keep="'+esc(k)+'" aria-label="'+esc(L("本次保留 ","Keep ")+k)+'" '+(fixed||pinned?'checked ':'')+(fixed||m.busy?'disabled':'')+'>';
      const reason=selected?L("拟移除","Remove"):pinned?L("本次保留","Pinned"):m.dirty&&!fixed?"—":historyReason(r);
      return '<li><label>'+pin+'<span class="life-name">'+esc(friendlySnapMessage(s.message||"")||k)+'<small>'+esc(meta.join(" · "))+'</small></span>'+
        '<span class="life-size num">'+fmtBytes(r.cas_bytes)+'<small>'+esc(L("仅此版本 ","Only here "))+fmtBytes(r.exclusive_cas_bytes)+'</small></span>'+
        '<span class="life-reason'+(selected?' life-caution':'')+'">'+esc(reason)+'</span></label></li>';
    }).join("")+'</ul>';
    if(!rows.length)body+='<p class="muted">'+esc(L("暂无存档","No checkpoints"))+'</p>';
    if(frozen)foot=btn("back",L("返回","Back"))+btn("apply",L("永久移除 "+p.selected+" 份","Remove "+p.selected+" permanently"),"btn-danger");
    else if(!m.dirty&&m.previewed&&p.confirmation)foot+=btn("confirm",L("核对移除清单…","Review removals…"),"btn-primary");
    else foot+=btn("preview",m.busy?L("核对中…","Reviewing…"):L("预览保留方案","Preview retention"),"btn-primary");
  }
  return modalShell(title,m.name+" · "+m.wsId,body+'</div>','<div class="life-footer">'+foot+'</div>',true);
}

function readRetentionPolicy(m){
  const policy={keep:[...m.keep].sort()};
  for(const [key,field] of [["last","keep_last"],["days","keep_days"],["size","max_bytes"]]){
    const value=m.fields[key].trim();
    if(!value)continue;
    const num=key==="size"?Math.round(Number(value)*1073741824):Number(value);
    if(!Number.isSafeInteger(num)||num<=0||(key!=="size"&&num>4294967295))throw Error(L("请输入有效的正数。","Enter a valid positive limit."));
    policy[field]=num;
  }
  if(Object.keys(policy).length===1)throw Error(L("请至少填写一项保留条件。","Set at least one retention limit."));
  return policy;
}
function updateHistoryPolicy(el){
  const m=state.modal;
  if(m?.kind!=="retention"||m.busy||m.phase!=="edit")return;
  if(el.dataset.policy)m.fields[el.dataset.policy]=el.value;
  else if(el.dataset.historyKeep){
    if(el.checked)m.keep.add(el.dataset.historyKeep);else m.keep.delete(el.dataset.historyKeep);
  }else return;
  if(!m.dirty||el.dataset.historyKeep||m.error){
    m.dirty=true;m.error=null;
    const pos=document.querySelector(".life-list")?.scrollTop||0;
    renderModal();
    const list=document.querySelector(".life-list");if(list)list.scrollTop=pos;
  }
}
async function historyAction(action){
  let m=state.modal;
  if(action==="open"){
    const wsId=state.selectedWsId;
    if(!loadedWorkspace(wsId)||m)return;
    rememberModalTrigger();
    m=state.modal={kind:"retention",phase:"edit",name:state.detailResp.detail.workspace.name,wsId,keep:new Set(),
      fields:{last:"",days:"",size:""},dirty:true,previewed:false,plan:null};
    action="load";
  }
  if(m?.kind!=="retention"||m.busy||!loadedWorkspace(m.wsId)) return;
  if(action==="back"){m.phase="edit";renderModal();return;}
  if(action==="confirm"&&!m.dirty&&m.previewed&&m.plan?.confirmation){m.phase="confirm";renderModal();return;}
  if(!["load","preview","apply"].includes(action))return;
  const apply=action==="apply";
  if(apply&&(m.phase!=="confirm"||m.dirty||!m.plan?.confirmation))return;
  if(!apply&&m.phase!=="edit")return;
  m.error=null;
  try{
    const policy=action==="load"?{}:readRetentionPolicy(m);
    m.busy=true;
    renderModal();
    const r=await apiPost("/api/workspaces/"+encodeURIComponent(m.wsId)+"/history/"+(apply?"apply":"preview"),
      apply?{policy,confirm:m.plan.confirmation}:policy);
    if(state.modal!==m||!loadedWorkspace(m.wsId))return;
    if(r.ws_id!==m.wsId||!!r.applied!==apply)throw Error(t("loadFailed"));
    m.plan=r;m.dirty=false;m.previewed=action==="preview";m.phase=apply?"done":"edit";
    if(apply){
      state.diffReport=null;state.histDiffOpen=false;state.ledger=null;
      try{await refreshWorkspaceData();render();}catch{toast(t("loadFailed"),"error")}
    }
  }catch(err){m.phase="edit";m.error=err;m.dirty=true;}
  finally{m.busy=false;if(state.modal===m)renderModal()}
}

document.addEventListener("input", ev=>{
  if(ev.target?.matches?.("[data-policy],[data-history-keep]"))updateHistoryPolicy(ev.target);
});
