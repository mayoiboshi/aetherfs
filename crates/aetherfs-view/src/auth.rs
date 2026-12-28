use std::fs;
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use aetherfs_cas::AetherHome;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::handlers::error_response;

// Cookies are scoped by host and path, not port. A dev login or logout
// on loopback must never replace the stable browser session.
pub const SESSION_COOKIE_NAME: &str = if cfg!(feature = "dev-instance") {
    "aetherfs_dev_session"
} else {
    "aetherfs_session"
};
pub const SESSION_TTL_SECS: u64 = 2_592_000;
const MAX_SESSIONS: usize = 20;
const PASSWORD_ROUNDS: u32 = 100_000;
const MAX_USERNAME_CHARS: usize = 64;
const MIN_PASSWORD_LEN: usize = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredSession {
    pub token_hash_hex: String,
    pub created_at_epoch: u64,
    pub expires_at_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UiAuthFile {
    #[serde(default)]
    username: String,
    #[serde(default)]
    salt_hex: String,
    #[serde(default)]
    password_hash_hex: String,
    #[serde(default)]
    sessions: Vec<StoredSession>,
}

/// Summary of the local UI account shared by the CLI and HTTP handlers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UiAuthSummary {
    pub configured: bool,
    pub username: Option<String>,
}

#[derive(Clone)]
pub(crate) struct AuthGuardState {
    pub home: AetherHome,
    pub token: String,
}

#[derive(Clone)]
pub(crate) struct UiTokenExtension(pub String);

pub(crate) fn is_host_allowed(headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(header::HOST) else {
        return true;
    };
    let Ok(host) = value.to_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    lower.starts_with("127.0.0.1") || lower.starts_with("localhost")
}

pub(crate) fn extract_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if percent_decode(k) == key {
            return Some(percent_decode(v));
        }
    }
    None
}

pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = hex_val(bytes[i + 1]);
                let lo = hex_val(bytes[i + 2]);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn is_token_valid(headers: &HeaderMap, uri_query: Option<&str>, expected: &str) -> bool {
    let bearer_ok = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            let mut parts = s.splitn(2, char::is_whitespace);
            let scheme = parts.next()?;
            let val = parts.next()?;
            if scheme.eq_ignore_ascii_case("bearer") { Some(val.trim()) } else { None }
        })
        .is_some_and(|t| constant_time_eq(t, expected));
    if bearer_ok {
        return true;
    }
    uri_query
        .and_then(|q| extract_query_param(q, "token"))
        .is_some_and(|t| constant_time_eq(&t, expected))
}

pub(crate) fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    for value in headers.get_all(header::COOKIE).iter() {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let trimmed = pair.trim();
            let Some((k, v)) = trimmed.split_once('=') else {
                continue;
            };
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

pub fn session_cookie_header(token: &str) -> String {
    format!(
        "{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_TTL_SECS}"
    )
}

pub fn clear_session_cookie_header() -> String {
    format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")
}

fn auth_file_path(home: &AetherHome) -> std::path::PathBuf {
    home.root().join("ui_auth.json")
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_epoch_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn hash_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn to_lower_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    constant_time_eq_bytes(a.as_bytes(), b.as_bytes())
}

fn constant_time_eq_bytes(ab: &[u8], bb: &[u8]) -> bool {
    let mut diff = ab.len() ^ bb.len();
    for i in 0..ab.len().max(bb.len()) {
        let x = ab.get(i).copied().unwrap_or(0);
        let y = bb.get(i).copied().unwrap_or(0);
        diff |= (x ^ y) as usize;
    }
    diff == 0
}

fn derive_password_hash(salt: &[u8; 16], password: &str) -> [u8; 32] {
    let mut key_material = Vec::with_capacity(salt.len() + 1 + password.len());
    key_material.extend_from_slice(salt);
    key_material.push(b':');
    key_material.extend_from_slice(password.as_bytes());
    let key = *blake3::hash(&key_material).as_bytes();

    let mut current = *blake3::keyed_hash(&key, &key).as_bytes();
    for _ in 1..PASSWORD_ROUNDS {
        current = *blake3::keyed_hash(&key, &current).as_bytes();
    }
    current
}

fn hash_password(password: &str) -> (String, String) {
    let mut salt = [0u8; 16];
    rand::rng().fill_bytes(&mut salt);
    let hash = derive_password_hash(&salt, password);
    (to_lower_hex(&salt), to_lower_hex(&hash))
}

fn verify_password(stored: &UiAuthFile, username: &str, password: &str) -> bool {
    let Ok(salt_vec) = hex_decode(&stored.salt_hex) else {
        return false;
    };
    let Ok(salt): Result<[u8; 16], _> = salt_vec.try_into() else {
        return false;
    };
    let derived = derive_password_hash(&salt, password);
    let derived_hex = to_lower_hex(&derived);
    let user_ok = constant_time_eq(&stored.username, username);
    let hash_ok = constant_time_eq(&stored.password_hash_hex, &derived_hex);
    user_ok & hash_ok
}

fn hex_decode(hex: &str) -> Result<Vec<u8>, ()> {
    if !hex.len().is_multiple_of(2) {
        return Err(());
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(hex.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let hi = hex_val(chunk[0]).ok_or(())?;
        let lo = hex_val(chunk[1]).ok_or(())?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn load_auth_file(home: &AetherHome) -> Result<Option<UiAuthFile>, std::io::Error> {
    let path = auth_file_path(home);
    let data = match fs::read(&path) {
        Ok(data) => data,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    serde_json::from_slice(&data)
        .map(Some)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

fn save_auth_file(home: &AetherHome, auth: &UiAuthFile) -> Result<(), std::io::Error> {
    fs::create_dir_all(home.root())?;
    let path = auth_file_path(home);
    let tmp = home
        .root()
        .join(format!(".ui_auth.json.tmp.{}.{}", std::process::id(), now_epoch_nanos()));
    let bytes = serde_json::to_vec_pretty(auth)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    let write_result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_result
}

fn random_token_hex() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn prune_sessions(sessions: &mut Vec<StoredSession>, now: u64) {
    sessions.retain(|s| s.expires_at_epoch > now);
    if sessions.len() >= MAX_SESSIONS {
        sessions.sort_by_key(|s| s.created_at_epoch);
        let excess = sessions.len() + 1 - MAX_SESSIONS;
        let drain_count = excess.min(sessions.len());
        sessions.drain(0..drain_count);
    }
}

fn mint_session_in(auth: &mut UiAuthFile) -> String {
    let now = now_epoch();
    prune_sessions(&mut auth.sessions, now);
    let token = random_token_hex();
    auth.sessions.push(StoredSession {
        token_hash_hex: hash_hex(token.as_bytes()),
        created_at_epoch: now,
        expires_at_epoch: now.saturating_add(SESSION_TTL_SECS),
    });
    token
}

pub fn is_ui_auth_configured(home: &AetherHome) -> bool {
    read_ui_auth_summary(home).is_ok_and(|s| s.configured)
}

pub fn read_ui_auth_summary(home: &AetherHome) -> Result<UiAuthSummary, std::io::Error> {
    let auth = load_auth_file(home)?;
    Ok(match auth {
        Some(auth) if !auth.username.trim().is_empty() && !auth.password_hash_hex.is_empty() => {
            UiAuthSummary {
                configured: true,
                username: Some(auth.username),
            }
        }
        _ => UiAuthSummary {
            configured: false,
            username: None,
        },
    })
}

pub fn validate_username_and_password(username: &str, password: &str) -> Result<String, &'static str> {
    let trimmed = username.trim();
    let char_count = trimmed.chars().count();
    if char_count == 0 || char_count > MAX_USERNAME_CHARS {
        return Err("username must be 1..=64 non-empty characters");
    }
    if password.len() < MIN_PASSWORD_LEN {
        return Err("password must be at least 4 bytes");
    }
    Ok(trimmed.to_string())
}

fn auth_store_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

/// Creates initial credentials; returns Err("ALREADY_CONFIGURED") if an account already exists.
pub fn setup_ui_credentials(
    home: &AetherHome,
    username: &str,
    password: &str,
) -> Result<(String, String), &'static str> {
    let _guard = auth_store_lock().lock().unwrap_or_else(|e| e.into_inner());
    if load_auth_file(home).map_err(|_| "IO_ERROR")?.is_some_and(|auth| !auth.password_hash_hex.is_empty()) {
        return Err("ALREADY_CONFIGURED");
    }
    let username = validate_username_and_password(username, password).map_err(|_| "INVALID_CREDENTIALS")?;
    let (salt_hex, password_hash_hex) = hash_password(password);
    let mut auth = UiAuthFile {
        username: username.clone(),
        salt_hex,
        password_hash_hex,
        sessions: Vec::new(),
    };
    let token = mint_session_in(&mut auth);
    save_auth_file(home, &auth).map_err(|_| "IO_ERROR")?;
    Ok((username, token))
}

/// Sets or replaces credentials and rotates all sessions. Shared by CLI and password-change API.
pub fn set_ui_credentials(
    home: &AetherHome,
    username: &str,
    password: &str,
) -> Result<String, std::io::Error> {
    let _guard = auth_store_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut existing = load_auth_file(home)?.unwrap_or(UiAuthFile {
        username: String::new(),
        salt_hex: String::new(),
        password_hash_hex: String::new(),
        sessions: Vec::new(),
    });
    set_ui_credentials_locked(home, &mut existing, username, password)
}

fn set_ui_credentials_locked(
    home: &AetherHome,
    existing: &mut UiAuthFile,
    username: &str,
    password: &str,
) -> Result<String, std::io::Error> {
    let username = validate_username_and_password(username, password)
        .map_err(|msg| std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))?;
    let (salt_hex, password_hash_hex) = hash_password(password);
    existing.username = username;
    existing.salt_hex = salt_hex;
    existing.password_hash_hex = password_hash_hex;
    existing.sessions.clear();
    let token = mint_session_in(existing);
    save_auth_file(home, existing)?;
    Ok(token)
}

/// Deletes stored local UI credentials and sessions.
pub fn reset_ui_credentials(home: &AetherHome) -> Result<bool, std::io::Error> {
    let _guard = auth_store_lock().lock().unwrap_or_else(|e| e.into_inner());
    match fs::remove_file(auth_file_path(home)) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

pub(crate) enum LoginOutcome {
    NotConfigured,
    InvalidCredentials,
    Success { username: String, token: String },
}

pub(crate) fn login_with_password(
    home: &AetherHome,
    username: &str,
    password: &str,
) -> Result<LoginOutcome, std::io::Error> {
    let _guard = auth_store_lock().lock().unwrap_or_else(|e| e.into_inner());
    let Some(auth) = load_auth_file(home)? else {
        return Ok(LoginOutcome::NotConfigured);
    };
    if auth.username.is_empty() || auth.password_hash_hex.is_empty() {
        return Ok(LoginOutcome::NotConfigured);
    }
    if !verify_password(&auth, username.trim(), password) {
        drop(_guard);
        std::thread::sleep(std::time::Duration::from_millis(250));
        return Ok(LoginOutcome::InvalidCredentials);
    }
    let mut auth = auth;
    let username = auth.username.clone();
    let token = mint_session_in(&mut auth);
    save_auth_file(home, &auth)?;
    Ok(LoginOutcome::Success { username, token })
}

pub(crate) fn change_password(
    home: &AetherHome,
    current_password: Option<&str>,
    require_current_password: bool,
    new_username: Option<&str>,
    new_password: &str,
) -> Result<ChangePasswordOutcome, std::io::Error> {
    let _guard = auth_store_lock().lock().unwrap_or_else(|e| e.into_inner());
    let existing = load_auth_file(home)?;
    let Some(mut auth) = existing else {
        let raw_name = new_username.unwrap_or("admin");
        let username = match validate_username_and_password(raw_name, new_password) {
            Ok(name) => name,
            Err(_) => return Ok(ChangePasswordOutcome::InvalidNewCredentials),
        };
        let mut fresh = UiAuthFile {
            username: String::new(),
            salt_hex: String::new(),
            password_hash_hex: String::new(),
            sessions: Vec::new(),
        };
        let token = set_ui_credentials_locked(home, &mut fresh, &username, new_password)?;
        return Ok(ChangePasswordOutcome::Updated { username, token });
    };

    if require_current_password {
        let Some(current) = current_password else {
            drop(_guard);
            std::thread::sleep(std::time::Duration::from_millis(250));
            return Ok(ChangePasswordOutcome::InvalidCurrentCredentials);
        };
        if !verify_password(&auth, &auth.username, current) {
            drop(_guard);
            std::thread::sleep(std::time::Duration::from_millis(250));
            return Ok(ChangePasswordOutcome::InvalidCurrentCredentials);
        }
    }

    let username = match new_username.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => name.to_string(),
        None => auth.username.clone(),
    };
    if let Err(_) = validate_username_and_password(&username, new_password) {
        return Ok(ChangePasswordOutcome::InvalidNewCredentials);
    }

    let (salt_hex, password_hash_hex) = hash_password(new_password);
    auth.username = username.clone();
    auth.salt_hex = salt_hex;
    auth.password_hash_hex = password_hash_hex;
    auth.sessions.clear();
    let token = mint_session_in(&mut auth);
    save_auth_file(home, &auth)?;
    Ok(ChangePasswordOutcome::Updated { username, token })
}

pub(crate) enum ChangePasswordOutcome {
    Updated { username: String, token: String },
    InvalidCurrentCredentials,
    InvalidNewCredentials,
}

pub(crate) fn revoke_session_token(home: &AetherHome, token: &str) -> Result<(), std::io::Error> {
    let _guard = auth_store_lock().lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut auth) = load_auth_file(home)? else {
        return Ok(());
    };
    let token_hash = hash_hex(token.as_bytes());
    let before = auth.sessions.len();
    auth.sessions.retain(|s| s.token_hash_hex != token_hash);
    if auth.sessions.len() != before {
        save_auth_file(home, &auth)?;
    }
    Ok(())
}

pub(crate) fn is_session_cookie_valid(home: &AetherHome, headers: &HeaderMap) -> bool {
    let Some(token) = extract_cookie(headers, SESSION_COOKIE_NAME) else {
        return false;
    };
    is_session_token_valid(home, &token)
}

pub(crate) fn is_session_token_valid(home: &AetherHome, token: &str) -> bool {
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Ok(Some(auth)) = load_auth_file(home) else {
        return false;
    };
    if auth.username.trim().is_empty() || auth.password_hash_hex.is_empty() {
        return false;
    }
    let now = now_epoch();
    let token_hash = hash_hex(token.as_bytes());
    auth.sessions.iter().any(|s| {
        s.expires_at_epoch > now && constant_time_eq(&s.token_hash_hex, &token_hash)
    })
}

pub(crate) async fn guard_host(req: Request, next: Next) -> Response {
    if !is_host_allowed(req.headers()) {
        return error_response(
            StatusCode::FORBIDDEN,
            "forbidden_host",
            "Host header must start with 127.0.0.1 or localhost",
        );
    }
    next.run(req).await
}

pub(crate) async fn inject_ui_token(
    State(token): State<String>,
    mut req: Request,
    next: Next,
) -> Response {
    req.extensions_mut().insert(UiTokenExtension(token));
    next.run(req).await
}

pub(crate) async fn guard_api(
    State(state): State<AuthGuardState>,
    mut req: Request,
    next: Next,
) -> Response {
    if !is_host_allowed(req.headers()) {
        return error_response(
            StatusCode::FORBIDDEN,
            "forbidden_host",
            "Host header must start with 127.0.0.1 or localhost",
        );
    }
    if !is_token_valid(req.headers(), req.uri().query(), &state.token)
        && !is_session_cookie_valid(&state.home, req.headers())
    {
        return error_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid token",
        );
    }
    req.extensions_mut().insert(UiTokenExtension(state.token.clone()));
    next.run(req).await
}
