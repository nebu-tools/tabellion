//! Package-level helpers for document comparison: `xsd:dateTime` validation,
//! relationship fingerprinting and import, style/numbering/note/comment
//! definition import, and bookmark/drawing ID remapping.

use std::collections::{HashMap, HashSet};

use crate::xml::{NodeId, NodeKind, Tree, XML_NS};
use crate::{Document, Error, Target, ns};

use super::ids::Ids;
use super::xml::PPR_ORDER;

const W: &str = ns::W;
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const STYLES_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";
const NUMBERING_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering";
const FOOTNOTES_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes";
const ENDNOTES_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/endnotes";
const COMMENTS_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";

const STYLES_CT: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml";
const NUMBERING_CT: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
const FOOTNOTES_CT: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml";
const ENDNOTES_CT: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.endnotes+xml";
const COMMENTS_CT: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml";

/// Canonical schema order for `EG_RPrBase` children inside `w:rPr`.
pub(super) const RPR_ORDER: &[&str] = &[
    "rStyle",
    "rFonts",
    "b",
    "bCs",
    "i",
    "iCs",
    "caps",
    "smallCaps",
    "strike",
    "dstrike",
    "outline",
    "shadow",
    "emboss",
    "imprint",
    "noProof",
    "snapToGrid",
    "vanish",
    "webHidden",
    "color",
    "spacing",
    "w",
    "kern",
    "position",
    "sz",
    "szCs",
    "highlight",
    "u",
    "effect",
    "bdr",
    "shd",
    "fitText",
    "vertAlign",
    "rtl",
    "cs",
    "em",
    "lang",
    "eastAsianLayout",
    "specVanish",
    "oMath",
];

// ---------------------------------------------------------------------------
// ST_DateTime (xsd:dateTime) validation
// ---------------------------------------------------------------------------

/// Validates that `s` conforms to the XML Schema `xsd:dateTime` lexical space
/// (`[-]YYYY[Y*]-MM-DDTHH:MM:SS[.fff][Z|(+|-)HH:MM]`).
pub(super) fn validate_xsd_datetime(s: &str) -> Result<(), Error> {
    if !is_valid_xsd_datetime(s) {
        return Err(Error::Invalid(format!(
            "invalid tracking date {s:?}: expected ISO-8601 xsd:dateTime (e.g. 2026-06-30T10:00:00Z)"
        )));
    }
    Ok(())
}

fn is_valid_xsd_datetime(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    if bytes[i] == b'-' {
        i += 1;
    }
    let y_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let y_len = i - y_start;
    if y_len < 4 || (y_len > 4 && bytes[y_start] == b'0') {
        return false;
    }
    let Ok(year) = s[y_start..i].parse::<i64>() else {
        return false;
    };
    if year == 0 {
        return false;
    }
    // `-MM-DDT`
    if i + 7 > bytes.len() || bytes[i] != b'-' || bytes[i + 3] != b'-' || bytes[i + 6] != b'T' {
        return false;
    }
    let Some(month) = parse_2digits(&bytes[i + 1..i + 3]) else {
        return false;
    };
    let Some(day) = parse_2digits(&bytes[i + 4..i + 6]) else {
        return false;
    };
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return false;
    }
    i += 7;

    // `HH:MM:SS`
    if i + 8 > bytes.len() || bytes[i + 2] != b':' || bytes[i + 5] != b':' {
        return false;
    }
    let Some(hour) = parse_2digits(&bytes[i..i + 2]) else {
        return false;
    };
    let Some(min) = parse_2digits(&bytes[i + 3..i + 5]) else {
        return false;
    };
    let Some(sec) = parse_2digits(&bytes[i + 6..i + 8]) else {
        return false;
    };
    i += 8;

    let is_24 = hour == 24 && min == 0 && sec == 0;
    if !is_24 && (hour > 23 || min > 59 || sec > 59) {
        return false;
    }

    // Optional fractional seconds `.digits`
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let f_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == f_start {
            return false;
        }
        if is_24 && bytes[f_start..i].iter().any(|&b| b != b'0') {
            return false;
        }
    }

    // Optional timezone: `Z` or `(+|-)HH:MM`
    if i == bytes.len() {
        return true;
    }
    if bytes[i] == b'Z' {
        return i + 1 == bytes.len();
    }
    if matches!(bytes[i], b'+' | b'-') && i + 6 == bytes.len() && bytes[i + 3] == b':' {
        let Some(tz_h) = parse_2digits(&bytes[i + 1..i + 3]) else {
            return false;
        };
        let Some(tz_m) = parse_2digits(&bytes[i + 4..i + 6]) else {
            return false;
        };
        return (tz_h < 14 && tz_m <= 59) || (tz_h == 14 && tz_m == 0);
    }
    false
}

fn parse_2digits(b: &[u8]) -> Option<u32> {
    if b.len() == 2 && b[0].is_ascii_digit() && b[1].is_ascii_digit() {
        Some(((b[0] - b'0') as u32) * 10 + (b[1] - b'0') as u32)
    } else {
        None
    }
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// Package-level bridge for comparison & cross-document import
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct RelInfo {
    pub id: String,
    pub kind: String,
    pub target: String,
    pub external: bool,
    pub part: Option<String>,
    pub content_hash: Option<String>,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone)]
struct PendingPart {
    old_part: String,
    new_part: String,
    content_type: String,
}

#[derive(Debug, Clone)]
struct PendingRel {
    id: String,
    kind: String,
    external: bool,
    /// Part name (if internal) or URI (if external).
    target: String,
}

/// Resolved property entry from `word/styles.xml`: canonical equality key plus
/// serialized XML fragment (using standard `w:` prefix) to splice into a
/// `*PrChange` snapshot when needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StyleProp {
    pub local: String,
    pub canon: String,
    pub xml: String,
}

#[derive(Debug, Clone, Default)]
struct StyleDef {
    kind: String,
    is_default: bool,
    based_on: Option<String>,
    ppr: Vec<StyleProp>,
    rpr: Vec<StyleProp>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct StyleCatalog {
    doc_default_ppr: Vec<StyleProp>,
    doc_default_rpr: Vec<StyleProp>,
    default_para_style: Option<String>,
    default_run_style: Option<String>,
    styles: HashMap<String, StyleDef>,
}

impl StyleCatalog {
    fn from_doc(doc: &mut Document, styles_part: Option<&str>) -> Result<Self, Error> {
        let Some(part) = styles_part else {
            return Ok(Self::default());
        };
        let tree = doc.xml(part)?;
        let root = tree.root_element();
        let mut cat = Self::default();

        if let Some(dd) = tree.child(root, Some(W), "docDefaults")? {
            if let Some(ppr_def) = tree.child(dd, Some(W), "pPrDefault")?
                && let Some(ppr) = tree.child(ppr_def, Some(W), "pPr")?
            {
                cat.doc_default_ppr = collect_style_props(tree, ppr, true)?;
            }
            if let Some(rpr_def) = tree.child(dd, Some(W), "rPrDefault")?
                && let Some(rpr) = tree.child(rpr_def, Some(W), "rPr")?
            {
                cat.doc_default_rpr = collect_style_props(tree, rpr, false)?;
            }
        }

        for st in tree.elements(root)? {
            if !tree.is(st, Some(W), "style")? {
                continue;
            }
            let Some(style_id) = tree
                .attribute(st, Some(W), "styleId")?
                .map(|v| v.into_owned())
            else {
                continue;
            };
            let kind = tree
                .attribute(st, Some(W), "type")?
                .map(|v| v.into_owned())
                .unwrap_or_default();
            let is_default = tree
                .attribute(st, Some(W), "default")?
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            if is_default {
                if kind == "paragraph" && cat.default_para_style.is_none() {
                    cat.default_para_style = Some(style_id.clone());
                } else if kind == "character" && cat.default_run_style.is_none() {
                    cat.default_run_style = Some(style_id.clone());
                }
            }
            let based_on = match tree.child(st, Some(W), "basedOn")? {
                Some(b) => tree.attribute(b, Some(W), "val")?.map(|v| v.into_owned()),
                None => None,
            };
            let ppr = match tree.child(st, Some(W), "pPr")? {
                Some(p) => collect_style_props(tree, p, true)?,
                None => Vec::new(),
            };
            let rpr = match tree.child(st, Some(W), "rPr")? {
                Some(r) => collect_style_props(tree, r, false)?,
                None => Vec::new(),
            };
            cat.styles.insert(
                style_id,
                StyleDef {
                    kind,
                    is_default,
                    based_on,
                    ppr,
                    rpr,
                },
            );
        }
        Ok(cat)
    }

    fn resolve_chain(&self, start: &str) -> Vec<&StyleDef> {
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = Some(start);
        while let Some(id) = cur {
            if !seen.insert(id) {
                break;
            }
            if let Some(def) = self.styles.get(id) {
                chain.push(def);
                cur = def.based_on.as_deref();
            } else {
                break;
            }
        }
        chain.reverse();
        chain
    }

    /// Effective paragraph properties inherited from `docDefaults` and `pStyle`.
    pub(super) fn effective_ppr(&self, pstyle: Option<&str>) -> HashMap<String, StyleProp> {
        let mut map = HashMap::new();
        for p in &self.doc_default_ppr {
            map.insert(p.local.clone(), p.clone());
        }
        let sid = pstyle.or(self.default_para_style.as_deref());
        if let Some(id) = sid {
            for def in self.resolve_chain(id) {
                for p in &def.ppr {
                    map.insert(p.local.clone(), p.clone());
                }
            }
        }
        map
    }

    /// Effective run properties inherited from `docDefaults`, `pStyle`, and `rStyle`.
    pub(super) fn effective_rpr(
        &self,
        pstyle: Option<&str>,
        rstyle: Option<&str>,
    ) -> HashMap<String, StyleProp> {
        let mut map = HashMap::new();
        for p in &self.doc_default_rpr {
            map.insert(p.local.clone(), p.clone());
        }
        let psid = pstyle.or(self.default_para_style.as_deref());
        if let Some(id) = psid {
            for def in self.resolve_chain(id) {
                for p in &def.rpr {
                    map.insert(p.local.clone(), p.clone());
                }
            }
        }
        let rsid = rstyle.or(self.default_run_style.as_deref());
        if let Some(id) = rsid {
            for def in self.resolve_chain(id) {
                if def.kind == "character" || def.is_default {
                    for p in &def.rpr {
                        map.insert(p.local.clone(), p.clone());
                    }
                }
            }
        }
        map
    }
}

fn collect_style_props(tree: &Tree, pr: NodeId, is_ppr: bool) -> Result<Vec<StyleProp>, Error> {
    let mut out = Vec::new();
    for c in tree.elements(pr)? {
        let Some(name) = tree.name(c)? else { continue };
        if name.namespace != Some(W) {
            continue;
        }
        if is_ppr && matches!(name.local, "rPr" | "sectPr" | "pPrChange") {
            continue;
        }
        if !is_ppr
            && (name.local == "rPrChange"
                || matches!(name.local, "ins" | "del" | "moveFrom" | "moveTo"))
        {
            continue;
        }
        let xml = serialize_w_element(tree, c)?;
        let canon = canonical_w_string(tree, c)?;
        out.push(StyleProp {
            local: name.local.to_string(),
            canon,
            xml,
        });
    }
    Ok(out)
}

fn serialize_w_element(tree: &Tree, node: NodeId) -> Result<String, Error> {
    let Some(name) = tree.name(node)? else {
        return Ok(String::new());
    };
    let tag = if name.namespace == Some(W) {
        format!("w:{}", name.local)
    } else if name.prefix.is_empty() {
        name.local.to_string()
    } else {
        format!("{}:{}", name.prefix, name.local)
    };
    let mut s = format!("<{tag}");
    for attr in tree.attributes(node)? {
        let aname = if attr.name.namespace == Some(W) {
            format!("w:{}", attr.name.local)
        } else if attr.name.namespace == Some(XML_NS) {
            format!("xml:{}", attr.name.local)
        } else if attr.name.namespace == Some(R_NS) {
            format!("r:{}", attr.name.local)
        } else if attr.name.prefix.is_empty() {
            attr.name.local.to_string()
        } else {
            format!("{}:{}", attr.name.prefix, attr.name.local)
        };
        s.push(' ');
        s.push_str(&aname);
        s.push_str("=\"");
        s.push_str(&super::xml::attr(&attr.value));
        s.push('"');
    }
    let kids: Vec<NodeId> = tree.children(node)?.collect();
    if kids.is_empty() {
        s.push_str("/>");
    } else {
        s.push('>');
        for k in kids {
            match tree.kind(k)? {
                NodeKind::Element => s.push_str(&serialize_w_element(tree, k)?),
                NodeKind::Text | NodeKind::CData => {
                    if let Some(t) = tree.text(k)? {
                        s.push_str(&super::xml::text(&t));
                    }
                }
                _ => {}
            }
        }
        s.push_str("</");
        s.push_str(&tag);
        s.push('>');
    }
    Ok(s)
}

fn canonical_w_string(tree: &Tree, node: NodeId) -> Result<String, Error> {
    let Some(name) = tree.name(node)? else {
        return Ok(String::new());
    };
    let mut attrs: Vec<(Option<String>, String, String)> = tree
        .attributes(node)?
        .into_iter()
        .map(|a| {
            (
                a.name.namespace.map(str::to_string),
                a.name.local.to_string(),
                a.value.into_owned(),
            )
        })
        .collect();
    attrs.sort();
    let mut s = format!("<{:?}:{}", name.namespace.unwrap_or(""), name.local);
    for (ns_u, l, v) in attrs {
        s.push_str(&format!(
            " {:?}:{}={:?}",
            ns_u.as_deref().unwrap_or(""),
            l,
            v
        ));
    }
    s.push('>');
    for k in tree.children(node)? {
        match tree.kind(k)? {
            NodeKind::Element => s.push_str(&canonical_w_string(tree, k)?),
            NodeKind::Text | NodeKind::CData => {
                if let Some(t) = tree.text(k)? {
                    s.push_str(&t);
                }
            }
            _ => {}
        }
    }
    s.push_str("</>");
    Ok(s)
}

pub(super) struct PkgBridge {
    pub old_rels: HashMap<String, RelInfo>,
    pub new_rels: HashMap<String, RelInfo>,
    next_rid: u64,
    used_rids: HashSet<String>,
    used_parts: HashSet<String>,
    imported_rels: HashMap<String, String>,
    pending_parts: Vec<PendingPart>,
    pending_rels: Vec<PendingRel>,

    // Styles
    pub styles_differ: bool,
    old_styles_part: Option<String>,
    new_styles_part: Option<String>,
    pub old_style_catalog: StyleCatalog,
    pub new_style_catalog: StyleCatalog,
    old_style_ids: HashSet<String>,
    new_style_ids: HashSet<String>,
    queued_styles: HashSet<String>,
    pending_style_ids: Vec<String>,

    // Numbering
    old_num_part: Option<String>,
    new_num_part: Option<String>,
    old_num_ids: HashSet<String>,
    new_num_ids: HashSet<String>,
    queued_nums: HashSet<String>,
    pending_num_ids: Vec<String>,

    // Footnotes, endnotes, comments
    old_footnotes_part: Option<String>,
    new_footnotes_part: Option<String>,
    old_footnotes: HashMap<String, String>,
    new_footnotes: HashMap<String, String>,
    next_footnote_id: i64,
    footnote_map: HashMap<String, String>,
    pending_footnotes: Vec<(String, String)>,

    old_endnotes_part: Option<String>,
    new_endnotes_part: Option<String>,
    old_endnotes: HashMap<String, String>,
    new_endnotes: HashMap<String, String>,
    next_endnote_id: i64,
    endnote_map: HashMap<String, String>,
    pending_endnotes: Vec<(String, String)>,

    old_comments_part: Option<String>,
    new_comments_part: Option<String>,
    old_comments: HashMap<String, String>,
    new_comments: HashMap<String, String>,
    next_comment_id: i64,
    comment_map: HashMap<String, String>,
    pending_comments: Vec<(String, String)>,

    // Bookmarks
    used_bookmark_ids: HashSet<String>,
    used_bookmark_names: HashSet<String>,
    bookmark_id_map: HashMap<String, String>,
}

impl PkgBridge {
    pub(super) fn new(
        old_doc: &mut Document,
        new_doc: &mut Document,
        old_main: &str,
        new_main: &str,
    ) -> Result<Self, Error> {
        let old_rels = collect_rels(old_doc, old_main)?;
        let new_rels = collect_rels(new_doc, new_main)?;
        let next_rid = new_doc.next_relationship_id(new_main)?;
        let used_rids: HashSet<String> = new_rels.keys().cloned().collect();
        let used_parts: HashSet<String> = new_doc.parts().map(|p| p.to_ascii_lowercase()).collect();

        let old_styles_part = find_rel_part(&old_rels, STYLES_REL);
        let new_styles_part = find_rel_part(&new_rels, STYLES_REL);
        let old_styles_bytes = old_styles_part
            .as_deref()
            .and_then(|p| old_doc.read_part(p).ok());
        let new_styles_bytes = new_styles_part
            .as_deref()
            .and_then(|p| new_doc.read_part(p).ok());
        let styles_differ = old_styles_bytes != new_styles_bytes;

        let (old_style_catalog, new_style_catalog) = if styles_differ {
            (
                StyleCatalog::from_doc(old_doc, old_styles_part.as_deref())?,
                StyleCatalog::from_doc(new_doc, new_styles_part.as_deref())?,
            )
        } else {
            (StyleCatalog::default(), StyleCatalog::default())
        };
        let old_style_ids = if styles_differ {
            old_style_catalog.styles.keys().cloned().collect()
        } else {
            HashSet::new()
        };
        let new_style_ids = if styles_differ {
            new_style_catalog.styles.keys().cloned().collect()
        } else {
            HashSet::new()
        };

        let old_num_part = find_rel_part(&old_rels, NUMBERING_REL);
        let new_num_part = find_rel_part(&new_rels, NUMBERING_REL);
        let old_num_bytes = old_num_part
            .as_deref()
            .and_then(|p| old_doc.read_part(p).ok());
        let new_num_bytes = new_num_part
            .as_deref()
            .and_then(|p| new_doc.read_part(p).ok());
        let (old_num_ids, new_num_ids) = if old_num_bytes != new_num_bytes {
            (
                collect_num_ids(old_doc, old_num_part.as_deref())?,
                collect_num_ids(new_doc, new_num_part.as_deref())?,
            )
        } else {
            (HashSet::new(), HashSet::new())
        };

        let old_footnotes_part = find_rel_part(&old_rels, FOOTNOTES_REL);
        let new_footnotes_part = find_rel_part(&new_rels, FOOTNOTES_REL);
        let (old_footnotes, new_footnotes, next_footnote_id) = collect_note_maps(
            old_doc,
            new_doc,
            old_footnotes_part.as_deref(),
            new_footnotes_part.as_deref(),
            "footnote",
        )?;

        let old_endnotes_part = find_rel_part(&old_rels, ENDNOTES_REL);
        let new_endnotes_part = find_rel_part(&new_rels, ENDNOTES_REL);
        let (old_endnotes, new_endnotes, next_endnote_id) = collect_note_maps(
            old_doc,
            new_doc,
            old_endnotes_part.as_deref(),
            new_endnotes_part.as_deref(),
            "endnote",
        )?;

        let old_comments_part = find_rel_part(&old_rels, COMMENTS_REL);
        let new_comments_part = find_rel_part(&new_rels, COMMENTS_REL);
        let (old_comments, new_comments, next_comment_id) = collect_note_maps(
            old_doc,
            new_doc,
            old_comments_part.as_deref(),
            new_comments_part.as_deref(),
            "comment",
        )?;

        let (used_bookmark_ids, used_bookmark_names) = collect_bookmarks(new_doc, new_main)?;

        Ok(Self {
            old_rels,
            new_rels,
            next_rid,
            used_rids,
            used_parts,
            imported_rels: HashMap::new(),
            pending_parts: Vec::new(),
            pending_rels: Vec::new(),
            styles_differ,
            old_styles_part,
            new_styles_part,
            old_style_catalog,
            new_style_catalog,
            old_style_ids,
            new_style_ids,
            queued_styles: HashSet::new(),
            pending_style_ids: Vec::new(),
            old_num_part,
            new_num_part,
            old_num_ids,
            new_num_ids,
            queued_nums: HashSet::new(),
            pending_num_ids: Vec::new(),
            old_footnotes_part,
            new_footnotes_part,
            old_footnotes,
            new_footnotes,
            next_footnote_id,
            footnote_map: HashMap::new(),
            pending_footnotes: Vec::new(),
            old_endnotes_part,
            new_endnotes_part,
            old_endnotes,
            new_endnotes,
            next_endnote_id,
            endnote_map: HashMap::new(),
            pending_endnotes: Vec::new(),
            old_comments_part,
            new_comments_part,
            old_comments,
            new_comments,
            next_comment_id,
            comment_map: HashMap::new(),
            pending_comments: Vec::new(),
            used_bookmark_ids,
            used_bookmark_names,
            bookmark_id_map: HashMap::new(),
        })
    }

    /// Canonical fingerprint for a relationship attribute value (`r:id`,
    /// `r:embed`, `r:link`) so target URL or media byte changes are detected.
    pub(super) fn canon_rel_value(&self, is_old: bool, rid: &str) -> String {
        let map = if is_old {
            &self.old_rels
        } else {
            &self.new_rels
        };
        let Some(rel) = map.get(rid) else {
            return format!("raw:{rid}");
        };
        if rel.external {
            format!("ext:{}:{}", rel.kind, rel.target)
        } else if let Some(hash) = &rel.content_hash {
            format!("int:{}:{hash}", rel.kind)
        } else {
            format!("int:{}:{}", rel.kind, rel.target)
        }
    }

    /// Imports or reuses a relationship from `old_doc`'s main part in `out_doc`,
    /// returning the `rId` to write into the imported XML node.
    pub(super) fn import_rel(&mut self, old_rid: &str) -> Option<String> {
        if let Some(mapped) = self.imported_rels.get(old_rid) {
            return Some(mapped.clone());
        }
        let old_rel = self.old_rels.get(old_rid)?.clone();

        if old_rel.external {
            // Exact same id + kind + target in `new`? Reuse directly.
            if let Some(nr) = self.new_rels.get(old_rid)
                && nr.external
                && nr.kind == old_rel.kind
                && nr.target == old_rel.target
            {
                self.imported_rels
                    .insert(old_rid.to_string(), old_rid.to_string());
                return Some(old_rid.to_string());
            }
            // Any existing external rel with same kind + target? Reuse it.
            if let Some(nr) = self
                .new_rels
                .values()
                .find(|nr| nr.external && nr.kind == old_rel.kind && nr.target == old_rel.target)
            {
                let id = nr.id.clone();
                self.imported_rels.insert(old_rid.to_string(), id.clone());
                return Some(id);
            }
            let new_id = self.alloc_rid(Some(old_rid));
            self.pending_rels.push(PendingRel {
                id: new_id.clone(),
                kind: old_rel.kind.clone(),
                external: true,
                target: old_rel.target.clone(),
            });
            self.new_rels.insert(
                new_id.clone(),
                RelInfo {
                    id: new_id.clone(),
                    kind: old_rel.kind,
                    target: old_rel.target,
                    external: true,
                    part: None,
                    content_hash: None,
                    content_type: None,
                },
            );
            self.imported_rels
                .insert(old_rid.to_string(), new_id.clone());
            return Some(new_id);
        }

        // Internal relationship: match by kind + actual target bytes hash!
        let old_part = old_rel.part.as_ref()?;
        let old_hash = old_rel.content_hash.as_ref()?;
        if let Some(nr) = self.new_rels.get(old_rid)
            && !nr.external
            && nr.kind == old_rel.kind
            && nr.content_hash.as_deref() == Some(old_hash.as_str())
        {
            self.imported_rels
                .insert(old_rid.to_string(), old_rid.to_string());
            return Some(old_rid.to_string());
        }
        if let Some(nr) = self.new_rels.values().find(|nr| {
            !nr.external
                && nr.kind == old_rel.kind
                && nr.content_hash.as_deref() == Some(old_hash.as_str())
        }) {
            let id = nr.id.clone();
            self.imported_rels.insert(old_rid.to_string(), id.clone());
            return Some(id);
        }

        // Copy the part under a free part name and add a relationship to it.
        let new_part = self.alloc_part_name(old_part);
        let content_type = old_rel
            .content_type
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_string());
        self.pending_parts.push(PendingPart {
            old_part: old_part.clone(),
            new_part: new_part.clone(),
            content_type: content_type.clone(),
        });
        let new_id = self.alloc_rid(Some(old_rid));
        self.pending_rels.push(PendingRel {
            id: new_id.clone(),
            kind: old_rel.kind.clone(),
            external: false,
            target: new_part.clone(),
        });
        self.new_rels.insert(
            new_id.clone(),
            RelInfo {
                id: new_id.clone(),
                kind: old_rel.kind,
                target: new_part.clone(),
                external: false,
                part: Some(new_part),
                content_hash: Some(old_hash.clone()),
                content_type: Some(content_type),
            },
        );
        self.imported_rels
            .insert(old_rid.to_string(), new_id.clone());
        Some(new_id)
    }

    fn alloc_rid(&mut self, preferred: Option<&str>) -> String {
        if let Some(p) = preferred
            && !p.is_empty()
            && !self.used_rids.contains(p)
        {
            self.used_rids.insert(p.to_string());
            return p.to_string();
        }
        loop {
            let id = format!("rId{}", self.next_rid);
            self.next_rid += 1;
            if self.used_rids.insert(id.clone()) {
                return id;
            }
        }
    }

    fn alloc_part_name(&mut self, preferred: &str) -> String {
        if self.used_parts.insert(preferred.to_ascii_lowercase()) {
            return preferred.to_string();
        }
        let (stem, ext) = match preferred.rsplit_once('.') {
            Some((s, e)) => (s, e),
            None => (preferred, "bin"),
        };
        let mut k = 2u32;
        loop {
            let cand = format!("{stem}_{k}.{ext}");
            if self.used_parts.insert(cand.to_ascii_lowercase()) {
                return cand;
            }
            k += 1;
        }
    }

    pub(super) fn ensure_style(&mut self, style_id: &str) {
        if !self.styles_differ {
            return;
        }
        if !self.new_style_ids.contains(style_id)
            && self.old_style_ids.contains(style_id)
            && self.queued_styles.insert(style_id.to_string())
        {
            self.pending_style_ids.push(style_id.to_string());
        }
    }

    pub(super) fn ensure_num(&mut self, num_id: &str) {
        if num_id == "0" || num_id.is_empty() {
            return;
        }
        if !self.new_num_ids.contains(num_id)
            && self.old_num_ids.contains(num_id)
            && self.queued_nums.insert(num_id.to_string())
        {
            self.pending_num_ids.push(num_id.to_string());
        }
    }

    pub(super) fn map_footnote_id(&mut self, old_id: &str) -> String {
        if let Some(mapped) = self.footnote_map.get(old_id) {
            return mapped.clone();
        }
        let Some(old_hash) = self.old_footnotes.get(old_id) else {
            return old_id.to_string();
        };
        if self.new_footnotes.get(old_id) == Some(old_hash) {
            self.footnote_map
                .insert(old_id.to_string(), old_id.to_string());
            return old_id.to_string();
        }
        let new_id = if !self.new_footnotes.contains_key(old_id) {
            old_id.to_string()
        } else {
            let id = self.next_footnote_id.to_string();
            self.next_footnote_id += 1;
            id
        };
        self.new_footnotes.insert(new_id.clone(), old_hash.clone());
        self.footnote_map.insert(old_id.to_string(), new_id.clone());
        self.pending_footnotes
            .push((old_id.to_string(), new_id.clone()));
        new_id
    }

    pub(super) fn map_endnote_id(&mut self, old_id: &str) -> String {
        if let Some(mapped) = self.endnote_map.get(old_id) {
            return mapped.clone();
        }
        let Some(old_hash) = self.old_endnotes.get(old_id) else {
            return old_id.to_string();
        };
        if self.new_endnotes.get(old_id) == Some(old_hash) {
            self.endnote_map
                .insert(old_id.to_string(), old_id.to_string());
            return old_id.to_string();
        }
        let new_id = if !self.new_endnotes.contains_key(old_id) {
            old_id.to_string()
        } else {
            let id = self.next_endnote_id.to_string();
            self.next_endnote_id += 1;
            id
        };
        self.new_endnotes.insert(new_id.clone(), old_hash.clone());
        self.endnote_map.insert(old_id.to_string(), new_id.clone());
        self.pending_endnotes
            .push((old_id.to_string(), new_id.clone()));
        new_id
    }

    pub(super) fn map_comment_id(&mut self, old_id: &str) -> String {
        if let Some(mapped) = self.comment_map.get(old_id) {
            return mapped.clone();
        }
        let Some(old_hash) = self.old_comments.get(old_id) else {
            return old_id.to_string();
        };
        if self.new_comments.get(old_id) == Some(old_hash) {
            self.comment_map
                .insert(old_id.to_string(), old_id.to_string());
            return old_id.to_string();
        }
        let new_id = if !self.new_comments.contains_key(old_id) {
            old_id.to_string()
        } else {
            let id = self.next_comment_id.to_string();
            self.next_comment_id += 1;
            id
        };
        self.new_comments.insert(new_id.clone(), old_hash.clone());
        self.comment_map.insert(old_id.to_string(), new_id.clone());
        self.pending_comments
            .push((old_id.to_string(), new_id.clone()));
        new_id
    }

    pub(super) fn map_bookmark_start(
        &mut self,
        old_id: &str,
        old_name: Option<&str>,
        ids: &mut Ids,
    ) -> (String, Option<String>) {
        let new_id = if let Some(existing) = self.bookmark_id_map.get(old_id) {
            existing.clone()
        } else if !old_id.is_empty() && self.used_bookmark_ids.insert(old_id.to_string()) {
            self.bookmark_id_map
                .insert(old_id.to_string(), old_id.to_string());
            old_id.to_string()
        } else {
            let fresh = ids.bookmark().to_string();
            self.used_bookmark_ids.insert(fresh.clone());
            self.bookmark_id_map
                .insert(old_id.to_string(), fresh.clone());
            fresh
        };
        let new_name = old_name.map(|name| {
            if self.used_bookmark_names.insert(name.to_string()) {
                name.to_string()
            } else {
                let mut k = 1u32;
                loop {
                    let cand = format!("{name}_old{k}");
                    if self.used_bookmark_names.insert(cand.clone()) {
                        return cand;
                    }
                    k += 1;
                }
            }
        });
        (new_id, new_name)
    }

    pub(super) fn map_bookmark_end(&self, old_id: &str) -> Option<String> {
        self.bookmark_id_map.get(old_id).cloned()
    }

    /// Computes old-style paragraph properties that differ from `new` and are
    /// not overridden by `old_direct_locals`.
    pub(super) fn style_ppr_diff_props(
        &self,
        old_pstyle: Option<&str>,
        new_pstyle: Option<&str>,
        old_direct_locals: &HashSet<String>,
        new_direct_locals: &HashSet<String>,
    ) -> (bool, Vec<StyleProp>) {
        if !self.styles_differ {
            return (false, Vec::new());
        }
        let old_eff = self.old_style_catalog.effective_ppr(old_pstyle);
        let new_eff = self.new_style_catalog.effective_ppr(new_pstyle);
        let mut changed = false;
        let mut restore = Vec::new();
        let mut keys: Vec<&String> = old_eff.keys().chain(new_eff.keys()).collect();
        keys.sort();
        keys.dedup();
        for k in keys {
            if old_direct_locals.contains(k) && new_direct_locals.contains(k) {
                continue;
            }
            let ov = old_eff.get(k);
            let nv = new_eff.get(k);
            if ov.map(|p| &p.canon) != nv.map(|p| &p.canon) {
                changed = true;
                if !old_direct_locals.contains(k)
                    && let Some(op) = ov
                {
                    restore.push(op.clone());
                }
            }
        }
        restore.sort_by_key(|p| {
            PPR_ORDER
                .iter()
                .position(|&o| o == p.local)
                .unwrap_or(usize::MAX)
        });
        (changed, restore)
    }

    /// Computes old-style run properties that differ from `new` and are not
    /// overridden by direct run properties.
    pub(super) fn style_rpr_diff_props(
        &self,
        old_pstyle: Option<&str>,
        new_pstyle: Option<&str>,
        old_rstyle: Option<&str>,
        new_rstyle: Option<&str>,
        old_direct_locals: &HashSet<String>,
        new_direct_locals: &HashSet<String>,
    ) -> (bool, Vec<StyleProp>) {
        if !self.styles_differ {
            return (false, Vec::new());
        }
        let old_eff = self.old_style_catalog.effective_rpr(old_pstyle, old_rstyle);
        let new_eff = self.new_style_catalog.effective_rpr(new_pstyle, new_rstyle);
        let mut changed = false;
        let mut restore = Vec::new();
        let mut keys: Vec<&String> = old_eff.keys().chain(new_eff.keys()).collect();
        keys.sort();
        keys.dedup();
        for k in keys {
            if old_direct_locals.contains(k) && new_direct_locals.contains(k) {
                continue;
            }
            let ov = old_eff.get(k);
            let nv = new_eff.get(k);
            if ov.map(|p| &p.canon) != nv.map(|p| &p.canon) {
                changed = true;
                if !old_direct_locals.contains(k)
                    && let Some(op) = ov
                {
                    restore.push(op.clone());
                }
            }
        }
        restore.sort_by_key(|p| {
            RPR_ORDER
                .iter()
                .position(|&o| o == p.local)
                .unwrap_or(usize::MAX)
        });
        (changed, restore)
    }

    /// Applies all queued package imports (parts, relationships, styles,
    /// numbering, footnotes, endnotes, comments) to `out_doc`.
    pub(super) fn apply_pending(
        &mut self,
        old_doc: &mut Document,
        out_doc: &mut Document,
        new_main: &str,
    ) -> Result<(), Error> {
        for p in &self.pending_parts {
            let bytes = old_doc.read_part(&p.old_part)?;
            out_doc.add_part(&p.new_part, &p.content_type, bytes)?;
        }
        for r in &self.pending_rels {
            let target = if r.external {
                Target::External(&r.target)
            } else {
                Target::Part(&r.target)
            };
            out_doc.add_relationship_as(new_main, &r.id, &r.kind, target)?;
        }

        if !self.pending_style_ids.is_empty()
            && let Some(old_sp) = self.old_styles_part.clone()
        {
            self.import_pending_styles(old_doc, out_doc, new_main, &old_sp)?;
        }

        if !self.pending_num_ids.is_empty()
            && let Some(old_np) = self.old_num_part.clone()
        {
            self.import_pending_numbering(old_doc, out_doc, new_main, &old_np)?;
        }

        if !self.pending_footnotes.is_empty()
            && let Some(old_fp) = self.old_footnotes_part.clone()
        {
            import_pending_notes(
                old_doc,
                out_doc,
                new_main,
                &old_fp,
                self.new_footnotes_part.as_deref(),
                &self.pending_footnotes,
                "footnote",
                "footnotes",
                "word/footnotes.xml",
                FOOTNOTES_REL,
                FOOTNOTES_CT,
            )?;
        }

        if !self.pending_endnotes.is_empty()
            && let Some(old_ep) = self.old_endnotes_part.clone()
        {
            import_pending_notes(
                old_doc,
                out_doc,
                new_main,
                &old_ep,
                self.new_endnotes_part.as_deref(),
                &self.pending_endnotes,
                "endnote",
                "endnotes",
                "word/endnotes.xml",
                ENDNOTES_REL,
                ENDNOTES_CT,
            )?;
        }

        if !self.pending_comments.is_empty()
            && let Some(old_cp) = self.old_comments_part.clone()
        {
            import_pending_notes(
                old_doc,
                out_doc,
                new_main,
                &old_cp,
                self.new_comments_part.as_deref(),
                &self.pending_comments,
                "comment",
                "comments",
                "word/comments.xml",
                COMMENTS_REL,
                COMMENTS_CT,
            )?;
        }

        Ok(())
    }

    fn import_pending_styles(
        &mut self,
        old_doc: &mut Document,
        out_doc: &mut Document,
        new_main: &str,
        old_styles_part: &str,
    ) -> Result<(), Error> {
        let new_styles_part = match self.new_styles_part.clone() {
            Some(p) => p,
            None => {
                let empty = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n<w:styles xmlns:w=\"{W}\"/>"
                );
                let name = "word/styles.xml".to_string();
                out_doc.add_part(&name, STYLES_CT, empty.into_bytes())?;
                out_doc.add_relationship(new_main, STYLES_REL, Target::Part(&name))?;
                name
            }
        };

        // Expand transitive `basedOn` / `next` / `link` dependencies and collect
        // any `numId`s referenced by imported styles.
        let mut to_import = Vec::new();
        let mut seen: HashSet<String> = self.new_style_ids.clone();
        let mut stack: Vec<String> = self.pending_style_ids.clone();
        let old_tree = old_doc.xml(old_styles_part)?;
        let old_root = old_tree.root_element();
        let mut old_style_nodes: HashMap<String, NodeId> = HashMap::new();
        for st in old_tree.elements(old_root)? {
            if old_tree.is(st, Some(W), "style")?
                && let Some(sid) = old_tree.attribute(st, Some(W), "styleId")?
            {
                old_style_nodes.insert(sid.into_owned(), st);
            }
        }
        let mut extra_nums = Vec::new();
        while let Some(sid) = stack.pop() {
            if !seen.insert(sid.clone()) {
                continue;
            }
            let Some(&node) = old_style_nodes.get(&sid) else {
                continue;
            };
            for dep_tag in ["basedOn", "next", "link"] {
                if let Some(d) = old_tree.child(node, Some(W), dep_tag)?
                    && let Some(val) = old_tree.attribute(d, Some(W), "val")?
                {
                    stack.push(val.into_owned());
                }
            }
            for n in old_tree.descendants(node)? {
                if old_tree.is(n, Some(W), "numId")?
                    && let Some(val) = old_tree.attribute(n, Some(W), "val")?
                {
                    extra_nums.push(val.into_owned());
                }
            }
            to_import.push(serialize_w_element(old_tree, node)?);
        }

        for nid in extra_nums {
            self.ensure_num(&nid);
        }

        let new_tree = out_doc.xml(&new_styles_part)?;
        let new_root = new_tree.root_element();
        for xml in to_import {
            for node in new_tree.parse_fragment(&xml, &[("w", W), ("r", R_NS)])? {
                new_tree.append(new_root, node)?;
            }
        }
        Ok(())
    }

    fn import_pending_numbering(
        &mut self,
        old_doc: &mut Document,
        out_doc: &mut Document,
        new_main: &str,
        old_num_part: &str,
    ) -> Result<(), Error> {
        let new_num_part = match self.new_num_part.clone() {
            Some(p) => p,
            None => {
                let empty = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n<w:numbering xmlns:w=\"{W}\"/>"
                );
                let name = "word/numbering.xml".to_string();
                out_doc.add_part(&name, NUMBERING_CT, empty.into_bytes())?;
                out_doc.add_relationship(new_main, NUMBERING_REL, Target::Part(&name))?;
                name
            }
        };

        // Scan existing abstractNumIds in `out_doc`.
        let mut existing_abs: HashMap<String, String> = HashMap::new();
        let mut max_abs_id: i64 = 0;
        {
            let nt = out_doc.xml(&new_num_part)?;
            let nr = nt.root_element();
            for c in nt.elements(nr)? {
                if nt.is(c, Some(W), "abstractNum")?
                    && let Some(aid) = nt.attribute(c, Some(W), "abstractNumId")?
                {
                    let aid_s = aid.into_owned();
                    if let Ok(v) = aid_s.parse::<i64>() {
                        max_abs_id = max_abs_id.max(v);
                    }
                    existing_abs.insert(aid_s, canonical_w_string(nt, c)?);
                }
            }
        }

        let mut abs_to_add: Vec<String> = Vec::new();
        let mut num_to_add: Vec<String> = Vec::new();
        let mut abs_remap: HashMap<String, String> = HashMap::new();

        {
            let ot = old_doc.xml(old_num_part)?;
            let or = ot.root_element();
            let mut old_abs_nodes: HashMap<String, NodeId> = HashMap::new();
            let mut old_num_nodes: HashMap<String, NodeId> = HashMap::new();
            for c in ot.elements(or)? {
                if ot.is(c, Some(W), "abstractNum")?
                    && let Some(aid) = ot.attribute(c, Some(W), "abstractNumId")?
                {
                    old_abs_nodes.insert(aid.into_owned(), c);
                } else if ot.is(c, Some(W), "num")?
                    && let Some(nid) = ot.attribute(c, Some(W), "numId")?
                {
                    old_num_nodes.insert(nid.into_owned(), c);
                }
            }

            for nid in &self.pending_num_ids {
                let Some(&num_node) = old_num_nodes.get(nid) else {
                    continue;
                };
                let mut num_xml = serialize_w_element(ot, num_node)?;
                if let Some(abs_ref) = ot.child(num_node, Some(W), "abstractNumId")?
                    && let Some(old_aid) = ot.attribute(abs_ref, Some(W), "val")?
                {
                    let old_aid = old_aid.into_owned();
                    let mapped_aid = if let Some(m) = abs_remap.get(&old_aid) {
                        m.clone()
                    } else if let Some(&abs_node) = old_abs_nodes.get(&old_aid) {
                        let old_canon = canonical_w_string(ot, abs_node)?;
                        if existing_abs.get(&old_aid) == Some(&old_canon) {
                            abs_remap.insert(old_aid.clone(), old_aid.clone());
                            old_aid.clone()
                        } else {
                            let target_aid = if !existing_abs.contains_key(&old_aid) {
                                old_aid.clone()
                            } else {
                                max_abs_id += 1;
                                max_abs_id.to_string()
                            };
                            let mut abs_xml = serialize_w_element(ot, abs_node)?;
                            if target_aid != old_aid {
                                abs_xml = abs_xml.replacen(
                                    &format!("w:abstractNumId=\"{old_aid}\""),
                                    &format!("w:abstractNumId=\"{target_aid}\""),
                                    1,
                                );
                            }
                            existing_abs.insert(target_aid.clone(), old_canon);
                            abs_remap.insert(old_aid.clone(), target_aid.clone());
                            abs_to_add.push(abs_xml);
                            target_aid
                        }
                    } else {
                        old_aid.clone()
                    };
                    if mapped_aid != old_aid {
                        num_xml = num_xml.replacen(
                            &format!("w:val=\"{old_aid}\""),
                            &format!("w:val=\"{mapped_aid}\""),
                            1,
                        );
                    }
                }
                num_to_add.push(num_xml);
            }
        }

        let nt = out_doc.xml(&new_num_part)?;
        let nr = nt.root_element();
        let first_num = nt.child(nr, Some(W), "num")?;
        let mac_cleanup = nt.child(nr, Some(W), "numIdMacAtCleanup")?;
        for xml in abs_to_add {
            for node in nt.parse_fragment(&xml, &[("w", W), ("r", R_NS)])? {
                match first_num.or(mac_cleanup) {
                    Some(anchor) => nt.insert_before(anchor, node)?,
                    None => nt.append(nr, node)?,
                }
            }
        }
        for xml in num_to_add {
            for node in nt.parse_fragment(&xml, &[("w", W), ("r", R_NS)])? {
                match mac_cleanup {
                    Some(anchor) => nt.insert_before(anchor, node)?,
                    None => nt.append(nr, node)?,
                }
            }
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn import_pending_notes(
    old_doc: &mut Document,
    out_doc: &mut Document,
    new_main: &str,
    old_part: &str,
    new_part_opt: Option<&str>,
    pending: &[(String, String)],
    item_local: &str,
    root_local: &str,
    default_part: &str,
    rel_kind: &str,
    content_type: &str,
) -> Result<(), Error> {
    let new_part = match new_part_opt {
        Some(p) => p.to_string(),
        None => {
            let empty = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n<w:{root_local} xmlns:w=\"{W}\"/>"
            );
            out_doc.add_part(default_part, content_type, empty.into_bytes())?;
            out_doc.add_relationship(new_main, rel_kind, Target::Part(default_part))?;
            default_part.to_string()
        }
    };

    let mut frags: Vec<(String, String)> = Vec::new();
    {
        let ot = old_doc.xml(old_part)?;
        let or = ot.root_element();
        let mut by_id: HashMap<String, NodeId> = HashMap::new();
        for c in ot.elements(or)? {
            if ot.is(c, Some(W), item_local)?
                && let Some(id) = ot.attribute(c, Some(W), "id")?
            {
                by_id.insert(id.into_owned(), c);
            }
        }
        for (old_id, new_id) in pending {
            if let Some(&node) = by_id.get(old_id) {
                frags.push((new_id.clone(), serialize_w_element(ot, node)?));
            }
        }
    }

    let nt = out_doc.xml(&new_part)?;
    let nr = nt.root_element();
    for (new_id, xml) in frags {
        for node in nt.parse_fragment(&xml, &[("w", W), ("r", R_NS)])? {
            nt.set_attribute(node, Some(W), "w:id", &new_id)?;
            nt.append(nr, node)?;
        }
    }
    Ok(())
}

fn collect_rels(doc: &mut Document, main: &str) -> Result<HashMap<String, RelInfo>, Error> {
    let rels = doc.relationships(main)?;
    let mut map = HashMap::with_capacity(rels.len());
    for r in rels {
        let (content_hash, content_type) = if let Some(part) = &r.part {
            let hash = doc.read_part(part).ok().map(|b| crate::sha256::hex(&b));
            let ct = doc.content_type(part);
            (hash, ct)
        } else {
            (None, None)
        };
        map.insert(
            r.id.clone(),
            RelInfo {
                id: r.id,
                kind: r.kind,
                target: r.target,
                external: r.external,
                part: r.part,
                content_hash,
                content_type,
            },
        );
    }
    Ok(map)
}

fn find_rel_part(rels: &HashMap<String, RelInfo>, kind: &str) -> Option<String> {
    rels.values()
        .find(|r| !r.external && r.kind == kind)
        .and_then(|r| r.part.clone())
}

fn collect_num_ids(doc: &mut Document, part: Option<&str>) -> Result<HashSet<String>, Error> {
    let Some(part) = part else {
        return Ok(HashSet::new());
    };
    let tree = doc.xml(part)?;
    let root = tree.root_element();
    let mut ids = HashSet::new();
    for c in tree.elements(root)? {
        if tree.is(c, Some(W), "num")?
            && let Some(nid) = tree.attribute(c, Some(W), "numId")?
        {
            ids.insert(nid.into_owned());
        }
    }
    Ok(ids)
}

type NoteMaps = (HashMap<String, String>, HashMap<String, String>, i64);

fn collect_note_maps(
    old_doc: &mut Document,
    new_doc: &mut Document,
    old_part: Option<&str>,
    new_part: Option<&str>,
    item_local: &str,
) -> Result<NoteMaps, Error> {
    let old_bytes = old_part.and_then(|p| old_doc.read_part(p).ok());
    let new_bytes = new_part.and_then(|p| new_doc.read_part(p).ok());
    if old_bytes.is_none() && new_bytes.is_none() {
        return Ok((HashMap::new(), HashMap::new(), 1));
    }
    if old_bytes == new_bytes {
        // Both documents have identical note parts — no remapping needed!
        return Ok((HashMap::new(), HashMap::new(), 1));
    }
    let old_map = collect_single_note_map(old_doc, old_part, item_local)?;
    let new_map = collect_single_note_map(new_doc, new_part, item_local)?;
    let max_id = new_map
        .keys()
        .filter_map(|k| k.parse::<i64>().ok())
        .max()
        .unwrap_or(0);
    Ok((old_map, new_map, (max_id + 1).max(1)))
}

fn collect_single_note_map(
    doc: &mut Document,
    part: Option<&str>,
    item_local: &str,
) -> Result<HashMap<String, String>, Error> {
    let Some(part) = part else {
        return Ok(HashMap::new());
    };
    let tree = doc.xml(part)?;
    let root = tree.root_element();
    let mut map = HashMap::new();
    for c in tree.elements(root)? {
        if tree.is(c, Some(W), item_local)?
            && let Some(id) = tree.attribute(c, Some(W), "id")?
        {
            map.insert(id.into_owned(), canonical_w_string(tree, c)?);
        }
    }
    Ok(map)
}

fn collect_bookmarks(
    doc: &mut Document,
    main: &str,
) -> Result<(HashSet<String>, HashSet<String>), Error> {
    let tree = doc.xml(main)?;
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    for n in tree.descendants(tree.root_element())? {
        if tree.is(n, Some(W), "bookmarkStart")? {
            if let Some(id) = tree.attribute(n, Some(W), "id")? {
                ids.insert(id.into_owned());
            }
            if let Some(name) = tree.attribute(n, Some(W), "name")? {
                names.insert(name.into_owned());
            }
        }
    }
    Ok((ids, names))
}
