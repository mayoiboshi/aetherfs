use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets");
    let mut html = fs::read_to_string("assets/index.html").unwrap();
    for name in [
        "base.css",
        "desktop.css",
        "library.css",
        "delivery-status.css",
        "labels.js",
        "readers.js",
        "navigation.js",
        "account.js",
        "create.js",
        "workspace-state.js",
        "apply.js",
        "review.js",
        "split-view.js",
        "browsers.js",
        "library.js",
        "deliveries.js",
        "delivery-status.js",
        "history.js",
        "settings.js",
        "dialogs.js",
    ] {
        let slot = format!("/* include:{name} */");
        assert_eq!(html.matches(&slot).count(), 1);
        let source = fs::read_to_string(format!("assets/{name}")).unwrap();
        html = html.replacen(&slot, &source, 1);
    }
    assert!(!html.contains("/* include:"), "unresolved UI asset");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("index.html"),
        html,
    )
    .unwrap();
}
