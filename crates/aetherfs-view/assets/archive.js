// The catalogue keeps every workspace for routes, history and restore actions.
// Only the default navigation tree is limited to active work.
function activeWorkspaces() { return getWorkspaces().filter(w => w.state!=="dehydrated"); }
function archivedWorkspaces() { return getWorkspaces().filter(w => w.state==="dehydrated"); }

function archiveEntry() {
  const rows=archivedWorkspaces();
  const active=rows.some(w=>w.ws_id===state.selectedWsId);
  return '<button type="button" class="storage-compact archive-entry'+(active?' active':'')+'" data-action="open-archive" aria-haspopup="dialog">'+
    icon("archive",16)+'<span>'+esc(L("归档","Archive"))+'</span><small class="num">'+rows.length+'</small>'+icon("chevron",12)+'</button>';
}

function archiveRows(query) {
  const q=query.trim().toLowerCase();
  const groups=new Map(orderedProjects().map(p=>[p.project_id,{name:p.name,items:[]}]));
  const other={name:t("standaloneTitle"),items:[]};
  let hits=0;
  for(const w of archivedWorkspaces()){
    const group=groups.get(w.project_id)||other;
    if(q&&![group.name,w.name,w.ws_id,w.head_snapshot_id].some(v=>String(v||"").toLowerCase().includes(q)))continue;
    group.items.push(w);hits++;
  }
  const rows=[...groups.values(),other].filter(g=>g.items.length);
  return {hits,rows};
}
function archiveList(query) {
  const {hits,rows}=archiveRows(query);
  if(!hits) return '<p class="empty-note">'+esc(query.trim()?L("没有匹配的归档工作区","No matching archived workspaces"):L("暂无归档工作区","No archived workspaces"))+'</p>';
  return rows.map(g=>{
    const list=g.items.slice().sort((a,b)=>String(b.updated_at||"").localeCompare(String(a.updated_at||"")) || a.ws_id.localeCompare(b.ws_id));
    return '<section><h3>'+icon("folder",14)+'<span>'+esc(g.name)+'</span><small>'+list.length+'</small></h3>'+
      list.map(w=>{
        const id=w.ws_id,name=w.name||id;
        const cmd="afs rehydrate --ws "+shellCommandQuote(id);
        const copy=L("复制恢复命令","Copy restore command");
        const del=L("删除工作区","Delete workspace");
        const current=id===state.selectedWsId;
        return '<div class="archive-row'+(current?' active':'')+'">'+
          '<a data-archive-open="'+esc(id)+'" href="#/ws/'+encodeURIComponent(id)+'/history"'+(current?' aria-current="page"':'')+'>'+
          '<span class="archive-title">'+esc(name)+'</span><small>'+esc(id)+(w.updated_at?' · '+esc(fmtDate(w.updated_at)):'')+'</small>'+
          '<span class="archive-history">'+esc(L("查看历史","History"))+icon("chevron",12)+'</span></a>'+
          '<button type="button" class="icon-btn" data-copy-cmd="'+esc(cmd)+'" aria-label="'+esc(copy+' '+name)+'" title="'+esc(copy+' · '+cmd)+'">'+icon("terminal",15)+'</button>'+
          '<button type="button" class="icon-btn" data-del-ws="'+esc(id)+'" aria-label="'+esc(del+' '+name)+'" title="'+esc(del)+'">'+icon("trash",15)+'</button></div>';
      }).join("")+'</section>';
  }).join("");
}
function renderArchive(m) {
  const placeholder=L("按项目、工作区或编号搜索","Search by project, workspace or ID");
  const body='<div class="archive-pane"><div class="search-box">'+icon("search",15)+
    '<input type="search" id="archiveSearch" placeholder="'+esc(placeholder)+'" aria-label="'+esc(placeholder)+'" value="'+esc(m.query)+'"></div>'+
    '<div class="archive-list" id="archiveList">'+archiveList(m.query)+'</div></div>';
  const foot='<span class="muted archive-note">'+esc(L("查看历史不会恢复文件。需要继续工作时，可复制恢复命令。","Opening history keeps files archived. Copy the restore command to resume."))+'</span>'+
    '<button type="button" class="btn" data-action="close-modal">'+esc(L("完成","Done"))+'</button>';
  return modalShell(L("归档工作区","Archived workspaces"),L("共 "+archivedWorkspaces().length+" 个",archivedWorkspaces().length+" total"),body,foot);
}
function openArchive(query="") {
  rememberModalTrigger();
  closeDrawer(false);
  state.modal={kind:"archive",query};
  renderModal();
  document.getElementById("archiveSearch")?.focus();
}
