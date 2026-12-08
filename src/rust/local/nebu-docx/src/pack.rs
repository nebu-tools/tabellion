//! Pack definitions: TOML files describing a Word template's styles, kinds,
//! captions, fields, numbers, checks, reusable Typst blocks, protection rules,
//! and default tracking author.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::view::locate::Place as LocatePlace;
use crate::view::{Block, BlockKind, Locator, StoryKind, Style, StyleKind, Styles, Views};
use crate::writer::{Captions, Role, Roles};
use crate::{Document, Error};

/// A parsed and validated template pack.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pack {
    /// Pack metadata (`[pack]`).
    pub pack: PackMeta,
    /// Templates described by this pack (`[[template]]`).
    #[serde(default, rename = "template")]
    pub templates: Vec<TemplateSpec>,
    /// Style roles (`[styles]`).
    #[serde(default)]
    pub styles: PackStyles,
    /// Extra block kinds (`[[kind]]`).
    #[serde(default, rename = "kind")]
    pub kinds: Vec<KindSpec>,
    /// Caption labels and placement (`[captions]`).
    #[serde(default)]
    pub captions: PackCaptions,
    /// Cover, header, and footer placeholder fields (`[fields]`).
    #[serde(default)]
    pub fields: BTreeMap<String, FieldSpec>,
    /// Number formatting conventions (`[numbers]`).
    #[serde(default)]
    pub numbers: PackNumbers,
    /// Post-build checks for unfilled placeholders and example text (`[checks]`).
    #[serde(default)]
    pub checks: PackChecks,
    /// Reusable parameterized Typst text blocks (`[blocks]`).
    #[serde(default)]
    pub blocks: Option<PackBlocks>,
    /// Extra protected content-control tag prefixes (`[protect]`).
    #[serde(default)]
    pub protect: PackProtect,
    /// Default tracked-change author (`[tracking]`).
    #[serde(default)]
    pub tracking: PackTracking,
    /// Directory the pack file was loaded from, for resolving relative paths.
    #[serde(skip)]
    pub base_dir: Option<PathBuf>,
}

/// `[pack]` metadata.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackMeta {
    /// Short name of the pack.
    pub name: String,
    /// Version string.
    pub version: String,
    /// BCP-47 language tag (for example `"en-GB"`).
    #[serde(default = "default_language")]
    pub language: String,
}

fn default_language() -> String {
    "en".to_string()
}

/// One `[[template]]` entry.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateSpec {
    /// Identifier for this template within the pack.
    pub id: String,
    /// File name or relative path of the template.
    pub file: String,
    /// Optional SHA-256 hex digest pinning the exact template file.
    #[serde(default)]
    pub sha256: Option<String>,
}

/// A reference to a style by name/id/localised name or regex pattern.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum StyleRef {
    /// Exact style id, stored name, or localised built-in name.
    Name(String),
    /// Regular expression matching style id or name.
    Pattern {
        /// Regex pattern.
        #[serde(rename = "match")]
        pattern: String,
    },
}

impl StyleRef {
    /// Validates any regex pattern in this style reference.
    pub fn validate(&self, role: &str) -> Result<(), Error> {
        match self {
            StyleRef::Name(s) => {
                if s.trim().is_empty() {
                    return Err(Error::Invalid(format!(
                        "pack style role {role:?} cannot be empty"
                    )));
                }
                Ok(())
            }
            StyleRef::Pattern { pattern } => {
                Regex::new(pattern).map_err(|e| {
                    Error::Invalid(format!(
                        "pack style role {role:?} has invalid pattern {pattern:?}: {e}"
                    ))
                })?;
                Ok(())
            }
        }
    }

    /// Resolves this style reference against `styles` for the given `kind`.
    pub fn resolve<'a>(
        &self,
        styles: &'a Styles,
        kind: StyleKind,
    ) -> Result<Option<&'a Style>, Error> {
        match self {
            StyleRef::Name(name) => {
                if let Some(s) = styles.find_of(kind, name) {
                    return Ok(Some(s));
                }
                if let Some(canonical) = localized_builtin_alias(name) {
                    return Ok(styles.find_of(kind, &canonical));
                }
                Ok(None)
            }
            StyleRef::Pattern { pattern } => {
                let re = Regex::new(pattern).map_err(|e| {
                    Error::Invalid(format!("invalid style pattern {pattern:?}: {e}"))
                })?;
                Ok(styles
                    .iter()
                    .find(|s| s.kind == kind && (re.is_match(&s.id) || re.is_match(&s.name))))
            }
        }
    }

    /// Returns `true` if `style_name` or `style_id` matches this reference.
    pub fn matches_name(
        &self,
        styles: &Styles,
        kind: StyleKind,
        name: &str,
    ) -> Result<bool, Error> {
        match self {
            StyleRef::Name(target) => {
                if let Some(found) = styles.find_of(kind, target) {
                    Ok(
                        found.name.eq_ignore_ascii_case(name)
                            || found.id.eq_ignore_ascii_case(name),
                    )
                } else {
                    Ok(target.eq_ignore_ascii_case(name))
                }
            }
            StyleRef::Pattern { pattern } => {
                let re = Regex::new(pattern).map_err(|e| {
                    Error::Invalid(format!("invalid style pattern {pattern:?}: {e}"))
                })?;
                Ok(re.is_match(name))
            }
        }
    }
}

fn localized_builtin_alias(name: &str) -> Option<String> {
    let low = name.trim().to_lowercase();
    for prefix in ["überschrift ", "titre ", "título "] {
        if let Some(rest) = low.strip_prefix(prefix)
            && let Ok(n) = rest.trim().parse::<u8>()
            && (1..=9).contains(&n)
        {
            return Some(format!("heading {n}"));
        }
    }
    match low.as_str() {
        "standard" => Some("Normal".into()),
        "textkörper" | "corps de texte" => Some("Body Text".into()),
        "beschriftung" | "légende" => Some("caption".into()),
        "fußnotentext" | "note de bas de page" => Some("footnote text".into()),
        "fußnotenzeichen" | "appel note de bas de p." => Some("footnote reference".into()),
        "tabellengitternetz" | "grille du tableau" => Some("Table Grid".into()),
        _ => None,
    }
}

/// A list style role: either a plain style reference or a paragraph + numbering
/// style pair.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum ListStyleRef {
    /// Separate paragraph style and numbering style.
    Pair {
        /// Paragraph style for list items.
        paragraph: StyleRef,
        /// Numbering style attached to the list.
        numbering: String,
    },
    /// Single paragraph style.
    Style(StyleRef),
}

impl ListStyleRef {
    fn validate(&self, role: &str) -> Result<(), Error> {
        match self {
            ListStyleRef::Style(s) => s.validate(role),
            ListStyleRef::Pair {
                paragraph,
                numbering,
            } => {
                paragraph.validate(role)?;
                if numbering.trim().is_empty() {
                    return Err(Error::Invalid(format!(
                        "pack style role {role:?} numbering style cannot be empty"
                    )));
                }
                Ok(())
            }
        }
    }

    fn paragraph_ref(&self) -> &StyleRef {
        match self {
            ListStyleRef::Style(s) => s,
            ListStyleRef::Pair { paragraph, .. } => paragraph,
        }
    }

    /// Returns the explicit numbering style name, if configured.
    pub fn numbering_style(&self) -> Option<&str> {
        match self {
            ListStyleRef::Style(_) => None,
            ListStyleRef::Pair { numbering, .. } => Some(numbering.as_str()),
        }
    }
}

/// `[styles]` role mappings.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackStyles {
    /// Body text paragraph style.
    #[serde(default)]
    pub body: Option<StyleRef>,
    /// Headings by level (`"1"` .. `"9"`).
    #[serde(default)]
    pub headings: BTreeMap<String, StyleRef>,
    /// Caption paragraph style.
    #[serde(default)]
    pub caption: Option<StyleRef>,
    /// Figure paragraph style.
    #[serde(default)]
    pub figure: Option<StyleRef>,
    /// Bulleted list style role.
    #[serde(default)]
    pub list_bullet: Option<ListStyleRef>,
    /// Numbered list style role.
    #[serde(default)]
    pub list_number: Option<ListStyleRef>,
    /// Footnote text style.
    #[serde(default)]
    pub footnotes: Option<StyleRef>,
    /// Footnote reference character style.
    #[serde(default)]
    pub footnote_reference: Option<StyleRef>,
    /// Table cell text style.
    #[serde(default)]
    pub table_text: Option<StyleRef>,
    /// Default table style.
    #[serde(default)]
    pub default_table_style: Option<StyleRef>,
    /// Hyperlink character style.
    #[serde(default)]
    pub hyperlink: Option<StyleRef>,
    /// Inline code character style.
    #[serde(default)]
    pub code: Option<StyleRef>,
    /// Table of contents levels (`"1"` .. `"9"`).
    #[serde(default)]
    pub toc: BTreeMap<String, StyleRef>,
}

/// Extra block kind defined in `[[kind]]`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KindSpec {
    /// Kind name.
    pub name: String,
    /// Match blocks by style.
    #[serde(default)]
    pub style: Option<StyleRef>,
    /// Match blocks by text regex pattern.
    #[serde(default)]
    pub pattern: Option<String>,
    /// An edit may not replace or remove matching blocks without `allow_protected`.
    #[serde(default)]
    pub protect: bool,
    /// A build stops if no block in the document matches this kind.
    #[serde(default)]
    pub required: bool,
    /// Marks matching blocks as placeholders to fill.
    #[serde(default)]
    pub fill: bool,
    /// Counts as a heading without a numbered level.
    #[serde(default)]
    pub heading: bool,
}

impl KindSpec {
    /// Returns `true` if `block` matches this kind's style and/or pattern rules.
    pub fn matches(&self, block: &Block, styles: &Styles) -> Result<bool, Error> {
        if let Some(style_ref) = &self.style {
            let Some(block_style) = block.style.as_deref() else {
                return Ok(false);
            };
            if !style_ref.matches_name(styles, StyleKind::Paragraph, block_style)?
                && !style_ref.matches_name(styles, StyleKind::Table, block_style)?
            {
                return Ok(false);
            }
        }
        if let Some(pat) = &self.pattern {
            let re = Regex::new(pat).map_err(|e| {
                Error::Invalid(format!(
                    "pack kind {:?} has invalid pattern {pat:?}: {e}",
                    self.name
                ))
            })?;
            if !re.is_match(&block.text) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Where captions stand relative to their target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptionPosition {
    /// Above the table or figure.
    Above,
    /// Below the table or figure.
    Below,
}

/// `[captions]` configuration.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackCaptions {
    /// Figure caption label word (default `"Figure"`).
    #[serde(default)]
    pub figure: Option<String>,
    /// Table caption label word (default `"Table"`).
    #[serde(default)]
    pub table: Option<String>,
    /// Equation caption label word (default `"Equation"`).
    #[serde(default)]
    pub equation: Option<String>,
    /// Separator between number and caption text (default `": "`).
    #[serde(default)]
    pub separator: Option<String>,
    /// Default caption position (`"above"` or `"below"`).
    #[serde(default)]
    pub position: Option<CaptionPosition>,
    /// Table caption position override.
    #[serde(default)]
    pub table_position: Option<CaptionPosition>,
    /// Figure caption position override.
    #[serde(default)]
    pub figure_position: Option<CaptionPosition>,
    /// Rule naming which existing table to copy when the template has a model table.
    #[serde(default)]
    pub model_table: Option<String>,
    /// Whether a missing figure caption style may be derived from the table one.
    #[serde(default)]
    pub derive_figure_caption_from_table: bool,
}

/// Story parts searched for a pack field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldPart {
    /// Paragraphs before the first heading (cover page).
    Cover,
    /// All body paragraphs (including tables and text boxes).
    Body,
    /// Section headers.
    Headers,
    /// Section footers.
    Footers,
}

/// One `[fields.<key>]` entry.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FieldSpec {
    /// Literal placeholder text in the template (for example `"{{author}}"`).
    #[serde(default)]
    pub placeholder: Option<String>,
    /// Regex pattern matching the placeholder text in the template.
    #[serde(default)]
    pub pattern: Option<String>,
    /// Parts of the document to search. Defaults to body, headers, and footers.
    #[serde(default = "default_field_parts")]
    pub parts: Vec<FieldPart>,
}

fn default_field_parts() -> Vec<FieldPart> {
    vec![FieldPart::Body, FieldPart::Headers, FieldPart::Footers]
}

/// `[numbers]` formatting conventions.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackNumbers {
    /// Decimal mark (default `"."`).
    #[serde(default = "default_decimal")]
    pub decimal: String,
    /// Thousands separator (default `""`).
    #[serde(default)]
    pub thousands: String,
    /// Text for missing values (default `"—"`).
    #[serde(default = "default_missing")]
    pub missing: String,
    /// Template for intervals, using `{low}` and `{high}` (default `"{low}–{high}"`).
    #[serde(default = "default_interval")]
    pub interval: String,
    /// Text for small p-values below threshold (default `"< 0.001"`).
    #[serde(default = "default_small_p")]
    pub small_p: String,
    /// Default decimal digits (default `2`).
    #[serde(default = "default_digits")]
    pub digits: usize,
}

fn default_decimal() -> String {
    ".".to_string()
}

fn default_missing() -> String {
    "\u{2014}".to_string()
}

fn default_interval() -> String {
    "{low}\u{2013}{high}".to_string()
}

fn default_small_p() -> String {
    "< 0.001".to_string()
}

fn default_digits() -> usize {
    2
}

impl Default for PackNumbers {
    fn default() -> Self {
        Self {
            decimal: default_decimal(),
            thousands: String::new(),
            missing: default_missing(),
            interval: default_interval(),
            small_p: default_small_p(),
            digits: default_digits(),
        }
    }
}

impl PackNumbers {
    /// Formats a finite floating-point number with the pack's decimal and
    /// thousands marks; non-finite values use `missing`.
    pub fn format_number(&self, value: f64, digits: Option<usize>) -> String {
        if !value.is_finite() {
            return self.missing.clone();
        }
        let d = digits.unwrap_or(self.digits);
        let raw = format!("{value:.d$}");
        let (sign, rest) = match raw.strip_prefix('-') {
            Some(r) => ("-", r),
            None => ("", raw.as_str()),
        };
        let (int_part, frac_part) = match rest.split_once('.') {
            Some((i, f)) => (i, Some(f)),
            None => (rest, None),
        };
        let grouped = if self.thousands.is_empty() || int_part.len() <= 3 {
            int_part.to_string()
        } else {
            let mut out = String::with_capacity(int_part.len() + int_part.len() / 3);
            for (idx, ch) in int_part.chars().rev().enumerate() {
                if idx > 0 && idx % 3 == 0 {
                    out.push_str(&self.thousands);
                }
                out.push(ch);
            }
            out.chars().rev().collect()
        };
        match frac_part {
            Some(f) => format!("{sign}{grouped}{}{f}", self.decimal),
            None => format!("{sign}{grouped}"),
        }
    }

    /// Formats an interval using `interval` (`{low}` and `{high}`).
    pub fn format_interval(&self, low: f64, high: f64, digits: Option<usize>) -> String {
        let lo = self.format_number(low, digits);
        let hi = self.format_number(high, digits);
        self.interval.replace("{low}", &lo).replace("{high}", &hi)
    }

    /// Formats a p-value, returning `small_p` when `< 0.001`.
    pub fn format_p_value(&self, p: f64) -> String {
        if !p.is_finite() {
            return self.missing.clone();
        }
        if p < 0.001 {
            self.small_p.clone()
        } else {
            self.format_number(p, Some(3))
        }
    }
}

/// `[checks]` post-build patterns.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackChecks {
    /// Regex patterns matching unfilled placeholders.
    #[serde(default)]
    pub placeholders: Vec<String>,
    /// Regex patterns matching template example text that should be replaced.
    #[serde(default)]
    pub example_text: Vec<String>,
}

/// One finding reported by [`Pack::run_checks`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckFinding {
    /// `"placeholder"` or `"example_text"`.
    pub kind: &'static str,
    /// The pattern that matched.
    pub pattern: String,
    /// Where in the document it matched.
    pub location: String,
    /// The matched substring.
    pub matched: String,
}

/// `[blocks]` reusable Typst blocks file.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackBlocks {
    /// Relative path to a Typst file of reusable parameterized text blocks.
    pub file: String,
}

/// `[protect]` extra protected content-control tag prefixes.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackProtect {
    /// Tag prefixes protected in addition to `siglum:cite:` and `siglum:bibliography`.
    #[serde(default, alias = "tags")]
    pub prefixes: Vec<String>,
}

/// `[tracking]` default revision author.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackTracking {
    /// Default author name for tracked changes.
    #[serde(default)]
    pub author: Option<String>,
}

impl Pack {
    /// Loads and validates a pack from a TOML file on disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Pack, Error> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|source| Error::Io {
            action: "read",
            path: path.to_path_buf(),
            source,
        })?;
        let mut pack = Pack::from_str_toml(&text)?;
        pack.base_dir = path.parent().map(|p| {
            if p.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                p.to_path_buf()
            }
        });
        // Verify symlink confinement for [blocks].file immediately on load.
        let _ = pack.blocks_file()?;
        Ok(pack)
    }

    /// Parses and validates a pack from a TOML string.
    pub fn from_str_toml(text: &str) -> Result<Pack, Error> {
        let pack: Pack =
            toml::from_str(text).map_err(|e| Error::Invalid(format!("invalid pack TOML: {e}")))?;
        pack.validate()?;
        Ok(pack)
    }

    /// Validates pack invariants (non-empty names, valid SHA-256 hex, valid
    /// regexes, valid heading/TOC levels, safe relative paths).
    pub fn validate(&self) -> Result<(), Error> {
        if self.pack.name.trim().is_empty() {
            return Err(Error::Invalid("pack.name cannot be empty".into()));
        }
        if self.pack.version.trim().is_empty() {
            return Err(Error::Invalid("pack.version cannot be empty".into()));
        }
        let mut seen_ids = std::collections::HashSet::new();
        for t in &self.templates {
            if t.id.trim().is_empty() {
                return Err(Error::Invalid("template.id cannot be empty".into()));
            }
            if !seen_ids.insert(t.id.clone()) {
                return Err(Error::Invalid(format!(
                    "duplicate template id {:?} in pack",
                    t.id
                )));
            }
            if t.file.trim().is_empty() {
                return Err(Error::Invalid(format!(
                    "template {:?} file cannot be empty",
                    t.id
                )));
            }
            if let Some(hash) = &t.sha256
                && (hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err(Error::Invalid(format!(
                    "template {:?} sha256 {:?} must be 64 hexadecimal characters",
                    t.id, hash
                )));
            }
        }
        if let Some(s) = &self.styles.body {
            s.validate("body")?;
        }
        for (lvl, s) in &self.styles.headings {
            let n: u8 = lvl.parse().map_err(|_| {
                Error::Invalid(format!(
                    "pack styles.headings level {lvl:?} must be an integer 1..=9"
                ))
            })?;
            if !(1..=9).contains(&n) {
                return Err(Error::Invalid(format!(
                    "pack styles.headings level {n} must be between 1 and 9"
                )));
            }
            s.validate(&format!("headings.{lvl}"))?;
        }
        for (lvl, s) in &self.styles.toc {
            let n: u8 = lvl.parse().map_err(|_| {
                Error::Invalid(format!(
                    "pack styles.toc level {lvl:?} must be an integer 1..=9"
                ))
            })?;
            if !(1..=9).contains(&n) {
                return Err(Error::Invalid(format!(
                    "pack styles.toc level {n} must be between 1 and 9"
                )));
            }
            s.validate(&format!("toc.{lvl}"))?;
        }
        if let Some(s) = &self.styles.caption {
            s.validate("caption")?;
        }
        if let Some(s) = &self.styles.figure {
            s.validate("figure")?;
        }
        if let Some(s) = &self.styles.list_bullet {
            s.validate("list_bullet")?;
        }
        if let Some(s) = &self.styles.list_number {
            s.validate("list_number")?;
        }
        if let Some(s) = &self.styles.footnotes {
            s.validate("footnotes")?;
        }
        if let Some(s) = &self.styles.footnote_reference {
            s.validate("footnote_reference")?;
        }
        if let Some(s) = &self.styles.table_text {
            s.validate("table_text")?;
        }
        if let Some(s) = &self.styles.default_table_style {
            s.validate("default_table_style")?;
        }
        if let Some(s) = &self.styles.hyperlink {
            s.validate("hyperlink")?;
        }
        if let Some(s) = &self.styles.code {
            s.validate("code")?;
        }
        for kind in &self.kinds {
            if kind.name.trim().is_empty() {
                return Err(Error::Invalid("pack kind name cannot be empty".into()));
            }
            if kind.style.is_none() && kind.pattern.is_none() {
                return Err(Error::Invalid(format!(
                    "pack kind {:?} must specify style, pattern, or both",
                    kind.name
                )));
            }
            if let Some(s) = &kind.style {
                s.validate(&format!("kind.{}", kind.name))?;
            }
            if let Some(p) = &kind.pattern {
                Regex::new(p).map_err(|e| {
                    Error::Invalid(format!(
                        "pack kind {:?} has invalid pattern {p:?}: {e}",
                        kind.name
                    ))
                })?;
            }
        }
        for (key, field) in &self.fields {
            if field.placeholder.is_none() && field.pattern.is_none() {
                return Err(Error::Invalid(format!(
                    "pack field {key:?} must specify placeholder or pattern"
                )));
            }
            if let Some(p) = &field.pattern {
                Regex::new(p).map_err(|e| {
                    Error::Invalid(format!("pack field {key:?} has invalid pattern {p:?}: {e}"))
                })?;
            }
        }
        for p in &self.checks.placeholders {
            Regex::new(p).map_err(|e| {
                Error::Invalid(format!(
                    "pack checks.placeholders has invalid pattern {p:?}: {e}"
                ))
            })?;
        }
        for p in &self.checks.example_text {
            Regex::new(p).map_err(|e| {
                Error::Invalid(format!(
                    "pack checks.example_text has invalid pattern {p:?}: {e}"
                ))
            })?;
        }
        if let Some(blocks) = &self.blocks {
            if blocks.file.trim().is_empty() {
                return Err(Error::Invalid("pack blocks.file cannot be empty".into()));
            }
            let p = Path::new(&blocks.file);
            if p.is_absolute()
                || p.components().any(|c| {
                    matches!(
                        c,
                        Component::ParentDir | Component::RootDir | Component::Prefix(_)
                    )
                })
            {
                return Err(Error::Invalid(format!(
                    "pack blocks.file {:?} must stay within the pack directory",
                    blocks.file
                )));
            }
        }
        Ok(())
    }

    /// Verifies the document's SHA-256 against any matching `[[template]]`
    /// entry with a pinned `sha256`.
    ///
    /// Matches by file basename when `input_path` is given, or against the
    /// sole template entry when the pack defines exactly one template.
    pub fn verify_template(&self, doc: &Document, input_path: Option<&Path>) -> Result<(), Error> {
        let base_name = input_path
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str());
        let matched = base_name.and_then(|name| {
            self.templates.iter().find(|t| {
                Path::new(&t.file)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|tf| tf.eq_ignore_ascii_case(name))
            })
        });
        let spec = matched.or_else(|| {
            if self.templates.len() == 1 {
                self.templates.first()
            } else {
                None
            }
        });
        if let Some(spec) = spec
            && let Some(expected) = &spec.sha256
        {
            let actual = doc.sha256();
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(Error::Invalid(format!(
                    "template {:?} SHA-256 mismatch: expected {expected}, got {actual}",
                    spec.id
                )));
            }
        }
        Ok(())
    }

    /// Resolves the pack's `[styles]` into writer [`Roles`] against `styles`.
    pub fn resolve_roles(&self, styles: &Styles) -> Result<Roles, Error> {
        let mut roles = Roles::detect(styles);
        let entries: Vec<(Role, StyleKind, &StyleRef, &str)> = {
            let mut v = Vec::new();
            if let Some(s) = &self.styles.body {
                v.push((Role::Body, StyleKind::Paragraph, s, "body"));
            }
            for (lvl, s) in &self.styles.headings {
                if let Ok(n) = lvl.parse::<u8>() {
                    v.push((Role::Heading(n), StyleKind::Paragraph, s, "headings"));
                }
            }
            if let Some(s) = &self.styles.caption {
                v.push((Role::Caption, StyleKind::Paragraph, s, "caption"));
            }
            if let Some(s) = &self.styles.figure {
                v.push((Role::Figure, StyleKind::Paragraph, s, "figure"));
            }
            if let Some(s) = &self.styles.list_bullet {
                v.push((
                    Role::ListBullet,
                    StyleKind::Paragraph,
                    s.paragraph_ref(),
                    "list_bullet",
                ));
            }
            if let Some(s) = &self.styles.list_number {
                v.push((
                    Role::ListNumber,
                    StyleKind::Paragraph,
                    s.paragraph_ref(),
                    "list_number",
                ));
            }
            if let Some(s) = &self.styles.footnotes {
                v.push((Role::FootnoteText, StyleKind::Paragraph, s, "footnotes"));
            }
            if let Some(s) = &self.styles.footnote_reference {
                v.push((
                    Role::FootnoteReference,
                    StyleKind::Character,
                    s,
                    "footnote_reference",
                ));
            }
            if let Some(s) = &self.styles.table_text {
                v.push((Role::TableText, StyleKind::Paragraph, s, "table_text"));
            }
            if let Some(s) = &self.styles.default_table_style {
                v.push((Role::Table, StyleKind::Table, s, "default_table_style"));
            }
            if let Some(s) = &self.styles.hyperlink {
                v.push((Role::Hyperlink, StyleKind::Character, s, "hyperlink"));
            }
            if let Some(s) = &self.styles.code {
                v.push((Role::Code, StyleKind::Character, s, "code"));
            }
            v
        };
        for (role, kind, style_ref, label) in entries {
            let found = style_ref.resolve(styles, kind)?;
            let Some(style) = found else {
                return Err(Error::Invalid(format!(
                    "pack style role {label:?} ({style_ref:?}) matched no style in the document"
                )));
            };
            roles.set(role, &style.name);
        }
        // Validate any configured numbering styles for list roles.
        for (label, list_ref) in [
            ("list_bullet", &self.styles.list_bullet),
            ("list_number", &self.styles.list_number),
        ] {
            if let Some(lref) = list_ref
                && let Some(num_name) = lref.numbering_style()
                && styles.find_of(StyleKind::Numbering, num_name).is_none()
            {
                return Err(Error::Invalid(format!(
                    "pack style role {label:?} numbering style {num_name:?} matched no numbering style in the document"
                )));
            }
        }
        Ok(roles)
    }

    /// Returns the writer [`Captions`] configured by this pack.
    pub fn captions(&self) -> Captions {
        let defaults = Captions::default();
        Captions {
            figure: self.captions.figure.clone().unwrap_or(defaults.figure),
            table: self.captions.table.clone().unwrap_or(defaults.table),
            equation: self.captions.equation.clone().unwrap_or(defaults.equation),
            separator: self
                .captions
                .separator
                .clone()
                .unwrap_or(defaults.separator),
        }
    }

    /// Verifies that every `[[kind]]` with `required = true` matches at least
    /// one block in `doc`.
    pub fn check_required_kinds(&self, doc: &mut Document) -> Result<(), Error> {
        let required: Vec<&KindSpec> = self.kinds.iter().filter(|k| k.required).collect();
        if required.is_empty() {
            return Ok(());
        }
        let views = doc.views()?;
        let styles = views.styles();
        let blocks = views.blocks();
        for kind in required {
            let mut found = false;
            for block in blocks {
                if kind.matches(block, styles)? {
                    found = true;
                    break;
                }
            }
            if !found {
                return Err(Error::Invalid(format!(
                    "required pack kind {:?} is missing from the document",
                    kind.name
                )));
            }
        }
        Ok(())
    }

    /// Returns the name of the first `[[kind]]` with `protect = true` matching
    /// `block`, if any.
    pub fn protected_kind_for(
        &self,
        block: &Block,
        styles: &Styles,
    ) -> Result<Option<String>, Error> {
        for kind in &self.kinds {
            if kind.protect && kind.matches(block, styles)? {
                return Ok(Some(kind.name.clone()));
            }
        }
        Ok(None)
    }

    /// Returns `true` if `block` matches any `[[kind]]` with `heading = true`.
    pub fn is_heading_kind(&self, block: &Block, styles: &Styles) -> Result<bool, Error> {
        for kind in &self.kinds {
            if kind.heading && kind.matches(block, styles)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Returns the name of the first `[[kind]]` with `fill = true` matching
    /// `block`, if any.
    pub fn fill_kind_for(&self, block: &Block, styles: &Styles) -> Result<Option<String>, Error> {
        for kind in &self.kinds {
            if kind.fill && kind.matches(block, styles)? {
                return Ok(Some(kind.name.clone()));
            }
        }
        Ok(None)
    }

    /// Locates a block in `views`, honoring pack `[[kind]]` flags:
    /// - `heading = true` kinds participate in `heading:` locators.
    /// - `fill = true` kinds participate in `placeholder:` slot locators.
    pub fn locate<'a>(&self, views: &'a Views, locator: &Locator) -> Result<&'a Block, Error> {
        let blocks = views.blocks();
        let styles = views.styles();
        let mut found: Vec<usize> = match &locator.0 {
            LocatePlace::Heading(text) => {
                let mut matches = Vec::new();
                for (i, b) in blocks.iter().enumerate() {
                    if b.text.trim() == text
                        && (b.level.is_some() || self.is_heading_kind(b, styles)?)
                    {
                        matches.push(i);
                    }
                }
                matches
            }
            LocatePlace::Placeholder(name) => {
                let mark = format!("{{{{{name}}}}}");
                let mut matches = Vec::new();
                for (i, b) in blocks.iter().enumerate() {
                    let standard = b.kind == BlockKind::Paragraph && b.text.contains(&mark);
                    let custom_fill = !standard
                        && self.fill_kind_for(b, styles)?.is_some()
                        && fill_slot_matches(&b.text, name, &mark);
                    if standard || custom_fill {
                        matches.push(i);
                    }
                }
                matches
            }
            _ => return views.locate(locator),
        };
        found.sort_unstable();
        found.dedup();
        match found.as_slice() {
            [one] => Ok(&blocks[*one]),
            [] => Err(Error::Invalid(format!("no block matches {locator}"))),
            many => {
                let ids: Vec<String> = many
                    .iter()
                    .take(10)
                    .map(|&i| blocks[i].id.to_string())
                    .collect();
                let more = if many.len() > 10 { ", …" } else { "" };
                Err(Error::Invalid(format!(
                    "{} blocks match {locator}: {}{more}",
                    many.len(),
                    ids.join(", ")
                )))
            }
        }
    }

    /// Runs the pack's `[checks]` (`placeholders` and `example_text`) across
    /// all visible stories except comments, plus any unfilled `[[kind]]` blocks
    /// marked `fill = true`.
    pub fn run_checks(&self, doc: &mut Document) -> Result<Vec<CheckFinding>, Error> {
        let placeholder_res: Vec<(&String, Regex)> = self
            .checks
            .placeholders
            .iter()
            .map(|p| {
                Regex::new(p)
                    .map(|re| (p, re))
                    .map_err(|e| Error::Invalid(format!("invalid check pattern {p:?}: {e}")))
            })
            .collect::<Result<_, _>>()?;
        let example_res: Vec<(&String, Regex)> = self
            .checks
            .example_text
            .iter()
            .map(|p| {
                Regex::new(p)
                    .map(|re| (p, re))
                    .map_err(|e| Error::Invalid(format!("invalid check pattern {p:?}: {e}")))
            })
            .collect::<Result<_, _>>()?;
        let has_fill_kinds = self.kinds.iter().any(|k| k.fill);
        if placeholder_res.is_empty() && example_res.is_empty() && !has_fill_kinds {
            return Ok(Vec::new());
        }
        let views = doc.views()?;
        let mut findings = Vec::new();
        for para in views.paragraphs() {
            if para.location.story == StoryKind::Comment {
                continue;
            }
            let loc = match (para.location.story, para.location.block) {
                (StoryKind::Main, Some(b)) => b.to_string(),
                (StoryKind::Main, None) => format!("#{}", para.index),
                (StoryKind::Header, _) => format!("header {}", para.index),
                (StoryKind::Footer, _) => format!("footer {}", para.index),
                (StoryKind::Footnote, _) => format!("footnote {}", para.index),
                (StoryKind::Endnote, _) => format!("endnote {}", para.index),
                (StoryKind::TextBox, _) => format!("text box {}", para.index),
                (StoryKind::Comment, _) => continue,
            };
            for (pat, re) in &placeholder_res {
                for m in re.find_iter(&para.text) {
                    findings.push(CheckFinding {
                        kind: "placeholder",
                        pattern: (*pat).clone(),
                        location: loc.clone(),
                        matched: m.as_str().to_string(),
                    });
                }
            }
            for (pat, re) in &example_res {
                for m in re.find_iter(&para.text) {
                    findings.push(CheckFinding {
                        kind: "example_text",
                        pattern: (*pat).clone(),
                        location: loc.clone(),
                        matched: m.as_str().to_string(),
                    });
                }
            }
        }
        if has_fill_kinds {
            let styles = views.styles();
            for block in views.blocks() {
                if let Some(kind_name) = self.fill_kind_for(block, styles)? {
                    findings.push(CheckFinding {
                        kind: "fill",
                        pattern: kind_name,
                        location: block.id.to_string(),
                        matched: block.text.trim().to_string(),
                    });
                }
            }
        }
        Ok(findings)
    }

    /// Resolves the path to the `[blocks]` Typst file, if configured,
    /// confined to `base_dir` (refusing symlinks or paths that escape the pack
    /// directory).
    pub fn blocks_file(&self) -> Result<Option<PathBuf>, Error> {
        let Some(blocks) = &self.blocks else {
            return Ok(None);
        };
        let Some(base) = &self.base_dir else {
            return Err(Error::Invalid(
                "cannot resolve pack blocks.file without a pack directory".into(),
            ));
        };
        let root = std::fs::canonicalize(base).map_err(|source| Error::Io {
            action: "resolve",
            path: base.clone(),
            source,
        })?;
        // Walk each path component to catch symlinks (including intermediate
        // directory symlinks or dangling symlinks) escaping the pack directory.
        let mut cur = base.clone();
        for comp in Path::new(&blocks.file).components() {
            match comp {
                Component::Normal(seg) => {
                    cur.push(seg);
                    if let Ok(meta) = std::fs::symlink_metadata(&cur) {
                        let resolved = std::fs::canonicalize(&cur).map_err(|_| {
                            Error::Invalid(format!(
                                "pack blocks.file {:?} escapes the pack directory or is a broken symlink",
                                blocks.file
                            ))
                        })?;
                        if !resolved.starts_with(&root) {
                            return Err(Error::Invalid(format!(
                                "pack blocks.file {:?} escapes the pack directory via symlink",
                                blocks.file
                            )));
                        }
                        if meta.file_type().is_symlink() && !resolved.starts_with(&root) {
                            return Err(Error::Invalid(format!(
                                "pack blocks.file {:?} escapes the pack directory via symlink",
                                blocks.file
                            )));
                        }
                    }
                }
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(Error::Invalid(format!(
                        "pack blocks.file {:?} must stay within the pack directory",
                        blocks.file
                    )));
                }
            }
        }
        let candidate = base.join(&blocks.file);
        if candidate.exists() {
            let resolved = std::fs::canonicalize(&candidate).map_err(|source| Error::Io {
                action: "resolve",
                path: candidate,
                source,
            })?;
            if !resolved.starts_with(&root) {
                return Err(Error::Invalid(format!(
                    "pack blocks.file {:?} escapes the pack directory",
                    blocks.file
                )));
            }
            Ok(Some(resolved))
        } else {
            Ok(Some(root.join(&blocks.file)))
        }
    }
}

fn fill_slot_matches(block_text: &str, name: &str, braces_mark: &str) -> bool {
    let trimmed = block_text.trim();
    if trimmed == name || trimmed.contains(braces_mark) {
        return true;
    }
    let stripped = trimmed
        .trim_matches(|c| matches!(c, '{' | '}' | '[' | ']' | '<' | '>'))
        .trim();
    stripped == name
}
