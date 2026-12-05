//! Tests for `#keep("...")` in `tabellion-typst`.

use nebu_docx::content::Block;
use tabellion_typst::{Input, convert};

#[test]
fn keep_works_without_import() {
    let src = r##"
= Report

Before kept block.

#keep("p:1A2B3C4D")

#keep("t:3F2A11C0")

#keep("#5")

After kept blocks.
"##;
    let done = convert(&Input::text(src)).expect("compile typst with #keep");
    assert_eq!(done.content.blocks.len(), 6);
    assert_eq!(
        done.content.blocks[2],
        Block::Keep {
            id: "p:1A2B3C4D".into()
        }
    );
    assert_eq!(
        done.content.blocks[3],
        Block::Keep {
            id: "t:3F2A11C0".into()
        }
    );
    assert_eq!(done.content.blocks[4], Block::Keep { id: "#5".into() });
}

#[test]
fn keep_works_with_tabellion_package_import() {
    let src = r#"
#import "@local/tabellion:0.1.0": keep

#keep("p:0000CAFE")
"#;
    let done = convert(&Input::text(src)).expect("compile typst importing keep");
    assert_eq!(
        done.content.blocks,
        vec![Block::Keep {
            id: "p:0000CAFE".into()
        }]
    );
}

#[test]
fn keep_rejects_invalid_block_id() {
    let err = convert(&Input::text(r#"#keep("not-a-valid-id")"#))
        .expect_err("invalid block id must error");
    assert!(
        err.to_string().contains("invalid keep block id"),
        "err: {err}"
    );
}

#[test]
fn keep_rejected_in_inline_heading_context() {
    let err = convert(&Input::text(r#"= Heading #keep("p:00000001")"#))
        .expect_err("keep inside heading must error");
    assert!(err.to_string().contains("keep"), "err: {err}");
}
