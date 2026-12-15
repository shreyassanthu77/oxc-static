//! Direct postorder builder for the flat syntax tree ABI (`crate::types::Buffer`).
//!
//! All encoding invariants match `rslib/flat/src/lib.rs` and `rslib/flat/src/types.rs`.

use std::{fmt, ptr::NonNull};

use oxc_ast::ast::{self, Comment, RegExpFlags};
use oxc_span::Span;

use crate::{
    convert,
    regex_builder::{RegexBuilder, RegexCheckpoint},
    regions::{RegionBuilder, RegionCheckpoint},
    types::{self, Buffer, Data, OptRegexNode, RegexBuffer, Tag, Text, TextLen},
};
#[cfg(feature = "regular_expression")]
use crate::types::RegexNode;
pub use crate::types::Node;

/// Maximum byte length representable in `TextLen` (31-bit unsigned integer).
const MAX_TEXT_LEN: usize = 0x7fff_ffff;

/// A full-width zero `Data` value.
///
/// Always start from `ZERO` before writing smaller struct fields so implicit
/// tail padding stays deterministically zero.
pub const ZERO: Data = Data { numeric_literal: 0.0 };

/// Start index recorded before emitting the children of an interior node.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Mark(pub u32);

/// Snapshot of [`FlatBuilder`] state for O(1) speculative parser rewind.
#[derive(Debug, Copy, Clone)]
pub struct FlatCheckpoint {
    len: u32,
    ends_len: u32,
    last_end_bits: u64,
    bytes_len: u32,
    comments_len: u32,
    regex: RegexCheckpoint,
    regions: Option<RegionCheckpoint>,
}

impl FlatCheckpoint {
    #[inline]
    pub const fn len(&self) -> u32 {
        self.len
    }

    #[inline]
    pub const fn comments_len(&self) -> u32 {
        self.comments_len
    }
}

/// Errors returned when flat buffer limits are exceeded.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum BuildError {
    TooManyNodes,
    TextTooLong,
    BytesOverflow,
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyNodes => f.write_str("flat syntax tree exceeded u32::MAX nodes"),
            Self::TextTooLong => f.write_str("flat syntax tree text exceeded 2 GiB"),
            Self::BytesOverflow => f.write_str("flat syntax tree byte pool exceeded 4 GiB"),
        }
    }
}

impl std::error::Error for BuildError {}

/// Incrementally builds owned parallel postorder arrays for a flat syntax tree.
pub struct FlatBuilder<'a> {
    tags: Vec<Tag>,
    data: Vec<Data>,
    starts: Vec<u32>,
    ends: Vec<u32>,
    end_bases: Vec<u32>,
    end_bits: Vec<u64>,
    bytes: Vec<u8>,
    regex: RegexBuilder,
    regions: Option<RegionBuilder>,
    source: &'a [u8],
}

impl<'a> FlatBuilder<'a> {
    /// Create a new empty builder referencing `source` for plain-text elision checks.
    pub fn new(source: &'a [u8]) -> Self {
        Self::for_parser(source, false)
    }

    pub(crate) fn for_parser(source: &'a [u8], regions: bool) -> Self {
        // Start on the same power-of-two growth curve as Vec. Bound speculative
        // storage to ~512 KiB even for a huge comment, string, or invalid input.
        let rows = (source.len() / 10).clamp(8, 1 << 15).next_power_of_two();
        let chunks = rows.div_ceil(64);
        Self {
            tags: Vec::with_capacity(rows),
            data: Vec::with_capacity(rows),
            starts: Vec::with_capacity(rows),
            ends: Vec::with_capacity(rows / 2),
            end_bases: Vec::with_capacity(chunks),
            end_bits: Vec::with_capacity(chunks),
            bytes: Vec::new(),
            regex: RegexBuilder::new(),
            regions: regions.then(|| RegionBuilder::new(rows)),
            source,
        }
    }

    /// Record the current node index before emitting an interior node's children.
    #[inline]
    pub fn mark(&self) -> Mark {
        debug_assert!(self.tags.len() <= u32::MAX as usize);
        Mark(self.tags.len() as u32)
    }

    /// Start a structural subtree. `close` will finish its region.
    #[inline]
    pub(crate) fn region_mark(&mut self) -> Mark {
        let mark = self.mark();
        self.open_region(mark);
        mark
    }

    #[inline]
    pub(crate) fn open_region(&mut self, mark: Mark) {
        if let Some(regions) = &mut self.regions {
            regions.open(Node(mark.0));
        }
    }

    pub(crate) fn open_class_region(&mut self, decorators: Mark) {
        if let Some(regions) = &mut self.regions {
            regions.open_class(Node(decorators.0));
        }
    }

    /// Number of nodes currently emitted.
    #[inline]
    pub fn len(&self) -> usize {
        self.tags.len()
    }

    /// Whether no nodes have been emitted yet.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }

    /// Emit a leaf node (`(tag as u8) < Tag::Program as u8`).
    #[inline]
    pub fn leaf(&mut self, tag: Tag, span: Span, data: Data) -> Result<Node, BuildError> {
        debug_assert!((tag as u8) < Tag::Program as u8, "leaf() called with interior tag {tag:?}");
        self.push(self.tags.len(), span, tag, data)
    }

    /// Close an interior node (`(tag as u8) >= Tag::Program as u8`) whose children
    /// were emitted since `mark`.
    #[inline]
    pub fn close(
        &mut self,
        mark: Mark,
        tag: Tag,
        span: Span,
        data: Data,
    ) -> Result<Node, BuildError> {
        debug_assert!(
            (tag as u8) >= Tag::Program as u8,
            "close() called with leaf tag {tag:?}"
        );
        debug_assert!((mark.0 as usize) <= self.tags.len());
        if tag.is_region() && let Some(regions) = &mut self.regions {
            regions.close(Node(self.tags.len() as u32));
        }
        self.push(mark.0 as usize, span, tag, data)
    }

    /// An unescaped identifier's decoded text is exactly its source span.
    #[inline]
    pub(crate) fn push_plain_identifier(&mut self, tag: Tag, span: Span) -> Result<Node, BuildError> {
        debug_assert!(matches!(
            tag,
            Tag::IdentifierName | Tag::IdentifierReference | Tag::BindingIdentifier | Tag::LabelIdentifier
        ));
        let len = text_len_u31(span.size() as usize)?;
        let text = Text { offset: len, len: TextLen::new().with_len(len) };
        self.leaf(tag, span, Data { text })
    }

    /// Emit a `Text` leaf node (`Tag::IdentifierName..Tag::TemplateElement`).
    ///
    /// `prefix_bytes` is `1` for `Tag::StringLiteral` (opening quote) and
    /// `Tag::PrivateIdentifier` (`#`), and `0` for all other plain-eligible tags.
    /// `Tag::Hashbang` and `Tag::BigIntLiteral` are always stored in `bytes`.
    #[inline]
    pub fn push_text(
        &mut self,
        tag: Tag,
        span: Span,
        value: &str,
        prefix_bytes: u32,
    ) -> Result<Node, BuildError> {
        self.push_text_bytes(tag, span, value.as_bytes(), prefix_bytes)
    }

    /// Emit a `Text` leaf node from raw WTF-8 / UTF-8 bytes (e.g. `JSStr::as_bytes`).
    pub fn push_text_bytes(
        &mut self,
        tag: Tag,
        span: Span,
        value: &[u8],
        prefix_bytes: u32,
    ) -> Result<Node, BuildError> {
        debug_assert!(
            (tag as u8) >= Tag::IdentifierName as u8 && (tag as u8) < Tag::TemplateElement as u8,
            "push_text_bytes() called with non-Text tag {tag:?}"
        );
        let text = if matches!(tag, Tag::Hashbang | Tag::BigIntLiteral) {
            self.store_text(value)?
        } else {
            debug_assert_eq!(
                prefix_bytes,
                u32::from(matches!(tag, Tag::StringLiteral | Tag::PrivateIdentifier))
            );
            let prefix = prefix_bytes as usize;
            let suffix = usize::from(tag == Tag::StringLiteral);
            let width_matches = span.size() as usize == prefix + value.len() + suffix;
            let plain = (width_matches || tag == Tag::TsIndexSignatureName) && {
                let start = span.start as usize + prefix;
                start
                    .checked_add(value.len())
                    .and_then(|end| self.source.get(start..end))
                    == Some(value)
            };
            if plain {
                let len = text_len_u31(value.len())?;
                Text { offset: span.size(), len: TextLen::new().with_len(len) }
            } else {
                self.store_text(value)?
            }
        };
        let mut data = ZERO;
        data.text = text;
        self.leaf(tag, span, data)
    }

    /// Emit a `Tag::NumericLiteral` leaf node.
    #[inline]
    pub fn push_number(&mut self, span: Span, value: f64) -> Result<Node, BuildError> {
        let data = Data { numeric_literal: value };
        self.leaf(Tag::NumericLiteral, span, data)
    }

    /// Emit a `Tag::BooleanLiteral` leaf node.
    #[inline]
    pub fn push_bool(&mut self, span: Span, value: bool) -> Result<Node, BuildError> {
        let mut data = ZERO;
        data.boolean_literal.value = value;
        self.leaf(Tag::BooleanLiteral, span, data)
    }

    /// Emit a `Tag::TemplateElement` leaf node with UTF-8 raw/cooked strings.
    #[inline]
    pub fn push_template_element(
        &mut self,
        span: Span,
        raw: &str,
        cooked: Option<&str>,
        tail: bool,
    ) -> Result<Node, BuildError> {
        self.push_template_element_bytes(
            span,
            raw.as_bytes(),
            cooked.map(str::as_bytes),
            tail,
        )
    }

    /// Emit a `Tag::TemplateElement` leaf node with raw/cooked byte slices
    /// (supports WTF-8 `JSStr` cooked values containing lone surrogates).
    pub fn push_template_element_bytes(
        &mut self,
        span: Span,
        raw: &[u8],
        cooked: Option<&[u8]>,
        tail: bool,
    ) -> Result<Node, BuildError> {
        let offset = u32::try_from(self.bytes.len()).map_err(|_| BuildError::BytesOverflow)?;
        self.push_prefixed_bytes(raw)?;
        if let Some(cooked) = cooked {
            self.push_prefixed_bytes(cooked)?;
        }
        let mut data = ZERO;
        data.template_element.offset = offset;
        data.template_element.tail = tail;
        data.template_element.has_cooked = cooked.is_some();
        self.leaf(Tag::TemplateElement, span, data)
    }

    /// Emit a `Tag::RegExpLiteral` leaf node.
    pub fn push_regex(
        &mut self,
        span: Span,
        pattern: OptRegexNode,
        flags: RegExpFlags,
    ) -> Result<Node, BuildError> {
        let mut data = ZERO;
        data.reg_exp_literal.pattern = pattern;
        data.reg_exp_literal.flags = convert::regexp_flags(flags);
        self.leaf(Tag::RegExpLiteral, span, data)
    }

    /// Emit a parsed regular expression AST into the side [`RegexBuffer`].
    #[cfg(feature = "regular_expression")]
    pub fn push_regex_pattern(
        &mut self,
        pattern: &oxc_regular_expression::ast::Pattern<'_>,
    ) -> Result<RegexNode, BuildError> {
        self.regex.push_pattern(pattern)
    }

    /// Emit a zero-width `Tag::MissingElement` destructuring hole anchored at `offset`.
    #[inline]
    pub fn hole(&mut self, offset: u32) -> Result<Node, BuildError> {
        self.leaf(Tag::MissingElement, Span::new(offset, offset), ZERO)
    }

    /// Append raw bytes into the byte pool and return their starting `u32` offset.
    pub fn intern_bytes(&mut self, bytes: &[u8]) -> Result<u32, BuildError> {
        let offset = u32::try_from(self.bytes.len()).map_err(|_| BuildError::BytesOverflow)?;
        let new_len =
            self.bytes.len().checked_add(bytes.len()).ok_or(BuildError::BytesOverflow)?;
        if new_len > u32::MAX as usize {
            return Err(BuildError::BytesOverflow);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(offset)
    }

    /// Overwrite the `Data` payload of an already-emitted node.
    ///
    /// Preserves layout invariants: callers must not change `subtree_size` on
    /// interior nodes, `token_len` on inline-width leaves, or `text.len.in_bytes`
    /// on `Text` leaves.
    #[inline]
    pub fn patch_data(&mut self, node: Node, data: Data) {
        let idx = node.0 as usize;
        let kind = self.tags[idx] as u8;
        if kind >= Tag::Program as u8 {
            // SAFETY: interior tags store `subtree_size` in their first 4 bytes.
            debug_assert_eq!(unsafe { data.subtree_size }, unsafe { self.data[idx].subtree_size });
        } else if kind < Tag::IdentifierName as u8 {
            // SAFETY: tags before IdentifierName store `token_len` in their first 4 bytes.
            debug_assert_eq!(unsafe { data.token_len }, unsafe { self.data[idx].token_len });
        } else if kind < Tag::TemplateElement as u8 {
            // SAFETY: tags in IdentifierName..TemplateElement store `Text`.
            debug_assert_eq!(
                unsafe { data.text }.len.in_bytes(),
                unsafe { self.data[idx].text }.len.in_bytes()
            );
        }
        self.data[idx] = data;
    }

    /// Overwrite the `Tag` of an already-emitted node.
    ///
    /// Only valid when the new tag stays in the exact same inline-end / interior
    /// category as the existing tag (asserted in debug builds).
    #[inline]
    pub fn patch_tag(&mut self, node: Node, tag: Tag) {
        let idx = node.0 as usize;
        debug_assert_eq!(
            tag_category(self.tags[idx]),
            tag_category(tag),
            "patch_tag() changed inline-end/interior category from {:?} to {:?}",
            self.tags[idx],
            tag
        );
        self.tags[idx] = tag;
    }

    #[inline]
    pub fn tag(&self, node: Node) -> Tag {
        self.tags[node.0 as usize]
    }

    #[inline]
    pub fn data(&self, node: Node) -> Data {
        self.data[node.0 as usize]
    }

    #[inline]
    pub fn start(&self, node: Node) -> u32 {
        self.starts[node.0 as usize]
    }

    /// Recover the exclusive end offset of `node`.
    #[inline]
    pub fn end(&self, node: Node) -> u32 {
        let i = node.0 as usize;
        let kind = self.tags[i] as u8;
        if kind < Tag::IdentifierName as u8 {
            // SAFETY: tags before IdentifierName store `token_len`.
            return self.starts[i] + unsafe { self.data[i].token_len };
        }
        if kind < Tag::TemplateElement as u8 {
            // SAFETY: tags in IdentifierName..TemplateElement store `Text`.
            let text = unsafe { self.data[i].text };
            if !text.len.in_bytes() {
                return self.starts[i] + text.offset;
            }
        }
        let q = i / 64;
        let r = i % 64;
        let mask = u64::MAX >> (63 - r);
        let rank = (self.end_bits[q] & mask).count_ones();
        let end_idx = self.end_bases[q] as usize + rank as usize - 1;
        self.ends[end_idx]
    }

    #[inline]
    pub fn span(&self, node: Node) -> Span {
        Span::new(self.start(node), self.end(node))
    }

    /// Return the UTF-8 text of a text-leaf node (`IdentifierName..TemplateElement`).
    #[inline]
    pub fn text_str(&self, node: Node) -> &str {
        self.utf8_text(node).unwrap_or("")
    }

    /// Module requests containing WTF-8 lone surrogates have no UTF-8 name.
    pub(crate) fn utf8_text(&self, node: Node) -> Option<&str> {
        let i = node.0 as usize;
        let text = unsafe { self.data[i].text };
        let len = text.len.len() as usize;
        let bytes = if text.len.in_bytes() {
            let start = text.offset as usize;
            &self.bytes[start..start + len]
        } else {
            let prefix = usize::from(matches!(
                self.tags[i],
                Tag::PrivateIdentifier | Tag::StringLiteral
            ));
            let start = self.starts[i] as usize + prefix;
            &self.source[start..start + len]
        };
        std::str::from_utf8(bytes).ok()
    }

    #[inline]
    pub fn subtree_size(&self, node: Node) -> u32 {
        let i = node.0 as usize;
        if (self.tags[i] as u8) >= Tag::Program as u8 {
            // SAFETY: interior tags store `subtree_size` in their first 4 bytes.
            unsafe { self.data[i].subtree_size }
        } else {
            1
        }
    }

    #[inline]
    pub fn subtree_start(&self, node: Node) -> u32 {
        node.0 + 1 - self.subtree_size(node)
    }

    /// Capture an O(1) checkpoint of the builder state.
    #[inline]
    pub fn checkpoint(&self, comments_len: u32) -> FlatCheckpoint {
        debug_assert!(self.tags.len() <= u32::MAX as usize);
        debug_assert!(self.ends.len() <= u32::MAX as usize);
        debug_assert!(self.bytes.len() <= u32::MAX as usize);
        FlatCheckpoint {
            len: self.tags.len() as u32,
            ends_len: self.ends.len() as u32,
            last_end_bits: self.end_bits.last().copied().unwrap_or(0),
            bytes_len: self.bytes.len() as u32,
            comments_len,
            regex: self.regex.checkpoint(),
            regions: self.regions.as_ref().map(RegionBuilder::checkpoint),
        }
    }

    /// Restore the builder to a previously captured checkpoint in O(1) time.
    #[inline]
    pub fn rewind(&mut self, cp: FlatCheckpoint) {
        let len = cp.len as usize;
        let chunks = len.div_ceil(64);
        self.tags.truncate(len);
        self.data.truncate(len);
        self.starts.truncate(len);
        self.ends.truncate(cp.ends_len as usize);
        self.end_bases.truncate(chunks);
        self.end_bits.truncate(chunks);
        if let Some(last) = self.end_bits.last_mut() {
            *last = cp.last_end_bits;
        }
        self.bytes.truncate(cp.bytes_len as usize);
        self.regex.rewind(cp.regex);
        if let (Some(regions), Some(checkpoint)) = (&mut self.regions, cp.regions) {
            regions.rewind(checkpoint);
        }
    }

    /// Freeze all parallel arrays and comments into owned FFI buffers.
    pub fn finish(self, comments: &[Comment]) -> (Buffer, RegexBuffer) {
        let root = if self.tags.is_empty() {
            Node(0)
        } else {
            Node((self.tags.len() - 1) as u32)
        };
        let comments: Vec<types::Comment> =
            comments.iter().map(|comment| convert::comment(comment, root)).collect();
        let (tags, len) = freeze(self.tags);
        let (ends, ends_len) = freeze(self.ends);
        let (bytes, bytes_len) = freeze(self.bytes);
        let (comments, comments_len) = freeze(comments);
        let buffer = Buffer {
            tags,
            len,
            data: freeze(self.data).0,
            starts: freeze(self.starts).0,
            ends,
            ends_len,
            end_bases: freeze(self.end_bases).0,
            end_bits: freeze(self.end_bits).0,
            bytes,
            bytes_len,
            comments,
            comments_len,
            regions: self.regions.map_or_else(types::RegionBuffer::empty, RegionBuilder::finish),
        };
        (buffer, self.regex.finish())
    }

    fn push(
        &mut self,
        first: usize,
        span: Span,
        tag: Tag,
        mut data: Data,
    ) -> Result<Node, BuildError> {
        let i = self.tags.len();
        let node_idx = u32::try_from(i).map_err(|_| BuildError::TooManyNodes)?;
        let kind = tag as u8;
        if kind >= Tag::Program as u8 {
            let size = u32::try_from(i + 1 - first).map_err(|_| BuildError::TooManyNodes)?;
            data.subtree_size = size;
        } else {
            debug_assert_eq!(first, i);
        }
        // Tag ranges match `rslib/flat/src/lib.rs` and `src/lib/flat/types.zig`.
        let inline_end = if kind < Tag::IdentifierName as u8 {
            data.token_len = span.size();
            true
        } else if kind < Tag::TemplateElement as u8 {
            // SAFETY: every member in this range is a `Text`.
            !unsafe { data.text }.len.in_bytes()
        } else {
            false
        };
        if i % 64 == 0 {
            let base = u32::try_from(self.ends.len()).map_err(|_| BuildError::TooManyNodes)?;
            self.end_bases.push(base);
            self.end_bits.push(0);
        }
        if !inline_end && self.ends.last() != Some(&span.end) {
            self.ends.push(span.end);
            *self.end_bits.last_mut().unwrap() |= 1 << (i % 64);
        }
        self.starts.push(span.start);
        self.data.push(data);
        self.tags.push(tag);
        Ok(Node(node_idx))
    }

    fn store_text(&mut self, value: &[u8]) -> Result<Text, BuildError> {
        let len = text_len_u31(value.len())?;
        let offset = self.intern_bytes(value)?;
        Ok(Text { offset, len: TextLen::new().with_len(len).with_in_bytes(true) })
    }

    fn push_prefixed_bytes(&mut self, value: &[u8]) -> Result<(), BuildError> {
        let len = u32::try_from(value.len()).map_err(|_| BuildError::BytesOverflow)?;
        self.intern_bytes(&len.to_ne_bytes())?;
        self.intern_bytes(value)?;
        Ok(())
    }
}

#[inline]
fn text_len_u31(len: usize) -> Result<u32, BuildError> {
    if len > MAX_TEXT_LEN {
        Err(BuildError::TextTooLong)
    } else {
        Ok(len as u32)
    }
}

#[inline]
const fn tag_category(tag: Tag) -> u8 {
    let kind = tag as u8;
    if kind < Tag::IdentifierName as u8 {
        0
    } else if kind < Tag::TemplateElement as u8 {
        1
    } else if kind < Tag::Program as u8 {
        2
    } else {
        3
    }
}

pub(crate) fn freeze<T>(items: Vec<T>) -> (NonNull<T>, usize) {
    let slice = Box::leak(items.into_boxed_slice());
    (NonNull::from(&mut *slice).cast(), slice.len())
}

/// Encode `oxc_span::SourceType` into the flat FFI [`types::SourceType`].
pub fn encode_source_type(source_type: oxc_span::SourceType) -> types::SourceType {
    convert::source_type(source_type)
}

/// Encode `Option<TSAccessibility>` into the flat FFI [`types::Accessibility`].
pub fn encode_accessibility(value: Option<ast::TSAccessibility>) -> types::Accessibility {
    convert::accessibility(value)
}

/// Encode `Option<ImportPhase>` into the flat FFI [`types::ImportPhase`].
pub fn encode_import_phase(value: Option<ast::ImportPhase>) -> types::ImportPhase {
    convert::import_phase(value)
}

/// Encode `Option<TSMappedTypeModifierOperator>` into the flat FFI [`types::MappedModifier`].
pub fn encode_mapped_modifier(
    value: Option<ast::TSMappedTypeModifierOperator>,
) -> types::MappedModifier {
    convert::mapped_modifier(value)
}
