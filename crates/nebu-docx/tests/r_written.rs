//! Documents written from R, and what Word makes of them.
//!
//! `corpus/r/build.R` writes each `corpus/r/NAME.docx` with the R package;
//! next to it, `NAME.word.json` is what Word reported when it opened the
//! file (`TABELLION_WRITTEN_DIR=corpus/r tools/word/written.sh`) and
//! `NAME.saved.docx` the file Word saved. The tests check, without Word,
//! that each document is valid against the schemas and saves unchanged as
//! the same bytes, that Word opened it without repair or conversion, and
//! that what Word reports equals what was written: the table style of each
//! table by the name Word shows, the text of every cell, every field's
//! result before and after Word updates the fields, each cross-reference's
//! result against its bookmark, the author and date of every tracked
//! change, and the number of equations.
//!
//! With `TABELLION_R_OUT` set to a directory, every `.docx` in it, such as
//! those the R tests write, is checked against the schemas as well.

mod support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use nebu_docx::{Document, Inline, StoryKind};
use serde_json::Value;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/r")
}

fn documents(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default();
    out.retain(|p| {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        name.ends_with(".docx") && !name.ends_with(".saved.docx")
    });
    out.sort();
    out
}

fn valid(path: &Path) -> Vec<String> {
    let bytes = std::fs::read(path).unwrap();
    let mut errors = support::xsd::validate_docx(&bytes);
    let doc = Document::from_bytes(bytes.clone()).unwrap();
    if doc.to_bytes().unwrap() != bytes {
        errors.push("saving it unchanged gives other bytes".into());
    }
    errors
        .into_iter()
        .map(|e| format!("{}: {e}", path.display()))
        .collect()
}

#[test]
fn documents_from_r_are_valid() {
    let mut paths = documents(&dir());
    assert!(paths.len() >= 5, "corpus/r holds the documents R writes");
    if let Ok(more) = std::env::var("TABELLION_R_OUT") {
        let more = documents(Path::new(&more));
        assert!(
            !more.is_empty(),
            "TABELLION_R_OUT names a directory of .docx files"
        );
        paths.extend(more);
    }
    let errors: Vec<String> = paths.iter().flat_map(|p| valid(p)).collect();
    assert!(errors.is_empty(), "\n{}", errors.join("\n"));
}

/// Text as Word gives it, with its control characters as the views write
/// them.
fn word_text(s: &str) -> String {
    s.replace(['\r', '\u{7}'], "")
        .replace('\u{b}', "\n")
        .trim()
        .to_string()
}

#[test]
fn word_reads_what_r_wrote() {
    let mut failures = Vec::new();
    for path in documents(&dir()) {
        let name = path.file_stem().unwrap().to_str().unwrap().to_string();
        let reading = dir().join(format!("{name}.word.json"));
        let r: Value = serde_json::from_str(
            &std::fs::read_to_string(&reading)
                .unwrap_or_else(|_| panic!("{} has Word's reading", reading.display())),
        )
        .unwrap();
        let mut fail = |what: String| failures.push(format!("{name}: {what}"));
        if r["opened"] != Value::Bool(true) || !r["error"].is_null() {
            fail(format!("Word did not open it: {}", r["error"]));
            continue;
        }
        if r["converted"] != Value::Bool(false) {
            fail("Word converted it".into());
        }
        let mut doc = Document::open(&path).unwrap();
        let v = doc.views().unwrap();
        // Tables: style by the name Word shows, and every cell's text.
        let tables: Vec<_> = v.tables().iter().filter(|t| t.parent.is_none()).collect();
        let word_tables = r["tables"].as_array().unwrap();
        if tables.len() != word_tables.len() {
            fail(format!(
                "{} tables in Word, {} written",
                word_tables.len(),
                tables.len()
            ));
        }
        for (t, w) in tables.iter().zip(word_tables) {
            let ours = t
                .style
                .as_deref()
                .and_then(|id| v.styles().get(id))
                .map(|s| s.display_name.clone());
            if ours.as_deref() != w["style"].as_str() {
                fail(format!(
                    "table style {:?} in Word, {ours:?} written",
                    w["style"]
                ));
            }
            for c in w["cells"].as_array().unwrap() {
                let row = c["row"].as_u64().unwrap() as usize - 1;
                let col = c["column"].as_u64().unwrap() as usize - 1;
                let ours = t
                    .cells
                    .iter()
                    .find(|x| x.row == row && x.column == col)
                    .map(|x| x.text.clone());
                let theirs = word_text(c["text"].as_str().unwrap_or(""));
                if ours.as_deref().map(str::trim) != Some(theirs.as_str()) {
                    fail(format!(
                        "cell {row},{col}: {theirs:?} in Word, {ours:?} written"
                    ));
                }
            }
        }
        // Fields: Word's update gives the results as written.
        let before = r["fields_before"].as_array().unwrap();
        let after = r["fields_after"].as_array().unwrap();
        for (b, a) in before.iter().zip(after) {
            let code = b["code"].as_str().unwrap_or("");
            if ["PAGE", "NUMPAGES", "DATE", "TOC", "PAGEREF"]
                .iter()
                .any(|p| code.starts_with(p))
            {
                continue;
            }
            if word_text(b["result"].as_str().unwrap_or(""))
                != word_text(a["result"].as_str().unwrap_or(""))
            {
                fail(format!(
                    "{code}: {} as written, {} after Word's update",
                    b["result"], a["result"]
                ));
            }
        }
        let main_fields: Vec<String> = before
            .iter()
            // Word lists a hyperlink element as a HYPERLINK field; the
            // views give it as a hyperlink.
            .filter(|f| {
                f["story"] == 1 && !f["code"].as_str().unwrap_or("").starts_with("HYPERLINK")
            })
            .map(|f| word_text(f["result"].as_str().unwrap_or("")))
            .collect();
        let ours: Vec<String> = v
            .fields()
            .iter()
            .filter(|f| f.location.story == StoryKind::Main && f.parent.is_none())
            .map(|f| f.result.trim().to_string())
            .collect();
        if main_fields != ours {
            fail(format!(
                "field results: Word {main_fields:?}, written {ours:?}"
            ));
        }
        for x in r["references"].as_array().unwrap() {
            if word_text(x["result"].as_str().unwrap_or(""))
                != word_text(x["target"].as_str().unwrap_or(""))
            {
                fail(format!(
                    "{}: shows {} but its bookmark holds {}",
                    x["code"], x["result"], x["target"]
                ));
            }
        }
        // Tracked changes: the same authors and dates.
        let theirs: BTreeSet<(String, String)> = r["revisions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| {
                (
                    x["author"].as_str().unwrap_or("").to_string(),
                    x["date"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        let ours: BTreeSet<(String, String)> = v
            .revisions()
            .iter()
            .map(|x| {
                (
                    x.author.clone(),
                    x.date
                        .as_deref()
                        .unwrap_or("")
                        .trim_end_matches('Z')
                        .to_string(),
                )
            })
            .collect();
        if theirs != ours {
            fail(format!("revisions: Word {theirs:?}, written {ours:?}"));
        }
        // Equations.
        let maths = v
            .paragraphs()
            .iter()
            .filter(|p| p.location.story == StoryKind::Main)
            .flat_map(|p| &p.content)
            .filter(|i| matches!(i, Inline::Math { .. }))
            .count();
        if r["equations"].as_u64() != Some(maths as u64) {
            fail(format!(
                "{} equations in Word, {maths} written",
                r["equations"]
            ));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
