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
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const WP_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const W14_NS: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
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

/// Toggle properties in WordprocessingML (`EG_RPrBase`, ECMA-376 §17.7.3).
/// Within style definitions, an enabled value (`val` absent / `"1"` / `"true"`)
/// XOR-toggles the inherited boolean value, while `"0"` / `"false"` explicitly
/// turns the property off.
const TOGGLE_RPR_PROPS: &[&str] = &[
    "b",
    "bCs",
    "caps",
    "emboss",
    "i",
    "iCs",
    "imprint",
    "outline",
    "shadow",
    "smallCaps",
    "strike",
    "vanish",
];

/// Boolean `CT_OnOff` run properties in `EG_RPrBase`.
const ONOFF_RPR_PROPS: &[&str] = &[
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
    "rtl",
    "cs",
    "specVanish",
    "oMath",
];

/// Boolean `CT_OnOff` paragraph properties in `CT_PPrBase`.
const ONOFF_PPR_PROPS: &[&str] = &[
    "keepNext",
    "keepLines",
    "pageBreakBefore",
    "widowControl",
    "suppressLineNumbers",
    "suppressAutoHyphens",
    "kinsoku",
    "wordWrap",
    "overflowPunct",
    "topLinePunct",
    "autoSpaceDE",
    "autoSpaceDN",
    "bidi",
    "adjustRightInd",
    "snapToGrid",
    "contextualSpacing",
    "mirrorIndents",
    "suppressOverlap",
];

/// Resolved property entry from `word/styles.xml`: canonical equality key plus
/// serialized XML fragment (using standard `w:` prefix) to splice into a
/// `*PrChange` snapshot when needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StyleProp {
    pub local: String,
    pub canon: String,
    pub xml: String,
    pub on_off: Option<bool>,
}

fn on_off_prop(local: &str, val: bool) -> StyleProp {
    StyleProp {
        local: local.to_string(),
        canon: if val {
            "onoff:1".to_string()
        } else {
            "onoff:0".to_string()
        },
        xml: if val {
            format!("<w:{local}/>")
        } else {
            format!("<w:{local} w:val=\"0\"/>")
        },
        on_off: Some(val),
    }
}

fn parse_on_off_val(tree: &Tree, node: NodeId) -> Result<bool, Error> {
    match tree.attribute(node, Some(W), "val")? {
        None => Ok(true),
        Some(v) => {
            Ok(!(v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off")))
        }
    }
}

/// Returns an explicit direct property XML fragment that cancels/resets an
/// inherited property when `old` had no effective value (default/off) and `new`
/// added an inherited property in `docDefaults` or a style.
fn cancel_inherited_prop(local: &str, is_ppr: bool) -> Option<StyleProp> {
    if is_ppr {
        if ONOFF_PPR_PROPS.contains(&local) {
            return Some(on_off_prop(local, false));
        }
        let xml = match local {
            "jc" => "<w:jc w:val=\"left\"/>",
            "spacing" => {
                "<w:spacing w:before=\"0\" w:beforeLines=\"0\" w:beforeAutospacing=\"0\" w:after=\"0\" w:afterLines=\"0\" w:afterAutospacing=\"0\" w:line=\"240\" w:lineRule=\"auto\"/>"
            }
            "ind" => "<w:ind w:left=\"0\" w:right=\"0\" w:firstLine=\"0\"/>",
            "shd" => "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"auto\"/>",
            "outlineLvl" => "<w:outlineLvl w:val=\"9\"/>",
            "numPr" => "<w:numPr><w:numId w:val=\"0\"/></w:numPr>",
            _ => return None,
        };
        return Some(StyleProp {
            local: local.to_string(),
            canon: format!("cancel:{local}"),
            xml: xml.to_string(),
            on_off: None,
        });
    }
    if ONOFF_RPR_PROPS.contains(&local) {
        return Some(on_off_prop(local, false));
    }
    let xml = match local {
        "u" => "<w:u w:val=\"none\"/>",
        "color" => "<w:color w:val=\"auto\"/>",
        "highlight" => "<w:highlight w:val=\"none\"/>",
        "vertAlign" => "<w:vertAlign w:val=\"baseline\"/>",
        "em" => "<w:em w:val=\"none\"/>",
        "effect" => "<w:effect w:val=\"none\"/>",
        "spacing" => "<w:spacing w:val=\"0\"/>",
        "position" => "<w:position w:val=\"0\"/>",
        "w" => "<w:w w:val=\"100\"/>",
        "kern" => "<w:kern w:val=\"0\"/>",
        "sz" => "<w:sz w:val=\"20\"/>",
        "szCs" => "<w:szCs w:val=\"20\"/>",
        "shd" => "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"auto\"/>",
        "bdr" => "<w:bdr w:val=\"none\"/>",
        _ => return None,
    };
    Some(StyleProp {
        local: local.to_string(),
        canon: format!("cancel:{local}"),
        xml: xml.to_string(),
        on_off: None,
    })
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
        // Normalize: boolean on/off properties whose effective state is false
        // are equivalent to absent.
        map.retain(|_, p| p.on_off != Some(false));
        map
    }

    /// Effective run properties inherited from `docDefaults`, `pStyle`, and `rStyle`,
    /// honoring WordprocessingML toggle-property semantics (ECMA-376 §17.7.3).
    pub(super) fn effective_rpr(
        &self,
        pstyle: Option<&str>,
        rstyle: Option<&str>,
    ) -> HashMap<String, StyleProp> {
        let mut map = HashMap::new();
        for p in &self.doc_default_rpr {
            map.insert(p.local.clone(), p.clone());
        }
        let apply_style_rpr = |map: &mut HashMap<String, StyleProp>, props: &[StyleProp]| {
            for p in props {
                if TOGGLE_RPR_PROPS.contains(&p.local.as_str()) {
                    let val = p.on_off.unwrap_or(true);
                    if val {
                        let prev = map.get(&p.local).and_then(|x| x.on_off).unwrap_or(false);
                        map.insert(p.local.clone(), on_off_prop(&p.local, !prev));
                    }
                    // Per ECMA-376 §17.7.3, an explicit false toggle in a style
                    // definition leaves the preceding effective value unchanged.
                } else {
                    map.insert(p.local.clone(), p.clone());
                }
            }
        };
        let psid = pstyle.or(self.default_para_style.as_deref());
        if let Some(id) = psid {
            for def in self.resolve_chain(id) {
                apply_style_rpr(&mut map, &def.rpr);
            }
        }
        let rsid = rstyle.or(self.default_run_style.as_deref());
        if let Some(id) = rsid {
            for def in self.resolve_chain(id) {
                if def.kind == "character" || def.is_default {
                    apply_style_rpr(&mut map, &def.rpr);
                }
            }
        }
        // Normalize: boolean on/off properties whose effective state is false
        // (including toggled-off properties) are equivalent to absent.
        map.retain(|_, p| p.on_off != Some(false));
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
        let is_on_off = if is_ppr {
            ONOFF_PPR_PROPS.contains(&name.local)
        } else {
            ONOFF_RPR_PROPS.contains(&name.local)
        };
        if is_on_off {
            let val = parse_on_off_val(tree, c)?;
            out.push(on_off_prop(name.local, val));
            continue;
        }
        let xml = serialize_w_element(tree, c)?;
        let canon = canonical_w_string(tree, c)?;
        out.push(StyleProp {
            local: name.local.to_string(),
            canon,
            xml,
            on_off: None,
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

#[derive(Debug, Clone)]
struct StyleRaw {
    canon: String,
    deps: Vec<String>,
    num_ids: Vec<String>,
}

pub(crate) struct PkgBridge {
    pub(super) old_rels: HashMap<String, RelInfo>,
    pub(super) new_rels: HashMap<String, RelInfo>,
    next_rid: u64,
    used_rids: HashSet<String>,
    used_parts: HashSet<String>,
    imported_rels: HashMap<String, String>,
    copied_parts: HashMap<String, String>,
    pending_parts: Vec<PendingPart>,
    pending_rels: Vec<PendingRel>,

    // Styles
    pub styles_differ: bool,
    old_styles_part: Option<String>,
    new_styles_part: Option<String>,
    pub(super) old_style_catalog: StyleCatalog,
    pub(super) new_style_catalog: StyleCatalog,
    old_style_raw: HashMap<String, StyleRaw>,
    new_style_raw: HashMap<String, StyleRaw>,
    used_style_ids: HashSet<String>,
    style_id_map: HashMap<String, String>,
    pending_styles: Vec<(String, String)>,

    // Numbering
    old_num_part: Option<String>,
    new_num_part: Option<String>,
    old_num_defs: HashMap<String, String>,
    new_num_defs: HashMap<String, String>,
    used_num_ids: HashSet<String>,
    next_num_id: i64,
    num_id_map: HashMap<String, String>,
    pending_nums: Vec<(String, String)>,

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

    // Bookmarks (story-wide pre-mapping from old bookmark IDs to output IDs)
    used_bookmark_ids: HashSet<String>,
    used_bookmark_names: HashSet<String>,
    bookmark_id_map: HashMap<String, String>,
    bookmark_name_map: HashMap<String, String>,
}

impl PkgBridge {
    pub(crate) fn new(
        old_doc: &mut Document,
        new_doc: &mut Document,
        old_main: &str,
        new_main: &str,
        ids: &mut Ids,
    ) -> Result<Self, Error> {
        let old_rels = collect_rels(old_doc, old_main)?;
        let new_rels = collect_rels(new_doc, new_main)?;
        let next_rid = new_doc.next_relationship_id(new_main)?;
        let used_rids: HashSet<String> = new_rels.keys().cloned().collect();
        let used_parts: HashSet<String> = new_doc.parts().map(|p| p.to_ascii_lowercase()).collect();

        // Numbering first so style canonicalization can fingerprint `w:numId`.
        let old_num_part = find_rel_part(&old_rels, NUMBERING_REL);
        let new_num_part = find_rel_part(&new_rels, NUMBERING_REL);
        let old_num_bytes = old_num_part
            .as_deref()
            .and_then(|p| old_doc.read_part(p).ok());
        let new_num_bytes = new_num_part
            .as_deref()
            .and_then(|p| new_doc.read_part(p).ok());
        let nums_differ = old_num_bytes != new_num_bytes;
        let (old_num_defs, new_num_defs) = if nums_differ {
            (
                collect_num_defs(old_doc, old_num_part.as_deref())?,
                collect_num_defs(new_doc, new_num_part.as_deref())?,
            )
        } else {
            (HashMap::new(), HashMap::new())
        };
        let used_num_ids: HashSet<String> = new_num_defs.keys().cloned().collect();
        let next_num_id = new_num_defs
            .keys()
            .filter_map(|k| k.parse::<i64>().ok())
            .max()
            .unwrap_or(0)
            .saturating_add(1)
            .max(1);

        let old_styles_part = find_rel_part(&old_rels, STYLES_REL);
        let new_styles_part = find_rel_part(&new_rels, STYLES_REL);
        let old_styles_bytes = old_styles_part
            .as_deref()
            .and_then(|p| old_doc.read_part(p).ok());
        let new_styles_bytes = new_styles_part
            .as_deref()
            .and_then(|p| new_doc.read_part(p).ok());
        let styles_differ = old_styles_bytes != new_styles_bytes || nums_differ;

        let (old_style_catalog, new_style_catalog, old_style_raw, new_style_raw) = if styles_differ
        {
            (
                StyleCatalog::from_doc(old_doc, old_styles_part.as_deref())?,
                StyleCatalog::from_doc(new_doc, new_styles_part.as_deref())?,
                collect_style_raw(old_doc, old_styles_part.as_deref(), &old_num_defs)?,
                collect_style_raw(new_doc, new_styles_part.as_deref(), &new_num_defs)?,
            )
        } else {
            (
                StyleCatalog::default(),
                StyleCatalog::default(),
                HashMap::new(),
                HashMap::new(),
            )
        };
        let used_style_ids: HashSet<String> = new_style_raw.keys().cloned().collect();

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

        let (used_bookmark_ids, used_bookmark_names, bookmark_id_map, bookmark_name_map) =
            premap_bookmarks(old_doc, new_doc, old_main, new_main, ids)?;

        Ok(Self {
            old_rels,
            new_rels,
            next_rid,
            used_rids,
            used_parts,
            imported_rels: HashMap::new(),
            copied_parts: HashMap::new(),
            pending_parts: Vec::new(),
            pending_rels: Vec::new(),
            styles_differ,
            old_styles_part,
            new_styles_part,
            old_style_catalog,
            new_style_catalog,
            old_style_raw,
            new_style_raw,
            used_style_ids,
            style_id_map: HashMap::new(),
            pending_styles: Vec::new(),
            old_num_part,
            new_num_part,
            old_num_defs,
            new_num_defs,
            used_num_ids,
            next_num_id,
            num_id_map: HashMap::new(),
            pending_nums: Vec::new(),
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
            bookmark_id_map,
            bookmark_name_map,
        })
    }

    /// Canonical fingerprint for a `w:numId` value so numbering-definition-only
    /// changes are detected in paragraph and style comparisons.
    pub(super) fn canon_num_value(&self, is_old: bool, num_id: &str) -> String {
        if num_id == "0" || num_id.is_empty() {
            return format!("raw:{num_id}");
        }
        let map = if is_old {
            &self.old_num_defs
        } else {
            &self.new_num_defs
        };
        match map.get(num_id) {
            Some(def) => format!("num:{def}"),
            None => format!("raw:{num_id}"),
        }
    }

    /// Canonical fingerprint for a footnote reference ID so content-only
    /// footnote edits are detected.
    pub(super) fn canon_footnote_value(&self, is_old: bool, id: &str) -> String {
        let map = if is_old {
            &self.old_footnotes
        } else {
            &self.new_footnotes
        };
        match map.get(id) {
            Some(c) => format!("fn:{c}"),
            None => format!("raw:{id}"),
        }
    }

    /// Canonical fingerprint for an endnote reference ID so content-only
    /// endnote edits are detected.
    pub(super) fn canon_endnote_value(&self, is_old: bool, id: &str) -> String {
        let map = if is_old {
            &self.old_endnotes
        } else {
            &self.new_endnotes
        };
        match map.get(id) {
            Some(c) => format!("en:{c}"),
            None => format!("raw:{id}"),
        }
    }

    /// Canonical fingerprint for a comment reference ID so content-only
    /// comment edits are detected.
    pub(super) fn canon_comment_value(&self, is_old: bool, id: &str) -> String {
        let map = if is_old {
            &self.old_comments
        } else {
            &self.new_comments
        };
        match map.get(id) {
            Some(c) => format!("cm:{c}"),
            None => format!("raw:{id}"),
        }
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
    pub(crate) fn import_rel(&mut self, old_rid: &str) -> Option<String> {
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

    fn styles_equivalent(&self, style_id: &str, visiting: &mut HashSet<String>) -> bool {
        if !visiting.insert(style_id.to_string()) {
            return true;
        }
        let (Some(o), Some(n)) = (
            self.old_style_raw.get(style_id),
            self.new_style_raw.get(style_id),
        ) else {
            return false;
        };
        if o.canon != n.canon {
            return false;
        }
        for dep in &o.deps {
            if !self.styles_equivalent(dep, visiting) {
                return false;
            }
        }
        true
    }

    /// Maps an old `styleId` to a compatible `styleId` in `out_doc`.
    ///
    /// If `new` already defines the same `styleId` with an identical definition
    /// (including transitive `basedOn`/`next`/`link` chains and referenced
    /// numbering), reuses it. Otherwise imports the old definition (under the
    /// same ID if free, or a fresh `<id>_old<k>` ID on collision) and
    /// recursively remaps its dependency chain.
    pub(crate) fn map_style_id(&mut self, style_id: &str) -> String {
        if !self.styles_differ || style_id.is_empty() {
            return style_id.to_string();
        }
        if let Some(mapped) = self.style_id_map.get(style_id) {
            return mapped.clone();
        }
        if !self.old_style_raw.contains_key(style_id) {
            return style_id.to_string();
        }
        if self.styles_equivalent(style_id, &mut HashSet::new()) {
            self.style_id_map
                .insert(style_id.to_string(), style_id.to_string());
            return style_id.to_string();
        }
        let target_id = if self.used_style_ids.insert(style_id.to_string()) {
            style_id.to_string()
        } else {
            let mut k = 1u32;
            loop {
                let cand = format!("{style_id}_old{k}");
                if self.used_style_ids.insert(cand.clone()) {
                    break cand;
                }
                k += 1;
            }
        };
        // Insert before recursing so cycles (e.g. mutual `link`) terminate.
        self.style_id_map
            .insert(style_id.to_string(), target_id.clone());
        self.pending_styles
            .push((style_id.to_string(), target_id.clone()));

        let (deps, num_ids) = match self.old_style_raw.get(style_id) {
            Some(raw) => (raw.deps.clone(), raw.num_ids.clone()),
            None => (Vec::new(), Vec::new()),
        };
        for dep in deps {
            self.map_style_id(&dep);
        }
        for nid in num_ids {
            self.map_num_id(&nid);
        }
        target_id
    }

    /// Maps an old `w:numId` to a compatible `numId` in `out_doc`.
    ///
    /// If `new` defines the same `numId` with an identical effective numbering
    /// definition, reuses it. Otherwise imports the old definition under the
    /// same ID (if free) or a newly allocated unique `numId`.
    pub(crate) fn map_num_id(&mut self, num_id: &str) -> String {
        if num_id == "0" || num_id.is_empty() {
            return num_id.to_string();
        }
        if let Some(mapped) = self.num_id_map.get(num_id) {
            return mapped.clone();
        }
        let Some(old_def) = self.old_num_defs.get(num_id) else {
            return num_id.to_string();
        };
        if self.new_num_defs.get(num_id) == Some(old_def) {
            self.num_id_map
                .insert(num_id.to_string(), num_id.to_string());
            return num_id.to_string();
        }
        let target_id = if self.used_num_ids.insert(num_id.to_string()) {
            if let Ok(v) = num_id.parse::<i64>() {
                self.next_num_id = self.next_num_id.max(v.saturating_add(1));
            }
            num_id.to_string()
        } else {
            loop {
                let cand = self.next_num_id.to_string();
                self.next_num_id += 1;
                if self.used_num_ids.insert(cand.clone()) {
                    break cand;
                }
            }
        };
        self.num_id_map
            .insert(num_id.to_string(), target_id.clone());
        self.pending_nums
            .push((num_id.to_string(), target_id.clone()));
        target_id
    }

    pub(crate) fn map_footnote_id(&mut self, old_id: &str) -> String {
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

    /// Allocates a distinct destination footnote id for every call (used when
    /// copying `#keep` blocks so repeated keeps never share one footnote id).
    pub(crate) fn map_footnote_id_unique(&mut self, old_id: &str) -> String {
        let Some(old_hash) = self.old_footnotes.get(old_id).cloned() else {
            return old_id.to_string();
        };
        let new_id = if !self.new_footnotes.contains_key(old_id) {
            old_id.to_string()
        } else {
            loop {
                let id = self.next_footnote_id.to_string();
                self.next_footnote_id += 1;
                if !self.new_footnotes.contains_key(&id) {
                    break id;
                }
            }
        };
        self.new_footnotes.insert(new_id.clone(), old_hash);
        self.pending_footnotes
            .push((old_id.to_string(), new_id.clone()));
        new_id
    }

    pub(crate) fn map_endnote_id(&mut self, old_id: &str) -> String {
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

    /// Allocates a distinct destination endnote id for every call.
    pub(crate) fn map_endnote_id_unique(&mut self, old_id: &str) -> String {
        let Some(old_hash) = self.old_endnotes.get(old_id).cloned() else {
            return old_id.to_string();
        };
        let new_id = if !self.new_endnotes.contains_key(old_id) {
            old_id.to_string()
        } else {
            loop {
                let id = self.next_endnote_id.to_string();
                self.next_endnote_id += 1;
                if !self.new_endnotes.contains_key(&id) {
                    break id;
                }
            }
        };
        self.new_endnotes.insert(new_id.clone(), old_hash);
        self.pending_endnotes
            .push((old_id.to_string(), new_id.clone()));
        new_id
    }

    pub(crate) fn map_comment_id(&mut self, old_id: &str) -> String {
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

    pub(crate) fn map_bookmark_start(
        &mut self,
        old_id: &str,
        old_name: Option<&str>,
        ids: &mut Ids,
    ) -> (String, Option<String>) {
        if let Some(existing) = self.bookmark_id_map.get(old_id) {
            let mapped_name = self
                .bookmark_name_map
                .get(old_id)
                .cloned()
                .or_else(|| old_name.map(str::to_string));
            return (existing.clone(), mapped_name);
        }
        let new_id = if !old_id.is_empty() && self.used_bookmark_ids.insert(old_id.to_string()) {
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
            let mapped = if self.used_bookmark_names.insert(name.to_string()) {
                name.to_string()
            } else {
                let mut k = 1u32;
                loop {
                    let cand = format!("{name}_old{k}");
                    if self.used_bookmark_names.insert(cand.clone()) {
                        break cand;
                    }
                    k += 1;
                }
            };
            self.bookmark_name_map
                .insert(old_id.to_string(), mapped.clone());
            mapped
        });
        (new_id, new_name)
    }

    pub(crate) fn map_bookmark_end(&self, old_id: &str) -> Option<String> {
        self.bookmark_id_map.get(old_id).cloned()
    }

    pub(super) fn mapped_bookmark_id(&self, old_id: &str) -> Option<&str> {
        self.bookmark_id_map.get(old_id).map(String::as_str)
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
                if !old_direct_locals.contains(k) {
                    if let Some(op) = ov {
                        restore.push(op.clone());
                    } else if let Some(cancel) = cancel_inherited_prop(k, true) {
                        restore.push(cancel);
                    }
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
                if !old_direct_locals.contains(k) {
                    if let Some(op) = ov {
                        restore.push(op.clone());
                    } else if let Some(cancel) = cancel_inherited_prop(k, false) {
                        restore.push(cancel);
                    }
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

    /// Applies all queued package imports (parts, relationships, notes,
    /// comments, styles, numbering) to `out_doc`.
    pub(crate) fn apply_pending(
        &mut self,
        old_doc: &mut Document,
        out_doc: &mut Document,
        new_main: &str,
        ids: &mut Ids,
        keep_state: Option<&mut KeepIdState>,
    ) -> Result<(), Error> {
        let mut owned_state;
        let keep_state = match keep_state {
            Some(ks) => ks,
            None => {
                let parts = collect_story_parts(out_doc, new_main)?;
                owned_state = KeepIdState::collect_parts(out_doc, &parts)?;
                &mut owned_state
            }
        };
        let pending_parts = std::mem::take(&mut self.pending_parts);
        for p in &pending_parts {
            self.copy_part_with_rels(old_doc, out_doc, &p.old_part, &p.new_part, &p.content_type)?;
        }
        for r in &self.pending_rels {
            let target = if r.external {
                Target::External(&r.target)
            } else {
                Target::Part(&r.target)
            };
            out_doc.add_relationship_as(new_main, &r.id, &r.kind, target)?;
        }

        // Import notes/comments before styles/numbering so any styles or
        // numbering referenced inside imported notes are also queued.
        if !self.pending_footnotes.is_empty()
            && let Some(old_fp) = self.old_footnotes_part.clone()
        {
            let pending = self.pending_footnotes.clone();
            let new_fp = self.new_footnotes_part.clone();
            self.import_pending_notes(
                old_doc,
                out_doc,
                new_main,
                &old_fp,
                new_fp.as_deref(),
                &pending,
                "footnote",
                "footnotes",
                "word/footnotes.xml",
                FOOTNOTES_REL,
                FOOTNOTES_CT,
                ids,
                keep_state,
            )?;
        }

        if !self.pending_endnotes.is_empty()
            && let Some(old_ep) = self.old_endnotes_part.clone()
        {
            let pending = self.pending_endnotes.clone();
            let new_ep = self.new_endnotes_part.clone();
            self.import_pending_notes(
                old_doc,
                out_doc,
                new_main,
                &old_ep,
                new_ep.as_deref(),
                &pending,
                "endnote",
                "endnotes",
                "word/endnotes.xml",
                ENDNOTES_REL,
                ENDNOTES_CT,
                ids,
                keep_state,
            )?;
        }

        if !self.pending_comments.is_empty()
            && let Some(old_cp) = self.old_comments_part.clone()
        {
            let pending = self.pending_comments.clone();
            let new_cp = self.new_comments_part.clone();
            self.import_pending_notes(
                old_doc,
                out_doc,
                new_main,
                &old_cp,
                new_cp.as_deref(),
                &pending,
                "comment",
                "comments",
                "word/comments.xml",
                COMMENTS_REL,
                COMMENTS_CT,
                ids,
                keep_state,
            )?;
        }

        if !self.pending_styles.is_empty()
            && let Some(old_sp) = self.old_styles_part.clone()
        {
            self.import_pending_styles(old_doc, out_doc, new_main, &old_sp)?;
        }

        if !self.pending_nums.is_empty()
            && let Some(old_np) = self.old_num_part.clone()
        {
            self.import_pending_numbering(old_doc, out_doc, new_main, &old_np)?;
        }

        Ok(())
    }

    /// Copies an internal part from `old_doc` into `out_doc`, recursively
    /// importing any relationships owned by that part (e.g. external links or
    /// sub-parts). Records `old_part -> new_part` before recursing so self- and
    /// mutual relationship cycles reuse the already-allocated destination part.
    fn copy_part_with_rels(
        &mut self,
        old_doc: &mut Document,
        out_doc: &mut Document,
        old_part: &str,
        new_part: &str,
        content_type: &str,
    ) -> Result<(), Error> {
        self.copied_parts
            .entry(old_part.to_ascii_lowercase())
            .or_insert_with(|| new_part.to_string());
        let bytes = old_doc.read_part(old_part)?;
        out_doc.add_part(new_part, content_type, bytes)?;
        let sub_rels = collect_rels(old_doc, old_part)?;
        for r in sub_rels.values() {
            if r.external {
                out_doc.add_relationship_as(
                    new_part,
                    &r.id,
                    &r.kind,
                    Target::External(&r.target),
                )?;
            } else if let Some(sub_old_part) = &r.part {
                let sub_key = sub_old_part.to_ascii_lowercase();
                let sub_new_part = if let Some(existing) = self.copied_parts.get(&sub_key) {
                    existing.clone()
                } else {
                    let allocated = self.alloc_part_name(sub_old_part);
                    let sub_ct = r
                        .content_type
                        .clone()
                        .unwrap_or_else(|| "application/octet-stream".to_string());
                    self.copy_part_with_rels(old_doc, out_doc, sub_old_part, &allocated, &sub_ct)?;
                    allocated
                };
                out_doc.add_relationship_as(
                    new_part,
                    &r.id,
                    &r.kind,
                    Target::Part(&sub_new_part),
                )?;
            }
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

        let mut frags: Vec<(String, String, String)> = Vec::new();
        let old_ignorable = {
            let old_tree = old_doc.xml(old_styles_part)?;
            let old_root = old_tree.root_element();
            let ign = collect_root_ignorable(old_tree)?;
            let mut old_style_nodes: HashMap<String, NodeId> = HashMap::new();
            for st in old_tree.elements(old_root)? {
                if old_tree.is(st, Some(W), "style")?
                    && let Some(sid) = old_tree.attribute(st, Some(W), "styleId")?
                {
                    old_style_nodes.insert(sid.into_owned(), st);
                }
            }
            for (old_id, target_id) in &self.pending_styles {
                if let Some(&node) = old_style_nodes.get(old_id) {
                    frags.push((
                        old_id.clone(),
                        target_id.clone(),
                        old_tree.serialize_node(node)?,
                    ));
                }
            }
            ign
        };

        let new_tree = out_doc.xml(&new_styles_part)?;
        merge_root_ignorable(new_tree, &old_ignorable)?;
        let new_root = new_tree.root_element();
        for (old_id, target_id, xml) in frags {
            for node in new_tree.parse_fragment(&xml, &[("w", W), ("r", R_NS)])? {
                new_tree.set_attribute(node, Some(W), "w:styleId", &target_id)?;
                // Imported styles from `old` must never become default styles
                // in `out_doc`, even when their `styleId` did not collide.
                let _ = new_tree.remove_attribute(node, Some(W), "default");
                if target_id != old_id
                    && let Some(name_el) = new_tree.child(node, Some(W), "name")?
                    && let Some(old_name) = new_tree.attribute(name_el, Some(W), "val")?
                {
                    let renamed = format!("{old_name} ({target_id})");
                    new_tree.set_attribute(name_el, Some(W), "w:val", &renamed)?;
                }
                for dep_tag in ["basedOn", "next", "link"] {
                    if let Some(d) = new_tree.child(node, Some(W), dep_tag)?
                        && let Some(val) = new_tree
                            .attribute(d, Some(W), "val")?
                            .map(|v| v.into_owned())
                        && let Some(mapped) = self.style_id_map.get(&val)
                    {
                        new_tree.set_attribute(d, Some(W), "w:val", mapped)?;
                    }
                }
                let num_nodes: Vec<NodeId> = new_tree
                    .descendants(node)?
                    .filter(|&n| new_tree.is(n, Some(W), "numId").unwrap_or(false))
                    .collect();
                for n in num_nodes {
                    if let Some(val) = new_tree
                        .attribute(n, Some(W), "val")?
                        .map(|v| v.into_owned())
                        && let Some(mapped) = self.num_id_map.get(&val)
                    {
                        new_tree.set_attribute(n, Some(W), "w:val", mapped)?;
                    }
                }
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
                    existing_abs.insert(aid_s, canonical_abstract_num(nt, c)?);
                }
            }
        }

        let mut abs_to_add: Vec<(String, String)> = Vec::new();
        let mut num_to_add: Vec<(String, Option<String>, String)> = Vec::new();
        let mut abs_remap: HashMap<String, String> = HashMap::new();

        let old_ignorable = {
            let ot = old_doc.xml(old_num_part)?;
            let or = ot.root_element();
            let ign = collect_root_ignorable(ot)?;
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

            for (old_nid, target_nid) in &self.pending_nums {
                let Some(&num_node) = old_num_nodes.get(old_nid) else {
                    continue;
                };
                let num_xml = ot.serialize_node(num_node)?;
                let mut mapped_aid_opt = None;
                if let Some(abs_ref) = ot.child(num_node, Some(W), "abstractNumId")?
                    && let Some(old_aid) = ot.attribute(abs_ref, Some(W), "val")?
                {
                    let old_aid = old_aid.into_owned();
                    let mapped_aid = if let Some(m) = abs_remap.get(&old_aid) {
                        m.clone()
                    } else if let Some(&abs_node) = old_abs_nodes.get(&old_aid) {
                        let old_canon = canonical_abstract_num(ot, abs_node)?;
                        if existing_abs.get(&old_aid) == Some(&old_canon) {
                            abs_remap.insert(old_aid.clone(), old_aid.clone());
                            old_aid.clone()
                        } else {
                            let target_aid = if !existing_abs.contains_key(&old_aid) {
                                if let Ok(v) = old_aid.parse::<i64>() {
                                    max_abs_id = max_abs_id.max(v);
                                }
                                old_aid.clone()
                            } else {
                                loop {
                                    max_abs_id += 1;
                                    let cand = max_abs_id.to_string();
                                    if !existing_abs.contains_key(&cand) {
                                        break cand;
                                    }
                                }
                            };
                            let abs_xml = ot.serialize_node(abs_node)?;
                            existing_abs.insert(target_aid.clone(), old_canon);
                            abs_remap.insert(old_aid.clone(), target_aid.clone());
                            abs_to_add.push((target_aid.clone(), abs_xml));
                            target_aid
                        }
                    } else {
                        old_aid.clone()
                    };
                    mapped_aid_opt = Some(mapped_aid);
                }
                num_to_add.push((target_nid.clone(), mapped_aid_opt, num_xml));
            }
            ign
        };

        let nt = out_doc.xml(&new_num_part)?;
        merge_root_ignorable(nt, &old_ignorable)?;
        let nr = nt.root_element();
        let first_num = nt.child(nr, Some(W), "num")?;
        let mac_cleanup = nt.child(nr, Some(W), "numIdMacAtCleanup")?;
        for (target_aid, xml) in abs_to_add {
            for node in nt.parse_fragment(&xml, &[("w", W), ("r", R_NS)])? {
                nt.set_attribute(node, Some(W), "w:abstractNumId", &target_aid)?;
                match first_num.or(mac_cleanup) {
                    Some(anchor) => nt.insert_before(anchor, node)?,
                    None => nt.append(nr, node)?,
                }
            }
        }
        for (target_nid, mapped_aid_opt, xml) in num_to_add {
            for node in nt.parse_fragment(&xml, &[("w", W), ("r", R_NS)])? {
                nt.set_attribute(node, Some(W), "w:numId", &target_nid)?;
                if let Some(mapped_aid) = &mapped_aid_opt
                    && let Some(abs_ref) = nt.child(node, Some(W), "abstractNumId")?
                {
                    nt.set_attribute(abs_ref, Some(W), "w:val", mapped_aid)?;
                }
                match mac_cleanup {
                    Some(anchor) => nt.insert_before(anchor, node)?,
                    None => nt.append(nr, node)?,
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn import_pending_notes(
        &mut self,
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
        ids: &mut Ids,
        keep_state: &mut KeepIdState,
    ) -> Result<(), Error> {
        let new_part = match new_part_opt {
            Some(p) => p.to_string(),
            None => {
                let body = if matches!(item_local, "footnote" | "endnote") {
                    format!(
                        "<w:{item_local} w:type=\"separator\" w:id=\"-1\"><w:p><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr><w:r><w:separator/></w:r></w:p></w:{item_local}>\
                         <w:{item_local} w:type=\"continuationSeparator\" w:id=\"0\"><w:p><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr><w:r><w:continuationSeparator/></w:r></w:p></w:{item_local}>"
                    )
                } else {
                    String::new()
                };
                let empty = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n<w:{root_local} xmlns:w=\"{W}\" xmlns:r=\"{R_NS}\">{body}</w:{root_local}>"
                );
                out_doc.add_part(default_part, content_type, empty.into_bytes())?;
                out_doc.add_relationship(new_main, rel_kind, Target::Part(default_part))?;
                default_part.to_string()
            }
        };

        let old_part_rels = collect_rels(old_doc, old_part)?;
        let mut new_part_rels = collect_rels(out_doc, &new_part)?;
        let mut next_rid = out_doc.next_relationship_id(&new_part)?;
        let mut used_rids: HashSet<String> = new_part_rels.keys().cloned().collect();
        let mut imported_part_rels: HashMap<String, String> = HashMap::new();
        let mut pending_part_parts: Vec<PendingPart> = Vec::new();
        let mut pending_part_rels: Vec<PendingRel> = Vec::new();

        let mut frags: Vec<(String, String)> = Vec::new();
        let old_ignorable = {
            let ot = old_doc.xml(old_part)?;
            let or = ot.root_element();
            let ign = collect_root_ignorable(ot)?;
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
                    frags.push((new_id.clone(), ot.serialize_node(node)?));
                }
            }
            ign
        };

        {
            let nt = out_doc.xml(&new_part)?;
            merge_root_ignorable(nt, &old_ignorable)?;
            let nr = nt.root_element();
            for (new_id, xml) in frags {
                for node in nt.parse_fragment(&xml, &[("w", W), ("r", R_NS)])? {
                    nt.set_attribute(node, Some(W), "w:id", &new_id)?;
                    // Remap relationships, styles, numbering, and collision-safe
                    // internal identities (paragraph, bookmark, SDT, drawing,
                    // revision IDs) inside the imported note/comment.
                    let mut active_bookmarks: HashMap<String, String> = HashMap::new();
                    let mut renamed_bookmarks: HashMap<String, String> = HashMap::new();
                    let mut orphan_bookmark_ends: Vec<NodeId> = Vec::new();
                    let all_nodes: Vec<NodeId> =
                        std::iter::once(node).chain(nt.descendants(node)?).collect();
                    for n in all_nodes {
                        let elem_name = nt
                            .name(n)?
                            .map(|nm| (nm.namespace.map(str::to_string), nm.local.to_string()));
                        let parent_w_local = nt.parent(n)?.and_then(|p| {
                            nt.name(p)
                                .ok()
                                .flatten()
                                .filter(|nm| nm.namespace == Some(W))
                                .map(|nm| nm.local.to_string())
                        });
                        if let Some((Some(ens), elocal)) = &elem_name
                            && ens == W
                        {
                            if elocal == "bookmarkStart" {
                                let old_id = nt
                                    .attribute(n, Some(W), "id")?
                                    .map(|v| v.into_owned())
                                    .unwrap_or_default();
                                let new_bm_id = keep_state.alloc_bookmark_id(&old_id, ids);
                                active_bookmarks.insert(old_id, new_bm_id.clone());
                                nt.set_attribute(n, Some(W), "w:id", &new_bm_id)?;
                                if let Some(old_name) =
                                    nt.attribute(n, Some(W), "name")?.map(|v| v.into_owned())
                                {
                                    let new_name = keep_state.alloc_bookmark_name(&old_name);
                                    if new_name != old_name {
                                        renamed_bookmarks.insert(old_name, new_name.clone());
                                        nt.set_attribute(n, Some(W), "w:name", &new_name)?;
                                    }
                                }
                                continue;
                            }
                            if elocal == "bookmarkEnd" {
                                let old_id = nt
                                    .attribute(n, Some(W), "id")?
                                    .map(|v| v.into_owned())
                                    .unwrap_or_default();
                                if let Some(mapped_id) = active_bookmarks.remove(&old_id) {
                                    nt.set_attribute(n, Some(W), "w:id", &mapped_id)?;
                                } else {
                                    orphan_bookmark_ends.push(n);
                                }
                                continue;
                            }
                        }

                        let is_drawing_id_elem = elem_name.as_ref().is_some_and(|(ens, elocal)| {
                            (ens.as_deref() == Some(WP_NS) && elocal == "docPr")
                                || elocal == "cNvPr"
                        });
                        let is_sdt_id_elem = elem_name.as_ref().is_some_and(|(ens, elocal)| {
                            ens.as_deref() == Some(W) && elocal == "id"
                        }) && parent_w_local.as_deref() == Some("sdtPr");
                        let is_rev_elem = elem_name.as_ref().is_some_and(|(ens, elocal)| {
                            is_revision_id_elem(ens.as_deref(), elocal)
                        });

                        let attrs: Vec<(Option<String>, String, String, String)> = nt
                            .attributes(n)?
                            .into_iter()
                            .map(|a| {
                                let aq = if a.name.prefix.is_empty() {
                                    if a.name.namespace == Some(R_NS) {
                                        format!("r:{}", a.name.local)
                                    } else if a.name.namespace == Some(W) {
                                        format!("w:{}", a.name.local)
                                    } else {
                                        a.name.local.to_string()
                                    }
                                } else {
                                    format!("{}:{}", a.name.prefix, a.name.local)
                                };
                                (
                                    a.name.namespace.map(str::to_string),
                                    a.name.local.to_string(),
                                    aq,
                                    a.value.into_owned(),
                                )
                            })
                            .collect();
                        for (ans, alocal, aqname, aval) in attrs {
                            if ans.as_deref() == Some(W14_NS) && alocal == "paraId" {
                                let final_val = match u32::from_str_radix(aval.trim(), 16) {
                                    Ok(v) if ids.reserve_para(v) => aval,
                                    _ => format!("{:08X}", ids.para()),
                                };
                                nt.set_attribute(n, Some(W14_NS), &aqname, &final_val)?;
                                continue;
                            }
                            if is_sdt_id_elem && ans.as_deref() == Some(W) && alocal == "val" {
                                let mapped = keep_state.alloc_sdt_id(&aval);
                                nt.set_attribute(n, Some(W), &aqname, &mapped)?;
                                continue;
                            }
                            if is_drawing_id_elem && ans.is_none() && alocal == "id" {
                                let final_val = match aval.trim().parse::<u64>() {
                                    Ok(v) if ids.reserve_drawing(v) => aval,
                                    _ => ids.drawing().to_string(),
                                };
                                nt.set_attribute(n, None, &aqname, &final_val)?;
                                continue;
                            }
                            if is_rev_elem && ans.as_deref() == Some(W) && alocal == "id" {
                                let final_val = match aval.trim().parse::<u64>() {
                                    Ok(v) if ids.reserve_revision(v) => aval,
                                    _ => ids.revision().to_string(),
                                };
                                nt.set_attribute(n, Some(W), &aqname, &final_val)?;
                                continue;
                            }
                            if ans.as_deref() == Some(R_NS)
                                && matches!(alocal.as_str(), "id" | "embed" | "link")
                                && let Some(mapped) = import_rel_into(
                                    &aval,
                                    &old_part_rels,
                                    &mut new_part_rels,
                                    &mut imported_part_rels,
                                    &mut next_rid,
                                    &mut used_rids,
                                    &mut self.used_parts,
                                    &mut pending_part_parts,
                                    &mut pending_part_rels,
                                )
                            {
                                nt.set_attribute(n, Some(R_NS), &aqname, &mapped)?;
                            }
                            if let Some((Some(ens), elocal)) = &elem_name
                                && ens == W
                                && ans.as_deref() == Some(W)
                                && alocal == "val"
                            {
                                if matches!(elocal.as_str(), "pStyle" | "rStyle" | "tblStyle") {
                                    let mapped = self.map_style_id(&aval);
                                    if mapped != aval {
                                        nt.set_attribute(n, Some(W), "w:val", &mapped)?;
                                    }
                                } else if elocal == "numId" {
                                    let mapped = self.map_num_id(&aval);
                                    if mapped != aval {
                                        nt.set_attribute(n, Some(W), "w:val", &mapped)?;
                                    }
                                }
                            }
                        }
                    }
                    for orphan in orphan_bookmark_ends {
                        nt.detach(orphan)?;
                    }
                    for mapped_id in active_bookmarks.values() {
                        let end_el = nt.create_element(Some(W), "w:bookmarkEnd")?;
                        nt.set_attribute(end_el, Some(W), "w:id", mapped_id)?;
                        nt.append(node, end_el)?;
                    }
                    if !renamed_bookmarks.is_empty() {
                        remap_bookmark_refs(nt, node, &renamed_bookmarks)?;
                    }
                    nt.append(nr, node)?;
                }
            }
        }

        for p in &pending_part_parts {
            self.copy_part_with_rels(old_doc, out_doc, &p.old_part, &p.new_part, &p.content_type)?;
        }
        for r in &pending_part_rels {
            let target = if r.external {
                Target::External(&r.target)
            } else {
                Target::Part(&r.target)
            };
            out_doc.add_relationship_as(&new_part, &r.id, &r.kind, target)?;
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn import_rel_into(
    old_rid: &str,
    old_rels: &HashMap<String, RelInfo>,
    new_rels: &mut HashMap<String, RelInfo>,
    imported_rels: &mut HashMap<String, String>,
    next_rid: &mut u64,
    used_rids: &mut HashSet<String>,
    used_parts: &mut HashSet<String>,
    pending_parts: &mut Vec<PendingPart>,
    pending_rels: &mut Vec<PendingRel>,
) -> Option<String> {
    if let Some(mapped) = imported_rels.get(old_rid) {
        return Some(mapped.clone());
    }
    let old_rel = old_rels.get(old_rid)?.clone();

    let alloc_rid =
        |preferred: Option<&str>, next_rid: &mut u64, used_rids: &mut HashSet<String>| -> String {
            if let Some(p) = preferred
                && !p.is_empty()
                && !used_rids.contains(p)
            {
                used_rids.insert(p.to_string());
                return p.to_string();
            }
            loop {
                let id = format!("rId{}", *next_rid);
                *next_rid += 1;
                if used_rids.insert(id.clone()) {
                    return id;
                }
            }
        };

    if old_rel.external {
        if let Some(nr) = new_rels.get(old_rid)
            && nr.external
            && nr.kind == old_rel.kind
            && nr.target == old_rel.target
        {
            imported_rels.insert(old_rid.to_string(), old_rid.to_string());
            return Some(old_rid.to_string());
        }
        if let Some(nr) = new_rels
            .values()
            .find(|nr| nr.external && nr.kind == old_rel.kind && nr.target == old_rel.target)
        {
            let id = nr.id.clone();
            imported_rels.insert(old_rid.to_string(), id.clone());
            return Some(id);
        }
        let new_id = alloc_rid(Some(old_rid), next_rid, used_rids);
        pending_rels.push(PendingRel {
            id: new_id.clone(),
            kind: old_rel.kind.clone(),
            external: true,
            target: old_rel.target.clone(),
        });
        new_rels.insert(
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
        imported_rels.insert(old_rid.to_string(), new_id.clone());
        return Some(new_id);
    }

    let old_part = old_rel.part.as_ref()?;
    let old_hash = old_rel.content_hash.as_ref()?;
    if let Some(nr) = new_rels.get(old_rid)
        && !nr.external
        && nr.kind == old_rel.kind
        && nr.content_hash.as_deref() == Some(old_hash.as_str())
    {
        imported_rels.insert(old_rid.to_string(), old_rid.to_string());
        return Some(old_rid.to_string());
    }
    if let Some(nr) = new_rels.values().find(|nr| {
        !nr.external
            && nr.kind == old_rel.kind
            && nr.content_hash.as_deref() == Some(old_hash.as_str())
    }) {
        let id = nr.id.clone();
        imported_rels.insert(old_rid.to_string(), id.clone());
        return Some(id);
    }

    let new_part = if used_parts.insert(old_part.to_ascii_lowercase()) {
        old_part.clone()
    } else {
        let (stem, ext) = match old_part.rsplit_once('.') {
            Some((s, e)) => (s, e),
            None => (old_part.as_str(), "bin"),
        };
        let mut k = 2u32;
        loop {
            let cand = format!("{stem}_{k}.{ext}");
            if used_parts.insert(cand.to_ascii_lowercase()) {
                break cand;
            }
            k += 1;
        }
    };
    let content_type = old_rel
        .content_type
        .clone()
        .unwrap_or_else(|| "application/octet-stream".to_string());
    pending_parts.push(PendingPart {
        old_part: old_part.clone(),
        new_part: new_part.clone(),
        content_type: content_type.clone(),
    });
    let new_id = alloc_rid(Some(old_rid), next_rid, used_rids);
    pending_rels.push(PendingRel {
        id: new_id.clone(),
        kind: old_rel.kind.clone(),
        external: false,
        target: new_part.clone(),
    });
    new_rels.insert(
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
    imported_rels.insert(old_rid.to_string(), new_id.clone());
    Some(new_id)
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

fn collect_style_raw(
    doc: &mut Document,
    part: Option<&str>,
    num_defs: &HashMap<String, String>,
) -> Result<HashMap<String, StyleRaw>, Error> {
    let Some(part) = part else {
        return Ok(HashMap::new());
    };
    let tree = doc.xml(part)?;
    let root = tree.root_element();
    let mut map = HashMap::new();
    for st in tree.elements(root)? {
        if !tree.is(st, Some(W), "style")? {
            continue;
        }
        let Some(sid) = tree
            .attribute(st, Some(W), "styleId")?
            .map(|v| v.into_owned())
        else {
            continue;
        };
        let mut deps = Vec::new();
        for dep_tag in ["basedOn", "next", "link"] {
            if let Some(d) = tree.child(st, Some(W), dep_tag)?
                && let Some(val) = tree.attribute(d, Some(W), "val")?
            {
                deps.push(val.into_owned());
            }
        }
        let mut num_ids = Vec::new();
        for n in tree.descendants(st)? {
            if tree.is(n, Some(W), "numId")?
                && let Some(val) = tree.attribute(n, Some(W), "val")?
            {
                num_ids.push(val.into_owned());
            }
        }
        let canon = canonical_style_string(tree, st, num_defs)?;
        map.insert(
            sid,
            StyleRaw {
                canon,
                deps,
                num_ids,
            },
        );
    }
    Ok(map)
}

fn canonical_style_string(
    tree: &Tree,
    node: NodeId,
    num_defs: &HashMap<String, String>,
) -> Result<String, Error> {
    let Some(name) = tree.name(node)? else {
        return Ok(String::new());
    };
    let is_num_id = name.namespace == Some(W) && name.local == "numId";
    let mut attrs: Vec<(Option<String>, String, String)> = tree
        .attributes(node)?
        .into_iter()
        .filter(|a| !(a.name.namespace == Some(W) && a.name.local.starts_with("rsid")))
        .map(|a| {
            let val = if is_num_id && a.name.namespace == Some(W) && a.name.local == "val" {
                match num_defs.get(a.value.as_ref()) {
                    Some(def) => format!("num:{def}"),
                    None => format!("raw:{}", a.value),
                }
            } else {
                a.value.into_owned()
            };
            (
                a.name.namespace.map(str::to_string),
                a.name.local.to_string(),
                val,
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
            NodeKind::Element => {
                if let Some(kn) = tree.name(k)?
                    && kn.namespace == Some(W)
                    && kn.local == "rsid"
                {
                    continue;
                }
                s.push_str(&canonical_style_string(tree, k, num_defs)?);
            }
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

fn canonical_abstract_num(tree: &Tree, abs_node: NodeId) -> Result<String, Error> {
    let mut s = String::from("<abstractNum>");
    for k in tree.elements(abs_node)? {
        if let Some(kn) = tree.name(k)?
            && kn.namespace == Some(W)
            && matches!(kn.local, "nsid" | "tmpl")
        {
            continue;
        }
        s.push_str(&canonical_w_string(tree, k)?);
    }
    s.push_str("</abstractNum>");
    Ok(s)
}

fn collect_num_defs(
    doc: &mut Document,
    part: Option<&str>,
) -> Result<HashMap<String, String>, Error> {
    let Some(part) = part else {
        return Ok(HashMap::new());
    };
    let tree = doc.xml(part)?;
    let root = tree.root_element();
    let mut abs_map: HashMap<String, String> = HashMap::new();
    for c in tree.elements(root)? {
        if tree.is(c, Some(W), "abstractNum")?
            && let Some(aid) = tree.attribute(c, Some(W), "abstractNumId")?
        {
            abs_map.insert(aid.into_owned(), canonical_abstract_num(tree, c)?);
        }
    }
    let mut num_defs = HashMap::new();
    for c in tree.elements(root)? {
        if tree.is(c, Some(W), "num")?
            && let Some(nid) = tree.attribute(c, Some(W), "numId")?
        {
            let mut def = String::new();
            if let Some(abs_ref) = tree.child(c, Some(W), "abstractNumId")?
                && let Some(aid) = tree.attribute(abs_ref, Some(W), "val")?
            {
                if let Some(abs_canon) = abs_map.get(aid.as_ref()) {
                    def.push_str(abs_canon);
                } else {
                    def.push_str(&format!("abs:{aid}"));
                }
            }
            for k in tree.elements(c)? {
                if !tree.is(k, Some(W), "abstractNumId")? {
                    def.push_str(&canonical_w_string(tree, k)?);
                }
            }
            num_defs.insert(nid.into_owned(), def);
        }
    }
    Ok(num_defs)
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
    let old_rels = match old_part {
        Some(p) => collect_rels(old_doc, p)?,
        None => HashMap::new(),
    };
    let new_rels = match new_part {
        Some(p) => collect_rels(new_doc, p)?,
        None => HashMap::new(),
    };
    let rels_same = old_rels.len() == new_rels.len()
        && old_rels.iter().all(|(k, ov)| {
            new_rels.get(k).is_some_and(|nv| {
                ov.external == nv.external
                    && ov.kind == nv.kind
                    && if ov.external {
                        ov.target == nv.target
                    } else {
                        ov.content_hash == nv.content_hash
                    }
            })
        });
    if old_bytes == new_bytes && rels_same {
        // Both documents have identical note parts and relationships.
        return Ok((HashMap::new(), HashMap::new(), 1));
    }
    let old_map = collect_single_note_map(old_doc, old_part, item_local, &old_rels)?;
    let new_map = collect_single_note_map(new_doc, new_part, item_local, &new_rels)?;
    let max_id = new_map
        .keys()
        .filter_map(|k| k.parse::<i64>().ok())
        .max()
        .unwrap_or(0);
    Ok((old_map, new_map, (max_id + 1).max(1)))
}

fn canonical_note_string(
    tree: &Tree,
    node: NodeId,
    rels: &HashMap<String, RelInfo>,
) -> Result<String, Error> {
    let Some(name) = tree.name(node)? else {
        return Ok(String::new());
    };
    let mut attrs: Vec<(Option<String>, String, String)> = tree
        .attributes(node)?
        .into_iter()
        .filter(|a| !(a.name.namespace == Some(W) && a.name.local.starts_with("rsid")))
        .map(|a| {
            let val = if a.name.namespace == Some(R_NS)
                && matches!(a.name.local, "id" | "embed" | "link")
            {
                match rels.get(a.value.as_ref()) {
                    Some(rel) if rel.external => format!("ext:{}:{}", rel.kind, rel.target),
                    Some(rel) => match &rel.content_hash {
                        Some(h) => format!("int:{}:{h}", rel.kind),
                        None => format!("int:{}:{}", rel.kind, rel.target),
                    },
                    None => format!("raw:{}", a.value),
                }
            } else {
                a.value.into_owned()
            };
            (
                a.name.namespace.map(str::to_string),
                a.name.local.to_string(),
                val,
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
            NodeKind::Element => s.push_str(&canonical_note_string(tree, k, rels)?),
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

fn collect_single_note_map(
    doc: &mut Document,
    part: Option<&str>,
    item_local: &str,
    rels: &HashMap<String, RelInfo>,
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
            map.insert(id.into_owned(), canonical_note_string(tree, c, rels)?);
        }
    }
    Ok(map)
}

type BookmarkMaps = (
    HashSet<String>,
    HashSet<String>,
    HashMap<String, String>,
    HashMap<String, String>,
);

/// Pre-maps all `old_doc` bookmarks to output IDs across the entire story:
/// - Bookmarks whose `w:name` also exists in `new_doc` map to `new_doc`'s ID so
///   starts/ends spanning changed and unchanged paragraphs stay paired.
/// - Bookmarks present only in `old_doc` keep their ID if free in `new_doc`,
///   otherwise receive a fresh package-unique ID.
fn premap_bookmarks(
    old_doc: &mut Document,
    new_doc: &mut Document,
    old_main: &str,
    new_main: &str,
    ids: &mut Ids,
) -> Result<BookmarkMaps, Error> {
    let mut used_ids = HashSet::new();
    let mut used_names = HashSet::new();
    let mut new_name_to_id: HashMap<String, String> = HashMap::new();
    {
        let tree = new_doc.xml(new_main)?;
        for n in tree.descendants(tree.root_element())? {
            if tree.is(n, Some(W), "bookmarkStart")? {
                let id = tree.attribute(n, Some(W), "id")?.map(|v| v.into_owned());
                let name = tree.attribute(n, Some(W), "name")?.map(|v| v.into_owned());
                if let Some(id_s) = &id {
                    used_ids.insert(id_s.clone());
                }
                if let Some(name_s) = &name {
                    used_names.insert(name_s.clone());
                    if let Some(id_s) = &id {
                        new_name_to_id
                            .entry(name_s.clone())
                            .or_insert_with(|| id_s.clone());
                    }
                }
            }
        }
    }

    let mut id_map = HashMap::new();
    let mut name_map = HashMap::new();
    {
        let tree = old_doc.xml(old_main)?;
        for n in tree.descendants(tree.root_element())? {
            if tree.is(n, Some(W), "bookmarkStart")? {
                let Some(old_id) = tree.attribute(n, Some(W), "id")?.map(|v| v.into_owned()) else {
                    continue;
                };
                if id_map.contains_key(&old_id) {
                    continue;
                }
                let old_name = tree.attribute(n, Some(W), "name")?.map(|v| v.into_owned());
                if let Some(name_s) = &old_name
                    && let Some(new_id) = new_name_to_id.get(name_s)
                {
                    id_map.insert(old_id.clone(), new_id.clone());
                    name_map.insert(old_id, name_s.clone());
                    continue;
                }
                let target_id = if !old_id.is_empty() && used_ids.insert(old_id.clone()) {
                    old_id.clone()
                } else {
                    let fresh = ids.bookmark().to_string();
                    used_ids.insert(fresh.clone());
                    fresh
                };
                id_map.insert(old_id.clone(), target_id);
                if let Some(name_s) = old_name {
                    let target_name = if used_names.insert(name_s.clone()) {
                        name_s
                    } else {
                        let mut k = 1u32;
                        loop {
                            let cand = format!("{name_s}_old{k}");
                            if used_names.insert(cand.clone()) {
                                break cand;
                            }
                            k += 1;
                        }
                    };
                    name_map.insert(old_id, target_name);
                }
            }
        }
    }

    Ok((used_ids, used_names, id_map, name_map))
}

/// Collects `(prefix, uri)` pairs listed in `mc:Ignorable` on the root element.
pub(crate) fn collect_root_ignorable(tree: &Tree) -> Result<Vec<(String, String)>, Error> {
    let root = tree.root_element();
    let Some(ign) = tree.attribute(root, Some(MC_NS), "Ignorable")? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for p in ign.split_whitespace() {
        if let Some(uri) = tree.namespace_of_prefix(root, p)? {
            out.push((p.to_string(), uri.to_string()));
        }
    }
    Ok(out)
}

/// Ensures every `(prefix, uri)` pair is declared on `tree`'s root element and
/// listed in `mc:Ignorable`.
pub(crate) fn merge_root_ignorable(
    tree: &mut Tree,
    entries: &[(String, String)],
) -> Result<(), Error> {
    if entries.is_empty() {
        return Ok(());
    }
    let root = tree.root_element();
    let mc_prefix = tree.declare_namespace(root, "mc", MC_NS)?;
    let existing = tree
        .attribute(root, Some(MC_NS), "Ignorable")?
        .map(|v| v.into_owned())
        .unwrap_or_default();
    let mut prefixes: Vec<String> = existing.split_whitespace().map(str::to_string).collect();
    let mut changed = false;
    for (pref, uri) in entries {
        let bound = tree.declare_namespace(root, pref, uri)?;
        if !prefixes.iter().any(|p| p == &bound) {
            prefixes.push(bound);
            changed = true;
        }
    }
    if changed {
        let mc_attr = format!("{mc_prefix}:Ignorable");
        tree.set_attribute(root, Some(MC_NS), &mc_attr, &prefixes.join(" "))?;
    }
    Ok(())
}

/// Returns true for elements whose `w:id` attribute is a Word revision ID.
pub(crate) fn is_revision_id_elem(ns: Option<&str>, local: &str) -> bool {
    (ns == Some(W)
        && (matches!(
            local,
            "ins"
                | "del"
                | "moveFrom"
                | "moveTo"
                | "cellIns"
                | "cellDel"
                | "cellMerge"
                | "moveFromRangeStart"
                | "moveFromRangeEnd"
                | "moveToRangeStart"
                | "moveToRangeEnd"
        ) || local.ends_with("Change")
            || local.starts_with("customXml")))
        || (ns == Some(W14_NS) && matches!(local, "conflictIns" | "conflictDel"))
}

/// Collects the main part plus any existing footnotes, endnotes, and comments
/// parts in `doc`, parsing each so `Ids::collect` and `KeepIdState` can scan them.
pub(crate) fn collect_story_parts(doc: &mut Document, main: &str) -> Result<Vec<String>, Error> {
    let rels = collect_rels(doc, main)?;
    let mut parts = vec![main.to_string()];
    for rel_kind in [FOOTNOTES_REL, ENDNOTES_REL, COMMENTS_REL] {
        if let Some(p) = find_rel_part(&rels, rel_kind)
            && !parts.iter().any(|existing| existing == &p)
        {
            parts.push(p);
        }
    }
    for p in &parts {
        let _ = doc.xml(p)?;
    }
    Ok(parts)
}

/// Document-wide ID state across main and note parts so bookmarks and
/// content-control IDs never collide with generated content or repeated imports.
pub(crate) struct KeepIdState {
    used_bookmark_ids: HashSet<String>,
    used_bookmark_names: HashSet<String>,
    used_sdt_ids: HashSet<i32>,
    next_sdt_id: i32,
}

impl KeepIdState {
    pub(crate) fn collect_parts(doc: &mut Document, parts: &[String]) -> Result<Self, Error> {
        let mut used_bookmark_ids = HashSet::new();
        let mut used_bookmark_names = HashSet::new();
        let mut used_sdt_ids = HashSet::new();
        let mut max_sdt_id: i32 = 1;

        for part in parts {
            let tree = doc.xml(part)?;
            for n in tree.descendants(tree.root_element())? {
                let Some(name) = tree.name(n)? else { continue };
                if name.namespace != Some(W) {
                    continue;
                }
                if name.local == "bookmarkStart" {
                    if let Some(id) = tree.attribute(n, Some(W), "id")? {
                        used_bookmark_ids.insert(id.into_owned());
                    }
                    if let Some(bm) = tree.attribute(n, Some(W), "name")? {
                        used_bookmark_names.insert(bm.into_owned());
                    }
                } else if name.local == "sdtPr"
                    && let Some(id_el) = tree.child(n, Some(W), "id")?
                    && let Some(val) = tree.attribute(id_el, Some(W), "val")?
                    && let Ok(v) = val.trim().parse::<i32>()
                {
                    used_sdt_ids.insert(v);
                    if v > max_sdt_id {
                        max_sdt_id = v;
                    }
                }
            }
        }

        Ok(Self {
            used_bookmark_ids,
            used_bookmark_names,
            used_sdt_ids,
            next_sdt_id: max_sdt_id.saturating_add(1).max(1),
        })
    }

    pub(crate) fn alloc_bookmark_id(&mut self, old_id: &str, ids: &mut Ids) -> String {
        if !old_id.is_empty() && self.used_bookmark_ids.insert(old_id.to_string()) {
            return old_id.to_string();
        }
        loop {
            let fresh = ids.bookmark().to_string();
            if self.used_bookmark_ids.insert(fresh.clone()) {
                return fresh;
            }
        }
    }

    pub(crate) fn alloc_bookmark_name(&mut self, old_name: &str) -> String {
        if self.used_bookmark_names.insert(old_name.to_string()) {
            return old_name.to_string();
        }
        let mut k = 1u32;
        loop {
            let suffix = format!("_keep{k}");
            let max_prefix = 40usize.saturating_sub(suffix.len());
            let prefix: String = old_name.chars().take(max_prefix).collect();
            let cand = format!("{prefix}{suffix}");
            if self.used_bookmark_names.insert(cand.clone()) {
                return cand;
            }
            k += 1;
        }
    }

    pub(crate) fn alloc_sdt_id(&mut self, old_val: &str) -> String {
        if let Ok(v) = old_val.trim().parse::<i32>()
            && self.used_sdt_ids.insert(v)
        {
            if v >= self.next_sdt_id {
                self.next_sdt_id = v.saturating_add(1).max(1);
            }
            return old_val.to_string();
        }
        loop {
            let v = self.next_sdt_id;
            self.next_sdt_id = self.next_sdt_id.wrapping_add(1);
            if self.next_sdt_id <= 0 {
                self.next_sdt_id = 1;
            }
            if v > 0 && self.used_sdt_ids.insert(v) {
                return v.to_string();
            }
        }
    }
}

struct FieldFrame {
    in_instr: bool,
    instr_nodes: Vec<(NodeId, NodeId, String)>,
    renamed: HashMap<String, String>,
}

/// Stateful remapper for bookmark targets (`w:hyperlink/@w:anchor`,
/// `w:fldSimple/@w:instr`, and complex fields split or nested across
/// `w:fldChar`/`w:instrText` runs — including fields spanning multiple kept
/// blocks in document order).
pub(crate) struct BookmarkRefRemapper {
    stack: Vec<FieldFrame>,
}

impl BookmarkRefRemapper {
    pub(crate) fn new() -> Self {
        Self { stack: Vec::new() }
    }

    pub(crate) fn remap_subtree(
        &mut self,
        tree: &mut Tree,
        root: NodeId,
        renamed: &HashMap<String, String>,
    ) -> Result<(), Error> {
        if renamed.is_empty() && self.stack.is_empty() {
            return Ok(());
        }
        let nodes: Vec<NodeId> = std::iter::once(root)
            .chain(tree.descendants(root)?)
            .collect();
        for n in nodes {
            let Some(name) = tree.name(n)? else { continue };
            if name.namespace != Some(W) {
                continue;
            }
            match name.local {
                "hyperlink" => {
                    if let Some(anchor) = tree
                        .attribute(n, Some(W), "anchor")?
                        .map(|v| v.into_owned())
                        && let Some(new_name) = renamed.get(&anchor)
                    {
                        tree.set_attribute(n, Some(W), "w:anchor", new_name)?;
                    }
                }
                "fldSimple" => {
                    if let Some(instr) =
                        tree.attribute(n, Some(W), "instr")?.map(|v| v.into_owned())
                        && let Some(updated) = rewrite_field_instr(&instr, renamed)
                    {
                        tree.set_attribute(n, Some(W), "w:instr", &updated)?;
                    }
                }
                "fldChar" => {
                    let kind = tree
                        .attribute(n, Some(W), "fldCharType")?
                        .map(|v| v.into_owned());
                    match kind.as_deref() {
                        Some("begin") => {
                            self.stack.push(FieldFrame {
                                in_instr: true,
                                instr_nodes: Vec::new(),
                                renamed: renamed.clone(),
                            });
                        }
                        Some("separate") => {
                            if let Some(top) = self.stack.last_mut()
                                && top.in_instr
                            {
                                top.in_instr = false;
                                for (k, v) in renamed {
                                    top.renamed.entry(k.clone()).or_insert_with(|| v.clone());
                                }
                                flush_field_instr_nodes(tree, &top.instr_nodes, &top.renamed)?;
                            }
                        }
                        Some("end") => {
                            if let Some(mut top) = self.stack.pop()
                                && top.in_instr
                            {
                                for (k, v) in renamed {
                                    top.renamed.entry(k.clone()).or_insert_with(|| v.clone());
                                }
                                flush_field_instr_nodes(tree, &top.instr_nodes, &top.renamed)?;
                            }
                        }
                        _ => {}
                    }
                }
                "instrText" => {
                    let kids: Vec<NodeId> = tree.children(n)?.collect();
                    for k in kids {
                        if tree.kind(k)? == NodeKind::Text
                            && let Some(txt) = tree.text(k)?.map(|v| v.into_owned())
                        {
                            if let Some(top) = self.stack.last_mut() {
                                if top.in_instr {
                                    for (rk, rv) in renamed {
                                        top.renamed.entry(rk.clone()).or_insert_with(|| rv.clone());
                                    }
                                    top.instr_nodes.push((n, k, txt));
                                }
                            } else if let Some(updated) = rewrite_field_instr(&txt, renamed) {
                                tree.set_text(k, &updated)?;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn finish(mut self, tree: &mut Tree) -> Result<(), Error> {
        while let Some(top) = self.stack.pop() {
            if top.in_instr {
                flush_field_instr_nodes(tree, &top.instr_nodes, &top.renamed)?;
            }
        }
        Ok(())
    }
}

/// Remaps internal bookmark targets (`w:hyperlink/@w:anchor`, `w:fldSimple/@w:instr`,
/// and complex fields split or nested across `w:fldChar`/`w:instrText` runs) inside
/// an imported subtree when bookmarks were renamed to avoid collisions.
pub(crate) fn remap_bookmark_refs(
    tree: &mut Tree,
    root: NodeId,
    renamed: &HashMap<String, String>,
) -> Result<(), Error> {
    if renamed.is_empty() {
        return Ok(());
    }
    let mut remapper = BookmarkRefRemapper::new();
    remapper.remap_subtree(tree, root, renamed)?;
    remapper.finish(tree)
}

fn flush_field_instr_nodes(
    tree: &mut Tree,
    nodes: &[(NodeId, NodeId, String)],
    renamed: &HashMap<String, String>,
) -> Result<(), Error> {
    if nodes.is_empty() {
        return Ok(());
    }
    let mut full = String::new();
    for (_, _, txt) in nodes {
        full.push_str(txt);
    }
    let Some(updated) = rewrite_field_instr(&full, renamed) else {
        return Ok(());
    };
    let (first_elem, first_text, _) = nodes[0];
    tree.set_text(first_text, &updated)?;
    if updated.starts_with(char::is_whitespace) || updated.ends_with(char::is_whitespace) {
        tree.set_attribute(first_elem, Some(XML_NS), "xml:space", "preserve")?;
    }
    for &(_, text_node, _) in &nodes[1..] {
        tree.set_text(text_node, "")?;
    }
    Ok(())
}

struct FieldToken {
    start: usize,
    end: usize,
    value: String,
    quoted: bool,
}

fn tokenize_field_instr(instr: &str) -> Vec<FieldToken> {
    let bytes = instr.as_bytes();
    let mut i = 0usize;
    let mut tokens = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        if bytes[i] == b'"' {
            i += 1;
            let mut val = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'"' | b'\\')
                {
                    val.push(bytes[i + 1] as char);
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    let ch = instr[i..].chars().next().unwrap();
                    val.push(ch);
                    i += ch.len_utf8();
                }
            }
            tokens.push(FieldToken {
                start,
                end: i,
                value: val,
                quoted: true,
            });
        } else {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            tokens.push(FieldToken {
                start,
                end: i,
                value: instr[start..i].to_string(),
                quoted: false,
            });
        }
    }
    tokens
}

pub(crate) fn rewrite_field_instr(
    instr: &str,
    renamed: &HashMap<String, String>,
) -> Option<String> {
    let tokens = tokenize_field_instr(instr);
    let code = tokens.first()?.value.to_ascii_uppercase();
    let target_idx = match code.as_str() {
        "REF" | "PAGEREF" => {
            let mut idx = 1usize;
            let mut found = None;
            while idx < tokens.len() {
                let tok = &tokens[idx];
                if !tok.quoted && tok.value.starts_with('\\') {
                    // `\d` takes a separator argument; other REF/PAGEREF switches are flags.
                    if tok.value.eq_ignore_ascii_case("\\d") {
                        idx += 2;
                    } else {
                        idx += 1;
                    }
                    continue;
                }
                found = Some(idx);
                break;
            }
            found
        }
        "HYPERLINK" => {
            let mut idx = 1usize;
            let mut has_external_dest = false;
            let mut found = None;
            while idx < tokens.len() {
                let tok = &tokens[idx];
                if !tok.quoted && tok.value.starts_with('\\') {
                    if tok.value.eq_ignore_ascii_case("\\l") {
                        if !has_external_dest && idx + 1 < tokens.len() {
                            found = Some(idx + 1);
                        }
                        break;
                    }
                    if tok.value.eq_ignore_ascii_case("\\o")
                        || tok.value.eq_ignore_ascii_case("\\t")
                    {
                        idx += 2;
                    } else {
                        idx += 1;
                    }
                    continue;
                }
                if !tok.value.is_empty() {
                    has_external_dest = true;
                }
                idx += 1;
            }
            found
        }
        _ => None,
    }?;

    let tok = &tokens[target_idx];
    let new_name = renamed.get(&tok.value)?;
    let replacement = if tok.quoted {
        format!("\"{new_name}\"")
    } else {
        new_name.clone()
    };
    let mut out = String::with_capacity(instr.len() + replacement.len());
    out.push_str(&instr[..tok.start]);
    out.push_str(&replacement);
    out.push_str(&instr[tok.end..]);
    Some(out)
}
