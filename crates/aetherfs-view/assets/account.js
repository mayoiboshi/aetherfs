function renderAuthView(errMsg) {
  const configured = !!(state.authInfo && state.authInfo.configured);
  const originHint = (window.location && window.location.origin ? window.location.origin : "http://127.0.0.1:4739").replace(/\/$/, "") + "/";
  const errorHtml = '<div id="authErrorBanner" class="alert alert-red" role="alert" style="margin-bottom:12px;' + (errMsg ? "" : "display:none") + '"><div class="alert-body">' + esc(errMsg || "") + "</div></div>";

  let mainForm = "";
  if (!configured) {
    mainForm =
      '<h1 style="margin:0 0 8px;font-size:21px;letter-spacing:-0.02em">' + esc(L("设置本机控制台账号", "Set Up Local Console Account")) + "</h1>" +
      '<p class="muted" style="margin:0 0 18px;font-size:12.5px;line-height:1.6">' + esc(L("设置一次后，直接收藏本页固定地址 " + originHint + " 即可访问，服务重启也自动保持登录。", "Set once, then bookmark " + originHint + " directly — your session survives server restarts.")) + "</p>" +
      '<form id="authSetupForm" autocomplete="on">' +
        '<div class="field" style="margin-bottom:12px"><label for="authSetupUser">' + esc(L("用户名", "Username")) + '</label>' +
          '<input class="input" id="authSetupUser" name="username" autocomplete="username" value="admin" style="height:36px"></div>' +
        '<div class="field" style="margin-bottom:12px"><label for="authSetupPass">' + esc(L("设置密码", "Password")) + '</label>' +
          '<input class="input" type="password" id="authSetupPass" name="new-password" autocomplete="new-password" placeholder="' + esc(L("至少 4 位", "At least 4 characters")) + '" style="height:36px"></div>' +
        '<div class="field" style="margin-bottom:14px"><label for="authSetupPass2">' + esc(L("确认密码", "Confirm Password")) + '</label>' +
          '<input class="input" type="password" id="authSetupPass2" name="confirm-password" autocomplete="new-password" style="height:36px"></div>' +
        errorHtml +
        '<button type="submit" class="btn btn-primary" id="authSubmitBtn" style="width:100%;height:38px">' + icon("lock", 14) + "<span>" + esc(L("创建账号并进入工作台", "Create Account & Open Workbench")) + "</span></button>" +
      "</form>";
  } else {
    mainForm =
      '<h1 style="margin:0 0 8px;font-size:21px;letter-spacing:-0.02em">' + esc(L("登录 AetherFS 控制台", "Sign In to AetherFS")) + "</h1>" +
      '<p class="muted" style="margin:0 0 18px;font-size:12.5px;line-height:1.6">' + esc(L("登录后将自动保持 30 天免重登，服务升级重启也不掉线。", "Stay signed in for 30 days — survives service upgrades and restarts.")) + "</p>" +
      '<form id="authLoginForm" autocomplete="on">' +
        '<div class="field" style="margin-bottom:12px"><label for="authLoginUser">' + esc(L("用户名", "Username")) + '</label>' +
          '<input class="input" id="authLoginUser" name="username" autocomplete="username" value="' + esc((state.authInfo && state.authInfo.username) || "admin") + '" style="height:36px"></div>' +
        '<div class="field" style="margin-bottom:14px"><label for="authLoginPass">' + esc(L("密码", "Password")) + '</label>' +
          '<input class="input" type="password" id="authLoginPass" name="password" autocomplete="current-password" placeholder="' + esc(L("输入密码", "Enter password")) + '" style="height:36px"></div>' +
        errorHtml +
        '<button type="submit" class="btn btn-primary" id="authSubmitBtn" style="width:100%;height:38px">' + icon("key", 14) + "<span>" + esc(L("登录", "Sign In")) + "</span></button>" +
      "</form>" +
      '<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;margin-top:12px;font-size:12px;color:var(--muted)">' +
        "<span>" + esc(L("忘记密码？在终端运行 afs auth reset 即可重新设置。", "Forgot password? Run afs auth reset in Terminal to set a new one.")) + "</span>" +
        '<button type="button" class="btn btn-sm" data-copy-cmd="afs auth reset">' + icon("copy", 12) + "<span>" + esc(t("copyCmd")) + "</span></button>" +
      "</div>";
  }

  const tokenFallback = advFold(L("备选：使用终端一次性 Token 登录", "Alternative: Sign in with terminal Token"),
    '<form id="authForm">' +
      '<div class="field" style="margin-bottom:10px"><label for="authTokenInput">' + esc(t("authTokenLabel")) + "</label>" +
        '<input class="input" type="password" id="authTokenInput" placeholder="' + esc(t("authTokenPh")) + '" autocomplete="off" style="height:34px" value="' + esc(state.token || "") + '"></div>' +
      '<button type="submit" class="btn btn-sm btn-primary" style="width:100%">' + esc(L("使用 Token 验证并进入", "Verify Token & Enter")) + "</button>" +
    "</form>");

  document.getElementById("authView").innerHTML =
    '<div class="auth-stage"><div class="card auth-card">' +
      '<div class="welcome-emblem" style="margin:0 0 14px;width:50px;height:50px;border-radius:14px">' + icon("shield", 23) + "</div>" +
      mainForm +
      '<div style="margin-top:10px">' + tokenFallback + "</div>" +
      '<div style="display:flex;gap:6px;margin-top:12px;padding-top:12px;border-top:1px solid var(--border)">' +
        '<button type="button" class="btn btn-sm" data-action="toggle-lang">' + (state.lang === "zh-CN" ? "EN" : "中文") + "</button>" +
        '<button type="button" class="btn btn-sm" data-action="toggle-theme">' + icon(state.theme === "dark" ? "sun" : "moon", 14) + "<span>" + esc(state.theme === "dark" ? t("themeLight") : t("themeDark")) + "</span></button>" +
      "</div>" +
    "</div></div>";
  const firstInput = document.getElementById(configured ? "authLoginPass" : "authSetupUser");
  if (firstInput) { try { firstInput.focus({ preventScroll: true }); } catch (_) { firstInput.focus(); } }
}

function showAuthBannerError(msg) {
  const banner = document.getElementById("authErrorBanner");
  if (banner) {
    banner.style.display = msg ? "" : "none";
    banner.querySelector(".alert-body").textContent = msg || "";
  }
  const btn = document.getElementById("authSubmitBtn");
  if (btn) btn.disabled = false;
}

async function refreshAuthStatusOnly() {
  try {
    const headers = {};
    if (state.token) headers["Authorization"] = "Bearer " + state.token;
    const res = await fetch("/api/auth/status", { credentials: "same-origin", headers });
    if (res.ok) {
      const st = await res.json();
      state.authInfo = {
        configured: !!st.configured,
        authenticated: !!st.authenticated,
        auth_method: st.auth_method || null,
        username: st.username || null
      };
    }
  } catch (_) {}
  return state.authInfo;
}

async function handlePasswordAuthSubmit(kind) {
  const isSetup = kind === "setup";
  const userEl = document.getElementById(isSetup ? "authSetupUser" : "authLoginUser");
  const passEl = document.getElementById(isSetup ? "authSetupPass" : "authLoginPass");
  const pass2El = isSetup ? document.getElementById("authSetupPass2") : null;
  const username = userEl ? userEl.value.trim() : "";
  const password = passEl ? passEl.value : "";
  if (!username || !password) { showAuthBannerError(L("请输入用户名和密码。", "Please enter username and password.")); return; }
  if (isSetup) {
    if (password.length < 4) { showAuthBannerError(L("密码长度至少 4 位。", "Password must be at least 4 characters.")); return; }
    if (pass2El && password !== pass2El.value) { showAuthBannerError(L("两次输入的密码不一致。", "Passwords do not match.")); return; }
  }
  const btn = document.getElementById("authSubmitBtn");
  if (btn) btn.disabled = true;
  showAuthBannerError("");
  try {
    const url = isSetup ? "/api/auth/setup" : "/api/auth/login";
    await apiFetch(url, { method: "POST", body: JSON.stringify({ username, password }), keepAuthState: true });
    state.token = "";
    sessionStorage.removeItem("aetherfs_token");
    await refreshAuthStatusOnly();
    state.authInfo.authenticated = true;
    state.authInfo.configured = true;
    state.authInfo.username = username;
    state.authInfo.auth_method = "cookie";
    state.authed = true;
    state.bootError = null;
    await refreshAll(true);
  } catch (err) {
    showAuthBannerError(localizeError(err));
  }
}

function openChangePasswordModal() {
  rememberModalTrigger();
  const needCurrent = !!(state.authInfo && state.authInfo.configured && state.authInfo.auth_method === "cookie");
  state.modal = {
    kind: "changePassword",
    needCurrent,
    isSetup: !state.authInfo || !state.authInfo.configured,
    curPassword: "",
    newUsername: (state.authInfo && state.authInfo.username) || "admin",
    newPassword: "",
    newPassword2: "",
    busy: false,
    error: null,
    fieldErrors: {}
  };
  renderModal();
}

async function submitChangePassword() {
  const m = state.modal;
  if (!m || m.kind !== "changePassword" || m.busy) return;
  syncModalFromDom();
  const fe = {};
  const user = (m.newUsername || "").trim();
  const p1 = m.newPassword || "";
  const p2 = m.newPassword2 || "";
  if (!user) fe.newUsername = L("请输入用户名。", "Please enter a username.");
  if (m.needCurrent && !(m.curPassword || "")) fe.curPassword = L("请输入当前密码。", "Please enter your current password.");
  if (p1.length < 4) fe.newPassword = L("新密码长度至少 4 位。", "New password must be at least 4 characters.");
  else if (p1 !== p2) fe.newPassword2 = L("两次输入的新密码不一致。", "New passwords do not match.");
  m.fieldErrors = fe;
  if (Object.keys(fe).length) { m.error = null; state._focusInvalidOnce = true; renderModal(); return; }

  m.busy = true;
  m.error = null;
  renderModal();
  try {
    let res;
    if (m.isSetup) {
      res = await apiPost("/api/auth/setup", { username: user, password: p1 }, { keepAuthState: true });
    } else {
      const payload = { new_password: p1, new_username: user };
      if (m.needCurrent) payload.current_password = m.curPassword;
      res = await apiPost("/api/auth/password", payload, { keepAuthState: true });
    }
    const finalUser = (res && res.username) || user;
    state.token = "";
    sessionStorage.removeItem("aetherfs_token");
    state.authInfo.configured = true;
    state.authInfo.authenticated = true;
    state.authInfo.auth_method = "cookie";
    state.authInfo.username = finalUser;
    closeModal();
    toast(L("账号密码已保存，以后直接收藏固定地址访问即可", "Account saved! Bookmark this URL — your session persists across restarts."), "success");
  } catch (err) {
    if (state.modal !== m) return;
    m.busy = false;
    m.error = err;
    renderModal();
  }
}

async function performAuthLogout() {
  try {
    await apiFetch("/api/auth/logout", { method: "POST", body: "{}", keepAuthState: true });
  } catch (_) {}
  state.token = "";
  sessionStorage.removeItem("aetherfs_token");
  state.authed = false;
  state.status = state.ledger = null;
  state.detailResp = null;
  state.modalStack = [];
  closeModal({ clearStack: true, restoreFocus: false });
  setBackgroundInert(false);
  await refreshAuthStatusOnly();
  render();
  renderAuthView("");
}

function renderBootErrorView(err) {
  return '<div class="welcome-stage">' +
    '<div class="card card-pad" style="max-width:620px;margin:40px auto">' +
      '<div class="section-heading"><h2>' + icon("alert", 18) + " " + esc(t("errorStateTitle")) + "</h2></div>" +
      '<p class="muted" style="font-size:13.5px;line-height:1.7">' + esc(localizeError(err)) + "</p>" +
      '<div style="display:flex;gap:8px;margin-top:18px;flex-wrap:wrap">' +
        '<button class="btn btn-primary" data-action="retry-boot">' + icon("refresh", 14) + "<span>" + esc(t("retryBtn")) + "</span></button>" +
        '<button class="btn" data-action="force-auth-view">' + icon("key", 14) + "<span>" + esc(t("authTitle")) + "</span></button>" +
        '<button class="btn" data-action="toggle-lang">' + (state.lang === "zh-CN" ? "EN" : "中文") + "</button>" +
        '<button class="btn" data-action="toggle-theme">' + icon(state.theme === "dark" ? "sun" : "moon", 14) + "</button>" +
      "</div>" +
    "</div>" +
  "</div>";
}
