//! Direct postorder builder for the flat syntax tree ABI (`crate::types::Buffer`).
//!
//! The ABI is defined in `src/lib/flat/types.zig`.

use std::{fmt, ptr::NonNull};

use oxc_ast::ast::{self, Comment, RegExpFlags};
use oxc_span::Span;

use crate::{
    atom_table::AtomInterner,
    convert,
    regex_builder::{RegexBuilder, RegexCheckpoint},
    types::{
        self, AtomId, Buffer, Data, Ident, OptRegexNode, ParseStats, RegexBuffer, Tag, Text,
        TextLen,
    },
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
#[derive(Copy, Clone)]
pub struct FlatCheckpoint {
    len: u32,
    ends_len: u32,
    last_end_bits: u64,
    bytes_len: u32,
    atoms_len: u32,
    comments_len: u32,
    stats: ParseStats,
    regex: RegexCheckpoint,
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
    atoms: AtomInterner,
    stats: ParseStats,
    regex: RegexBuilder,
    source: &'a [u8],
}

impl<'a> FlatBuilder<'a> {
    /// Create a new empty builder referencing `source` for plain-text elision checks.
    pub fn new(source: &'a [u8]) -> Self {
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
            atoms: AtomInterner::default(),
            stats: ParseStats { scopes: 0, bindings: 0, references: 0, flags: types::ParseFlags::new() },
            regex: RegexBuilder::new(),
            source,
        }
    }

    /// Flat equivalent of `Program::dummy` for invalid sources and fatal errors.
    pub(crate) fn dummy_program(source_type: oxc_span::SourceType) -> (Self, Node) {
        let mut flat = Self::new(&[]);
        let mut data = ZERO;
        data.program.source_type = encode_source_type(source_type);
        let program = flat
            .close(flat.mark(), Tag::Program, Span::new(0, 0), data)
            .expect("empty program fits in flat buffer");
        (flat, program)
    }

    /// Record the current node index before emitting an interior node's children.
    #[inline]
    pub fn mark(&self) -> Mark {
        debug_assert!(self.tags.len() <= u32::MAX as usize);
        Mark(self.tags.len() as u32)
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
        self.push(mark.0 as usize, span, tag, data)
    }

    /// Wrap children emitted since `mark` in an optional list wrapper node if non-empty.
    /// The wrapper's span runs from the first direct child's start to the last child's end.
    #[inline]
    pub fn close_list(
        &mut self,
        mark: Mark,
        tag: Tag,
        data: Data,
    ) -> Result<Option<Node>, BuildError> {
        let first = mark.0 as usize;
        let len = self.tags.len();
        if len == first {
            return Ok(None);
        }
        let mut cur = len;
        let mut first_child = len - 1;
        while cur > first {
            let child = Node((cur - 1) as u32);
            first_child = cur - 1;
            cur -= self.subtree_size(child) as usize;
        }
        let span = Span::new(self.starts[first_child], self.end(Node((len - 1) as u32)));
        Ok(Some(self.close(mark, tag, span, data)?))
    }

    /// Emit an interned identifier leaf (`Tag::IdentifierName..Tag::Hashbang`).
    #[inline]
    pub fn push_ident(&mut self, tag: Tag, span: Span, value: &[u8]) -> Result<Node, BuildError> {
        debug_assert!(is_ident_tag(tag), "push_ident() called with non-Ident tag {tag:?}");
        let atom = self.atoms.intern(&mut self.bytes, value)?;
        let data = Data { ident: Ident { token_len: span.size(), atom } };
        self.leaf(tag, span, data)
    }

    /// An unescaped identifier's decoded text is exactly its source span.
    #[inline]
    pub(crate) fn push_plain_identifier(&mut self, tag: Tag, span: Span) -> Result<Node, BuildError> {
        debug_assert!(matches!(
            tag,
            Tag::IdentifierName | Tag::IdentifierReference | Tag::BindingIdentifier | Tag::LabelIdentifier
        ));
        let slice = &self.source[span.start as usize..span.end as usize];
        self.push_ident(tag, span, slice)
    }

    /// Emit a `Text` or `Ident` leaf node (`Tag::IdentifierName..Tag::TemplateElement`).
    ///
    /// Identifier tags are automatically interned into the atom table.
    /// For `Text` tags, `prefix_bytes` is `1` for `Tag::StringLiteral` (opening quote)
    /// and `0` otherwise. `Tag::Hashbang` and `Tag::BigIntLiteral` are always stored in `bytes`.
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

    /// Emit a `Text` or `Ident` leaf node from raw WTF-8 / UTF-8 bytes (e.g. `JSStr::as_bytes`).
    pub fn push_text_bytes(
        &mut self,
        tag: Tag,
        span: Span,
        value: &[u8],
        prefix_bytes: u32,
    ) -> Result<Node, BuildError> {
        if is_ident_tag(tag) {
            return self.push_ident(tag, span, value);
        }
        debug_assert!(
            is_text_tag(tag),
            "push_text_bytes() called with non-Text tag {tag:?}"
        );
        let text = if matches!(tag, Tag::Hashbang | Tag::BigIntLiteral) {
            self.store_text(value)?
        } else {
            debug_assert_eq!(prefix_bytes, u32::from(tag == Tag::StringLiteral));
            let prefix = prefix_bytes as usize;
            let suffix = usize::from(tag == Tag::StringLiteral);
            let width_matches = span.size() as usize == prefix + value.len() + suffix;
            let plain = width_matches && {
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

    /// Record program-level metadata flags on `ParseStats`.
    #[inline]
    pub fn set_program_flags(&mut self, has_use_strict: bool, is_dts: bool) {
        if has_use_strict {
            self.stats.flags.set_has_use_strict(true);
        }
        if is_dts {
            self.stats.flags.set_has_ambient(true);
            self.stats.flags.set_has_ts_syntax(true);
        }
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
        } else if kind < Tag::Hashbang as u8 {
            // SAFETY: tags before Hashbang store `token_len` in their first 4 bytes.
            debug_assert_eq!(unsafe { data.token_len }, unsafe { self.data[idx].token_len });
        } else if kind < Tag::TemplateElement as u8 {
            // SAFETY: tags in Hashbang..TemplateElement store `Text`.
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
        let old_tag = self.tags[idx];
        debug_assert_eq!(
            tag_category(old_tag),
            tag_category(tag),
            "patch_tag() changed inline-end/interior category from {:?} to {:?}",
            old_tag,
            tag
        );
        if old_tag != tag {
            match old_tag {
                Tag::BindingIdentifier | Tag::TsEnumMember => {
                    self.stats.bindings = self.stats.bindings.saturating_sub(1);
                }
                Tag::IdentifierReference => {
                    self.stats.references = self.stats.references.saturating_sub(1);
                }
                _ => {}
            }
            match tag {
                Tag::BindingIdentifier | Tag::TsEnumMember => {
                    self.stats.bindings += 1;
                }
                Tag::IdentifierReference => {
                    self.stats.references += 1;
                    // SAFETY: tag is in Ident category.
                    if unsafe { self.data[idx].ident.atom } == AtomId::EVAL {
                        self.stats.flags.set_has_eval(true);
                    }
                }
                _ => {}
            }
            self.tags[idx] = tag;
        }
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
        if kind < Tag::Hashbang as u8 {
            // SAFETY: tags before Hashbang store `token_len` at offset 0.
            return self.starts[i] + unsafe { self.data[i].token_len };
        }
        if kind < Tag::TemplateElement as u8 {
            // SAFETY: tags in Hashbang..TemplateElement store `Text`.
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

    /// Return the cooked UTF-8 value of a `TemplateElement` leaf, if cooked is present and valid UTF-8.
    #[inline]
    pub(crate) fn template_element_cooked(&self, node: Node) -> Option<&str> {
        let i = node.0 as usize;
        debug_assert_eq!(self.tags[i], Tag::TemplateElement);
        let data = unsafe { self.data[i].template_element };
        if !data.has_cooked {
            return None;
        }
        let read = |offset: usize| -> Option<(usize, usize)> {
            let bytes: [u8; 4] = self.bytes.get(offset..offset + 4)?.try_into().ok()?;
            Some((offset + 4, u32::from_ne_bytes(bytes) as usize))
        };
        let offset = data.offset as usize;
        let (raw_start, raw_len) = read(offset)?;
        let (cooked_start, cooked_len) = read(raw_start + raw_len)?;
        std::str::from_utf8(&self.bytes[cooked_start..cooked_start + cooked_len]).ok()
    }

    /// Return the UTF-8 text of an `Ident` or `Text` leaf node (`IdentifierName..TemplateElement`).
    #[inline]
    pub fn text_str(&self, node: Node) -> &str {
        self.utf8_text(node).unwrap_or("")
    }

    /// Module requests containing WTF-8 lone surrogates have no UTF-8 name.
    pub(crate) fn utf8_text(&self, node: Node) -> Option<&str> {
        let i = node.0 as usize;
        let tag = self.tags[i];
        if is_ident_tag(tag) {
            // SAFETY: `tag` is in the `Ident` range.
            let atom = unsafe { self.data[i].ident.atom };
            return std::str::from_utf8(self.atoms.text(&self.bytes, atom)).ok();
        }
        let text = unsafe { self.data[i].text };
        let len = text.len.len() as usize;
        let bytes = if text.len.in_bytes() {
            let start = text.offset as usize;
            &self.bytes[start..start + len]
        } else {
            let prefix = usize::from(tag == Tag::StringLiteral);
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
        debug_assert!(self.atoms.len() <= u32::MAX as usize);
        FlatCheckpoint {
            len: self.tags.len() as u32,
            ends_len: self.ends.len() as u32,
            last_end_bits: self.end_bits.last().copied().unwrap_or(0),
            bytes_len: self.bytes.len() as u32,
            atoms_len: self.atoms.len() as u32,
            comments_len,
            stats: self.stats,
            regex: self.regex.checkpoint(),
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
        // Rewind atoms before truncating `bytes` so slot lookup remains valid.
        self.atoms.rewind(cp.atoms_len as usize);
        self.bytes.truncate(cp.bytes_len as usize);
        self.stats = cp.stats;
        self.regex.rewind(cp.regex);
    }

    /// Freeze all parallel arrays, atoms, and comments into owned FFI buffers.
    pub fn finish(self, comments: &[Comment]) -> (Buffer, RegexBuffer, ParseStats) {
        let root = if self.tags.is_empty() {
            Node(0)
        } else {
            Node((self.tags.len() - 1) as u32)
        };
        let comments: Vec<types::Comment> = comments
            .iter()
            .map(|comment| {
                let owner = comment
                    .node_id
                    .get()
                    .filter(|&id| id != crate::comment_attachment::PROGRAM_OWNER)
                    .map_or(root, |id| Node(id.raw().get()));
                convert::comment(comment, owner)
            })
            .collect();
        let (tags, len) = freeze(self.tags);
        let (ends, ends_len) = freeze(self.ends);
        let (bytes, bytes_len) = freeze(self.bytes);
        let (atoms, atoms_len) = freeze(self.atoms.into_atoms());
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
            atoms,
            atoms_len,
            comments,
            comments_len,
        };
        (buffer, self.regex.finish(), self.stats)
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
        // Tag ranges match `src/lib/flat/types.zig`.
        let inline_end = if kind < Tag::Hashbang as u8 {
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
        self.record_stats(tag, data);
        self.starts.push(span.start);
        self.data.push(data);
        self.tags.push(tag);
        Ok(Node(node_idx))
    }

    #[inline]
    fn record_stats(&mut self, tag: Tag, data: Data) {
        match tag {
            Tag::BindingIdentifier => {
                self.stats.bindings += 1;
            }
            Tag::IdentifierReference => {
                self.stats.references += 1;
                // SAFETY: `tag == Tag::IdentifierReference`.
                if unsafe { data.ident.atom } == AtomId::EVAL {
                    self.stats.flags.set_has_eval(true);
                }
            }
            Tag::Program
            | Tag::BlockStatement
            | Tag::ArrowFunctionExpression
            | Tag::StaticBlock
            | Tag::CatchClause
            | Tag::SwitchStatement
            | Tag::ForStatement
            | Tag::ForInStatement
            | Tag::ForOfStatement => {
                self.stats.scopes += 1;
            }
            Tag::WithStatement => {
                self.stats.scopes += 1;
                self.stats.flags.set_has_with(true);
            }
            Tag::Function => {
                self.stats.scopes += 1;
                // SAFETY: `tag == Tag::Function`.
                if unsafe { data.function.flags.declare() } {
                    self.stats.flags.set_has_ambient(true);
                    self.stats.flags.set_has_ts_syntax(true);
                }
            }
            Tag::Class => {
                self.stats.scopes += 1;
                // SAFETY: `tag == Tag::Class`.
                let flags = unsafe { data.class.flags };
                if flags.declare() {
                    self.stats.flags.set_has_ambient(true);
                    self.stats.flags.set_has_ts_syntax(true);
                } else if flags.is_abstract() {
                    self.stats.flags.set_has_ts_syntax(true);
                }
            }
            Tag::VariableDeclaration => {
                // SAFETY: `tag == Tag::VariableDeclaration`.
                if unsafe { data.variable_declaration.declare } {
                    self.stats.flags.set_has_ambient(true);
                    self.stats.flags.set_has_ts_syntax(true);
                }
            }
            Tag::PropertyDefinition => {
                // SAFETY: `tag == Tag::PropertyDefinition`.
                if unsafe { data.property_definition.flags.declare() } {
                    self.stats.flags.set_has_ambient(true);
                    self.stats.flags.set_has_ts_syntax(true);
                }
            }
            Tag::Decorator => {
                self.stats.flags.set_has_decorators(true);
            }
            Tag::JsxElement | Tag::JsxFragment => {
                self.stats.flags.set_has_jsx(true);
            }
            Tag::TsEnumMember => {
                self.stats.bindings += 1;
                self.stats.flags.set_has_ts_syntax(true);
            }
            Tag::TsEnumDeclaration => {
                self.stats.scopes += 1;
                self.stats.flags.set_has_ts_syntax(true);
                // SAFETY: `tag == Tag::TsEnumDeclaration`.
                if unsafe { data.ts_enum_declaration.declare } {
                    self.stats.flags.set_has_ambient(true);
                }
            }
            Tag::TsTypeAliasDeclaration => {
                self.stats.scopes += 1;
                self.stats.flags.set_has_ts_syntax(true);
                // SAFETY: `tag == Tag::TsTypeAliasDeclaration`.
                if unsafe { data.ts_type_alias_declaration.declare } {
                    self.stats.flags.set_has_ambient(true);
                }
            }
            Tag::TsInterfaceDeclaration => {
                self.stats.scopes += 1;
                self.stats.flags.set_has_ts_syntax(true);
                // SAFETY: `tag == Tag::TsInterfaceDeclaration`.
                if unsafe { data.ts_interface_declaration.declare } {
                    self.stats.flags.set_has_ambient(true);
                }
            }
            Tag::TsExternalModuleDeclaration => {
                self.stats.scopes += 1;
                self.stats.flags.set_has_ts_syntax(true);
                // SAFETY: `tag == Tag::TsExternalModuleDeclaration`.
                if unsafe { data.ts_external_module_declaration.declare } {
                    self.stats.flags.set_has_ambient(true);
                }
            }
            Tag::TsNamespaceDeclaration => {
                self.stats.scopes += 1;
                self.stats.flags.set_has_ts_syntax(true);
                // SAFETY: `tag == Tag::TsNamespaceDeclaration`.
                if unsafe { data.ts_namespace_declaration.declare } {
                    self.stats.flags.set_has_ambient(true);
                }
            }
            Tag::TsGlobalDeclaration => {
                self.stats.scopes += 1;
                self.stats.flags.set_has_ts_syntax(true);
                // SAFETY: `tag == Tag::TsGlobalDeclaration`.
                if unsafe { data.ts_global_declaration.keyword.declare() } {
                    self.stats.flags.set_has_ambient(true);
                }
            }
            Tag::TsModuleBlock
            | Tag::TsFunctionType
            | Tag::TsConstructorType
            | Tag::TsCallSignatureDeclaration
            | Tag::TsConstructSignatureDeclaration
            | Tag::TsMethodSignature
            | Tag::TsMappedType
            | Tag::TsConditionalType => {
                self.stats.scopes += 1;
                self.stats.flags.set_has_ts_syntax(true);
            }
            Tag::TsAnyKeyword
            | Tag::TsStringKeyword
            | Tag::TsBooleanKeyword
            | Tag::TsNumberKeyword
            | Tag::TsNeverKeyword
            | Tag::TsIntrinsicKeyword
            | Tag::TsUnknownKeyword
            | Tag::TsNullKeyword
            | Tag::TsUndefinedKeyword
            | Tag::TsVoidKeyword
            | Tag::TsSymbolKeyword
            | Tag::TsThisType
            | Tag::TsObjectKeyword
            | Tag::TsBigIntKeyword
            | Tag::TsIndexSignatureName
            | Tag::TsThisParameter
            | Tag::TsTypeAnnotation
            | Tag::TsTypeParameterInstantiation
            | Tag::TsTypeParameterDeclaration
            | Tag::TsAsExpression
            | Tag::TsSatisfiesExpression
            | Tag::TsTypeAssertion
            | Tag::TsNonNullExpression
            | Tag::TsInstantiationExpression
            | Tag::TsImportEqualsDeclaration
            | Tag::TsExportAssignment
            | Tag::TsNamespaceExportDeclaration => {
                self.stats.flags.set_has_ts_syntax(true);
            }
            _ => {}
        }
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
pub const fn is_ident_tag(tag: Tag) -> bool {
    let kind = tag as u8;
    kind >= Tag::IdentifierName as u8 && kind < Tag::Hashbang as u8
}

#[inline]
pub const fn is_text_tag(tag: Tag) -> bool {
    let kind = tag as u8;
    kind >= Tag::Hashbang as u8 && kind < Tag::TemplateElement as u8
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
    } else if kind < Tag::Hashbang as u8 {
        1
    } else if kind < Tag::TemplateElement as u8 {
        2
    } else if kind < Tag::Program as u8 {
        3
    } else {
        4
    }
}

fn freeze<T>(items: Vec<T>) -> (NonNull<T>, usize) {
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
