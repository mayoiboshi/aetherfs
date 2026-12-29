use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets");
    let mut html = fs::read_to_string("assets/index.html").unwrap();
    for name in [
        "base.css",
        "desktop.css",
        "library.css",
        "delivery-status.css",
        "project-repos.css",
        "project-order.css",
        "scratch.css",
        "lifecycle.css",
        "archive.css",
        "labels.js",
        "readers.js",
        "navigation.js",
        "project-order.js",
        "account.js",
        "create.js",
        "workspace-state.js",
        "apply.js",
        "repo-status.js",
        "review.js",
        "split-view.js",
        "browsers.js",
        "library.js",
        "deliveries.js",
        "delivery-status.js",
        "history.js",
        "settings.js",
        "project-repos.js",
        "identity-repair.js",
        "scratch.js",
        "lifecycle.js",
        "archive.js",
        "dialogs.js",
    ] {
        let slot = format!("/* include:{name} */");
        assert_eq!(html.matches(&slot).count(), 1);
        let source = fs::read_to_string(format!("assets/{name}")).unwrap();
        html = html.replacen(&slot, &source, 1);
    }
    assert!(!html.contains("/* include:"), "unresolved UI asset");
    if cfg!(feature = "dev-instance") {
        // Apply the channel only to bundled UI copy. User data is loaded later.
        html = html.replace("AetherFS —", "AetherFS DEV —")
            .replace(">AetherFS</div>", ">AetherFS DEV</div>")
            .replace("登录 AetherFS 控制台", "登录 AetherFS DEV")
            .replace("Sign In to AetherFS", "Sign In to AetherFS DEV")
            .replace("设置本机控制台账号", "设置开发版账号 · DEV")
            .replace("Set Up Local Console Account", "Set Up Development Account · DEV")
            .replace("afs ", "afs-dev ")
            .replace("127.0.0.1:4739", "127.0.0.1:4889");
    }
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("index.html"),
        html,
    )
    .unwrap();
}
