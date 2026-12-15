//! Postorder builder for flat regular expression ASTs (`crate::types::RegexBuffer`).

use std::ptr::NonNull;

#[cfg(feature = "regular_expression")]
use oxc_regular_expression::ast as re;
use oxc_span::Span;

use crate::{
    flat_builder::BuildError,
    types::{
        self, RegexBuffer, RegexData, RegexNode, RegexTag,
    },
};

/// A full-width zero `RegexData` value so implicit tail padding stays deterministically zero.
const REGEX_ZERO: RegexData = RegexData {
    named_reference: types::RegexText { offset: 0, len: 0 },
};

/// Sentinel offset for unnamed capturing groups.
const NO_NAME_OFFSET: u32 = u32::MAX;

/// Snapshot of [`RegexBuilder`] state for O(1) speculative parser rewind.
#[derive(Debug, Copy, Clone, Default)]
pub struct RegexCheckpoint {
    len: u32,
    bytes_len: u32,
}

/// Incrementally builds owned parallel postorder arrays for flat regex ASTs.
#[derive(Default)]
pub struct RegexBuilder {
    tags: Vec<RegexTag>,
    data: Vec<RegexData>,
    spans: Vec<types::Span>,
    bytes: Vec<u8>,
}

impl RegexBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn checkpoint(&self) -> RegexCheckpoint {
        debug_assert!(self.tags.len() <= u32::MAX as usize);
        debug_assert!(self.bytes.len() <= u32::MAX as usize);
        RegexCheckpoint {
            len: self.tags.len() as u32,
            bytes_len: self.bytes.len() as u32,
        }
    }

    #[inline]
    pub fn rewind(&mut self, cp: RegexCheckpoint) {
        let len = cp.len as usize;
        self.tags.truncate(len);
        self.data.truncate(len);
        self.spans.truncate(len);
        self.bytes.truncate(cp.bytes_len as usize);
    }

    pub fn finish(self) -> RegexBuffer {
        let (tags, len) = freeze(self.tags);
        let (bytes, bytes_len) = freeze(self.bytes);
        RegexBuffer {
            tags,
            data: freeze(self.data).0,
            spans: freeze(self.spans).0,
            len,
            bytes,
            bytes_len,
        }
    }

    #[inline]
    fn mark(&self) -> usize {
        self.tags.len()
    }

    fn leaf(&mut self, tag: RegexTag, span: Span, data: RegexData) -> Result<RegexNode, BuildError> {
        debug_assert!((tag as u8) < RegexTag::Pattern as u8);
        let idx = u32::try_from(self.tags.len()).map_err(|_| BuildError::TooManyNodes)?;
        self.tags.push(tag);
        self.data.push(data);
        self.spans.push(types::Span { start: span.start, end: span.end });
        Ok(RegexNode(idx))
    }

    fn close(
        &mut self,
        first: usize,
        tag: RegexTag,
        span: Span,
        mut data: RegexData,
    ) -> Result<RegexNode, BuildError> {
        debug_assert!((tag as u8) >= RegexTag::Pattern as u8);
        let i = self.tags.len();
        let idx = u32::try_from(i).map_err(|_| BuildError::TooManyNodes)?;
        let size = u32::try_from(i + 1 - first).map_err(|_| BuildError::TooManyNodes)?;
        data.subtree_size = size;
        self.tags.push(tag);
        self.data.push(data);
        self.spans.push(types::Span { start: span.start, end: span.end });
        Ok(RegexNode(idx))
    }

    fn intern_bytes(&mut self, bytes: &[u8]) -> Result<u32, BuildError> {
        let offset = u32::try_from(self.bytes.len()).map_err(|_| BuildError::BytesOverflow)?;
        let new_len =
            self.bytes.len().checked_add(bytes.len()).ok_or(BuildError::BytesOverflow)?;
        if new_len > u32::MAX as usize {
            return Err(BuildError::BytesOverflow);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(offset)
    }

    fn intern_prefixed(&mut self, bytes: &[u8]) -> Result<u32, BuildError> {
        let len = u32::try_from(bytes.len()).map_err(|_| BuildError::BytesOverflow)?;
        let offset = self.intern_bytes(&len.to_ne_bytes())?;
        self.intern_bytes(bytes)?;
        Ok(offset)
    }

    #[cfg(feature = "regular_expression")]
    pub fn push_pattern(&mut self, pattern: &re::Pattern<'_>) -> Result<RegexNode, BuildError> {
        let mark = self.mark();
        self.push_disjunction(&pattern.body)?;
        self.close(mark, RegexTag::Pattern, pattern.span, REGEX_ZERO)
    }

    #[cfg(feature = "regular_expression")]
    fn push_disjunction(&mut self, disj: &re::Disjunction<'_>) -> Result<RegexNode, BuildError> {
        let mark = self.mark();
        for alt in &disj.body {
            self.push_alternative(alt)?;
        }
        self.close(mark, RegexTag::Disjunction, disj.span, REGEX_ZERO)
    }

    #[cfg(feature = "regular_expression")]
    fn push_alternative(&mut self, alt: &re::Alternative<'_>) -> Result<RegexNode, BuildError> {
        let mark = self.mark();
        for term in &alt.body {
            self.push_term(term)?;
        }
        self.close(mark, RegexTag::Alternative, alt.span, REGEX_ZERO)
    }

    #[cfg(feature = "regular_expression")]
    fn push_term(&mut self, term: &re::Term<'_>) -> Result<RegexNode, BuildError> {
        match term {
            re::Term::BoundaryAssertion(n) => {
                let mut data = REGEX_ZERO;
                data.boundary_assertion.kind = boundary_kind(n.kind);
                self.leaf(RegexTag::BoundaryAssertion, n.span, data)
            }
            re::Term::LookAroundAssertion(n) => {
                let mark = self.mark();
                self.push_disjunction(&n.body)?;
                let mut data = REGEX_ZERO;
                data.look_around_assertion.kind = lookaround_kind(n.kind);
                self.close(mark, RegexTag::LookAroundAssertion, n.span, data)
            }
            re::Term::Quantifier(n) => {
                let mark = self.mark();
                self.push_term(&n.body)?;
                let flags = u8::from(n.greedy) | (u8::from(n.max.is_some()) << 1);
                let offset = self.intern_bytes(&[flags])?;
                self.intern_bytes(&n.min.to_ne_bytes())?;
                if let Some(max) = n.max {
                    self.intern_bytes(&max.to_ne_bytes())?;
                }
                let mut data = REGEX_ZERO;
                data.quantifier.offset = offset;
                self.close(mark, RegexTag::Quantifier, n.span, data)
            }
            re::Term::Character(n) => self.push_character(n),
            re::Term::Dot(n) => self.leaf(RegexTag::Dot, n.span, REGEX_ZERO),
            re::Term::CharacterClassEscape(n) => self.push_character_class_escape(n),
            re::Term::UnicodePropertyEscape(n) => self.push_unicode_property_escape(n),
            re::Term::CharacterClass(n) => self.push_character_class(n),
            re::Term::CapturingGroup(n) => {
                let mark = self.mark();
                self.push_disjunction(&n.body)?;
                let name_offset = match &n.name {
                    Some(name) => self.intern_prefixed(name.as_bytes())?,
                    None => NO_NAME_OFFSET,
                };
                let mut data = REGEX_ZERO;
                data.capturing_group.name_offset = name_offset;
                self.close(mark, RegexTag::CapturingGroup, n.span, data)
            }
            re::Term::IgnoreGroup(n) => {
                let mark = self.mark();
                if let Some(mods) = &n.modifiers {
                    let mut mdata = REGEX_ZERO;
                    mdata.modifiers.enabling = convert_modifier(mods.enabling);
                    mdata.modifiers.disabling = convert_modifier(mods.disabling);
                    self.leaf(RegexTag::Modifiers, mods.span, mdata)?;
                }
                self.push_disjunction(&n.body)?;
                let mut data = REGEX_ZERO;
                data.ignore_group.has_modifiers = n.modifiers.is_some();
                self.close(mark, RegexTag::IgnoreGroup, n.span, data)
            }
            re::Term::IndexedReference(n) => {
                let mut data = REGEX_ZERO;
                data.indexed_reference.index = n.index;
                self.leaf(RegexTag::IndexedReference, n.span, data)
            }
            re::Term::NamedReference(n) => {
                let bytes = n.name.as_bytes();
                let len = u32::try_from(bytes.len()).map_err(|_| BuildError::BytesOverflow)?;
                let offset = self.intern_bytes(bytes)?;
                let mut data = REGEX_ZERO;
                data.named_reference = types::RegexText { offset, len };
                self.leaf(RegexTag::NamedReference, n.span, data)
            }
        }
    }

    #[cfg(feature = "regular_expression")]
    fn push_character(&mut self, n: &re::Character) -> Result<RegexNode, BuildError> {
        let mut data = REGEX_ZERO;
        data.character.value = n.value;
        data.character.kind = character_kind(n.kind);
        self.leaf(RegexTag::Character, n.span, data)
    }

    #[cfg(feature = "regular_expression")]
    fn push_character_class_escape(
        &mut self,
        n: &re::CharacterClassEscape,
    ) -> Result<RegexNode, BuildError> {
        let mut data = REGEX_ZERO;
        data.character_class_escape.kind = character_class_escape_kind(n.kind);
        self.leaf(RegexTag::CharacterClassEscape, n.span, data)
    }

    #[cfg(feature = "regular_expression")]
    fn push_unicode_property_escape(
        &mut self,
        n: &re::UnicodePropertyEscape<'_>,
    ) -> Result<RegexNode, BuildError> {
        let offset = self.intern_prefixed(n.name.as_bytes())?;
        if let Some(value) = &n.value {
            self.intern_prefixed(value.as_bytes())?;
        }
        let mut data = REGEX_ZERO;
        data.unicode_property_escape.offset = offset;
        data.unicode_property_escape.negative = n.negative;
        data.unicode_property_escape.strings = n.strings;
        data.unicode_property_escape.has_value = n.value.is_some();
        self.leaf(RegexTag::UnicodePropertyEscape, n.span, data)
    }

    #[cfg(feature = "regular_expression")]
    fn push_character_class(&mut self, n: &re::CharacterClass<'_>) -> Result<RegexNode, BuildError> {
        let mark = self.mark();
        for item in &n.body {
            match item {
                re::CharacterClassContents::CharacterClassRange(r) => {
                    let rmark = self.mark();
                    self.push_character(&r.min)?;
                    self.push_character(&r.max)?;
                    self.close(rmark, RegexTag::CharacterClassRange, r.span, REGEX_ZERO)?;
                }
                re::CharacterClassContents::CharacterClassEscape(e) => {
                    self.push_character_class_escape(e)?;
                }
                re::CharacterClassContents::UnicodePropertyEscape(u) => {
                    self.push_unicode_property_escape(u)?;
                }
                re::CharacterClassContents::Character(c) => {
                    self.push_character(c)?;
                }
                re::CharacterClassContents::NestedCharacterClass(nested) => {
                    self.push_character_class(nested)?;
                }
                re::CharacterClassContents::ClassStringDisjunction(d) => {
                    let dmark = self.mark();
                    for cs in &d.body {
                        let cmark = self.mark();
                        for ch in &cs.body {
                            self.push_character(ch)?;
                        }
                        let mut cdata = REGEX_ZERO;
                        cdata.class_string.strings = cs.strings;
                        self.close(cmark, RegexTag::ClassString, cs.span, cdata)?;
                    }
                    let mut ddata = REGEX_ZERO;
                    ddata.class_string_disjunction.strings = d.strings;
                    self.close(dmark, RegexTag::ClassStringDisjunction, d.span, ddata)?;
                }
            }
        }
        let mut data = REGEX_ZERO;
        data.character_class.kind = character_class_contents_kind(n.kind);
        data.character_class.negative = n.negative;
        data.character_class.strings = n.strings;
        self.close(mark, RegexTag::CharacterClass, n.span, data)
    }
}

pub fn empty_regex_buffer() -> RegexBuffer {
    RegexBuffer {
        tags: freeze(Vec::new()).0,
        data: freeze(Vec::new()).0,
        spans: freeze(Vec::new()).0,
        len: 0,
        bytes: freeze(Vec::new()).0,
        bytes_len: 0,
    }
}

fn freeze<T>(items: Vec<T>) -> (NonNull<T>, usize) {
    let slice = Box::leak(items.into_boxed_slice());
    (NonNull::from(&mut *slice).cast(), slice.len())
}

#[cfg(feature = "regular_expression")]
const fn boundary_kind(kind: re::BoundaryAssertionKind) -> types::BoundaryAssertionKind {
    match kind {
        re::BoundaryAssertionKind::Start => types::BoundaryAssertionKind::Start,
        re::BoundaryAssertionKind::End => types::BoundaryAssertionKind::End,
        re::BoundaryAssertionKind::Boundary => types::BoundaryAssertionKind::Boundary,
        re::BoundaryAssertionKind::NegativeBoundary => {
            types::BoundaryAssertionKind::NegativeBoundary
        }
        re::BoundaryAssertionKind::StartBuffer => types::BoundaryAssertionKind::StartBuffer,
        re::BoundaryAssertionKind::EndBuffer => types::BoundaryAssertionKind::EndBuffer,
        re::BoundaryAssertionKind::EndBufferOptionalNewline => {
            types::BoundaryAssertionKind::EndBufferOptionalNewline
        }
    }
}

#[cfg(feature = "regular_expression")]
const fn lookaround_kind(kind: re::LookAroundAssertionKind) -> types::LookAroundAssertionKind {
    match kind {
        re::LookAroundAssertionKind::Lookahead => types::LookAroundAssertionKind::Lookahead,
        re::LookAroundAssertionKind::NegativeLookahead => {
            types::LookAroundAssertionKind::NegativeLookahead
        }
        re::LookAroundAssertionKind::Lookbehind => types::LookAroundAssertionKind::Lookbehind,
        re::LookAroundAssertionKind::NegativeLookbehind => {
            types::LookAroundAssertionKind::NegativeLookbehind
        }
    }
}

#[cfg(feature = "regular_expression")]
const fn character_kind(kind: re::CharacterKind) -> types::CharacterKind {
    match kind {
        re::CharacterKind::ControlLetter => types::CharacterKind::ControlLetter,
        re::CharacterKind::HexadecimalEscape => types::CharacterKind::HexadecimalEscape,
        re::CharacterKind::Identifier => types::CharacterKind::Identifier,
        re::CharacterKind::Null => types::CharacterKind::Null,
        re::CharacterKind::Octal1 => types::CharacterKind::Octal1,
        re::CharacterKind::Octal2 => types::CharacterKind::Octal2,
        re::CharacterKind::Octal3 => types::CharacterKind::Octal3,
        re::CharacterKind::SingleEscape => types::CharacterKind::SingleEscape,
        re::CharacterKind::Symbol => types::CharacterKind::Symbol,
        re::CharacterKind::UnicodeEscape => types::CharacterKind::UnicodeEscape,
    }
}

#[cfg(feature = "regular_expression")]
const fn character_class_escape_kind(
    kind: re::CharacterClassEscapeKind,
) -> types::CharacterClassEscapeKind {
    match kind {
        re::CharacterClassEscapeKind::D => types::CharacterClassEscapeKind::D,
        re::CharacterClassEscapeKind::NegativeD => types::CharacterClassEscapeKind::NegativeD,
        re::CharacterClassEscapeKind::S => types::CharacterClassEscapeKind::S,
        re::CharacterClassEscapeKind::NegativeS => types::CharacterClassEscapeKind::NegativeS,
        re::CharacterClassEscapeKind::W => types::CharacterClassEscapeKind::W,
        re::CharacterClassEscapeKind::NegativeW => types::CharacterClassEscapeKind::NegativeW,
    }
}

#[cfg(feature = "regular_expression")]
const fn character_class_contents_kind(
    kind: re::CharacterClassContentsKind,
) -> types::CharacterClassContentsKind {
    match kind {
        re::CharacterClassContentsKind::Union => types::CharacterClassContentsKind::Union,
        re::CharacterClassContentsKind::Intersection => {
            types::CharacterClassContentsKind::Intersection
        }
        re::CharacterClassContentsKind::Subtraction => {
            types::CharacterClassContentsKind::Subtraction
        }
    }
}

#[cfg(feature = "regular_expression")]
const fn convert_modifier(m: re::Modifier) -> types::RegexModifier {
    types::RegexModifier::new()
        .with_i(m.contains(re::Modifier::I))
        .with_m(m.contains(re::Modifier::M))
        .with_s(m.contains(re::Modifier::S))
}
