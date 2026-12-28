use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use aetherfs_cas::AetherHome;
use aetherfs_workspace::{WorkspaceError, WorkspaceManager};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliBinaryInfo {
    pub path: String,
    pub resolved_path: String,
    pub version: Option<String>,
    pub origin: String,
    pub origin_label_zh: String,
    pub origin_label_en: String,
    pub source_app: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentInfo {
    pub id: String,
    pub name: String,
    pub desktop_app_installed: bool,
    pub desktop_app_path: Option<String>,
    pub desktop_version: Option<String>,
    pub bundle_id: Option<String>,
    pub scheme: String,
    pub supports_cwd_deeplink: bool,
    pub supports_resume_deeplink: bool,
    pub default_mode: String,
    pub cli_binaries: Vec<CliBinaryInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentsDiscovery {
    pub agents: Vec<AgentInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredSession {
    pub agent: String,
    pub session_id: String,
    pub title: String,
    pub updated_at_ms: Option<i64>,
    pub cwd: String,
    pub source: Option<String>,
    pub git_branch: Option<String>,
    pub resumable_desktop: bool,
    pub resumable_cli: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceSessionsResponse {
    pub ws_id: String,
    pub work_dir: String,
    pub sessions: Vec<DiscoveredSession>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LaunchAgentParams {
    pub agent: Option<String>,
    pub mode: Option<String>,
    pub binary_path: Option<String>,
    pub session_action: Option<String>,
    pub session_id: Option<String>,
    pub isolated_home: Option<bool>,
    pub build_cache: Option<bool>,
    pub allow_write: Option<Vec<String>>,
}

struct DesktopSpec {
    id: &'static str,
    name: &'static str,
    bundle_id: &'static str,
    app_paths: &'static [&'static str],
    scheme: &'static str,
    supports_cwd_deeplink: bool,
    supports_resume_deeplink: bool,
    cli_names: &'static [&'static str],
}

const LOCAL_CLI: &str = if cfg!(feature = "dev-instance") { "afs-dev" } else { "afs" };

const DEEPSEEK: DesktopSpec = DesktopSpec {
    id: "deepseek",
    name: "DeepSeek Harness",
    bundle_id: "com.deepseek.dsh",
    app_paths: &["/Applications/DeepSeek Harness.app"],
    scheme: "dsh://",
    supports_cwd_deeplink: false,
    supports_resume_deeplink: false,
    cli_names: &[],
};

const DESKTOP_SPECS: &[DesktopSpec] = &[
    DesktopSpec {
        id: "codex",
        name: "Codex",
        bundle_id: "com.openai.codex",
        app_paths: &["/Applications/ChatGPT.app", "/Applications/Codex.app"],
        scheme: "codex://",
        supports_cwd_deeplink: true,
        supports_resume_deeplink: true,
        cli_names: &["codex"],
    },
    DesktopSpec {
        id: "claude",
        name: "Claude Code",
        bundle_id: "com.anthropic.claudefordesktop",
        app_paths: &["/Applications/Claude.app"],
        scheme: "claude://",
        supports_cwd_deeplink: true,
        supports_resume_deeplink: false,
        cli_names: &["claude"],
    },
    DesktopSpec {
        id: "antigravity",
        name: "Antigravity",
        bundle_id: "com.google.antigravity",
        app_paths: &["/Applications/Antigravity.app"],
        scheme: "antigravity://",
        supports_cwd_deeplink: false,
        supports_resume_deeplink: false,
        cli_names: &["agy"],
    },
    DEEPSEEK,
];

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn plist_value(plist: &Path, key: &str) -> Option<String> {
    // Some app bundles use a binary plist. plutil reads both formats.
    let out = Command::new("/usr/bin/plutil")
        .args(["-extract", key, "raw", "-o", "-"])
        .arg(plist)
        .stdin(Stdio::null())
        .output().ok()?;
    if !out.status.success() {
        return None;
    }
    let value = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (!value.is_empty()).then_some(value)
}

fn find_desktop_app(spec: &DesktopSpec) -> Option<(PathBuf, String)> {
    find_desktop_in(spec, home_dir().as_deref())
}

fn find_desktop_in(spec: &DesktopSpec, home: Option<&Path>) -> Option<(PathBuf, String)> {
    let paths = spec.app_paths.iter().map(PathBuf::from);
    let personal = home.into_iter().flat_map(|root| {
        spec.app_paths.iter().filter_map(move |candidate| {
            Some(root.join("Applications").join(Path::new(candidate).file_name()?))
        })
    });
    for app in paths.chain(personal) {
        let plist = app.join("Contents/Info.plist");
        if !plist.is_file() {
            continue;
        }
        if spec.id == DEEPSEEK.id &&
            (plist_value(&plist, "CFBundleIdentifier").as_deref() != Some(spec.bundle_id)
                || !is_executable_file(&app.join("Contents/MacOS/DeepSeek Harness")))
        {
            continue;
        }
        let version = plist_value(&plist, "CFBundleShortVersionString").unwrap_or_default();
        return Some((app, version));
    }
    None
}

fn nvm_bin_candidates(home: &Path, bin_name: &str) -> Vec<PathBuf> {
    let base = home.join(".nvm/versions/node");
    let mut dirs: Vec<PathBuf> = fs::read_dir(base)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort_by(|a, b| {
        let key = |p: &Path| -> Vec<u64> {
            p.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .trim_start_matches('v')
                .split('.')
                .map(|part| part.parse::<u64>().unwrap_or(0))
                .collect()
        };
        key(b).cmp(&key(a)).then_with(|| a.cmp(b))
    });
    dirs.into_iter().map(|d| d.join("bin").join(bin_name)).collect()
}

fn cli_search_candidates(spec: &DesktopSpec, home: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in spec.cli_names {
                out.push(dir.join(name));
            }
        }
    }
    if spec.id == "codex" {
        out.push(PathBuf::from(
            "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
        ));
        out.push(PathBuf::from("/Applications/Codex.app/Contents/Resources/codex"));
    }
    for name in spec.cli_names {
        if let Some(h) = home {
            out.push(h.join(".local/bin").join(name));
        }
        out.push(PathBuf::from(format!("/opt/homebrew/bin/{name}")));
        out.push(PathBuf::from(format!("/usr/local/bin/{name}")));
    }
    if let Some(h) = home {
        for name in spec.cli_names {
            out.extend(nvm_bin_candidates(h, name));
            out.push(h.join(".bun/bin").join(name));
            out.push(h.join(".volta/bin").join(name));
        }
    }
    out
}

fn version_cache() -> &'static Mutex<HashMap<(String, u64), Option<String>>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, u64), Option<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn probe_cli_version(real_path: &Path) -> Option<String> {
    let mtime = fs::metadata(real_path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = (real_path.to_string_lossy().into_owned(), mtime);
    if let Ok(cache) = version_cache().lock()
        && let Some(hit) = cache.get(&key)
    {
        return hit.clone();
    }

    let ver = run_version_probe(real_path);
    if let Ok(mut cache) = version_cache().lock() {
        if cache.len() > 256 {
            cache.clear();
        }
        cache.insert(key, ver.clone());
    }
    ver
}

fn run_version_probe(bin: &Path) -> Option<String> {
    let mut child = Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut out = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    use std::io::Read;
                    let mut buf = Vec::new();
                    let _ = (&mut stdout).take(8192).read_to_end(&mut buf);
                    out = String::from_utf8_lossy(&buf).into_owned();
                }
                let line = out.lines().next().unwrap_or("").trim().to_string();
                return if line.is_empty() { None } else { Some(line) };
            }
            Ok(None) => {
                if start.elapsed() > Duration::from_secs(2) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
}

fn outer_app_basename(real_path: &Path) -> Option<String> {
    for ancestor in real_path.ancestors() {
        if ancestor.extension().is_some_and(|ext| ext == "app") {
            return ancestor.file_name().map(|s| s.to_string_lossy().into_owned());
        }
    }
    None
}

fn discover_cli_binaries(spec: &DesktopSpec) -> Vec<CliBinaryInfo> {
    let home = home_dir();
    let candidates = cli_search_candidates(spec, home.as_deref());
    let mut seen_real = HashSet::new();
    let mut raw = Vec::new();

    for cand in candidates {
        if !is_executable_file(&cand) {
            continue;
        }
        let Ok(real) = fs::canonicalize(&cand) else { continue };
        let real_str = real.to_string_lossy();
        if real_str.contains("/.codex/packages/app-server-daemon/") {
            continue;
        }
        let real_norm = real_str.into_owned();
        if real_norm.contains("Claude Code URL Handler.app") {
            continue;
        }
        if !seen_real.insert(real_norm.clone()) {
            continue;
        }
        let is_bundled = real_norm.contains("/Contents/Resources/codex-cli/")
            || real_norm.contains(".app/Contents/");
        let source_app = if is_bundled { outer_app_basename(&real) } else { None };
        raw.push((
            is_bundled,
            CliBinaryInfo {
                path: cand.to_string_lossy().into_owned(),
                resolved_path: real_norm,
                version: None,
                origin: if is_bundled { "desktop_bundled" } else { "standalone_cli" }.to_string(),
                origin_label_zh: if is_bundled { "桌面端内置 CLI" } else { "独立 CLI" }.to_string(),
                origin_label_en: if is_bundled { "Desktop-bundled CLI" } else { "Standalone CLI" }.to_string(),
                source_app,
            },
        ));
    }

    // Stable sort keeps candidate/PATH order within each origin group, desktop-bundled first.
    raw.sort_by_key(|(is_bundled, _)| if *is_bundled { 0u8 } else { 1u8 });
    raw.into_iter()
        .map(|(_, mut info)| {
            info.version = probe_cli_version(Path::new(&info.resolved_path));
            info
        })
        .collect()
}

pub fn detect_installed_agents() -> AgentsDiscovery {
    let agents = DESKTOP_SPECS
        .iter()
        .map(|spec| {
            let desktop = find_desktop_app(spec);
            let cli_binaries = discover_cli_binaries(spec);
            let default_mode = if spec.cli_names.is_empty() || (spec.id == "codex" && desktop.is_some()) {
                "desktop"
            } else {
                "sandbox_cli"
            };
            AgentInfo {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                desktop_app_installed: desktop.is_some(),
                desktop_app_path: desktop.as_ref().map(|(p, _)| p.to_string_lossy().into_owned()),
                desktop_version: desktop.as_ref().map(|(_, v)| v.clone()).filter(|v| !v.is_empty()),
                bundle_id: Some(spec.bundle_id.to_string()),
                scheme: spec.scheme.to_string(),
                supports_cwd_deeplink: spec.supports_cwd_deeplink,
                supports_resume_deeplink: spec.supports_resume_deeplink,
                default_mode: default_mode.to_string(),
                cli_binaries,
            }
        })
        .collect();
    AgentsDiscovery { agents }
}

pub(crate) fn normalize_agent_id(raw: Option<&str>) -> Result<&'static str, String> {
    let a = raw.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("codex");
    match a.to_ascii_lowercase().as_str() {
        "codex" => Ok("codex"),
        "claude" => Ok("claude"),
        "antigravity" | "agy" => Ok("antigravity"),
        "deepseek" | "dsh" | "deepseek-harness" | "deepseek_harness" | "deepseek harness" => Ok("deepseek"),
        _ => Err(format!("unknown agent `{a}` (expected codex, claude, antigravity or deepseek)")),
    }
}

pub(crate) fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn candidate_cwds(work_dir: &Path) -> Vec<String> {
    let mut out = vec![work_dir.to_string_lossy().into_owned()];
    if let Ok(canon) = fs::canonicalize(work_dir) {
        let c = canon.to_string_lossy().into_owned();
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

fn truncate_title(raw: &str, max_chars: usize) -> String {
    let clean = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return String::new();
    }
    clean.chars().take(max_chars).collect()
}

fn discover_codex_sessions(cwds: &[String]) -> Vec<DiscoveredSession> {
    let codex_home = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".codex")));
    let Some(codex_home) = codex_home else { return Vec::new() };

    let mut dbs: Vec<(u32, PathBuf)> = fs::read_dir(&codex_home)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let num = name
                .strip_prefix("state_")?
                .strip_suffix(".sqlite")?
                .parse::<u32>()
                .ok()?;
            Some((num, e.path()))
        })
        .collect();
    dbs.sort_by_key(|(num, _)| std::cmp::Reverse(*num));
    let Some((_, db_path)) = dbs.into_iter().next() else { return Vec::new() };

    let Ok(conn) = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return Vec::new();
    };
    let _ = conn.busy_timeout(Duration::from_millis(300));

    let c1 = cwds.first().map(String::as_str).unwrap_or("");
    let c2 = cwds.get(1).map(String::as_str).unwrap_or(c1);
    // A named, persisted "codex exec" run is a resumable user task.
    // Keep unnamed batch jobs, archived runs and subagents out of the picker.
    let sql = "SELECT id, title, name, preview, updated_at, updated_at_ms, source, git_branch, cwd \
               FROM threads WHERE cwd IN (?1, ?2) AND archived = 0 \
               AND (source IS NULL OR (source NOT LIKE '{\"subagent%' AND (source != 'exec' OR length(trim(name)) > 0))) \
               ORDER BY COALESCE(updated_at_ms, updated_at * 1000) DESC LIMIT 8";
    let Ok(mut stmt) = conn.prepare(sql) else { return Vec::new() };
    let rows = stmt.query_map(rusqlite::params![c1, c2], |row| {
        let id: String = row.get(0)?;
        let title: Option<String> = row.get(1)?;
        let name: Option<String> = row.get(2)?;
        let preview: Option<String> = row.get(3)?;
        let updated_at: Option<i64> = row.get(4)?;
        let updated_at_ms: Option<i64> = row.get(5)?;
        let source: Option<String> = row.get(6)?;
        let git_branch: Option<String> = row.get(7)?;
        let cwd: String = row.get(8)?;
        let title_clean = [name, title, preview]
            .into_iter()
            .flatten()
            .map(|s| truncate_title(&s, 80))
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Codex session {}", &id[..id.len().min(8)]));
        let ts = updated_at_ms.or_else(|| updated_at.map(|s| s * 1000));
        Ok(DiscoveredSession {
            agent: "codex".to_string(),
            session_id: id,
            title: title_clean,
            updated_at_ms: ts,
            cwd,
            source,
            git_branch,
            resumable_desktop: true,
            resumable_cli: true,
        })
    });
    match rows {
        Ok(iter) => iter.filter_map(|r| r.ok()).collect(),
        Err(_) => Vec::new(),
    }
}

fn encode_claude_project_dir(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn parse_unix_ms_rfc3339(ts: &str) -> Option<i64> {
    // Minimal ISO-8601 parser (`YYYY-MM-DDTHH:MM:SS.mmmZ`) avoiding extra deps.
    if ts.len() < 19 {
        return None;
    }
    let y: i64 = ts.get(0..4)?.parse().ok()?;
    let mo: i64 = ts.get(5..7)?.parse().ok()?;
    let d: i64 = ts.get(8..10)?.parse().ok()?;
    let h: i64 = ts.get(11..13)?.parse().ok()?;
    let mi: i64 = ts.get(14..16)?.parse().ok()?;
    let s: i64 = ts.get(17..19)?.parse().ok()?;
    // Howard Hinnant civil-from-days inverse.
    let y_adj = if mo <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let doy = (153 * (mo + if mo > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let mut ms = ((days * 24 + h) * 60 + mi) * 60_000 + s * 1000;
    if ts.as_bytes().get(19) == Some(&b'.') {
        let frac = ts[20..].bytes().take_while(|b| b.is_ascii_digit()).take(3).collect::<Vec<_>>();
        let mut scale = 100i64;
        for b in frac {
            ms += ((b - b'0') as i64) * scale;
            scale /= 10;
        }
    }
    Some(ms)
}

fn user_prompt_text(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => {
            for item in items {
                if item.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(t) = item.get("text").and_then(Value::as_str)
                {
                    return Some(t.to_string());
                }
            }
            None
        }
        _ => None,
    }
}

fn inspect_claude_jsonl(path: &Path, cwds: &[String]) -> Option<(String, String, String, Option<i64>)> {
    let file = fs::File::open(path).ok()?;
    let reader = BufReader::new(file);
    let mut matched_cwd: Option<String> = None;
    let mut session_id = path.file_stem()?.to_string_lossy().into_owned();
    let mut title = String::new();
    let mut ts_ms = fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64);

    for (idx, line) in reader.lines().enumerate() {
        if idx >= 200 {
            break;
        }
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(&line) else { continue };
        let cwd = val.get("cwd").and_then(Value::as_str).unwrap_or("");
        if matched_cwd.is_none() {
            if !cwd.is_empty() {
                if cwds.iter().any(|c| c == cwd) {
                    matched_cwd = Some(cwd.to_string());
                } else {
                    return None;
                }
            }
        }
        if let Some(sid) = val.get("sessionId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            session_id = sid.to_string();
        }
        if let Some(ms) = val.get("timestamp").and_then(Value::as_str).and_then(parse_unix_ms_rfc3339) {
            ts_ms = Some(ms);
        }
        if val.get("type").and_then(Value::as_str) == Some("user")
            && val.get("isSidechain").and_then(Value::as_bool) != Some(true)
            && title.is_empty()
        {
            if let Some(content) = val.get("message").and_then(|m| m.get("content"))
                && let Some(text) = user_prompt_text(content)
            {
                let clean = truncate_title(&text, 80);
                if !clean.is_empty() && !clean.starts_with("<command-") {
                    title = clean;
                }
            }
        }
        if matched_cwd.is_some() && !title.is_empty() {
            break;
        }
    }
    let cwd = matched_cwd?;
    Some((session_id, cwd, title, ts_ms))
}

fn discover_claude_sessions(cwds: &[String]) -> Vec<DiscoveredSession> {
    let Some(home) = home_dir() else { return Vec::new() };
    let projects_root = home.join(".claude/projects");
    let mut dir_candidates = Vec::new();
    for cwd in cwds {
        let d = projects_root.join(encode_claude_project_dir(cwd));
        if d.is_dir() && !dir_candidates.contains(&d) {
            dir_candidates.push(d);
        }
    }

    let mut jsonls = Vec::new();
    for dir in &dir_candidates {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = entry.path();
            if p.extension().is_some_and(|e| e == "jsonl") && p.is_file() {
                let mtime = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                jsonls.push((mtime, p));
            }
        }
    }
    jsonls.sort_by(|a, b| b.0.cmp(&a.0));
    jsonls.truncate(12);

    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    for (mtime, path) in jsonls {
        if let Some((sid, cwd, mut title, ts)) = inspect_claude_jsonl(&path, cwds)
            && seen_ids.insert(sid.clone())
        {
            if title.is_empty() {
                title = format!("Claude session {}", &sid[..sid.len().min(8)]);
            }
            out.push(DiscoveredSession {
                agent: "claude".to_string(),
                session_id: sid,
                title,
                updated_at_ms: Some(ts.unwrap_or(mtime)),
                cwd,
                source: None,
                git_branch: None,
                resumable_desktop: false,
                resumable_cli: true,
            });
        }
    }

    if let Ok(raw) = fs::read_to_string(home.join(".claude.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some(projects) = val.get("projects").and_then(Value::as_object)
    {
        for cwd in cwds {
            let Some(proj) = projects.get(cwd) else { continue };
            if let Some(last_sid) = proj.get("lastSessionId").and_then(Value::as_str)
                && !last_sid.is_empty()
                && !seen_ids.contains(last_sid)
            {
                seen_ids.insert(last_sid.to_string());
                let file_path = projects_root
                    .join(encode_claude_project_dir(cwd))
                    .join(format!("{last_sid}.jsonl"));
                let from_file = if file_path.is_file() {
                    inspect_claude_jsonl(&file_path, cwds)
                } else {
                    None
                };
                out.push(DiscoveredSession {
                    agent: "claude".to_string(),
                    session_id: last_sid.to_string(),
                    title: from_file
                        .as_ref()
                        .map(|(_, _, t, _)| t.clone())
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| "Claude Code last session".to_string()),
                    updated_at_ms: from_file.and_then(|(_, _, _, ts)| ts),
                    cwd: cwd.clone(),
                    source: None,
                    git_branch: None,
                    resumable_desktop: false,
                    resumable_cli: true,
                });
            }
        }
    }
    out
}

fn discover_antigravity_sessions(cwds: &[String]) -> Vec<DiscoveredSession> {
    let Some(home) = home_dir() else { return Vec::new() };
    let path = home.join(".gemini/antigravity-cli/cache/last_conversations.json");
    let Ok(raw) = fs::read_to_string(path) else { return Vec::new() };
    let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) else { return Vec::new() };
    let mut out = Vec::new();
    for cwd in cwds {
        if let Some(conv_id) = map.get(cwd).filter(|s| !s.trim().is_empty()) {
            out.push(DiscoveredSession {
                agent: "antigravity".to_string(),
                session_id: conv_id.clone(),
                title: format!("Antigravity conversation {}", &conv_id[..conv_id.len().min(8)]),
                updated_at_ms: None,
                cwd: cwd.clone(),
                source: None,
                git_branch: None,
                resumable_desktop: false,
                resumable_cli: true,
            });
        }
    }
    out
}

pub fn discover_sessions_for_work_dir(ws_id: &str, work_dir: &Path) -> WorkspaceSessionsResponse {
    let cwds = candidate_cwds(work_dir);
    let mut sessions = Vec::new();
    sessions.extend(discover_codex_sessions(&cwds));
    sessions.extend(discover_claude_sessions(&cwds));
    sessions.extend(discover_antigravity_sessions(&cwds));
    sessions.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms).then_with(|| a.session_id.cmp(&b.session_id)));
    WorkspaceSessionsResponse {
        ws_id: ws_id.to_string(),
        work_dir: work_dir.to_string_lossy().into_owned(),
        sessions,
    }
}

#[allow(dead_code)]
pub fn discover_workspace_sessions(work_dir: &Path) -> WorkspaceSessionsResponse {
    discover_sessions_for_work_dir("", work_dir)
}

fn shell_quote(raw: &str) -> String {
    if raw.is_empty() {
        return "''".to_string();
    }
    format!("'{}'", raw.replace('\'', "'\\''"))
}

fn is_valid_session_id_shape(sid: &str) -> bool {
    !sid.is_empty()
        && sid.len() <= 128
        && !sid.starts_with('-')
        && sid.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_uuid_hex(sid: &str) -> bool {
    let parts: Vec<&str> = sid.split('-').collect();
    matches!(parts.as_slice(), [a, b, c, d, e]
        if [a, b, c, d, e].iter().zip([8usize, 4, 4, 4, 12]).all(|(part, len)| part.len() == len && part.bytes().all(|ch| ch.is_ascii_hexdigit())))
}

fn bad_request(code: &str, msg: impl Into<String>) -> (u16, Value) {
    (400, json!({ "error": code, "code": code, "message": msg.into() }))
}

pub fn launch_agent_for_workspace(
    home: AetherHome,
    id: &str,
    body: LaunchAgentParams,
) -> Result<Value, (u16, Value)> {
    let agent = normalize_agent_id(body.agent.as_deref()).map_err(|m| bad_request("INVALID_AGENT", m))?;
    let spec = DESKTOP_SPECS.iter().find(|spec| spec.id == agent)
        .expect("normalized agents have a desktop spec");
    let default_mode = if spec.cli_names.is_empty() { "desktop" } else { "sandbox_cli" };
    let mode = match body.mode.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(default_mode) {
        "desktop" => "desktop",
        "sandbox_cli" => "sandbox_cli",
        other => return Err(bad_request("INVALID_MODE", format!("mode must be `desktop` or `sandbox_cli`, got `{other}`"))),
    };
    let session_action = match body
        .session_action
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("new")
    {
        "new" => "new",
        "resume" => "resume",
        other => return Err(bad_request("INVALID_SESSION_ACTION", format!("session_action must be `new` or `resume`, got `{other}`"))),
    };

    if spec.cli_names.is_empty() {
        if mode != "desktop" || body.isolated_home == Some(true) || body.build_cache == Some(true)
            || body.binary_path.is_some() || body.allow_write.as_ref().is_some_and(|p| !p.is_empty())
        {
            return Err(bad_request("DESKTOP_ONLY", "DeepSeek Harness supports desktop launch only"));
        }
        if session_action == "resume" || body.session_id.is_some() {
            return Err(bad_request("DESKTOP_RESUME_UNSUPPORTED", "Choose the session inside DeepSeek Harness"));
        }
    }

    let session_id = match session_action {
        "resume" => {
            let sid = body.session_id.as_deref().map(str::trim).unwrap_or("");
            if !is_valid_session_id_shape(sid) {
                return Err(bad_request(
                    "INVALID_SESSION_ID",
                    "session_id must be 1-128 ASCII characters [A-Za-z0-9._-] and must not start with `-`",
                ));
            }
            if agent == "codex" && mode == "desktop" && !is_uuid_hex(sid) {
                return Err(bad_request(
                    "INVALID_SESSION_ID",
                    "Codex desktop resume requires a UUID session_id (8-4-4-4-12 hex)",
                ));
            }
            Some(sid.to_string())
        }
        _ => None,
    };

    if mode == "desktop" && session_action == "resume" && !spec.supports_resume_deeplink {
        return Err(bad_request("DESKTOP_RESUME_UNSUPPORTED",
            format!("{} does not support resuming a session via deep link", spec.name)));
    }

    let mgr = WorkspaceManager::open(home.clone()).map_err(|e| workspace_err_tuple(WorkspaceError::from(e)))?;
    if mode == "desktop" {
        return launch_desktop(&mgr, id, spec, session_id.as_deref()).map_err(workspace_err_tuple);
    }

    let ws = mgr.get_workspace(id).map_err(workspace_err_tuple)?;
    let work_dir = mgr.ensure_work_dir_present(id).map_err(workspace_err_tuple)?;
    let work_dir_str = work_dir.to_string_lossy().into_owned();
    let shortcut_path = aetherfs_workspace::links::find_workspace_shortcut(&home, &ws)
        .map(|p| p.to_string_lossy().into_owned());
    // The CLI obtains the lifetime lease on startup. Reject an already busy
    // target here as well, before opening any external application.
    drop(mgr.writer_guard(id).map_err(workspace_err_tuple)?);
    let short_command = format!("{LOCAL_CLI} {} {}", agent, shell_quote(&ws.ws_id));
    let mocked = std::env::var_os("AETHERFS_TEST_LAUNCH_AGENT_MOCK").is_some_and(|v| !v.is_empty());

    let verified = discover_cli_binaries(spec);
    let selected_bin = if let Some(requested) = body.binary_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let canon_requested = fs::canonicalize(requested)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| requested.to_string());
        match verified
            .iter()
            .find(|b| b.path == requested || b.resolved_path == canon_requested || b.resolved_path == requested)
        {
            Some(b) => b.clone(),
            None => {
                return Err(bad_request(
                    "INVALID_BINARY_PATH",
                    format!("binary_path `{requested}` is not a discovered verified CLI binary for `{agent}`"),
                ));
            }
        }
    } else if let Some(first) = verified.first() {
        first.clone()
    } else {
        if !mocked {
            let cli_label = if agent == "antigravity" { "agy" } else { agent };
            return Err(bad_request(
                "AGENT_NOT_FOUND",
                format!("未找到 `{cli_label}` 可执行文件（已检查 PATH 及常见安装目录）。请先安装或显式指定 binary_path。"),
            ));
        }
        let bare = if agent == "antigravity" { "agy" } else { agent };
        CliBinaryInfo {
            path: bare.to_string(),
            resolved_path: bare.to_string(),
            version: None,
            origin: "standalone_cli".to_string(),
            origin_label_zh: "独立 CLI".to_string(),
            origin_label_en: "Standalone CLI".to_string(),
            source_app: None,
        }
    };

    let exe = std::env::current_exe().map_err(|e| {
        (500, json!({
            "error": "CURRENT_EXE_FAILED",
            "code": "CURRENT_EXE_FAILED",
            "message": format!("cannot resolve current afs executable path: {e}"),
        }))
    })?;

    let mut cmd_parts = vec![
        shell_quote(&exe.to_string_lossy()),
        "--home".to_string(),
        shell_quote(&home.root().to_string_lossy()),
        "run".to_string(),
        "--ws".to_string(),
        shell_quote(&ws.ws_id),
        "--profile".to_string(),
        shell_quote(agent),
    ];
    if body.isolated_home.unwrap_or(false) {
        cmd_parts.push("--isolated-home".to_string());
    }
    if body.build_cache.unwrap_or(false) {
        cmd_parts.push("--build-cache".to_string());
    }
    if let Some(extra) = &body.allow_write {
        for p in extra {
            if p.trim().is_empty() || p.contains('\0') {
                return Err(bad_request("INVALID_ALLOW_WRITE", "allow_write paths must be non-empty without NUL bytes"));
            }
            cmd_parts.push("--allow-write".to_string());
            cmd_parts.push(shell_quote(p));
        }
    }
    cmd_parts.push("--".to_string());
    cmd_parts.push(shell_quote(&selected_bin.path));

    // Always disable nested Seatbelt inside agents so `afs run`'s outer sandbox is the only
    // boundary (macOS nested `sandbox-exec` otherwise fails with exit 71 on new sessions too).
    match agent {
        "codex" => {
            cmd_parts.push("-s".to_string());
            cmd_parts.push("danger-full-access".to_string());
            if let Some(sid) = &session_id {
                cmd_parts.push("resume".to_string());
                cmd_parts.push(sid.clone());
            }
        }
        "claude" => {
            cmd_parts.push("--settings".to_string());
            cmd_parts.push(shell_quote("{\"sandbox\":{\"enabled\":false}}"));
            if let Some(sid) = &session_id {
                cmd_parts.push("--resume".to_string());
                cmd_parts.push(sid.clone());
            }
        }
        "antigravity" => {
            if let Some(sid) = &session_id {
                cmd_parts.push("-r".to_string());
                cmd_parts.push(sid.clone());
            }
        }
        _ => {}
    }
    let command = cmd_parts.join(" ");

    if !mocked {
        const LAUNCH_TERMINAL_SCRIPT: &str = "on run argv\n  set cmd to item 1 of argv\n  tell application \"Terminal\"\n    activate\n    do script cmd\n  end tell\nend run";
        let output = Command::new("/usr/bin/osascript")
            .arg("-e")
            .arg(LAUNCH_TERMINAL_SCRIPT)
            .arg("--")
            .arg(&command)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| {
                (500, json!({
                    "error": "LAUNCH_AGENT_FAILED",
                    "code": "LAUNCH_AGENT_FAILED",
                    "message": format!("无法启动 Terminal：{e}"),
                }))
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err((
                500,
                json!({
                    "error": "LAUNCH_AGENT_FAILED",
                    "code": "LAUNCH_AGENT_FAILED",
                    "message": if stderr.trim().is_empty() {
                        format!("osascript exited with status {}", output.status)
                    } else {
                        stderr.trim().to_string()
                    },
                }),
            ));
        }
    }

    Ok(json!({
        "ok": true,
        "launched": true,
        "mocked": mocked,
        "mode": "sandbox_cli",
        "agent": agent,
        "agent_binary": selected_bin.path,
        "binary_origin": selected_bin.origin,
        "binary_version": selected_bin.version,
        "ws_id": ws.ws_id,
        "workspace_name": ws.name,
        "session_action": session_action,
        "session_id": session_id,
        "command": command,
        "short_command": short_command,
        "work_dir": work_dir_str,
        "shortcut_path": shortcut_path,
    }))
}

/// Launch the GUI without starting a terminal, changing desktop settings or
/// pretending that the GUI accepted a workspace or a session ID.
pub fn launch_deepseek_desktop(
    mgr: &WorkspaceManager,
    id: &str,
) -> Result<Value, WorkspaceError> {
    launch_desktop(mgr, id, &DEEPSEEK, None)
}

fn launch_desktop(
    mgr: &WorkspaceManager,
    id: &str,
    spec: &DesktopSpec,
    session_id: Option<&str>,
) -> Result<Value, WorkspaceError> {
    let _lifecycle = mgr.workspace_guard(id, false)?;
    let ws = mgr.get_workspace(id)?;
    let work = mgr.ensure_work_dir_present(id)?;
    if work.canonicalize()? != work {
        return Err(WorkspaceError::PolicyRefusal {
            code: "PATH_ESCAPE",
            message: "The workspace directory was redirected".into(),
            recovery: "Check the workspace directory before launching an editor.".into(),
            next_command: None,
        });
    }
    // Hold the guard through dispatch. No lifetime lease is claimed for a GUI.
    let _writer = mgr.writer_guard(id)?;
    let mocked = std::env::var_os("AETHERFS_TEST_LAUNCH_AGENT_MOCK").is_some_and(|v| !v.is_empty());
    if find_desktop_app(spec).is_none() && !mocked {
        return Err(WorkspaceError::PolicyRefusal {
            code: "DESKTOP_APP_NOT_INSTALLED",
            message: format!("未找到 {} 桌面应用。", spec.name),
            recovery: "Install the desktop application in Applications and try again.".into(),
            next_command: None,
        });
    }
    let work_dir = work.to_string_lossy();
    let shortcut = aetherfs_workspace::links::find_workspace_shortcut(mgr.home(), &ws);
    let agent = spec.id;
    let (deeplink, hint): (Option<String>, Option<&str>) = match agent {
        "codex" => (Some(match session_id {
            Some(sid) => format!("codex://threads/{sid}"),
            None => format!("codex://threads/new?path={}&mode=codex", percent_encode_query(&work_dir)),
        }), None),
        "claude" => (Some(format!("claude://code/new?folder={}", percent_encode_query(&work_dir))), None),
        // The macOS handler accepts this exact URL. It focuses the app only.
        "deepseek" => (
            Some("dsh://open".into()),
            Some("请复制工作目录，在 DeepSeek Harness 中点「添加工作区」，按 ⇧⌘G 粘贴路径并确认。"),
        ),
        _ => (None, Some("Antigravity 不支持按路径直达 deeplink，请在 Antigravity 中打开工作区目录或快捷方式。")),
    };
    if !mocked {
        let mut cmd = Command::new("/usr/bin/open");
        cmd.arg("-b").arg(spec.bundle_id);
        if let Some(link) = &deeplink {
            cmd.arg(link);
        }
        let failed = |message: String| WorkspaceError::PolicyRefusal {
            code: "LAUNCH_AGENT_FAILED",
            message,
            recovery: format!("Check that {} can be opened on this Mac.", spec.name),
            next_command: None,
        };
        let status = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .status().map_err(|e| failed(format!("无法调用 open 启动桌面端：{e}")))?;
        if !status.success() {
            return Err(failed(format!("open 退出码非 0: {status}")));
        }
    }
    let short_command = if agent == "deepseek" {
        format!("{LOCAL_CLI} dsh --ws {}", shell_quote(&ws.ws_id))
    } else {
        format!("{LOCAL_CLI} {} {}", agent, shell_quote(&ws.ws_id))
    };
    Ok(json!({
        "ok": true, "launched": true, "mocked": mocked,
        "mode": "desktop", "agent": agent, "ws_id": ws.ws_id, "workspace_name": ws.name,
        "deeplink": deeplink, "cwd_deeplink_supported": spec.supports_cwd_deeplink,
        "session_action": if session_id.is_some() { "resume" } else { "new" },
        "session_id": session_id, "work_dir": work_dir, "shortcut_path": shortcut,
        "command": Value::Null, "short_command": short_command, "hint": hint,
    }))
}

fn workspace_err_tuple(err: WorkspaceError) -> (u16, Value) {
    let status = match &err {
        WorkspaceError::NotFound(_) => 404,
        WorkspaceError::UsageError(_) => 400,
        WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. } => 403,
        WorkspaceError::PolicyRefusal { code: "DESKTOP_APP_NOT_INSTALLED", .. } => 400,
        WorkspaceError::PolicyRefusal { code: "LAUNCH_AGENT_FAILED", .. } => 500,
        WorkspaceError::PolicyRefusal { .. } => 409,
        _ => 500,
    };
    let code = err.error_code();
    let message = match &err {
        WorkspaceError::PolicyRefusal { message, .. } => message.clone(),
        _ => err.to_string(),
    };
    let mut body = json!({ "error": code, "code": code, "category": err.category(), "message": message });
    if let Some(rec) = err.recovery() {
        body["recovery"] = json!(rec);
    }
    (status, body)
}


#[cfg(test)]
mod desktop_tests {
    use super::*;

    #[test]
    fn personal_app_discovery_requires_a_matching_harness_bundle() {
        let root = tempfile::tempdir().unwrap();
        let spec = DesktopSpec { app_paths: &["/absent/DeepSeek Harness.app"], ..DEEPSEEK };
        let app = root.path().join("Applications/DeepSeek Harness.app");
        let contents = app.join("Contents");
        let discover = || find_desktop_in(&spec, Some(root.path()));
        assert!(discover().is_none());
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        let plist = contents.join("Info.plist");
        let write_info = |id: &str| {
            fs::write(&plist, format!(r#"<?xml version="1.0" encoding="UTF-8"?>
                <plist version="1.0"><dict><key>CFBundleIdentifier</key><string>{id}</string>
                <key>CFBundleShortVersionString</key><string>0.3.0-rc.5</string></dict></plist>"#)).unwrap();
        };
        write_info("com.deepseek.dsh");
        assert!(discover().is_none());
        let exe = contents.join("MacOS/DeepSeek Harness");
        fs::write(&exe, "").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        write_info("other.desktop.app");
        assert!(discover().is_none());
        write_info("com.deepseek.dsh");
        assert_eq!(discover(), Some((app.clone(), "0.3.0-rc.5".into())));
        assert!(Command::new("/usr/bin/plutil").args(["-convert", "binary1"])
            .arg(plist).status().unwrap().success());
        assert_eq!(discover(), Some((app, "0.3.0-rc.5".into())));
    }
}
