use std::fs;
use std::os::unix::fs::symlink;

use super::setup;
use crate::{SpawnRequest, SpawnSource, WorkspaceError, WorkspaceManager};

fn spawn_plain(mgr: &WorkspaceManager, name: &str) -> String {
    let res = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            name: Some(name.to_string()),
            ..Default::default()
        })
        .expect("spawn plain workspace");
    res.workspace.ws_id
}

fn seed_docs_fixture(work: &std::path::Path, ws_root: &std::path::Path) {
    fs::create_dir_all(work.join("docs/adc-knowledge")).unwrap();
    fs::create_dir_all(work.join("inputs")).unwrap();
    fs::create_dir_all(work.join("artifacts")).unwrap();
    fs::create_dir_all(work.join("scratch")).unwrap();
    fs::write(
        work.join("docs/adc-knowledge/01-overview.md"),
        "# Overview\n\nWelcome to ADC.\n",
    )
    .unwrap();
    fs::write(
        work.join("docs/adc-knowledge/02-guide.md"),
        "# Guide\nline 2\nline 3",
    )
    .unwrap();
    fs::write(
        work.join("docs/adc-knowledge/arch.png"),
        [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a],
    )
    .unwrap();
    fs::write(work.join("docs/root-doc.md"), b"# Root Doc\n").unwrap();
    fs::write(work.join("inputs/spec.txt"), b"spec line 1\nspec line 2\n").unwrap();
    fs::write(work.join("artifacts/report.json"), b"{\"ok\":true}\n").unwrap();
    fs::write(work.join("scratch/note.md"), b"# scratch\n").unwrap();
    fs::write(work.join("STATUS.md"), b"# Status\n\n- ok\n").unwrap();
    fs::write(work.join("AGENTS.md"), b"# Agents\n").unwrap();
    fs::write(ws_root.join("INDEX.md"), b"# Index\n\n| a | b |\n").unwrap();
}

#[test]
fn docs_view_tree_counts_and_sorting() {
    let (_tmp, _home, mgr) = setup();
    let ws_id = spawn_plain(&mgr, "docs-tree");
    let paths = mgr.workspace_paths(&ws_id).unwrap();
    seed_docs_fixture(&paths.work, &paths.root);

    let tree = mgr.workspace_folder_tree(&ws_id, "docs").unwrap();
    assert_eq!(tree.ws_id, ws_id);
    assert_eq!(tree.root, "docs");
    assert!(tree.exists);
    assert!(!tree.truncated);
    assert_eq!(tree.total_count, 4);
    assert_eq!(tree.files.len(), 4);
    assert_eq!(
        tree.counts,
        crate::WorkspaceFolderCounts {
            docs: 4,
            inputs: 1,
            artifacts: 1,
            scratch: 1,
            root: 3,
        }
    );

    let rels: Vec<&str> = tree.files.iter().map(|f| f.rel_path.as_str()).collect();
    assert_eq!(rels, vec![
        "adc-knowledge/01-overview.md",
        "adc-knowledge/02-guide.md",
        "adc-knowledge/arch.png",
        "root-doc.md",
    ]);

    let kinds: Vec<&str> = tree.files.iter().map(|f| f.kind.as_str()).collect();
    assert_eq!(kinds, vec!["markdown", "markdown", "image", "markdown"]);
    let exts: Vec<&str> = tree.files.iter().map(|f| f.ext.as_str()).collect();
    assert_eq!(exts, vec!["md", "md", "png", "md"]);
    assert!(tree.files[0].modified_at.is_some());
    assert_eq!(tree.files[0].name, "01-overview.md");

    let root_tree = mgr.workspace_folder_tree(&ws_id, "root").unwrap();
    assert!(root_tree.exists);
    let root_rels: Vec<&str> = root_tree.files.iter().map(|f| f.rel_path.as_str()).collect();
    assert_eq!(root_rels, vec!["AGENTS.md", "INDEX.md", "STATUS.md"]);
    assert!(!root_rels.contains(&"docs/adc-knowledge/01-overview.md"));
}

#[test]
fn docs_view_reads_markdown_and_images() {
    let (_tmp, _home, mgr) = setup();
    let ws_id = spawn_plain(&mgr, "docs-read");
    let paths = mgr.workspace_paths(&ws_id).unwrap();
    seed_docs_fixture(&paths.work, &paths.root);

    let md = mgr
        .workspace_folder_file(&ws_id, "docs", "adc-knowledge/01-overview.md")
        .unwrap();
    assert_eq!(md.kind, "markdown");
    assert_eq!(md.mime, "text/markdown; charset=utf-8");
    assert!(!md.is_binary);
    assert!(!md.truncated);
    assert_eq!(md.line_count, 3);
    assert_eq!(md.text.as_deref(), Some("# Overview\n\nWelcome to ADC.\n"));
    assert_eq!(md.rel_path, "adc-knowledge/01-overview.md");
    assert_eq!(md.name, "01-overview.md");

    let img = mgr
        .workspace_folder_file(&ws_id, "docs", "adc-knowledge/arch.png")
        .unwrap();
    assert_eq!(img.kind, "image");
    assert_eq!(img.mime, "image/png");
    assert!(img.is_binary);
    assert!(img.text.is_none());
    assert_eq!(img.line_count, 0);

    let (raw_path, mime) = mgr
        .resolve_workspace_folder_raw_path(&ws_id, "docs", "adc-knowledge/arch.png")
        .unwrap();
    assert_eq!(mime, "image/png");
    assert_eq!(fs::metadata(&raw_path).unwrap().len(), 8);

    let index = mgr.workspace_folder_file(&ws_id, "root", "INDEX.md").unwrap();
    assert_eq!(index.kind, "markdown");
    assert_eq!(index.rel_path, "INDEX.md");
    assert_eq!(index.line_count, 3);

    let status = mgr.workspace_folder_file(&ws_id, "root", "STATUS.md").unwrap();
    assert_eq!(status.text.as_deref(), Some("# Status\n\n- ok\n"));
}

#[test]
fn docs_view_handles_missing_folder_and_ignored_dirs() {
    let (_tmp, _home, mgr) = setup();
    let ws_id = spawn_plain(&mgr, "docs-missing");
    let paths = mgr.workspace_paths(&ws_id).unwrap();
    // Simulate legacy workspace missing docs/ and INDEX.md.
    let _ = fs::remove_dir_all(paths.work.join("docs"));
    let _ = fs::remove_file(&paths.index_md);
    fs::create_dir_all(paths.work.join("docs/.git")).unwrap();
    fs::create_dir_all(paths.work.join("docs/node_modules/pkg")).unwrap();
    // Remove docs so .git/node_modules above don't affect existence check.
    fs::remove_dir_all(paths.work.join("docs")).unwrap();

    let tree = mgr.workspace_folder_tree(&ws_id, "docs").unwrap();
    assert!(!tree.exists);
    assert!(tree.files.is_empty());
    assert_eq!(tree.total_count, 0);
    assert_eq!(tree.counts.docs, 0);

    fs::create_dir_all(paths.work.join("docs/.git")).unwrap();
    fs::create_dir_all(paths.work.join("docs/node_modules/pkg")).unwrap();
    fs::write(paths.work.join("docs/.git/config"), b"secret").unwrap();
    fs::write(paths.work.join("docs/node_modules/pkg/a.js"), b"js").unwrap();
    fs::write(paths.work.join("docs/.DS_Store"), b"ds").unwrap();
    fs::write(paths.work.join("docs/real.md"), b"# Real\n").unwrap();
    let tree2 = mgr.workspace_folder_tree(&ws_id, "docs").unwrap();
    assert!(tree2.exists);
    assert_eq!(tree2.files.len(), 1);
    assert_eq!(tree2.files[0].rel_path, "real.md");
}

#[test]
fn docs_view_rejects_path_escape_and_invalid_root() {
    let (_tmp, _home, mgr) = setup();
    let ws_id = spawn_plain(&mgr, "docs-escape");
    let paths = mgr.workspace_paths(&ws_id).unwrap();
    seed_docs_fixture(&paths.work, &paths.root);

    fs::create_dir_all(paths.work.join("repos")).unwrap();
    fs::write(paths.work.join("repos/secret"), b"secret-token").unwrap();

    for bad in [
        "../repos/secret",
        "../../repos/secret",
        "adc-knowledge/../../repos/secret",
        "/etc/passwd",
        "a\0b.md",
        "./01-overview.md",
    ] {
        let err = mgr
            .workspace_folder_file(&ws_id, "docs", bad)
            .expect_err("must reject escaping rel_path");
        assert!(
            matches!(
                &err,
                WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. }
            ),
            "expected PolicyRefusal(PATH_ESCAPE) for `{bad}`, got {err:?}"
        );
        assert_eq!(err.error_code(), "PATH_ESCAPE");
    }

    // Root scope must not read subdirectories even without `..`.
    let sub_err = mgr
        .workspace_folder_file(&ws_id, "root", "docs/root-doc.md")
        .expect_err("root scope rejects subdir paths");
    assert!(matches!(
        sub_err,
        WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. }
    ));

    // Symlink escaping scope must be rejected.
    symlink(
        paths.work.join("repos/secret"),
        paths.work.join("docs/sneaky.md"),
    )
    .unwrap();
    let sym_err = mgr
        .workspace_folder_file(&ws_id, "docs", "sneaky.md")
        .expect_err("symlink escape rejected");
    assert!(matches!(
        sym_err,
        WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. }
    ));
    // Symlinks are also not listed in trees.
    let tree = mgr.workspace_folder_tree(&ws_id, "docs").unwrap();
    assert!(!tree.files.iter().any(|f| f.rel_path == "sneaky.md"));

    // `root == "root"` with INDEX.md pointing outside workspace root is refused.
    let outside = paths.work.join("outside-index.md");
    fs::write(&outside, b"outside").unwrap();
    fs::remove_file(&paths.index_md).unwrap();
    symlink(&outside, &paths.index_md).unwrap();
    let idx_err = mgr
        .workspace_folder_file(&ws_id, "root", "INDEX.md")
        .expect_err("INDEX.md symlink escaping ws root rejected");
    assert!(matches!(
        idx_err,
        WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. }
    ));

    let bad_root = mgr
        .workspace_folder_tree(&ws_id, "repos")
        .expect_err("unknown scope rejected");
    assert!(matches!(bad_root, WorkspaceError::UsageError(_)));

    let missing_ws = mgr
        .workspace_folder_tree("nonexistent-ws", "docs")
        .expect_err("missing workspace");
    assert!(matches!(missing_ws, WorkspaceError::NotFound(_)));
}

#[test]
fn docs_view_handles_truncation_and_non_utf8_binary() {
    let (_tmp, _home, mgr) = setup();
    let ws_id = spawn_plain(&mgr, "docs-large");
    let paths = mgr.workspace_paths(&ws_id).unwrap();

    fs::create_dir_all(paths.work.join("docs")).unwrap();
    let big = format!("{}\n", "é".repeat(300 * 1024));
    fs::write(paths.work.join("docs/big.md"), big.as_bytes()).unwrap();
    fs::write(paths.work.join("docs/blob.dat"), [0u8, 1, 2, 0, 255]).unwrap();

    let big_view = mgr
        .workspace_folder_file(&ws_id, "docs", "big.md")
        .unwrap();
    assert!(big_view.truncated);
    assert!(!big_view.is_binary);
    assert!(big_view.text.is_some());
    assert!(big_view.size_bytes > 512 * 1024);

    let bin_view = mgr
        .workspace_folder_file(&ws_id, "docs", "blob.dat")
        .unwrap();
    assert_eq!(bin_view.kind, "binary");
    assert!(bin_view.is_binary);
    assert!(bin_view.text.is_none());

    let tree = mgr.workspace_folder_tree(&ws_id, "docs").unwrap();
    let dat_entry = tree.files.iter().find(|f| f.rel_path == "blob.dat").unwrap();
    assert_eq!(dat_entry.kind, "binary");
}

#[test]
fn docs_view_detects_media_audio_video_pdf_and_images() {
    let (_tmp, _home, mgr) = setup();
    let ws_id = spawn_plain(&mgr, "docs-media");
    let paths = mgr.workspace_paths(&ws_id).unwrap();
    let inputs = paths.work.join("inputs");
    fs::create_dir_all(&inputs).unwrap();

    let cases: Vec<(&str, &str, &str, &[u8])> = vec![
        ("sound.mp3", "audio", "audio/mpeg", b"ID3\x03\x00\xff\xfb"),
        ("sound.wav", "audio", "audio/wav", b"RIFF\x24\x00WAVE"),
        ("clip.mp4", "video", "video/mp4", b"\x00\x00\x00\x18ftypmp42"),
        ("manual.pdf", "pdf", "application/pdf", b"%PDF-1.7\n%\xe2\xe3\xcf\xd3"),
        ("icon.png", "image", "image/png", &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
        ("icon.webp", "image", "image/webp", b"RIFF\x10\x00\x00\x00WEBP"),
    ];
    for (name, _, _, bytes) in &cases {
        fs::write(inputs.join(name), bytes).unwrap();
    }

    let tree = mgr.workspace_folder_tree(&ws_id, "inputs").unwrap();
    for (name, expected_kind, expected_mime, expected_bytes) in &cases {
        let entry = tree.files.iter().find(|f| f.name == *name).expect("tree entry");
        assert_eq!(entry.kind, *expected_kind, "kind for {name}");
        assert_eq!(entry.ext, name.rsplit('.').next().unwrap());

        let content = mgr.workspace_folder_file(&ws_id, "inputs", name).unwrap();
        assert_eq!(content.kind, *expected_kind, "content kind for {name}");
        assert_eq!(content.mime, *expected_mime, "mime for {name}");
        assert!(content.is_binary, "expected is_binary for {name}");
        assert!(content.text.is_none(), "expected no text for {name}");

        let (_, raw_mime) = mgr
            .resolve_workspace_folder_raw_path(&ws_id, "inputs", name)
            .unwrap();
        assert_eq!(raw_mime, *expected_mime, "raw mime for {name}");
        assert_eq!(fs::read(mgr.resolve_workspace_folder_raw_path(&ws_id, "inputs", name).unwrap().0).unwrap(), expected_bytes.to_vec());
    }
}

#[test]
fn docs_view_promote_artifact_to_docs_copy_move_and_escape() {
    let (_tmp, _home, mgr) = setup();
    let ws_id = spawn_plain(&mgr, "docs-promote");
    let paths = mgr.workspace_paths(&ws_id).unwrap();
    let artifacts = paths.work.join("artifacts");
    let docs = paths.work.join("docs");
    fs::create_dir_all(artifacts.join("pack/nested/deep")).unwrap();
    fs::create_dir_all(docs.join("pack/nested")).unwrap();

    fs::write(artifacts.join("hero.png"), b"fake-png-bytes").unwrap();
    let copy_res = mgr.promote_artifact_to_docs(&ws_id, "hero.png", false).unwrap();
    assert!(!copy_res.is_dir);
    assert!(!copy_res.moved);
    assert_eq!(copy_res.file_count, 1);
    assert_eq!(copy_res.source_rel_path, "hero.png");
    assert_eq!(copy_res.target_rel_path, "hero.png");
    assert!(artifacts.join("hero.png").exists(), "copy keeps source");
    assert_eq!(fs::read(docs.join("hero.png")).unwrap(), b"fake-png-bytes");

    // Overwrite existing target file cleanly.
    fs::write(docs.join("hero.png"), b"old-content").unwrap();
    let copy_res2 = mgr.promote_artifact_to_docs(&ws_id, "hero.png", false).unwrap();
    assert_eq!(copy_res2.file_count, 1);
    assert_eq!(fs::read(docs.join("hero.png")).unwrap(), b"fake-png-bytes");

    // Whole nested directory move, merging into existing directory in docs.
    fs::write(artifacts.join("pack/a.txt"), b"alpha").unwrap();
    fs::write(artifacts.join("pack/nested/deep/b.mp3"), b"beta-mp3").unwrap();
    fs::write(docs.join("pack/existing.md"), b"keep-me").unwrap();
    fs::write(docs.join("pack/nested/deep_other.txt"), b"keep-other").unwrap();

    let move_res = mgr.promote_artifact_to_docs(&ws_id, "pack", true).unwrap();
    assert!(move_res.is_dir);
    assert!(move_res.moved);
    assert_eq!(move_res.file_count, 2);
    assert!(!artifacts.join("pack").exists(), "move removes source dir");
    assert!(artifacts.exists(), "artifacts root preserved");
    assert_eq!(fs::read(docs.join("pack/a.txt")).unwrap(), b"alpha");
    assert_eq!(fs::read(docs.join("pack/nested/deep/b.mp3")).unwrap(), b"beta-mp3");
    assert_eq!(fs::read(docs.join("pack/existing.md")).unwrap(), b"keep-me");
    assert_eq!(
        fs::read(docs.join("pack/nested/deep_other.txt")).unwrap(),
        b"keep-other"
    );
    let (raw_path, raw_mime) = mgr
        .resolve_workspace_folder_raw_path(&ws_id, "docs", "pack/nested/deep/b.mp3")
        .unwrap();
    assert_eq!(raw_mime, "audio/mpeg");
    assert_eq!(fs::read(raw_path).unwrap(), b"beta-mp3");

    // Move a single file with move_source = true.
    fs::write(artifacts.join("only.mp4"), b"mp4-bytes").unwrap();
    let move_file = mgr.promote_artifact_to_docs(&ws_id, "only.mp4", true).unwrap();
    assert!(move_file.moved);
    assert!(!move_file.is_dir);
    assert!(!artifacts.join("only.mp4").exists());
    assert_eq!(fs::read(docs.join("only.mp4")).unwrap(), b"mp4-bytes");

    // Path escapes and invalid paths rejected.
    for bad in ["", ".", "..", "../secret.txt", "pack/../../secret", "/etc/passwd", "./hero.png", "pack\\a.txt", "a\0b"] {
        let err = mgr
            .promote_artifact_to_docs(&ws_id, bad, true)
            .expect_err("invalid path must fail");
        assert!(
            matches!(&err, WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. }),
            "expected PATH_ESCAPE for `{bad}`, got {err:?}"
        );
    }

    // Symlink escape rejected and source untouched.
    fs::write(paths.work.join("outside.txt"), b"outside").unwrap();
    symlink(paths.work.join("outside.txt"), artifacts.join("link.txt")).unwrap();
    let sym_err = mgr.promote_artifact_to_docs(&ws_id, "link.txt", true).unwrap_err();
    assert!(matches!(
        sym_err,
        WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. }
    ));
    assert!(artifacts.join("link.txt").exists());

    let missing_err = mgr
        .promote_artifact_to_docs(&ws_id, "missing.txt", false)
        .unwrap_err();
    assert!(matches!(missing_err, WorkspaceError::NotFound(_)));
}

#[test]
fn inputs_import_arbitrary_files_dirs_suffix_and_self_copy_guard() {
    let (_tmp, home, mgr) = setup();
    let ws_id = spawn_plain(&mgr, "inputs-import");
    let paths = mgr.workspace_paths(&ws_id).unwrap();
    let src_root = _tmp.path().join("external-src");
    fs::create_dir_all(src_root.join("assets/nested")).unwrap();
    fs::write(src_root.join("raw.bin"), [0u8, 1, 2, 0xff]).unwrap();
    fs::write(src_root.join("pic.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    fs::write(src_root.join("assets/a.txt"), b"alpha").unwrap();
    fs::write(src_root.join("assets/nested/b.dat"), b"beta").unwrap();

    let res = mgr
        .import_to_inputs(
            &ws_id,
            &[src_root.join("raw.bin"), src_root.join("pic.png"), src_root.join("assets")],
            None,
        )
        .unwrap();
    assert_eq!(res.ws_id, ws_id);
    assert_eq!(res.imported, vec!["raw.bin", "pic.png", "assets"]);
    assert_eq!(res.file_count, 4);
    assert_eq!(res.target_dir, paths.work.join("inputs").to_string_lossy());
    assert_eq!(fs::read(src_root.join("raw.bin")).unwrap(), [0u8, 1, 2, 0xff]);
    assert_eq!(fs::read(src_root.join("assets/nested/b.dat")).unwrap(), b"beta");
    assert_eq!(
        fs::read(paths.work.join("inputs/assets/nested/b.dat")).unwrap(),
        b"beta"
    );

    // Duplicate import auto-suffixes instead of overwriting existing inputs.
    let res2 = mgr
        .import_to_inputs(&ws_id, &[src_root.join("raw.bin"), src_root.join("assets")], None)
        .unwrap();
    assert_eq!(res2.imported, vec!["raw-2.bin", "assets-2"]);
    assert_eq!(res2.file_count, 3);
    assert!(paths.work.join("inputs/raw-2.bin").is_file());
    assert!(paths.work.join("inputs/assets-2/nested/b.dat").is_file());

    // Subdir import creates nested target inside inputs.
    let res3 = mgr
        .import_to_inputs(
            &ws_id,
            std::slice::from_ref(&src_root.join("pic.png")),
            Some("batch/one"),
        )
        .unwrap();
    assert_eq!(res3.imported, vec!["batch/one/pic.png"]);
    assert!(paths.work.join("inputs/batch/one/pic.png").is_file());

    // Self-copy, internal storage, bad subdir and empty list rejected.
    for bad_src in [
        paths.work.join("inputs/raw.bin"),
        paths.work.join("inputs"),
        home.cas_dir(),
        home.meta_db_path(),
    ] {
        if bad_src == home.meta_db_path() && !bad_src.exists() {
            continue;
        }
        let err = mgr
            .import_to_inputs(&ws_id, &[bad_src], None)
            .expect_err("forbidden source must fail");
        assert!(
            matches!(err, WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. }),
            "expected PATH_ESCAPE, got {err:?}"
        );
    }
    for bad_sub in ["../escape", "/abs", "a\\b", "a\0b"] {
        let err = mgr
            .import_to_inputs(&ws_id, std::slice::from_ref(&src_root.join("raw.bin")), Some(bad_sub))
            .expect_err("bad target_subdir must fail");
        assert!(matches!(
            err,
            WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. }
        ));
    }
    let empty_err = mgr.import_to_inputs(&ws_id, &[], None).unwrap_err();
    assert!(matches!(empty_err, WorkspaceError::UsageError(_)));
    let missing_err = mgr
        .import_to_inputs(&ws_id, &[src_root.join("nope.bin")], None)
        .unwrap_err();
    assert!(matches!(missing_err, WorkspaceError::NotFound(_)));
}

#[test]
fn inputs_delete_file_dir_and_reject_escape() {
    let (_tmp, _home, mgr) = setup();
    let ws_id = spawn_plain(&mgr, "inputs-delete");
    let paths = mgr.workspace_paths(&ws_id).unwrap();
    let src_root = _tmp.path().join("origin-keep");
    fs::create_dir_all(src_root.join("folder")).unwrap();
    fs::write(src_root.join("folder/inner.txt"), b"origin-inner").unwrap();
    fs::write(src_root.join("keep.bin"), b"origin-bin").unwrap();
    fs::write(paths.work.join("outside.txt"), b"outside-keep").unwrap();

    mgr.import_to_inputs(
        &ws_id,
        &[src_root.join("folder"), src_root.join("keep.bin")],
        None,
    )
    .unwrap();

    let del_file = mgr.delete_from_inputs(&ws_id, "keep.bin").unwrap();
    assert!(del_file.removed && !del_file.is_dir);
    assert!(!paths.work.join("inputs/keep.bin").exists());
    assert_eq!(fs::read(src_root.join("keep.bin")).unwrap(), b"origin-bin");

    let del_dir = mgr.delete_from_inputs(&ws_id, "folder").unwrap();
    assert!(del_dir.removed && del_dir.is_dir);
    assert!(!paths.work.join("inputs/folder").exists());
    assert_eq!(
        fs::read(src_root.join("folder/inner.txt")).unwrap(),
        b"origin-inner"
    );

    symlink(paths.work.join("outside.txt"), paths.work.join("inputs/link")).unwrap();
    let del_link = mgr.delete_from_inputs(&ws_id, "link").unwrap();
    assert!(del_link.removed);
    assert_eq!(fs::read(paths.work.join("outside.txt")).unwrap(), b"outside-keep");

    for bad in ["", ".", "..", "../outside.txt", "folder/../../outside.txt", "/etc/passwd", "./keep.bin", "a\\b", "a\0b"] {
        let err = mgr
            .delete_from_inputs(&ws_id, bad)
            .expect_err("invalid rel_path must fail");
        assert!(
            matches!(err, WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. }),
            "expected PATH_ESCAPE for `{bad}`, got {err:?}"
        );
    }
    assert!(paths.work.join("outside.txt").exists());
    let missing = mgr.delete_from_inputs(&ws_id, "missing.txt").unwrap_err();
    assert!(matches!(missing, WorkspaceError::NotFound(_)));
}
