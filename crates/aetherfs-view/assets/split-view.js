// A shared Finder-style splitter. The value is a preference; CSS still limits it
// when the window narrows. Dragging and keyboard interaction use the same range.
const paneSize = {min:188, max:460, initial:252};
function setNavigatorWidth(width) {
  const value = Math.max(paneSize.min, Math.min(Math.round(width), paneSize.max));
  document.documentElement.style.setProperty("--file-nav",value+"px");
  document.querySelectorAll("[data-splitter]").forEach(el=>el.setAttribute("aria-valuenow",value));
  return value;
}
setNavigatorWidth(Number(localStorage.getItem("aetherfs_nav_px")) || paneSize.initial);

function splitter() {
  const width = parseInt(document.documentElement.style.getPropertyValue("--file-nav"),10);
  return `<div role="separator" class="file-splitter" tabindex="0" data-splitter aria-orientation="vertical"
    aria-label="${esc(L("调整文件列表宽度","Resize navigator"))}" aria-valuemin="${paneSize.min}"
    aria-valuemax="${paneSize.max}" aria-valuenow="${width}"></div>`;
}

function persistWidth(width) {
  localStorage.setItem("aetherfs_nav_px",String(setNavigatorWidth(width)));
}

document.addEventListener("pointerdown", ev=>{
  const bar = ev.target.closest("[data-splitter]");
  if (!bar || ev.button !== 0) return;
  ev.preventDefault();
  const rect=bar.parentElement.getBoundingClientRect();
  const move = e=>setNavigatorWidth(e.clientX-rect.left);
  const end = () => {
    document.body.classList.remove("resizing-files");
    bar.removeEventListener("pointermove", move);
    persistWidth(Number(bar.getAttribute("aria-valuenow")));
  };
  bar.setPointerCapture(ev.pointerId);
  document.body.classList.add("resizing-files");
  bar.addEventListener("pointermove",move);
  bar.addEventListener("lostpointercapture",end,{once:true});
});

document.addEventListener("dblclick", e=>{
  if (e.target.closest("[data-splitter]")) persistWidth(paneSize.initial);
});

document.addEventListener("keydown", e=>{
  const bar = e.target.closest("[data-splitter]");
  if (!bar || !["ArrowLeft","ArrowRight","Home","End"].includes(e.key)) return;
  e.preventDefault();
  persistWidth(e.key==="Home" ? paneSize.min : e.key==="End" ? paneSize.max :
    Number(bar.getAttribute("aria-valuenow")) + (e.key==="ArrowRight"?12:-12));
});

window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change",()=>{
  if (!localStorage.getItem("aetherfs_theme")) {
    state.theme = detectInitialTheme();
    render();
    if (state.modal) renderModal();
  }
});
