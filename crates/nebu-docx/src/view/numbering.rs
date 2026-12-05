//! The numbering part as read: list definitions, instances, and the
//! numbering engine that computes the list string Word shows for each
//! numbered paragraph (`ListFormat.ListString`).

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::Error;
use crate::xml::{NodeId, Tree};

use super::NumberingRef;
use super::props::{RawNumbering, child_val, on_off};
use super::styles::{Style, StyleKind, Styles};
use super::walk::W;

/// The lists of a document.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Numbering {
    /// The definitions (`w:abstractNum`).
    pub definitions: Vec<NumberingDefinition>,
    /// The instances paragraphs refer to (`w:num`).
    pub instances: Vec<NumberingInstance>,
}

/// A list definition.
#[derive(Debug, Clone, Serialize)]
pub struct NumberingDefinition {
    /// Its id (`w:abstractNumId`).
    pub id: String,
    /// Its name, if it has one.
    pub name: Option<String>,
    /// `single_level`, `multilevel` or `hybrid_multilevel`.
    pub kind: Option<String>,
    /// The numbering style this definition is (`w:styleLink`).
    pub style: Option<String>,
    /// The numbering style that holds the definition (`w:numStyleLink`).
    pub uses_style: Option<String>,
    /// Its levels.
    pub levels: Vec<NumberingLevel>,
}

/// One level of a list definition.
#[derive(Debug, Clone, Serialize)]
pub struct NumberingLevel {
    /// The level, from 0.
    pub level: u8,
    /// The first number.
    pub start: Option<i64>,
    /// The number format: `decimal`, `lowerRoman`, `bullet` and so on.
    pub format: Option<String>,
    /// The text of the number, with `%1` for the number of level 1.
    pub text: Option<String>,
    /// The paragraph style tied to the level.
    pub style: Option<String>,
    /// The level after which numbering starts again.
    pub restart_after: Option<u8>,
    /// Numbers of all levels in decimal (`w:isLgl`).
    pub legal: bool,
}

/// A list instance.
#[derive(Debug, Clone, Serialize)]
pub struct NumberingInstance {
    /// Its id (`w:numId`), which paragraphs use.
    pub id: String,
    /// The definition it uses.
    pub definition: Option<String>,
    /// Levels it changes.
    pub overrides: Vec<LevelOverride>,
}

/// A change an instance makes to one level of its definition.
#[derive(Debug, Clone, Serialize)]
pub struct LevelOverride {
    /// The level, from 0.
    pub level: u8,
    /// A new first number.
    pub start: Option<i64>,
    /// A new definition of the level.
    pub definition: Option<NumberingLevel>,
}

pub(crate) fn read(tree: Option<&Tree>) -> Result<Numbering, Error> {
    let mut out = Numbering::default();
    let Some(t) = tree else { return Ok(out) };
    for el in t.elements(t.root_element())? {
        if t.is(el, Some(W), "abstractNum")? {
            let mut levels = vec![];
            for l in t.elements(el)? {
                if t.is(l, Some(W), "lvl")? {
                    levels.push(level(t, l)?);
                }
            }
            out.definitions.push(NumberingDefinition {
                id: attr(t, el, "abstractNumId")?.unwrap_or_default(),
                name: child_val(t, el, "name")?,
                kind: child_val(t, el, "multiLevelType")?.map(|k| match k.as_str() {
                    "singleLevel" => "single_level".into(),
                    "multilevel" => "multilevel".into(),
                    "hybridMultilevel" => "hybrid_multilevel".into(),
                    _ => k,
                }),
                style: child_val(t, el, "styleLink")?,
                uses_style: child_val(t, el, "numStyleLink")?,
                levels,
            });
        } else if t.is(el, Some(W), "num")? {
            let mut overrides = vec![];
            for o in t.elements(el)? {
                if !t.is(o, Some(W), "lvlOverride")? {
                    continue;
                }
                overrides.push(LevelOverride {
                    level: attr(t, o, "ilvl")?
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0),
                    start: child_val(t, o, "startOverride")?.and_then(|v| v.parse().ok()),
                    definition: match t.child(o, Some(W), "lvl")? {
                        Some(l) => Some(level(t, l)?),
                        None => None,
                    },
                });
            }
            out.instances.push(NumberingInstance {
                id: attr(t, el, "numId")?.unwrap_or_default(),
                definition: child_val(t, el, "abstractNumId")?,
                overrides,
            });
        }
    }
    Ok(out)
}

fn attr(t: &Tree, n: NodeId, local: &str) -> Result<Option<String>, Error> {
    Ok(t.attribute(n, Some(W), local)?.map(|v| v.into_owned()))
}

fn level(t: &Tree, l: NodeId) -> Result<NumberingLevel, Error> {
    Ok(NumberingLevel {
        level: attr(t, l, "ilvl")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        start: child_val(t, l, "start")?.and_then(|v| v.parse().ok()),
        format: child_val(t, l, "numFmt")?,
        text: child_val(t, l, "lvlText")?,
        style: child_val(t, l, "pStyle")?,
        restart_after: child_val(t, l, "lvlRestart")?.and_then(|v| v.parse().ok()),
        legal: match t.child(l, Some(W), "isLgl")? {
            Some(c) => on_off(t, c)?,
            None => false,
        },
    })
}

/// Resolved level definition after `numStyleLink` and `lvlOverride`.
#[derive(Debug, Clone)]
struct EffectiveLevel {
    start: i64,
    format: String,
    text: String,
    restart_after: Option<u8>,
    legal: bool,
}

impl From<&NumberingLevel> for EffectiveLevel {
    fn from(l: &NumberingLevel) -> Self {
        EffectiveLevel {
            start: l.start.unwrap_or(1),
            format: l.format.clone().unwrap_or_else(|| "decimal".into()),
            text: l.text.clone().unwrap_or_default(),
            restart_after: l.restart_after,
            legal: l.legal,
        }
    }
}

/// Resolved numbering instance with all 9 levels and `pStyle` mappings.
#[derive(Debug, Clone)]
struct EffectiveNum {
    /// Resolved `abstractNumId` (after `numStyleLink`), which owns the
    /// counter sequence in Word.
    abstract_id: String,
    levels: [Option<EffectiveLevel>; 9],
    /// Explicit `w:startOverride` values per level, applied on the first use
    /// of `(numId, ilvl)`.
    start_overrides: [Option<i64>; 9],
    pstyle_level: HashMap<String, u8>,
}

/// Computed list label and ancestor context for one numbered paragraph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ComputedList {
    /// The exact string Word shows in `ListFormat.ListString`.
    pub text: String,
    /// The `numId` of the list instance.
    pub num_id: String,
    /// The 0-based level of this paragraph.
    pub level: u8,
    /// Counter values for levels `0..=8` at the time this paragraph was numbered.
    pub values: [Option<i64>; 9],
    /// Formatted label for each level `0..=level` (empty if unused or bullet).
    pub level_texts: [String; 9],
    /// Bitmask of 0-based levels referenced via `%k` in this level's `lvlText`.
    pub used_levels: u16,
    /// True if this level's format is `bullet` or `none`.
    pub is_bullet_or_none: bool,
}

impl ComputedList {
    /// `REF \n`: paragraph number without context.
    pub(crate) fn ref_plain(&self) -> String {
        if self.is_bullet_or_none {
            return String::new();
        }
        strip_trailing_dot(&self.text).to_string()
    }

    /// `REF \w`: paragraph number in full context (all ancestor levels).
    pub(crate) fn ref_full(&self) -> String {
        self.ref_from_level(0)
    }

    /// `REF \r`: paragraph number in relative context from `from`.
    pub(crate) fn ref_relative(&self, from: Option<&ComputedList>) -> String {
        if self.is_bullet_or_none {
            return String::new();
        }
        let Some(from) = from else {
            return self.ref_full();
        };
        if from.num_id != self.num_id {
            return self.ref_full();
        }
        // Find the first level 0..self.level where the counter values differ.
        let mut start = 0usize;
        while start < self.level as usize {
            if from.values[start] == self.values[start] && self.values[start].is_some() {
                start += 1;
            } else {
                break;
            }
        }
        self.ref_from_level(start)
    }

    fn ref_from_level(&self, start_level: usize) -> String {
        if self.is_bullet_or_none {
            return String::new();
        }
        let lvl = self.level as usize;
        // If this level's own template already includes the ancestors from
        // `start_level` (or is at level 0), its own label is sufficient.
        let mut out = String::new();
        for k in start_level..lvl {
            if (self.used_levels & (1 << k)) != 0 {
                continue;
            }
            let part = self.level_texts[k].trim();
            if part.is_empty() {
                continue;
            }
            out.push_str(part);
        }
        out.push_str(strip_trailing_dot(&self.text));
        out
    }
}

/// Word strips a single trailing period from list labels in `REF \n`/`\r`/`\w`,
/// while keeping other punctuation such as `)` or `]`.
fn strip_trailing_dot(s: &str) -> &str {
    s.strip_suffix('.').unwrap_or(s)
}

/// Resolves `numPr`, `abstractNum`, `numStyleLink`/`styleLink` and
/// `lvlOverride` in O(1) amortized time per paragraph.
pub(crate) struct NumberingEngine<'a> {
    defs_by_id: HashMap<&'a str, &'a NumberingDefinition>,
    defs_by_style: HashMap<&'a str, &'a NumberingDefinition>,
    insts_by_id: HashMap<&'a str, &'a NumberingInstance>,
    styles: &'a Styles,
    cache: HashMap<String, Option<EffectiveNum>>,
}

impl<'a> NumberingEngine<'a> {
    pub(crate) fn new(numbering: &'a Numbering, styles: &'a Styles) -> Self {
        let mut defs_by_id = HashMap::with_capacity(numbering.definitions.len());
        let mut defs_by_style = HashMap::new();
        for d in &numbering.definitions {
            defs_by_id.insert(d.id.as_str(), d);
            if let Some(s) = &d.style {
                defs_by_style.insert(s.as_str(), d);
            }
        }
        let mut insts_by_id = HashMap::with_capacity(numbering.instances.len());
        for i in &numbering.instances {
            insts_by_id.insert(i.id.as_str(), i);
        }
        NumberingEngine {
            defs_by_id,
            defs_by_style,
            insts_by_id,
            styles,
            cache: HashMap::new(),
        }
    }

    fn resolve_abstract(&self, mut def: &'a NumberingDefinition) -> &'a NumberingDefinition {
        for _ in 0..8 {
            let Some(link) = def.uses_style.as_deref() else {
                break;
            };
            if let Some(&target) = self.defs_by_style.get(link) {
                def = target;
                continue;
            }
            if let Some(style) = self
                .styles
                .get(link)
                .filter(|s| s.kind == StyleKind::Numbering)
                && let Some(num_id) = style.raw_numbering.id.as_deref()
                && let Some(inst) = self.insts_by_id.get(num_id)
                && let Some(abs_id) = inst.definition.as_deref()
                && let Some(&target) = self.defs_by_id.get(abs_id)
            {
                def = target;
                continue;
            }
            break;
        }
        def
    }

    fn resolve_num(&mut self, num_id: &str) -> Option<&EffectiveNum> {
        if !self.cache.contains_key(num_id) {
            let eff = self.compute_effective(num_id);
            self.cache.insert(num_id.to_string(), eff);
        }
        self.cache.get(num_id).and_then(|o| o.as_ref())
    }

    fn compute_effective(&self, num_id: &str) -> Option<EffectiveNum> {
        let inst = self.insts_by_id.get(num_id)?;
        let abs_id = inst.definition.as_deref()?;
        let raw_def = self.defs_by_id.get(abs_id)?;
        let def = self.resolve_abstract(raw_def);
        let mut levels: [Option<EffectiveLevel>; 9] = std::array::from_fn(|_| None);
        let mut start_overrides: [Option<i64>; 9] = [None; 9];
        let mut pstyle_level: HashMap<String, u8> = HashMap::new();
        for l in &def.levels {
            if l.level < 9 {
                if let Some(ps) = &l.style {
                    pstyle_level.insert(ps.clone(), l.level);
                }
                levels[l.level as usize] = Some(EffectiveLevel::from(l));
            }
        }
        for ov in &inst.overrides {
            if ov.level >= 9 {
                continue;
            }
            let idx = ov.level as usize;
            if let Some(l) = &ov.definition {
                if let Some(ps) = &l.style {
                    pstyle_level.insert(ps.clone(), ov.level);
                }
                levels[idx] = Some(EffectiveLevel::from(l));
            }
            if let Some(start) = ov.start {
                start_overrides[idx] = Some(start);
                if let Some(slot) = &mut levels[idx] {
                    slot.start = start;
                }
            }
        }
        Some(EffectiveNum {
            abstract_id: def.id.clone(),
            levels,
            start_overrides,
            pstyle_level,
        })
    }

    /// Resolves a paragraph's effective `(numId, ilvl)` from direct `numPr`,
    /// its style's `basedOn` chain, and `w:lvl/w:pStyle` links.
    pub(crate) fn resolve_paragraph(
        &mut self,
        direct: Option<&RawNumbering>,
        style: Option<&Style>,
    ) -> Option<NumberingRef> {
        let id = direct
            .and_then(|d| d.id.as_deref())
            .or_else(|| style.and_then(|s| s.raw_numbering.id.as_deref()))?;
        if id == "0" || id.is_empty() {
            return None;
        }
        let id_owned = id.to_string();
        let mut level = direct
            .and_then(|d| d.level)
            .or_else(|| style.and_then(|s| s.raw_numbering.level));
        if level.is_none()
            && let Some(st) = style
        {
            // Check `w:lvl/w:pStyle` along the style's `basedOn` chain.
            let styles = self.styles;
            let mut cur = Some(st);
            let mut hops = 0;
            if let Some(eff) = self.resolve_num(&id_owned) {
                while let Some(s) = cur {
                    if let Some(&l) = eff.pstyle_level.get(&s.id) {
                        level = Some(l);
                        break;
                    }
                    hops += 1;
                    if hops >= 64 {
                        break;
                    }
                    cur = s.based_on.as_deref().and_then(|b| styles.get(b));
                }
            }
        }
        let level = level.unwrap_or(0);
        if level >= 9 {
            return None;
        }
        Some(NumberingRef {
            id: id_owned,
            level,
        })
    }
}

/// Per-story list counter state across all `abstractNumId`s.
///
/// In Word, counters belong to the resolved `abstractNumId`: two `w:num`
/// instances pointing to the same `abstractNumId` continue the same counter
/// sequence unless a `w:num` specifies `w:startOverride` for a level, which
/// resets that level on its first use.
#[derive(Debug, Default)]
pub(crate) struct StoryCounters {
    counters: HashMap<String, [Option<i64>; 9]>,
    override_applied: HashSet<(String, u8)>,
}

impl StoryCounters {
    pub(crate) fn advance(
        &mut self,
        engine: &mut NumberingEngine<'_>,
        num_ref: &NumberingRef,
    ) -> Option<ComputedList> {
        let level = num_ref.level as usize;
        if level >= 9 {
            return None;
        }
        let eff = engine.resolve_num(&num_ref.id)?;
        let lvl_def = eff.levels[level].as_ref()?;
        let state = self
            .counters
            .entry(eff.abstract_id.clone())
            .or_insert([None; 9]);

        // Advance this level's counter (or apply `startOverride` on first use).
        if let Some(start) = eff.start_overrides[level]
            && self
                .override_applied
                .insert((num_ref.id.clone(), num_ref.level))
        {
            state[level] = Some(start);
        } else {
            state[level] = Some(match state[level] {
                Some(v) => v.saturating_add(1),
                None => lvl_def.start,
            });
        }

        // Reset deeper levels per `w:lvlRestart`.
        for (d, slot) in state.iter_mut().enumerate().skip(level + 1) {
            let restart = eff.levels[d].as_ref().and_then(|l| l.restart_after);
            let should_reset = match restart {
                Some(0) => false,
                Some(k) => (level as u8) < k,
                None => true,
            };
            if should_reset {
                *slot = None;
            }
        }

        let values = *state;
        let is_bullet = lvl_def.format == "bullet";
        let is_none = lvl_def.format == "none";

        let (text, used_levels) = if is_bullet {
            (lvl_def.text.clone(), 0u16)
        } else {
            format_lvl_text(&lvl_def.text, eff, &values, level, lvl_def.legal)
        };

        let mut level_texts: [String; 9] = std::array::from_fn(|_| String::new());
        for (k, slot) in level_texts.iter_mut().enumerate().take(level + 1) {
            if let Some(ld) = &eff.levels[k] {
                if ld.format == "bullet" || ld.format == "none" {
                    continue;
                }
                let (s, _) = format_lvl_text(&ld.text, eff, &values, k, ld.legal);
                *slot = s;
            }
        }

        Some(ComputedList {
            text,
            num_id: num_ref.id.clone(),
            level: num_ref.level,
            values,
            level_texts,
            used_levels,
            is_bullet_or_none: is_bullet || is_none,
        })
    }
}

/// Formats `lvlText` by expanding `%1`..`%9` placeholders.
fn format_lvl_text(
    template: &str,
    eff: &EffectiveNum,
    values: &[Option<i64>; 9],
    current_level: usize,
    legal: bool,
) -> (String, u16) {
    let mut out = String::with_capacity(template.len() + 8);
    let mut used = 0u16;
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 1 < bytes.len() && (b'1'..=b'9').contains(&bytes[i + 1]) {
            let tl = (bytes[i + 1] - b'1') as usize;
            used |= 1u16 << tl;
            let val = values[tl].unwrap_or_else(|| eff.levels[tl].as_ref().map_or(1, |l| l.start));
            let raw_fmt = eff.levels[tl]
                .as_ref()
                .map_or("decimal", |l| l.format.as_str());
            let fmt = if legal && tl != current_level && raw_fmt != "none" && raw_fmt != "bullet" {
                "decimal"
            } else {
                raw_fmt
            };
            out.push_str(&format_number(val, fmt));
            i += 2;
        } else {
            let ch = template[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    (out, used)
}

/// Formats a list counter according to OOXML `ST_NumberFormat`.
pub(crate) fn format_number(val: i64, fmt: &str) -> String {
    match fmt {
        "none" | "bullet" => String::new(),
        "decimal" => val.to_string(),
        "decimalZero" => {
            if (0..10).contains(&val) {
                format!("0{val}")
            } else {
                val.to_string()
            }
        }
        "lowerLetter" => format_alpha(val, false),
        "upperLetter" => format_alpha(val, true),
        "lowerRoman" => format_roman(val, false),
        "upperRoman" => format_roman(val, true),
        "ordinal" => format_ordinal(val),
        "cardinalText" => format_cardinal(val),
        "ordinalText" => format_ordinal_text(val),
        _ => val.to_string(),
    }
}

fn format_alpha(val: i64, upper: bool) -> String {
    if val <= 0 {
        return String::new();
    }
    let n = val as u64;
    if (n - 1) / 26 + 1 > 64 {
        return val.to_string();
    }
    let letter = (b'a' + ((n - 1) % 26) as u8) as char;
    let s: String = std::iter::repeat_n(letter, ((n - 1) / 26 + 1) as usize).collect();
    if upper { s.to_uppercase() } else { s }
}

fn format_roman(val: i64, upper: bool) -> String {
    if val <= 0 {
        return String::new();
    }
    let mut n = val as u64;
    if n > 100_000 {
        return val.to_string();
    }
    const TABLE: [(u64, &str); 13] = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut s = String::new();
    for (v, r) in TABLE {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    if upper { s.to_uppercase() } else { s }
}

fn format_ordinal(val: i64) -> String {
    let abs = val.unsigned_abs();
    let suffix = match (abs % 100, abs % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{val}{suffix}")
}

fn format_cardinal(val: i64) -> String {
    if !(0..=999_999).contains(&val) {
        return val.to_string();
    }
    let s = cardinal_lower(val as u64);
    capitalize_first(&s)
}

fn format_ordinal_text(val: i64) -> String {
    if !(1..=999_999).contains(&val) {
        return format_ordinal(val);
    }
    let s = ordinal_lower(val as u64);
    capitalize_first(&s)
}

fn capitalize_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
    }
}

fn cardinal_lower(n: u64) -> String {
    const ONES: [&str; 20] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 10] = [
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    if n < 20 {
        return ONES[n as usize].into();
    }
    if n < 100 {
        let t = TENS[(n / 10) as usize];
        let r = n % 10;
        return if r == 0 {
            t.into()
        } else {
            format!("{t}-{}", ONES[r as usize])
        };
    }
    if n < 1000 {
        let h = ONES[(n / 100) as usize];
        let r = n % 100;
        return if r == 0 {
            format!("{h} hundred")
        } else {
            format!("{h} hundred {}", cardinal_lower(r))
        };
    }
    let th = cardinal_lower(n / 1000);
    let r = n % 1000;
    if r == 0 {
        format!("{th} thousand")
    } else {
        format!("{th} thousand {}", cardinal_lower(r))
    }
}

fn ordinal_lower(n: u64) -> String {
    const ONES: [&str; 20] = [
        "zeroth",
        "first",
        "second",
        "third",
        "fourth",
        "fifth",
        "sixth",
        "seventh",
        "eighth",
        "ninth",
        "tenth",
        "eleventh",
        "twelfth",
        "thirteenth",
        "fourteenth",
        "fifteenth",
        "sixteenth",
        "seventeenth",
        "eighteenth",
        "nineteenth",
    ];
    const TENS_ORD: [&str; 10] = [
        "",
        "",
        "twentieth",
        "thirtieth",
        "fortieth",
        "fiftieth",
        "sixtieth",
        "seventieth",
        "eightieth",
        "ninetieth",
    ];
    const TENS: [&str; 10] = [
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    if n < 20 {
        return ONES[n as usize].into();
    }
    if n < 100 {
        let r = n % 10;
        return if r == 0 {
            TENS_ORD[(n / 10) as usize].into()
        } else {
            format!("{}-{}", TENS[(n / 10) as usize], ONES[r as usize])
        };
    }
    if n < 1000 {
        let h = cardinal_lower(n / 100);
        let r = n % 100;
        return if r == 0 {
            format!("{h} hundredth")
        } else {
            format!("{h} hundred {}", ordinal_lower(r))
        };
    }
    let th = cardinal_lower(n / 1000);
    let r = n % 1000;
    if r == 0 {
        format!("{th} thousandth")
    } else {
        format!("{th} thousand {}", ordinal_lower(r))
    }
}
