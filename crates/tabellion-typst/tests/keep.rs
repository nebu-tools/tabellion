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

#[test]
fn styled_block_restores_paragraph_and_table_styles() {
    let src = r#"
#styled("Title", kind: "title")[Annual Report]

#styled("Custom Table")[
#table(columns: 2, [A], [B])
]
"#;
    let done = convert(&Input::text(src)).expect("compile typst with #styled");
    assert_eq!(done.content.blocks.len(), 2);
    match &done.content.blocks[0] {
        Block::Paragraph { style, content, .. } => {
            assert_eq!(style.as_deref(), Some("Title"));
            assert_eq!(
                content,
                &vec![nebu_docx::content::Inline::text("Annual Report")]
            );
        }
        other => panic!("expected styled paragraph, got {other:?}"),
    }
    match &done.content.blocks[1] {
        Block::Table(t) => {
            assert_eq!(t.style.as_deref(), Some("Custom Table"));
        }
        other => panic!("expected styled table, got {other:?}"),
    }
}

#[test]
fn raw_with_backtick_and_escaped_prefixes_and_cube_root_compile() {
    let src = r#"
#raw("abc`def")

\= heading

\- item

1\. item

$ root(3, x) $
"#;
    let done = convert(&Input::text(src)).expect("compile typst edge cases");
    assert_eq!(done.content.blocks.len(), 5);
    assert!(matches!(
        &done.content.blocks[0],
        Block::Paragraph { content, .. }
            if matches!(
                content.as_slice(),
                [nebu_docx::content::Inline::Text { text, marks }] if text == "abc`def" && marks.code
            )
    ));
    assert!(matches!(
        &done.content.blocks[1],
        Block::Paragraph { content, .. }
            if content == &[nebu_docx::content::Inline::text("= heading")]
    ));
    assert!(matches!(
        &done.content.blocks[2],
        Block::Paragraph { content, .. }
            if content == &[nebu_docx::content::Inline::text("- item")]
    ));
    assert!(matches!(
        &done.content.blocks[3],
        Block::Paragraph { content, .. }
            if content == &[nebu_docx::content::Inline::text("1. item")]
    ));
    assert!(matches!(
        &done.content.blocks[4],
        Block::Equation { math, .. } if math.omml.contains("<m:deg>") && math.omml.contains("3")
    ));
}
