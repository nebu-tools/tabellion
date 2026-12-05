//! End-to-end CLI tests for `tabellion compare`.

use std::process::Command;

use nebu_docx::revise::settle;
use nebu_docx::{Document, Revisions, TextOptions};

fn tabellion() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tabellion"))
}

fn sample_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/report-template.docx")
}

#[test]
fn cli_compare_identical_is_byte_identical_and_supports_json() {
    let dir = tempfile::tempdir().unwrap();
    let sample = sample_path();
    let out = dir.path().join("diff.docx");

    let output = tabellion()
        .args([
            "compare",
            sample.to_str().unwrap(),
            sample.to_str().unwrap(),
            out.to_str().unwrap(),
            "--author",
            "Reviewer",
            "--date",
            "2026-06-30T10:00:00Z",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["author"], "Reviewer");
    assert_eq!(json["blocks_changed"], 0);
    assert_eq!(json["blocks_inserted"], 0);
    assert_eq!(json["blocks_deleted"], 0);
    assert_eq!(json["format_changes"], 0);
    assert!(json["blocks_unchanged"].as_u64().unwrap() > 0);

    assert_eq!(
        std::fs::read(&out).unwrap(),
        std::fs::read(&sample).unwrap(),
        "identical inputs must write byte-for-byte identical output"
    );
}

#[test]
fn cli_compare_tracks_edits_and_settles_to_both_sides() {
    let dir = tempfile::tempdir().unwrap();
    let old_path = sample_path();
    let new_path = dir.path().join("new.docx");
    let diff_path = dir.path().join("diff.docx");

    // Make `new.docx` by replacing text in the sample template.
    let rep = tabellion()
        .args([
            "replace",
            old_path.to_str().unwrap(),
            new_path.to_str().unwrap(),
            "--find",
            "The summary goes here.",
            "--with",
            "The final summary is ready.",
        ])
        .output()
        .unwrap();
    assert!(rep.status.success());

    let cmp = tabellion()
        .args([
            "compare",
            old_path.to_str().unwrap(),
            new_path.to_str().unwrap(),
            diff_path.to_str().unwrap(),
            "--author",
            "A. Lark",
            "--date",
            "2026-06-30T12:00:00Z",
        ])
        .output()
        .unwrap();
    assert!(
        cmp.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&cmp.stderr)
    );
    let stdout = String::from_utf8_lossy(&cmp.stdout);
    assert!(stdout.contains("1 changed"), "stdout was: {stdout}");

    // Verify settle(accept) == new and settle(reject) == old.
    let mut old_doc = Document::open(&old_path).unwrap();
    let mut new_doc = Document::open(&new_path).unwrap();
    let mut diff_accept = Document::open(&diff_path).unwrap();
    let mut diff_reject = Document::open(&diff_path).unwrap();

    settle(&mut diff_accept, true, None).unwrap();
    settle(&mut diff_reject, false, None).unwrap();

    let opts = TextOptions {
        revisions: Revisions::Accepted,
        ..TextOptions::default()
    };
    assert_eq!(
        diff_accept.views().unwrap().text(&opts),
        new_doc.views().unwrap().text(&opts)
    );
    assert_eq!(
        diff_reject.views().unwrap().text(&opts),
        old_doc.views().unwrap().text(&opts)
    );
}

#[test]
fn cli_compare_missing_file_exits_with_3() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("diff.docx");
    let output = tabellion()
        .args([
            "compare",
            dir.path().join("missing.docx").to_str().unwrap(),
            sample_path().to_str().unwrap(),
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn cli_compare_rejects_invalid_date_without_writing_output() {
    let dir = tempfile::tempdir().unwrap();
    let sample = sample_path();
    let out = dir.path().join("bad-date.docx");
    let output = tabellion()
        .args([
            "compare",
            sample.to_str().unwrap(),
            sample.to_str().unwrap(),
            out.to_str().unwrap(),
            "--author",
            "A & <B> \"C\"",
            "--date",
            "bad & <date> \"quoted\"",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "expected non-zero exit for invalid date, got {:?}",
        output.status
    );
    assert!(
        !out.exists(),
        "invalid date must not write schema-invalid output file"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid tracking date"),
        "expected clear date validation error, got: {stderr}"
    );
}
