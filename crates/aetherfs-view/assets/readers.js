/* True dual-column side-by-side numbered diff renderer */
function renderSideBySideDiff(hunks, oldLabel, newLabel) {
  const out = ['<div class="dual-diff"><div class="dual-diff-head"><div>' + esc(oldLabel || L("基线版本", "Base")) + '</div><div>' +
    esc(newLabel || L("当前版本", "Candidate")) + "</div></div>"];
  (hunks || []).forEach(h => {
    out.push('<div class="diff-hunk-bar" style="min-width:720px">' + esc(h.header) + "</div>");
    let oldLine = h.old_start > 0 ? h.old_start : 1;
    let newLine = h.new_start > 0 ? h.new_start : 1;
    const lines = h.lines || [];
    let i = 0;
    while (i < lines.length) {
      const ln = lines[i];
      const ch = ln.charAt(0);
      if (ch === " ") {
        const txt = esc(ln.slice(1) || " ");
        out.push('<div class="dual-diff-row"><div class="dual-side"><span class="dual-ln">' + (oldLine++) + '</span><span class="dual-txt">' + txt + '</span></div><div class="dual-side"><span class="dual-ln">' + (newLine++) + '</span><span class="dual-txt">' + txt + "</span></div></div>");
        i++;
      } else {
        const dels = [], adds = [];
        while (i < lines.length && lines[i].charAt(0) === "-") { dels.push(lines[i].slice(1)); i++; }
        while (i < lines.length && lines[i].charAt(0) === "+") { adds.push(lines[i].slice(1)); i++; }
        const n = Math.max(dels.length, adds.length);
        if (n === 0) {
          if (ch === "\\") { i++; continue; }
          i++;
          continue;
        }
        for (let k = 0; k < n; k++) {
          const hasOld = k < dels.length, hasNew = k < adds.length;
          const left = hasOld
            ? '<div class="dual-side dd-del"><span class="dual-ln">' + (oldLine++) + '</span><span class="dual-txt">' + (esc(dels[k]) || " ") + "</span></div>"
            : '<div class="dual-side dd-empty"><span class="dual-ln"></span><span class="dual-txt"></span></div>';
          const right = hasNew
            ? '<div class="dual-side dd-add"><span class="dual-ln">' + (newLine++) + '</span><span class="dual-txt">' + (esc(adds[k]) || " ") + "</span></div>"
            : '<div class="dual-side dd-empty"><span class="dual-ln"></span><span class="dual-txt"></span></div>';
          out.push('<div class="dual-diff-row">' + left + right + "</div>");
        }
      }
    }
  });
  if (!hunks || !hunks.length) {
    out.push('<div class="empty-note">' + esc(t("diffNoChanges")) + "</div>");
  }
  out.push("</div>");
  return out.join("");
}

function computeLineDiffHunks(oldText, newText) {
  // Simple LCS-based line diff for comparing published artifact vs live draft
  const a = String(oldText || "").replace(/\n$/, "").split("\n");
  const b = String(newText || "").replace(/\n$/, "").split("\n");
  const m = a.length, n = b.length;
  if (m * n > 400000) {
    return [{ header: "@@ 大文件快速对比 @@", old_start: 1, old_lines: m, new_start: 1, new_lines: n,
      lines: a.map(x => "-" + x).concat(b.map(x => "+" + x)) }];
  }
  const dp = Array.from({ length: m + 1 }, () => new Uint32Array(n + 1));
  for (let i = m - 1; i >= 0; i--) {
    for (let j = n - 1; j >= 0; j--) {
      dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const all = [];
  let i = 0, j = 0;
  while (i < m && j < n) {
    if (a[i] === b[j]) { all.push(" " + a[i]); i++; j++; }
    else if (dp[i + 1][j] >= dp[i][j + 1]) { all.push("-" + a[i]); i++; }
    else { all.push("+" + b[j]); j++; }
  }
  while (i < m) all.push("-" + a[i++]);
  while (j < n) all.push("+" + b[j++]);
  if (!all.some(x => x[0] !== " ")) return [];
  return [{ header: "@@ 1," + m + " → 1," + n + " @@", old_start: 1, old_lines: m, new_start: 1, new_lines: n, lines: all }];
}

function renderPreviewContentHtml(data, rawUrl, altLabel) {
  if (!data) return '<div class="empty-note">' + esc(t("viewLoading") || L("正在加载预览…", "Loading preview…")) + "</div>";
  let html = "";
  if (data.truncated) {
    html += '<div class="alert alert-amber">' + icon("info", 15) + '<div class="alert-body">' + esc(t("codeTruncatedNote")) + "</div></div>";
  }
  if (data.kind === "image") {
    return '<div class="image-stage" style="border-radius:8px"><img src="' + esc(rawUrl) + '" alt="' + esc(altLabel || data.name || data.rel_path || L("交付图片预览", "Deliverable image preview")) + '"></div>';
  }
  if (data.kind === "markdown") {
    return html + renderMarkdown(data.content || "");
  }
  if (data.kind === "json") {
    let formatted = data.content || "";
    try { formatted = JSON.stringify(JSON.parse(formatted), null, 2); } catch (_) {}
    return html + '<div style="display:flex;justify-content:flex-end;margin-bottom:8px"><button class="btn btn-sm" data-copy-text="' + esc(formatted) + '">' + icon("copy", 12) + "<span>" + esc(t("copyContent")) + "</span></button></div>" + renderHighlightedCode(formatted, "json", "x.json");
  }
  if (data.kind === "code") {
    return html + '<div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px"><span class="soft num" style="font-size:11.5px">' + esc(L("行数", "Lines")) + " " + (data.content || "").split("\n").length + '</span><button class="btn btn-sm" data-copy-text="' + esc(data.content || "") + '">' + icon("copy", 12) + "<span>" + esc(t("copyContent")) + "</span></button></div>" + renderCodeWithLines(data.content || "");
  }
  return html + '<div class="empty-note">' + icon("file", 28) + "<div>" + esc(t("codeBinaryNote")) + '</div><div style="margin-top:12px"><a class="btn btn-sm" href="' + esc(rawUrl) + '" target="_blank" rel="noopener noreferrer">' + icon("open", 13) + "<span>" + esc(L("新标签页打开原始文件", "Open raw file")) + "</span></a></div></div>";
}

function mdInline(src, imageResolverFn) {
  let s = esc(src);
  const codeSpans = [];
  s = s.replace(/`([^`\n]+)`/g, (_, code) => {
    const idx = codeSpans.length;
    codeSpans.push("<code>" + code + "</code>");
    return "\u0000CODE" + idx + "\u0000";
  });
  s = s.replace(/!\[([^\]]*)\]\(([^)\s]+)\)/g, (m, alt, url) => {
    if (typeof imageResolverFn === "function") {
      const resolved = imageResolverFn(url);
      if (resolved) return '<img src="' + esc(resolved) + '" alt="' + alt + '">';
    }
    if (/^https?:\/\//i.test(url)) return alt;
    const wsId = state.detailResp && state.detailResp.detail.workspace.ws_id;
    if (url.startsWith("/") || url.startsWith("file:") || !wsId) return alt;
    return '<img src="' + esc(rawFileUrl(wsId, url)) + '" alt="' + alt + '">';
  });
  s = s.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (m, label, url) => {
    if (/^https?:\/\//i.test(url)) {
      return '<a href="' + esc(url) + '" target="_blank" rel="noopener noreferrer">' + label + "</a>";
    }
    return label;
  });
  s = s.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
  s = s.replace(/__([^_]+)__/g, "<strong>$1</strong>");
  s = s.replace(/~~([^~]+)~~/g, "<del>$1</del>");
  s = s.replace(/(^|[^A-Za-z0-9*])\*([^*\n]+)\*/g, "$1<em>$2</em>");
  s = s.replace(/\u0000CODE(\d+)\u0000/g, (_, idx) => codeSpans[Number(idx)]);
  return s;
}

function renderMarkdown(md, imageResolverFn) {
  const lines = String(md || "").replace(/\r\n?/g, "\n").split("\n");
  const inline = s => mdInline(s, imageResolverFn);
  const out = [];
  let inCode = false, codeBuf = [], codeLang = "", listTag = null, para = [];

  const flushPara = () => {
    if (para.length) {
      out.push("<p>" + para.map(inline).join("<br>") + "</p>");
      para = [];
    }
  };
  const closeList = () => {
    if (listTag) { out.push("</" + listTag + ">"); listTag = null; }
  };

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const fence = line.match(/^\s*```(.*)$/);
    if (fence) {
      if (inCode) {
        out.push('<pre><code class="language-' + esc(codeLang) + '">' + esc(codeBuf.join("\n")) + "</code></pre>");
        inCode = false; codeBuf = []; codeLang = "";
      } else {
        flushPara(); closeList();
        inCode = true; codeLang = fence[1].trim();
      }
      continue;
    }
    if (inCode) { codeBuf.push(line); continue; }

    if (line.includes("|") && i + 1 < lines.length &&
        /^\s*\|?[\s:|-]+\|?\s*$/.test(lines[i + 1]) && lines[i + 1].indexOf("-") !== -1) {
      flushPara(); closeList();
      const parseRow = r => r.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map(c => c.trim());
      const heads = parseRow(line);
      i += 2;
      const rows = [];
      while (i < lines.length && lines[i].includes("|") && lines[i].trim() !== "") {
        rows.push(parseRow(lines[i]));
        i++;
      }
      i--;
      out.push('<table><thead><tr>' + heads.map(h => "<th>" + inline(h) + "</th>").join("") +
        "</tr></thead><tbody>" +
        rows.map(r => "<tr>" + heads.map((_, idx) => "<td>" + inline(r[idx] || "") + "</td>").join("") + "</tr>").join("") +
        "</tbody></table>");
      continue;
    }

    const h = line.match(/^(#{1,6})\s+(.+)$/);
    if (h) {
      flushPara(); closeList();
      const lvl = Math.min(4, h[1].length);
      out.push("<h" + lvl + ">" + inline(h[2]) + "</h" + lvl + ">");
      continue;
    }
    if (/^\s*([-*_])(?:\s*\1){2,}\s*$/.test(line)) {
      flushPara(); closeList(); out.push("<hr>"); continue;
    }
    const ul = line.match(/^\s*[-*+]\s+(.*)$/);
    const ol = line.match(/^\s*\d+[.)]\s+(.*)$/);
    if (ul || ol) {
      flushPara();
      const tag = ul ? "ul" : "ol";
      if (listTag !== tag) { closeList(); listTag = tag; out.push("<" + tag + ">"); }
      out.push("<li>" + inline((ul || ol)[1]) + "</li>");
      continue;
    }
    if (/^\s*>\s?/.test(line)) {
      flushPara(); closeList();
      out.push("<blockquote>" + inline(line.replace(/^\s*>\s?/, "")) + "</blockquote>");
      continue;
    }
    if (!line.trim()) { flushPara(); closeList(); continue; }
    closeList();
    para.push(line);
  }
  if (inCode) out.push('<pre><code>' + esc(codeBuf.join("\n")) + "</code></pre>");
  flushPara(); closeList();
  return '<div class="md-body">' + out.join("") + "</div>";
}

function renderCodeWithLines(text) {
  const lines = String(text || "").replace(/\n$/, "").split("\n");
  const rows = lines.map((ln, idx) =>
    '<div class="code-line"><span class="code-ln">' + (idx + 1) + '</span><span class="code-txt">' + esc(ln) + "</span></div>"
  ).join("");
  return '<div class="code-box">' + rows + "</div>";
}

const CV_KEYWORDS = {
  rust: "fn let mut pub use mod struct enum impl trait for in if else match while loop return const static crate self Self super where async await move dyn ref type unsafe extern break continue as true false",
  js: "function const let var return if else for while do switch case break continue new class extends super import export from default async await try catch finally throw typeof instanceof in of this null undefined true false yield delete void static get set",
  py: "def class return if elif else for while in is not and or import from as with try except finally raise pass break continue lambda yield global nonlocal assert del async await None True False",
  go: "func package import type struct interface var const return if else for range switch case default break continue go defer select chan map make new nil true false fallthrough",
  sh: "if then else elif fi for do done while case esac in function export local return echo exit cd set unset source alias readonly declare",
  json: "true false null"
};

function langFamily(language, path) {
  const l = String(language || "").toLowerCase();
  const p = String(path || "").toLowerCase();
  if (l === "rs" || l === "rust") return "rust";
  if (["ts", "tsx", "js", "jsx", "java", "kt", "swift", "c", "cpp", "h", "css", "scss", "sql"].includes(l)) return "js";
  if (l === "py") return "py";
  if (l === "go") return "go";
  if (["sh", "bash", "zsh", "shell", "dockerfile", "makefile"].includes(l)) return "sh";
  if (l === "json" || l === "toml") return "json";
  if (l === "md" || l === "markdown" || p.endsWith(".md")) return "md";
  return "text";
}

function highlightCodeLine(line, family) {
  if (family === "md") {
    if (/^#{1,6}\s/.test(line)) return '<span class="tok-kw">' + esc(line) + "</span>";
    if (/^\s*>/.test(line)) return '<span class="tok-com">' + esc(line) + "</span>";
    if (/^\s*[-*+]\s/.test(line)) {
      const idx = line.indexOf(" ");
      return '<span class="tok-num">' + esc(line.slice(0, idx + 1)) + "</span>" + esc(line.slice(idx + 1));
    }
    return esc(line);
  }
  const kwSet = CV_KEYWORDS[family];
  const pattern = /(\/\/.*$|#.*$)|("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`)|(\b\d+(?:\.\d+)?(?:_\d+)?\b)|(\b[A-Za-z_][A-Za-z0-9_]*\b)|(\s+)|([^\sA-Za-z0-9_]+)/g;
  let out = "", m;
  const isCommentHash = family === "py" || family === "sh" || family === "toml";
  while ((m = pattern.exec(line)) !== null) {
    if (m[1]) {
      if (m[1][0] === "#" && !isCommentHash) {
        // Could be Rust attribute like #[derive(...)] -> highlight rest as attr/type-ish
        out += esc(m[1]);
      } else {
        out += '<span class="tok-com">' + esc(m[1]) + "</span>";
      }
    } else if (m[2]) {
      out += '<span class="tok-str">' + esc(m[2]) + "</span>";
    } else if (m[3]) {
      out += '<span class="tok-num">' + esc(m[3]) + "</span>";
    } else if (m[4]) {
      const w = m[4];
      if (kwSet && kwSet.split(" ").indexOf(w) !== -1) {
        out += '<span class="tok-kw">' + esc(w) + "</span>";
      } else if (/^[A-Z]/.test(w) && w.length > 1) {
        out += '<span class="tok-ty">' + esc(w) + "</span>";
      } else {
        out += esc(w);
      }
    } else {
      out += esc(m[0]);
    }
  }
  return out;
}

function renderHighlightedCode(text, language, path) {
  const family = langFamily(language, path);
  const lines = String(text || "").replace(/\n$/, "").split("\n");
  const rows = lines.map((ln, idx) =>
    '<div class="code-line"><span class="code-ln">' + (idx + 1) + '</span><span class="code-txt">' +
    (highlightCodeLine(ln, family) || " ") + "</span></div>"
  ).join("");
  return '<div class="code-box hl-code" style="border:none;border-radius:0;background:var(--code-bg)">' + rows + "</div>";
}
