//! Bidirectional conversion between Word (`.docx`) and Tabellion's content
//! model, Typst, and pandoc-compatible Markdown, including byte-for-byte
//! `#keep("<block-id>")` preservation for content controls and text boxes.

mod emit_md;
mod emit_typst;
mod extract;
mod markdown;
mod write;

use std::path::PathBuf;

use crate::pack::Pack;
use crate::view::Revisions;

pub use emit_md::to_markdown;
pub use emit_typst::to_typst;
pub use extract::extract_content;
pub use markdown::from_markdown;
pub use write::write_to_document;

/// Where embedded images are written when extracting from `.docx`.
#[derive(Debug, Clone)]
pub struct ImageExtract {
    /// Directory on disk where image files are saved (created lazily on first image).
    pub dir: PathBuf,
    /// Relative prefix placed in `Source::File` (e.g. `"report_media"`).
    /// When empty, filenames are relative directly to the output file's directory.
    pub rel_prefix: String,
}

/// Options for extracting a Word document into the content model.
#[derive(Debug, Clone, Default)]
pub struct ExtractOptions {
    /// Which revision view to extract (`Accepted`, `Rejected`, or `Current`).
    pub revisions: Revisions,
    /// Optional pack describing template styles and caption labels.
    pub pack: Option<Pack>,
    /// When `Some`, write embedded images to disk and reference them via
    /// `Source::File`; when `None`, embed bytes inline via `Source::Data`.
    pub extract_images: Option<ImageExtract>,
}
