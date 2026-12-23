use std::{
    array,
    num::NonZeroU32,
    ops::{Deref, DerefMut},
};

use oxc_allocator::{Allocator, ArenaVec, GetAllocator, TakeIn};
use oxc_ast::ast::{Comment, CommentContent, CommentKind, CommentPosition};
use oxc_span::Span;

use super::{Kind, PendingToken, Token};

/// Buffer short comment lists before allocating their final arena storage.
#[derive(Debug)]
pub struct Comments<'a> {
    inline: [Comment; 16],
    len: usize,
    vec: ArenaVec<'a, Comment>,
}

impl<'a> Comments<'a> {
    fn new_in(allocator: &'a Allocator) -> Self {
        Self {
            inline: array::from_fn(|_| Comment::new(0, 0, CommentKind::Line)),
            len: 0,
            vec: ArenaVec::new_in(&allocator),
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Add a comment. It must start after the last one.
    #[inline]
    pub(crate) fn push(&mut self, comment: Comment) {
        debug_assert!(self.last().is_none_or(|last| last.span.start < comment.span.start));
        if self.vec.is_empty() && self.len < self.inline.len() {
            self.inline[self.len] = comment;
        } else {
            if self.vec.is_empty() {
                self.move_inline_to_vec();
            }
            self.vec.push(comment);
        }
        self.len += 1;
    }

    /// Discard comments after the first `len`.
    fn truncate(&mut self, len: usize) {
        if len < self.len {
            self.len = len;
            self.vec.truncate(len);
        }
    }

    /// Remove the comments after the first `len`, and return them.
    pub(crate) fn split_off(&mut self, len: usize) -> Vec<Comment> {
        let tail = self.get(len..).map_or_else(Vec::new, <[Comment]>::to_vec);
        self.truncate(len);
        tail
    }

    /// Move the comments to arena storage, once there are too many to store inline.
    #[cold]
    #[inline(never)]
    fn move_inline_to_vec(&mut self) {
        self.vec.reserve(self.inline.len() * 2);
        self.vec.extend(self.inline.iter().cloned());
    }

    /// Take the comments in their final arena storage, leaving `self` empty.
    ///
    /// This takes `&mut self` so that the inline storage is not copied, as it would be
    /// to move `self` or to consume its array.
    pub(crate) fn take_vec(&mut self, allocator: &impl GetAllocator<'a>) -> ArenaVec<'a, Comment> {
        if self.vec.is_empty() {
            self.vec.reserve_exact(self.len);
            self.vec.extend(self.inline[..self.len].iter().cloned());
        }
        self.len = 0;
        self.vec.take_in(allocator)
    }
}

impl Deref for Comments<'_> {
    type Target = [Comment];

    #[inline]
    fn deref(&self) -> &[Comment] {
        if self.vec.is_empty() { &self.inline[..self.len] } else { &self.vec }
    }
}

impl DerefMut for Comments<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut [Comment] {
        if self.vec.is_empty() { &mut self.inline[..self.len] } else { &mut self.vec }
    }
}

#[derive(Debug)]
#[repr(C)]
pub struct TriviaBuilder<'a> {
    /// Previous token, used to attach trailing comments to its end.
    previous_token: Token,

    /// Annotation ranges preceding the current token, also saved by lexer checkpoints.
    annotation_comments: AnnotationComments,

    /// Comments in source order.
    pub(crate) comments: Comments<'a>,

    pub(crate) irregular_whitespaces: Vec<Span>,

    /// Number of comments lexed before the first comment preceding the current token, if the
    /// token follows a comment.
    pub(crate) token_comments_start: u32,

    // states
    /// index of processed comments
    processed: usize,

    /// Number of comments not yet assigned to an AST node.
    pub(crate) unassigned_comments: u32,
}

/// Trivia state saved by lexer checkpoints.
#[derive(Clone, Copy, Debug)]
pub(super) struct TriviaCheckpoint {
    pub(super) comments_len: usize,
    pub(super) irregular_whitespaces_len: usize,
    token_comments_start: u32,
    previous_token: Token,
    annotation_comments: AnnotationComments,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct AnnotationComments {
    // Pure and no-side-effects comment ranges, respectively.
    starts: [u32; 2],
    // Exclusive ends, or `None` when no annotation is present. Keeping the ends
    // together allows both ranges to be reset with one store for each token.
    // Starts are read only when an end is present, so they need not be cleared.
    ends: [Option<NonZeroU32>; 2],
}

impl<'a> TriviaBuilder<'a> {
    pub fn new_in(allocator: &'a Allocator) -> Self {
        let mut previous_token = Token::default();
        previous_token.set_kind(Kind::Undetermined);
        Self {
            comments: Comments::new_in(allocator),
            irregular_whitespaces: vec![],
            token_comments_start: 0,
            processed: 0,
            unassigned_comments: 0,
            previous_token,
            annotation_comments: AnnotationComments::default(),
        }
    }

    pub(super) fn checkpoint(&self) -> TriviaCheckpoint {
        // Checkpoint does not store `processed`, as it's always the same as `comments.len()`.
        // Checkpoints are only created between tokens.
        // Once a token is finished, all comments before it have been attached,
        // and attaching comments sets `processed` to `comments.len()`.
        debug_assert_eq!(self.processed, self.comments.len());

        TriviaCheckpoint {
            comments_len: self.comments.len(),
            irregular_whitespaces_len: self.irregular_whitespaces.len(),
            token_comments_start: self.token_comments_start,
            previous_token: self.previous_token,
            annotation_comments: self.annotation_comments,
        }
    }

    /// Discard trivia lexed after `checkpoint`. It is lexed again, maybe differently:
    /// a speculative parse can lex JSX text as a comment.
    pub(super) fn rewind(&mut self, checkpoint: TriviaCheckpoint) {
        if self.comments.len() != checkpoint.comments_len {
            #[expect(clippy::cast_possible_truncation, reason = "Comment counts fit within u32")]
            let discarded_unassigned = self.comments[checkpoint.comments_len..]
                .iter()
                .filter(|comment| comment.node_id.get().is_none())
                .count() as u32;
            self.unassigned_comments -= discarded_unassigned;
            self.comments.truncate(checkpoint.comments_len);
        }
        self.irregular_whitespaces.truncate(checkpoint.irregular_whitespaces_len);
        self.token_comments_start = checkpoint.token_comments_start;
        self.processed = self.comments.len();
        self.previous_token = checkpoint.previous_token;
        self.annotation_comments = checkpoint.annotation_comments;
        if self.annotation_comments.ends != [None; 2] {
            self.unapply_annotation_comments();
        }
    }

    /// Continue after the token of `checkpoint`, keeping all trivia.
    ///
    /// The comments before that token must be the last comments, though maybe at other indexes.
    pub(super) fn resume(&mut self, checkpoint: &TriviaCheckpoint) {
        debug_assert!(
            self.comments
                .last()
                .is_none_or(|comment| comment.span.end <= checkpoint.previous_token.start())
        );
        self.processed = self.comments.len();
        self.previous_token = checkpoint.previous_token;
        self.annotation_comments = checkpoint.annotation_comments;
        if self.annotation_comments.ends != [None; 2] {
            // Comment count cannot exceed `u32::MAX` because of `MAX_LEN` check in `ValidSource::new`
            #[expect(clippy::cast_possible_truncation)]
            let (len, checkpoint_len) =
                (self.comments.len() as u32, checkpoint.comments_len as u32);
            let AnnotationComments { starts, ends } = &mut self.annotation_comments;
            for (start, end) in starts.iter_mut().zip(ends) {
                if let Some(end) = end {
                    *start = *start + len - checkpoint_len;
                    *end = NonZeroU32::new(end.get() + len - checkpoint_len).unwrap();
                }
            }
            self.unapply_annotation_comments();
        }
    }

    /// Mark the annotations before the current token as not applied.
    ///
    /// Only parsing from that token applies them, which rewinding to it discards.
    #[cold]
    #[inline(never)]
    fn unapply_annotation_comments(&mut self) {
        let AnnotationComments { starts, ends } = self.annotation_comments;
        for (index, applied, not_applied) in [
            (0, CommentContent::Pure, CommentContent::PureNotApplied),
            (1, CommentContent::NoSideEffects, CommentContent::NoSideEffectsNotApplied),
        ] {
            if let Some(end) = ends[index] {
                let range = starts[index] as usize..end.get() as usize;
                debug_assert_eq!(
                    self.comments.iter().rposition(|comment| {
                        comment.content == applied || comment.content == not_applied
                    }),
                    Some(range.end - 1)
                );
                for comment in &mut self.comments[range] {
                    if comment.content == applied {
                        comment.content = not_applied;
                    }
                }
            }
        }
    }

    pub fn previous_token_pure_comments(&self) -> Option<(u32, NonZeroU32)> {
        self.annotation_comments.ends[0].map(|end| (self.annotation_comments.starts[0], end))
    }

    pub fn previous_token_no_side_effects_comments(&self) -> Option<(u32, NonZeroU32)> {
        self.annotation_comments.ends[1].map(|end| (self.annotation_comments.starts[1], end))
    }

    pub(super) fn clear_annotation_comments(&mut self) {
        self.annotation_comments.ends = [None; 2];
    }

    pub fn mark_pure_comments_applied(&mut self, (start, end): (u32, NonZeroU32)) {
        for comment in &mut self.comments[start as usize..end.get() as usize] {
            if comment.content == CommentContent::PureNotApplied {
                comment.content = CommentContent::Pure;
            }
        }
    }

    pub fn mark_no_side_effects_comments_applied(&mut self, (start, end): (u32, NonZeroU32)) {
        for comment in &mut self.comments[start as usize..end.get() as usize] {
            if comment.content == CommentContent::NoSideEffectsNotApplied {
                comment.content = CommentContent::NoSideEffects;
            }
        }
    }

    pub fn add_irregular_whitespace(&mut self, start: u32, end: u32) {
        self.irregular_whitespaces.push(Span::new(start, end));
    }

    /// Add a line comment. `end` is the line break which ends it, or the end of the source.
    ///
    /// `has_legal_tag` is whether the comment contains `@license` or `@preserve`.
    /// The lexer finds that out while it searches for the end of the comment.
    pub(super) fn add_line_comment(
        &mut self,
        start: u32,
        end: u32,
        kind: CommentKind,
        has_legal_tag: bool,
        source_text: &str,
        pending: &mut PendingToken,
    ) {
        let mut comment = Comment::new(start, end, kind);
        let content_span = comment.content_span();
        let bytes = &source_text.as_bytes()[content_span.start as usize..content_span.end as usize];
        comment.content = comment_content(bytes, false, has_legal_tag, content_span, source_text);

        // This newly added comment may be preceded by a newline.
        // Use `saw_newline_for_comment` which tracks newlines since the last comment or token,
        // not just since the last token.
        comment.set_preceded_by_newline(pending.saw_newline_for_comment());
        // A line comment is always followed by a newline. This is never set in `handle_newline`.
        comment.set_followed_by_newline(true);
        let becomes_trailing = self.should_be_treated_as_trailing_comment(*pending)
            && !Self::should_stay_leading(&comment);
        pending.set_saw_newline();

        self.push_comment(comment);
        if becomes_trailing {
            self.attach_pending_comments(
                CommentPosition::Trailing,
                self.previous_token.end(),
                self.comments.len(),
                pending,
            );
        } else {
            pending.set_has_pending_comments(true);
        }
    }

    /// Add a block comment.
    ///
    /// `has_legal_tag` is whether the comment contains `@license` or `@preserve`.
    /// The lexer finds that out while it searches for the end of the comment.
    pub(super) fn add_block_comment(
        &mut self,
        start: u32,
        end: u32,
        kind: CommentKind,
        has_legal_tag: bool,
        source_text: &str,
        pending: &mut PendingToken,
    ) {
        let mut comment = Comment::new(start, end, kind);
        let content_span = comment.content_span();
        let bytes = &source_text.as_bytes()[content_span.start as usize..content_span.end as usize];
        comment.content = comment_content(bytes, true, has_legal_tag, content_span, source_text);

        // This newly added comment may be preceded by a newline.
        // Use `saw_newline_for_comment` which tracks newlines since the last comment or token,
        // not just since the last token.
        comment.set_preceded_by_newline(pending.saw_newline_for_comment());
        // Block comments don't end with a newline, so reset saw_newline_for_comment.
        // If there's a newline after the block comment, `handle_newline` will set it back to true.
        pending.clear_saw_newline_for_comment();

        self.push_comment(comment);
        pending.set_has_pending_comments(true);
    }

    /// Add a comment, once it is complete.
    #[inline]
    fn push_comment(&mut self, comment: Comment) {
        // Set annotation flags here (not when working out the content) so the index is correct
        // even when a duplicate from parser lookahead/rewind was skipped.
        debug_assert_eq!(comment.node_id.get(), None);
        self.set_annotation_flags(comment.content, self.comments.len());
        self.comments.push(comment);
        self.unassigned_comments += 1;
    }

    // For block comments only. This function is not called after line comments because the lexer skips
    // newline after line comments.
    #[inline]
    pub(super) fn handle_newline(&mut self, pending: &mut PendingToken) {
        if pending.has_pending_comments() {
            self.handle_newline_with_comments(pending);
        }
        pending.set_saw_newline();
    }

    #[cold]
    fn handle_newline_with_comments(&mut self, pending: &mut PendingToken) {
        // The last unprocessed comment is on a newline.
        let len = self.comments.len();
        let becomes_trailing = {
            let comment = &mut self.comments[len - 1];
            comment.set_followed_by_newline(true);
            !pending.saw_newline() && !Self::should_stay_leading(comment)
        };
        if becomes_trailing {
            self.attach_pending_comments(
                CommentPosition::Trailing,
                self.previous_token.end(),
                len,
                pending,
            );
        }
    }

    #[inline]
    pub(super) fn handle_token(&mut self, token: Token, pending: PendingToken) {
        debug_assert_eq!(pending.has_pending_comments(), self.processed < self.comments.len());
        // Cold path: attach any unprocessed comments between the previous token and this one.
        // For files with no comments (or once all comments are consumed), this branch is skipped.
        if pending.has_pending_comments() {
            self.attach_pending_comments_to_token(token);
        }
        self.previous_token = token;
    }

    /// Same as `handle_token`, for a token which no comments are waiting to be attached to.
    #[inline]
    pub(super) fn set_previous_token(&mut self, token: Token) {
        debug_assert_eq!(self.processed, self.comments.len());
        self.previous_token = token;
    }

    #[cold]
    fn attach_pending_comments_to_token(&mut self, token: Token) {
        let len = self.comments.len();
        let previous_token = self.previous_token;
        // Most comments are on their own line, and those always lead the following token.
        // So only work out whether the previous token can take comments if one could go to it.
        let mut can_attach_to_previous = None;
        for comment in &mut self.comments[self.processed..len] {
            if !comment.preceded_by_newline()
                && !Self::should_stay_leading(comment)
                && *can_attach_to_previous
                    .get_or_insert_with(|| Self::can_attach_to_previous(previous_token, token))
            {
                comment.position = CommentPosition::Trailing;
                comment.attached_to = previous_token.end();
            } else {
                comment.position = CommentPosition::Leading;
                comment.attached_to = token.start();
            }
        }
        self.processed = len;
    }

    /// Whether comments between `previous_token` and `token` which are on the same line as
    /// `previous_token` trail it, rather than leading `token`.
    #[cold]
    fn can_attach_to_previous(previous_token: Token, token: Token) -> bool {
        let previous_kind = previous_token.kind();
        previous_kind != Kind::Undetermined
            && (token.kind() == Kind::Eof
                || (Self::can_end_expression(previous_kind)
                    && Self::continues_previous_expression(token.kind())))
    }

    #[cold]
    fn attach_pending_comments(
        &mut self,
        position: CommentPosition,
        attached_to: u32,
        len: usize,
        pending: &mut PendingToken,
    ) {
        for comment in &mut self.comments[self.processed..len] {
            comment.position = position;
            comment.attached_to = attached_to;
        }
        self.processed = len;
        pending.set_has_pending_comments(false);
    }

    /// Whether a token can form the completed left-hand side of an infix or suffix boundary.
    #[inline]
    fn can_end_expression(kind: Kind) -> bool {
        kind.is_identifier()
            || kind.is_literal()
            || matches!(
                kind,
                Kind::PrivateIdentifier
                    | Kind::This
                    | Kind::Super
                    | Kind::RParen
                    | Kind::RBrack
                    | Kind::RCurly
                    | Kind::RAngle
                    | Kind::Plus2
                    | Kind::Minus2
                    | Kind::NoSubstitutionTemplate
                    | Kind::TemplateTail
                    | Kind::JSXText
            )
    }

    /// Whether trivia before `kind` belongs after a completed expression rather than before the
    /// next operand. This only runs when comments are present; parser hot paths are unaffected.
    #[inline]
    fn continues_previous_expression(kind: Kind) -> bool {
        kind.is_binary_operator() || kind.is_logical_operator() || kind.is_assignment_operator()
    }

    /// Determines if the current line comment should be treated as a trailing comment.
    ///
    /// A line comment should be treated as trailing when both of the following conditions are met:
    ///
    /// 1. It is not preceded by a newline.
    ///
    /// ```javascript
    /// let x = 5; // This should be treated as a trailing comment
    /// foo(); // This should also be treated as a trailing comment
    ///
    /// // This should not be treated as trailing (preceded by newline)
    /// let x = 5;
    /// ```
    ///
    /// 2. It does not immediately follow an `=` [`Kind::Eq`], `(` [`Kind::LParen`]
    ///    or `:` [`Kind::Colon`] token.
    ///
    /// ```javascript
    /// let y = // This should not be treated as trailing (follows `=`)
    ///     10;
    ///
    /// function foo( // This should not be treated as trailing (follows `(`)
    ///     param
    /// ) {}
    ///
    /// let z = cond ? a : // This should not be treated as trailing (follows `:`)
    ///     b;
    /// ```
    ///
    /// Treating a comment after `:` as trailing drops it (it anchors to the
    /// previous token rather than the following operand), which breaks codegen
    /// idempotency once a transform emits `? consequent : // comment\nalternate`.
    fn should_be_treated_as_trailing_comment(&self, pending: PendingToken) -> bool {
        !pending.saw_newline()
            && !matches!(self.previous_token.kind(), Kind::Eq | Kind::LParen | Kind::Colon)
    }

    fn should_stay_leading(comment: &Comment) -> bool {
        // Match esbuild's model where legal comments are preserved before the following token/statement.
        // Annotation comments (`@__PURE__`, `@__NO_SIDE_EFFECTS__`) semantically mark the *next*
        // token, so they must also stay leading even when no newline precedes them — otherwise
        // codegen's minified output (which smashes statements together) breaks idempotency:
        // pass 1 emits the verbatim annotation as leading, pass 2 re-parses it as trailing of the
        // previous `}`/`;` and loses the `attached_to`, falling back to the canonical literal.
        matches!(
            comment.content,
            CommentContent::Legal
                | CommentContent::JsdocLegal
                | CommentContent::Pure
                | CommentContent::PureNotApplied
                | CommentContent::NoSideEffects
                | CommentContent::NoSideEffectsNotApplied
                | CommentContent::PropertyKey
                | CommentContent::NoInline
        )
    }

    /// Update annotation state for the comment at `index`.
    fn set_annotation_flags(&mut self, content: CommentContent, index: usize) {
        let range = match content {
            CommentContent::Pure | CommentContent::PureNotApplied => 0,
            CommentContent::NoSideEffects | CommentContent::NoSideEffectsNotApplied => 1,
            _ => return,
        };

        // Comment count cannot exceed `u32::MAX` because of `MAX_LEN` check in `ValidSource::new`,
        // so `index + 1` cannot overflow, and is never zero
        #[expect(clippy::cast_possible_truncation)]
        let index = index as u32;
        let end = NonZeroU32::new(index + 1).unwrap();
        if self.annotation_comments.ends[range].is_none() {
            self.annotation_comments.starts[range] = index;
        }
        self.annotation_comments.ends[range] = Some(end);
    }
}

/// Work out what a comment is from its content.
///
/// * `bytes` is the content of the comment, which `content_span` is the span of.
/// * `has_legal_tag` is whether the comment contains `@license` or `@preserve`.
#[inline]
fn comment_content(
    bytes: &[u8],
    is_block: bool,
    has_legal_tag: bool,
    content_span: Span,
    source_text: &str,
) -> CommentContent {
    // Check first byte for quick routing
    match bytes.first() {
        // Empty comment
        None => return CommentContent::None,
        Some(b'!') => return CommentContent::Legal,
        Some(b'*') if is_block => {
            // Ignore webpack comment `/*****/`
            return if bytes.iter().all(|&c| c == b'*') {
                CommentContent::None
            } else if has_legal_tag {
                CommentContent::JsdocLegal
            } else {
                CommentContent::Jsdoc
            };
        }
        Some(_) => {}
    }

    // Skip leading whitespace without allocation
    let mut start = 0;
    while start < bytes.len() && bytes[start].is_ascii_whitespace() {
        start += 1;
    }

    let Some(&first_byte) = bytes.get(start) else {
        return CommentContent::None;
    };

    // Most comments are prose. Only a few bytes can start an annotation.
    if ANNOTATION_START_TABLE[first_byte as usize]
        && let Some(content) = annotation_content(bytes, start, content_span, source_text)
    {
        return content;
    }

    // Check for `@license` or `@preserve` anywhere in the comment.
    // This handles cases like `/* @foo @preserve */` where the first `@` doesn't match known patterns.
    if has_legal_tag { CommentContent::Legal } else { CommentContent::None }
}

/// Work out what a comment is, where `bytes[start]` is its first byte which is not whitespace,
/// and that byte can start an annotation.
///
/// `bytes` is the content of the comment, which `content_span` is the span of.
///
/// Returns `None` if the comment is not an annotation. It may still be a legal comment.
#[inline(never)]
fn annotation_content(
    bytes: &[u8],
    mut start: usize,
    content_span: Span,
    source_text: &str,
) -> Option<CommentContent> {
    let rest = &bytes[start..];
    if rest.starts_with(b"@__KEY__")
        || rest.starts_with(b"#__KEY__")
        || rest.starts_with(b"@__NOINLINE__")
        || rest.starts_with(b"#__NOINLINE__")
        || !rest[0].is_ascii()
    {
        return match content_span.source_text(source_text).trim().strip_prefix(['@', '#'])? {
            "__KEY__" => Some(CommentContent::PropertyKey),
            "__NOINLINE__" => Some(CommentContent::NoInline),
            _ => None,
        };
    }

    // Fast path: check first non-whitespace byte
    match bytes[start] {
        b'@' => {
            start += 1;
            if start >= bytes.len() {
                return Some(CommentContent::None);
            }

            // Check for @vite, @license, @preserve
            if bytes[start..].starts_with(b"vite") {
                return Some(CommentContent::Vite);
            }
            if bytes[start..].starts_with(b"license") || bytes[start..].starts_with(b"preserve") {
                return Some(CommentContent::Legal);
            }

            // Continue to check for __PURE__ or __NO_SIDE_EFFECTS__ after @
        }
        b'#' => {
            start += 1;
            // Continue to check for __PURE__ or __NO_SIDE_EFFECTS__ after #
        }
        b'w' => {
            // Check for webpack comments
            if bytes[start..].starts_with(b"webpack")
                && start + 7 < bytes.len()
                && bytes[start + 7].is_ascii_uppercase()
            {
                return Some(CommentContent::Webpack);
            }
            // Fall through to check for coverage ignore patterns
        }
        b't' => {
            // Check for turbopack comments
            if bytes[start..].starts_with(b"turbopack")
                && start + 9 < bytes.len()
                && bytes[start + 9].is_ascii_uppercase()
            {
                return Some(CommentContent::Turbopack);
            }
            // Fall through to check for coverage ignore patterns
        }
        b'v' | b'c' | b'n' | b'i' => {
            // Check coverage ignore patterns: "v8 ignore", "c8 ignore", "node:coverage", "istanbul ignore"
            let rest = &bytes[start..];
            if rest.starts_with(b"v8 ignore")
                || rest.starts_with(b"c8 ignore")
                || rest.starts_with(b"node:coverage")
                || rest.starts_with(b"istanbul ignore")
            {
                return Some(if is_coverage_ignore_file(rest) {
                    CommentContent::CoverageIgnoreFile
                } else {
                    CommentContent::CoverageIgnore
                });
            }
            // Fall through to check license/preserve
        }
        // Not an annotation
        _ => return None,
    }

    // Check for __PURE__ or __NO_SIDE_EFFECTS__ after @ or #
    if start < bytes.len() && bytes[start..].starts_with(b"__") {
        let rest = &bytes[start + 2..];
        if rest.starts_with(b"PURE__") {
            return Some(CommentContent::PureNotApplied);
        } else if rest.starts_with(b"NO_SIDE_EFFECTS__") {
            return Some(CommentContent::NoSideEffectsNotApplied);
        }
    }

    // Not an annotation
    None
}

/// Bytes which can be the first byte of a comment, after whitespace, where the comment is
/// something other than prose: an annotation, or a directive for a tool.
/// All bytes of Unicode characters are included, as Unicode whitespace may precede an annotation.
static ANNOTATION_START_TABLE: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0;
    while i < 256 {
        #[expect(clippy::cast_possible_truncation)]
        let byte = i as u8;
        table[i] = matches!(byte, b'@' | b'#' | b'w' | b't' | b'v' | b'c' | b'n' | b'i')
            || !byte.is_ascii();
        i += 1;
    }
    table
};

fn is_coverage_ignore_file(source: &[u8]) -> bool {
    fn starts_with_directive(source: &[u8], directive: &[u8]) -> bool {
        source
            .strip_prefix(directive)
            .is_some_and(|rest| rest.first().is_none_or(u8::is_ascii_whitespace))
    }

    starts_with_directive(source, b"v8 ignore file")
        || starts_with_directive(source, b"istanbul ignore file")
}

