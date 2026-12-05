//! Protection rules for content controls (`w:sdt`) and protected blocks.
//!
//! By default, with or without a pack, `siglum:cite:` and
//! `siglum:bibliography` are protected tag prefixes. Any `w:sdt` whose
//! `w:sdtPr/w:tag/@w:val` starts with a protected prefix cannot be changed,
//! replaced, removed, or cut through unless `allow_protected` is set.

use crate::xml::{NodeId, Tree};
use crate::{Error, ns};

const W: &str = ns::W;

/// Content-control tag prefixes protected by default, with or without a pack.
pub const DEFAULT_PROTECTED_PREFIXES: &[&str] = &["siglum:cite:", "siglum:bibliography"];

/// Options controlling content-control protection checks.
#[derive(Debug, Clone, Default)]
pub struct ProtectionOptions {
    /// Allow editing inside protected content controls.
    pub allow_protected: bool,
    /// Extra protected content-control tag prefixes (in addition to defaults).
    pub protected_prefixes: Vec<String>,
}

/// Returns `true` if `tag` starts with any default or extra protected prefix.
pub fn is_protected_tag(tag: &str, extra_prefixes: &[String]) -> bool {
    DEFAULT_PROTECTED_PREFIXES
        .iter()
        .any(|p| tag.starts_with(p))
        || extra_prefixes
            .iter()
            .filter(|p| !p.is_empty())
            .any(|p| tag.starts_with(p.as_str()))
}

/// Reads `w:sdtPr/w:tag/@w:val` from a `w:sdt` element, if present.
pub(crate) fn sdt_tag(tree: &Tree, sdt: NodeId) -> Result<Option<String>, Error> {
    let Some(pr) = tree.child(sdt, Some(W), "sdtPr")? else {
        return Ok(None);
    };
    let Some(tag_el) = tree.child(pr, Some(W), "tag")? else {
        return Ok(None);
    };
    Ok(tree
        .attribute(tag_el, Some(W), "val")?
        .map(std::borrow::Cow::into_owned))
}

/// Returns the first protected tag on `node` itself or any ancestor `w:sdt`.
pub(crate) fn protected_ancestor(
    tree: &Tree,
    node: NodeId,
    extra_prefixes: &[String],
) -> Result<Option<String>, Error> {
    let mut cur = Some(node);
    while let Some(c) = cur {
        if tree.is(c, Some(W), "sdt")?
            && let Some(tag) = sdt_tag(tree, c)?
            && is_protected_tag(&tag, extra_prefixes)
        {
            return Ok(Some(tag));
        }
        cur = tree.parent(c)?;
    }
    Ok(None)
}

/// Returns the first protected tag on `node` itself or any descendant `w:sdt`.
pub(crate) fn protected_in_subtree(
    tree: &Tree,
    node: NodeId,
    extra_prefixes: &[String],
) -> Result<Option<String>, Error> {
    let mut stack = vec![node];
    while let Some(c) = stack.pop() {
        if tree.is(c, Some(W), "sdt")?
            && let Some(tag) = sdt_tag(tree, c)?
            && is_protected_tag(&tag, extra_prefixes)
        {
            return Ok(Some(tag));
        }
        for child in tree.elements(c)? {
            stack.push(child);
        }
    }
    Ok(None)
}

/// Checks whether replacing or removing `node` would disturb a protected
/// content control (as an ancestor, `node` itself, or a descendant).
pub(crate) fn check_node_edit(
    tree: &Tree,
    node: NodeId,
    extra_prefixes: &[String],
    allow_protected: bool,
) -> Result<(), Error> {
    if allow_protected {
        return Ok(());
    }
    if let Some(tag) = protected_ancestor(tree, node, extra_prefixes)? {
        return Err(Error::Protected { tag });
    }
    if let Some(tag) = protected_in_subtree(tree, node, extra_prefixes)? {
        return Err(Error::Protected { tag });
    }
    Ok(())
}

/// Checks whether inserting before or after `node` would write inside a
/// protected content control (i.e. `node` has a strict ancestor `w:sdt` with
/// a protected tag).
pub(crate) fn check_sibling_insert(
    tree: &Tree,
    node: NodeId,
    extra_prefixes: &[String],
    allow_protected: bool,
) -> Result<(), Error> {
    if allow_protected {
        return Ok(());
    }
    if let Some(parent) = tree.parent(node)?
        && let Some(tag) = protected_ancestor(tree, parent, extra_prefixes)?
    {
        return Err(Error::Protected { tag });
    }
    Ok(())
}
