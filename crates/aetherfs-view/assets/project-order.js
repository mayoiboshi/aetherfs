// View preferences belong to this workbench origin. Never reorder projects
// returned by the API, change project defaults, or move workspace membership.
const projectLayoutKey = "aetherfs_project_layout_v1";
const sidebarOrder = {order:[], pinned:new Set(), arranging:false, searchFold:{}, drag:null};

function restoreProjectOrder() {
  let saved;
  try { saved = JSON.parse(localStorage.getItem(projectLayoutKey)); } catch (_) {}
  const ids = values => Array.isArray(values) ? [...new Set(values.filter(v => typeof v === "string"))] : [];
  sidebarOrder.order = ids(saved?.order);
  sidebarOrder.pinned = new Set(ids(saved?.pinned));
  state.collapsedProjects = Object.fromEntries(ids(saved?.folded).map(id => [id,true]));
}
restoreProjectOrder();
window.addEventListener("storage", event => {
  if (event.key !== projectLayoutKey && event.key !== null) return;
  restoreProjectOrder();
  if (state.authed && !sidebarOrder.drag) renderSidebarTree();
});

function saveProjectOrder() {
  const live = new Set(getProjects().map(p => p.project_id));
  const existing = ids => ids.filter(id => live.has(id));
  const folded = Object.keys(state.collapsedProjects).filter(id => state.collapsedProjects[id]);
  try {
    localStorage.setItem(projectLayoutKey, JSON.stringify({
      order:existing(sidebarOrder.order), pinned:existing([...sidebarOrder.pinned]), folded:existing(folded)
    }));
  } catch (_) { toast(L("浏览器无法保存项目排列，本次打开期间仍然有效。","Project layout will only last for this session."),"info"); }
}

function projectFolds() { return state.wsSearch.trim() ? sidebarOrder.searchFold : state.collapsedProjects; }
function manualProjectOrder() {
  const rank = new Map(sidebarOrder.order.map((id,i) => [id,i]));
  return getProjects().slice().sort((a,b) =>
    (rank.get(a.project_id) ?? rank.size) - (rank.get(b.project_id) ?? rank.size));
}
function orderedProjects() {
  const pinned = p => sidebarOrder.pinned.has(p.project_id);
  return manualProjectOrder().sort((a,b) => Number(pinned(b)) - Number(pinned(a)));
}

function projectTreeHeading(projects) {
  const sorting = sidebarOrder.arranging;
  const tool = (action,label,graphic,disabled=false) => `<button type="button" class="mini-plus-btn"
    data-project-tool="${action}" aria-label="${esc(label)}" title="${esc(label)}" ${disabled?"disabled":""}>${icon(graphic,15)}</button>`;
  const actions = sorting
    ? `<button type="button" class="link-btn" data-project-tool="reset" title="${L("恢复默认顺序并取消置顶","Restore default order and unpin all projects")}">${L("恢复顺序","Reset Order")}</button>
       <button type="button" class="btn btn-sm" data-project-tool="arrange">${esc(t("done"))}</button>`
    : `${projects.length ? tool("arrange",L("整理项目顺序与置顶","Arrange and pin projects"),"reorder",!!state.wsSearch.trim()) +
       tool("collapse",L("全部收起","Collapse all projects"),"foldAll") +
       tool("expand",L("全部展开","Expand all projects"),"unfoldAll") : ""}
       <button type="button" class="mini-plus-btn" data-action="open-create-project" title="${esc(t("newProjectBtn"))}" aria-label="${esc(t("newProjectBtn"))}">${icon("plus",14)}</button>`;
  return `<div class="tree-section-label project-tools"><span>${esc(t("projectsTitle"))}</span>
    <span class="sec-label-actions">${actions}</span></div>` +
    (sorting ? `<p class="project-order-hint">${L("拖动或用箭头排序，点图钉置顶。","Drag or use arrows to reorder. Select a pin to keep a project on top.")}</p>` : "");
}

function projectPinButton(p, sorting) {
  const id = p.project_id, on = sidebarOrder.pinned.has(id);
  const label = (on ? L("取消置顶 ","Unpin ") : L("置顶项目 ","Pin project ")) + p.name;
  return `<button type="button" class="project-pin${sorting?"":" in-tree"}" data-project-tool="pin"
    data-for-project="${esc(id)}" aria-pressed="${on}" title="${esc(label)}" aria-label="${esc(label)}">
    ${!on && !sorting ? icon("folder",14) : ""}${icon("pin",15)}</button>`;
}

function arrangeProjectRow(p, projects) {
  const id = p.project_id;
  const group = projects.filter(q => sidebarOrder.pinned.has(q.project_id) === sidebarOrder.pinned.has(id));
  const move = (action,label,disabled) => `<button class="mini-plus-btn" type="button" data-project-tool="${action}" data-for-project="${esc(id)}"
    title="${esc(label)}" aria-label="${esc(label + ' ' + p.name)}" ${disabled?"disabled":""}>${icon("chevron",14)}</button>`;
  return `<div class="proj-block project-order-row" data-project-block="${esc(id)}">
    <span class="project-grab" data-drag-project="${esc(id)}">${icon("grab",13)}
      <span class="proj-name" title="${esc(p.name)}">${esc(p.name)}</span></span>
    ${move("up",L("上移","Move up"),p===group[0])}
    ${move("down",L("下移","Move down"),p===group[group.length-1])}
    ${projectPinButton(p,true)}</div>`;
}

function moveProject(id, to) {
  const ids = orderedProjects().map(p => p.project_id);
  const from = ids.indexOf(id);
  if (from < 0 || to < 0 || to >= ids.length || from === to ||
      sidebarOrder.pinned.has(id) !== sidebarOrder.pinned.has(ids[to])) return;
  ids.splice(from,1);
  ids.splice(to,0,id);
  // Keep the other group's original slots so unpinning restores its placement.
  const sameGroup = key => sidebarOrder.pinned.has(key) === sidebarOrder.pinned.has(id);
  const peers = ids.filter(sameGroup);
  let next = 0;
  sidebarOrder.order = manualProjectOrder().map(p => sameGroup(p.project_id) ? peers[next++] : p.project_id);
  saveProjectOrder();
  renderSidebarTree();
}

function projectTool(button) {
  const {projectTool:action,forProject:id} = button.dataset;
  if (action === "arrange") {
    sidebarOrder.arranging = !sidebarOrder.arranging;
  } else if (action === "pin") {
    if (!sidebarOrder.pinned.delete(id)) sidebarOrder.pinned.add(id);
  } else if (action === "reset") {
    sidebarOrder.order = [];
    sidebarOrder.pinned.clear();
  } else if (action === "up" || action === "down") {
    const index = orderedProjects().findIndex(p => p.project_id === id);
    moveProject(id,index + (action==="up"?-1:1));
    if (!document.activeElement?.closest("#sidebarTree")) {
      document.querySelector('[data-project-tool="pin"][data-for-project="' + cssAttrVal(id) + '"]')?.focus();
    }
    return;
  } else if (action === "collapse" || action === "expand") {
    const folds = projectFolds();
    for (const p of getProjects()) folds[p.project_id] = action === "collapse";
  } else return;
  saveProjectOrder();
  renderSidebarTree();
  if (action === "pin") {
    const row = document.querySelector('[data-project-block="' + cssAttrVal(id) + '"] .proj-row, .project-order-row[data-project-block="' + cssAttrVal(id) + '"]');
    row?.scrollIntoView({block:"nearest"});
  }
}

// Pointer events work on buttons in WebKit as well as Chromium. The
// compact mode provides a dedicated touch handle without stealing tree scroll.
function endProjectDrag() {
  const drag = sidebarOrder.drag;
  if (!drag) return;
  sidebarOrder.drag = null;
  if (sidebarOrder.pendingTree) {
    // Give the final click/drop a chance to render its own new order first.
    requestAnimationFrame(() => { if (sidebarOrder.pendingTree) renderSidebarTree(); });
  }
  if (drag.frame) cancelAnimationFrame(drag.frame);
  if (drag.handle.hasPointerCapture?.(drag.pointer)) drag.handle.releasePointerCapture(drag.pointer);
  delete drag.handle.dataset.projectDragging;
  if (drag.over) delete drag.over.dataset.projectDrop;
}

function projectDragTarget(drag) {
  const block = document.elementFromPoint(drag.x,drag.y)?.closest("[data-project-block]");
  if (drag.over) delete drag.over.dataset.projectDrop;
  drag.over = null;
  const id = block?.dataset.projectBlock;
  if (!id || id===drag.id || sidebarOrder.pinned.has(drag.id)!==sidebarOrder.pinned.has(id)) return;
  const ids=orderedProjects().map(p=>p.project_id);
  block.dataset.projectDrop = ids.indexOf(id)>ids.indexOf(drag.id)?"after":"before";
  drag.over = block;
}

function projectDragScroll(drag) {
  if (drag !== sidebarOrder.drag) return;
  drag.frame = 0;
  const tree = document.getElementById("sidebarTree");
  const rect = tree.getBoundingClientRect();
  const step = drag.y < rect.top+28 ? -8 : drag.y > rect.bottom-28 ? 8 : 0;
  if (!step) return;
  const start=tree.scrollTop;
  tree.scrollTop+=step;
  if (tree.scrollTop!==start) {
    projectDragTarget(drag);
    drag.frame = requestAnimationFrame(()=>projectDragScroll(drag));
  }
}

document.addEventListener("pointerdown",e=>{
  const handle = e.target.closest?.("[data-drag-project]");
  if (!handle || !e.isPrimary || e.button!==0 || state.wsSearch.trim() ||
      (e.pointerType==="touch" && !sidebarOrder.arranging)) return;
  sidebarOrder.drag = {handle,id:handle.dataset.dragProject,pointer:e.pointerId,x:e.clientX,y:e.clientY};
});
document.addEventListener("pointermove",e=>{
  const drag=sidebarOrder.drag;
  if (!drag || e.pointerId!==drag.pointer) return;
  if (e.buttons === 0) return endProjectDrag();
  if (!drag.active) {
    if (Math.hypot(e.clientX-drag.x,e.clientY-drag.y)<5) return;
    if (!drag.handle.isConnected) return endProjectDrag();
    drag.active=true;
    drag.handle.dataset.projectDragging="true";
    drag.handle.setPointerCapture(e.pointerId);
  }
  drag.x=e.clientX; drag.y=e.clientY;
  projectDragTarget(drag);
  if (!drag.frame) projectDragScroll(drag);
});
document.addEventListener("pointerup",e=>{
  const drag=sidebarOrder.drag;
  if (!drag || e.pointerId!==drag.pointer) return;
  const target=drag.over?.dataset.projectBlock;
  if (drag.active) {
    // A drag ending on the original button must not toggle its children.
    const preventToggle = event=>event.stopPropagation();
    drag.handle.addEventListener("click",preventToggle,{once:true});
    setTimeout(()=>drag.handle.removeEventListener("click",preventToggle),0);
  }
  endProjectDrag();
  if (target) moveProject(drag.id,orderedProjects().findIndex(p=>p.project_id===target));
});
document.addEventListener("pointercancel",endProjectDrag);
window.addEventListener("blur",endProjectDrag);
document.addEventListener("keydown",e=>{
  if(e.key!=="Escape")return;
  if(sidebarOrder.drag?.active) {endProjectDrag();return;}
  if(sidebarOrder.arranging && !state.modal) {
    sidebarOrder.arranging=false;
    renderSidebarTree();
  }
});
