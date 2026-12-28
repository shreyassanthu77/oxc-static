//! Assign source comments to flat syntax tree node indices.
//!
//! The flat node index is stored in `Comment::node_id` as an opaque `NodeId`
//! value. The numeric value is the postorder flat node index, not an Oxc AST
//! node ID. `None` means the comment is still unassigned. `PROGRAM_OWNER`
//! denotes the root before its postorder index is known.

use std::ops::Range;

use oxc_ast::ast::{Comment, CommentContent, CommentPlacement};
use oxc_span::Span;
use oxc_syntax::{identifier::is_white_space, line_terminator::is_line_terminator, node::NodeId};
use rustc_hash::FxHashMap;

use crate::{
    Node, ParserConfig as Config, ParserImpl, Tag, flat_builder::FlatBuilder, lexer::Token,
};

// Even in a full u32-sized buffer, the last possible index can only be Program.
pub(crate) const PROGRAM_OWNER: NodeId = NodeId::new(u32::MAX as usize - 1);

#[derive(Clone, Copy)]
pub struct CommentCheckpoint {
    prev_token_end: u32,
    token_start: u32,
    assigned_comments: u32,
}

#[inline]
fn raw_node_id(node: Node) -> NodeId {
    // Flat node indices are never `u32::MAX` (node count is bounded by MAX_LEN).
    debug_assert_ne!(node.0, u32::MAX);
    unsafe { NodeId::from_raw_unchecked(node.0) }
}

impl<'a, C: Config> ParserImpl<'a, C> {
    #[inline]
    pub(crate) fn has_assigned_comments(&self) -> bool {
        let trivia = &self.lexer.trivia_builder;
        trivia.comments.len() != trivia.unassigned_comments as usize
    }

    #[inline]
    fn assigned_comments_count(&self) -> u32 {
        let trivia = &self.lexer.trivia_builder;
        #[expect(clippy::cast_possible_truncation, reason = "Comment counts fit within u32")]
        let len = trivia.comments.len() as u32;
        len - trivia.unassigned_comments
    }

    #[inline]
    fn leading_comments_start(&self) -> u32 {
        let comments = &self.lexer.trivia_builder.comments;
        let mut start = comments.len();
        while start > 0 && comments[start - 1].span.start >= self.prev_token_end {
            start -= 1;
        }
        #[expect(clippy::cast_possible_truncation, reason = "Comment counts fit within u32")]
        let start = start as u32;
        start
    }

    /// Unassign comments in source which is parsed again, or whose nodes are discarded.
    #[inline]
    pub(crate) fn unassign_comments(&mut self, span: Span) {
        if self.has_assigned_comments() {
            self.unassign_comments_in(span, false);
        }
    }

    /// Unassign comments in a node which is discarded, except applied annotations.
    #[inline]
    pub(crate) fn unassign_comments_keeping_annotations(&mut self, span: Span) {
        if self.has_assigned_comments() {
            self.unassign_comments_in(span, true);
        }
    }

    #[cold]
    #[inline(never)]
    fn unassign_comments_in(&mut self, span: Span, keep_annotations: bool) {
        let trivia = &mut self.lexer.trivia_builder;
        let start = trivia.comments.partition_point(|comment| comment.span.start < span.start);
        for comment in &mut trivia.comments[start..] {
            if comment.span.start >= span.end {
                break;
            }
            if comment.node_id.get().is_some()
                && !(keep_annotations && (comment.is_pure() || comment.is_no_side_effects()))
            {
                comment.node_id.set(None);
                trivia.unassigned_comments += 1;
            }
        }
    }

    /// Unassign comments assigned after a checkpoint, whose owners may be discarded.
    #[cold]
    #[inline(never)]
    pub(crate) fn rewind_comments(&mut self, prev_token_end: u32, token_start: u32) {
        let trivia = &mut self.lexer.trivia_builder;
        for comment in trivia
            .comments
            .iter_mut()
            .rev()
            .take_while(|comment| comment.span.start >= prev_token_end)
        {
            if comment.node_id.get().is_some()
                && (comment.span.start >= token_start
                    || comment.placement != CommentPlacement::Trailing)
            {
                comment.node_id.set(None);
                trivia.unassigned_comments += 1;
            }
        }
    }

    pub(crate) fn comment_checkpoint(&self) -> CommentCheckpoint {
        CommentCheckpoint {
            prev_token_end: self.prev_token_end,
            token_start: self.cur_token().start(),
            assigned_comments: self.assigned_comments_count(),
        }
    }

    pub(crate) fn discard_comments(&mut self, checkpoint: CommentCheckpoint) {
        if self.assigned_comments_count() != checkpoint.assigned_comments {
            self.rewind_comments(checkpoint.prev_token_end, checkpoint.token_start);
        }
    }

    /// Recovery can replace an entire expression with a placeholder. Upstream
    /// keeps already attached comments on the discarded nodes; the oracle
    /// maps their absent owners to Program without changing placement.
    pub(crate) fn orphan_comments(&mut self, span: Span) {
        let comments = &mut self.lexer.trivia_builder.comments;
        let first = comments.partition_point(|c| c.span.start < span.start);
        for comment in comments[first..].iter().take_while(|c| c.span.start < span.end) {
            if comment.node_id.get().is_some() {
                comment.node_id.set(Some(PROGRAM_OWNER));
            }
        }
    }

    /// Restore the comment state before the current token after resuming at it.
    pub(crate) fn resume_comments(&mut self) {
        self.lexer.trivia_builder.token_comments_start = self.leading_comments_start();
        self.unassign_comments(Span::new(self.prev_token_end, u32::MAX));
    }

    /// Cover grammar drops all the parentheses in `(/* a */ (x) /* b */) /* c */ = y`.
    pub(crate) fn attach_parenthesized_target_comments(&mut self, start: u32, target: Node) {
        let span = self.flat.span(target);
        let trivia = &mut self.lexer.trivia_builder;
        let comments = &mut trivia.comments;
        let first = comments.partition_point(|c| c.span.start < start);
        let leading_end = first + comments[first..].partition_point(|c| c.span.end <= span.start);
        let trailing =
            leading_end + comments[leading_end..].partition_point(|c| c.span.start < span.end);
        let end = comments.len();
        for (range, placement) in [
            (first..leading_end, CommentPlacement::Leading),
            (trailing..end, CommentPlacement::Trailing),
        ] {
            for comment in &mut comments[range] {
                if comment.node_id.get().is_none() {
                    comment.node_id.set(Some(raw_node_id(target)));
                    comment.placement = placement;
                    trivia.unassigned_comments -= 1;
                }
            }
        }
    }

    /// Assign annotation comments to the node they apply to.
    pub(crate) fn attach_annotation_comments(&mut self, start: u32, end: u32, node: Node) {
        let trivia = &mut self.lexer.trivia_builder;
        for index in start as usize..end as usize {
            let comment = &trivia.comments[index];
            if matches!(comment.content, CommentContent::Pure | CommentContent::NoSideEffects)
                && comment.node_id.get().is_none()
            {
                let comment = &mut trivia.comments[index];
                comment.node_id.set(Some(raw_node_id(node)));
                comment.placement = CommentPlacement::Leading;
                trivia.unassigned_comments -= 1;
            }
        }
    }

    /// A delimiter makes the following node unambiguous. After a comma,
    /// leave a same-line trailing prefix for the preceding sibling.
    #[inline]
    pub(crate) fn parse_after_delimiter(
        &mut self,
        opening_end: u32,
        parse: impl FnOnce(&mut Self) -> Node,
    ) -> Node {
        if !self.cur_token().follows_comment() {
            return parse(self);
        }
        self.parse_with_leading_comments(opening_end, parse)
    }

    #[cold]
    #[inline(never)]
    fn parse_with_leading_comments(
        &mut self,
        opening_end: u32,
        parse: impl FnOnce(&mut Self) -> Node,
    ) -> Node {
        let trivia = &self.lexer.trivia_builder;
        let mut first = trivia.token_comments_start as usize;
        let end = trivia.comments.len();
        if self.prev_token_end != opening_end {
            first = trailing_prefix_end(&trivia.comments, first..end);
        }
        let start = self.cur_start();
        let node = parse(self);
        if !self.has_fatal_error() && self.cur_start() != start && self.flat.start(node) == start {
            let trivia = &mut self.lexer.trivia_builder;
            for comment in &mut trivia.comments[first..end] {
                if comment.node_id.get().is_none()
                    && !matches!(
                        comment.content,
                        CommentContent::PureNotApplied | CommentContent::NoSideEffectsNotApplied
                    )
                {
                    comment.node_id.set(Some(raw_node_id(node)));
                    comment.placement = CommentPlacement::Leading;
                    trivia.unassigned_comments -= 1;
                }
            }
        }
        node
    }

    /// Record the outer span of grouping parentheses omitted from the flat tree.
    #[inline]
    pub(crate) fn record_stripped_parens(&mut self, opening: Token, node: Node) {
        if opening.follows_comment() || self.cur_token().follows_comment() {
            self.state.stripped_parens.insert(node, self.end_span(opening.start()));
        }
    }

    /// Assign all remaining comments by walking the final flat syntax tree.
    pub(crate) fn attach_remaining_comments(&mut self, program: Node) {
        let trivia = &mut self.lexer.trivia_builder;
        if trivia.unassigned_comments == 0 {
            return;
        }
        let stripped_parens =
            if self.options.preserve_parens { None } else { Some(&self.state.stripped_parens) };
        FlatWalker {
            comments: &mut trivia.comments,
            source_text: self.source_text,
            stripped_parens,
        }
        .walk(&self.flat, program);
        trivia.unassigned_comments = 0;
    }

    /// Assign all comments to Program after a fatal parse error discarded the tree.
    pub(crate) fn attach_comments_to_dummy_program(&mut self, root: Node) {
        let trivia = &mut self.lexer.trivia_builder;
        for comment in trivia.comments.iter_mut() {
            comment.node_id.set(Some(raw_node_id(root)));
            comment.placement = CommentPlacement::Dangling;
        }
        trivia.unassigned_comments = 0;
    }
}

/// Unvisited children occupy `[first, cursor)` in the postorder buffer.
/// `following` is the nearest logical sibling already seen to the right.
struct Frame {
    owner: Node,
    first: u32,
    cursor: u32,
    following: Option<(Node, u32)>,
    template_cutoff: u32,
}

impl Frame {
    fn new(flat: &FlatBuilder, owner: Node) -> Self {
        let mut first = flat.subtree_start(owner);
        // A shorthand binding's key duplicates the value in the flat tree.
        if flat.tag(owner) == Tag::BindingProperty
            && first < owner.0
            && unsafe { flat.data(owner).binding_property.shorthand }
        {
            first = flat.subtree_start(Node(owner.0 - 1));
        }
        Self { owner, first, cursor: owner.0, following: None, template_cutoff: u32::MAX }
    }

    /// Upstream visits one type after each quasi. If recovery parsed several
    /// types in a substitution, the extra types and all subsequent types are
    /// visited after a later quasi and skipped as overlapping its span.
    fn prepare_template(&mut self, flat: &FlatBuilder) {
        let mut cursor = self.cursor;
        while cursor > self.first {
            let node = Node(cursor - 1);
            cursor = flat.subtree_start(node);
            if cursor > self.first && flat.tag(node) != Tag::TemplateElement
                && flat.tag(Node(cursor - 1)) != Tag::TemplateElement
            {
                self.template_cutoff = node.0;
            }
        }
    }

    fn next_child(
        &mut self,
        flat: &FlatBuilder,
        stripped_parens: Option<&FxHashMap<Node, Span>>,
    ) -> Option<(Self, Span)> {
        while self.cursor > self.first {
            self.cursor -= 1;
            let node = Node(self.cursor);
            let tag = flat.tag(node);
            if node.0 >= self.template_cutoff && tag != Tag::TemplateElement {
                self.cursor = flat.subtree_start(node);
                continue;
            }
            // These wrappers don't exist in the source AST. Skip just the
            // wrapper, exposing its children in the current frame.
            if matches!(
                tag,
                Tag::ComputedKey
                    | Tag::ClassHeritage
                    | Tag::ArgumentList
                    | Tag::DecoratorList
                    | Tag::ImplementsList
                    | Tag::ExtendsList
                    | Tag::SpecifierList
                    | Tag::DirectiveList
            ) {
                continue;
            }
            let mut child = Self::new(flat, node);
            let mut span = flat.span(node);
            self.cursor = flat.subtree_start(node);
            if self.cursor > self.first {
                let prev = Node(self.cursor - 1);
                if tag == Tag::FormalParameters && flat.tag(prev) == Tag::TsThisParameter {
                    // The AST includes `this` inside the parameters.
                    child.first = flat.subtree_start(prev);
                    self.cursor = child.first;
                } else if tag == Tag::TsTypeAnnotation
                    && flat.tag(prev) == Tag::TsIndexSignatureName
                {
                    // The AST nests the type annotation inside the name.
                    child.owner = prev;
                    child.cursor = node.0 + 1;
                    span.start = flat.start(prev);
                    self.cursor = prev.0;
                }
            }
            if tag == Tag::TsTypeAnnotation && node.0 > flat.subtree_start(node) {
                let type_node = Node(node.0 - 1);
                if flat.span(node) == flat.span(type_node)
                    && let Some(group) = stripped_parens.and_then(|spans| spans.get(&type_node))
                {
                    span = *group;
                }
            }
            return Some((child, span));
        }
        None
    }
}

struct FlatWalker<'w> {
    comments: &'w mut [Comment],
    source_text: &'w str,
    /// Outermost grouping parentheses omitted from the flat tree, if enabled.
    stripped_parens: Option<&'w FxHashMap<Node, Span>>,
}

impl FlatWalker<'_> {
    /// Both streams run right to left. Only descend when the next pending
    /// comment is inside the child. No child lists or comment index needed.
    fn walk(&mut self, flat: &FlatBuilder, program: Node) {
        let mut frames = vec![Frame::new(flat, program)];
        let mut end = self.comments.len();
        while let Some(frame) = frames.last_mut() {
            while end > 0 && self.comments[end - 1].node_id.get().is_some() {
                end -= 1;
            }
            if end == 0 {
                break;
            }
            let start = flat.start(frame.owner);
            if self.comments[end - 1].span.start < start && frame.owner != program {
                frames.pop();
                continue;
            }
            let Some((mut child, mut span)) = frame.next_child(flat, self.stripped_parens) else {
                let from = if frame.owner == program { 0 } else { start };
                self.assign_gap(frame, None, from, &mut end);
                frames.pop();
                continue;
            };
            let mut owner = child.owner;
            if flat.tag(owner) == Tag::MissingElement {
                // A destructuring hole has no AST ID. Its flat span is a
                // zero-width anchor; the corresponding source token is `,`.
                let right = frame
                    .following
                    .map_or_else(|| flat.end(frame.owner).saturating_sub(1), |(_, pos)| pos);
                span = self.hole_span(span, right);
                owner = program;
            }
            if frame.following.is_some_and(|(_, right)| span.end > right) || span.start < start {
                continue;
            }
            self.assign_gap(frame, Some(owner), span.end, &mut end);
            frame.following = Some((owner, span.start));
            if end > 0 && self.comments[end - 1].span.start >= span.start {
                if flat.tag(owner) == Tag::TsTemplateLiteralType {
                    child.prepare_template(flat);
                }
                frames.push(child);
            }
        }
        debug_assert!(self.comments.iter().all(|c| c.node_id.get().is_some()));
    }

    fn hole_span(&self, anchor: Span, right: u32) -> Span {
        let Some(mut prefix) = self.source_text.get(anchor.start as usize..right as usize) else {
            return anchor;
        };
        let mut i = self.comments.partition_point(|c| c.span.end <= right);
        loop {
            prefix = prefix.trim_end_matches(is_whitespace);
            let end = anchor.start + prefix.len() as u32;
            if prefix.ends_with(',') {
                return Span::new(end - 1, end);
            }
            if i == 0
                || self.comments[i - 1].span.end != end
                || self.comments[i - 1].span.start < anchor.start
            {
                return anchor;
            }
            i -= 1;
            prefix = &self.source_text[anchor.start as usize..self.comments[i].span.start as usize];
        }
    }

    fn assign_gap(&mut self, frame: &Frame, preceding: Option<Node>, from: u32, end: &mut usize) {
        let after = *end;
        while *end > 0 && self.comments[*end - 1].span.start >= from {
            *end -= 1;
        }
        if *end == after {
            return;
        }
        let first = *end;
        let last = after - 1;
        // Comments inside stripped parentheses belong to that operand. Only comments
        // between the groups can switch sides based on a comma or line break.
        let parens = |id| self.stripped_parens.and_then(|spans| spans.get(&id));
        let (follows_start, follows_end) = if let Some(id) = preceding {
            let mut first_comment = first;
            let mut preceding_end = from;
            if let Some(span) = parens(id) {
                preceding_end = span.end;
                while first_comment <= last
                    && self.comments[first_comment].span.start < preceding_end
                {
                    first_comment += 1;
                }
            }
            self.follows_range(first_comment, last, preceding_end)
        } else {
            (first, first)
        };
        let (precedes_start, after_end) = if let Some((id, mut start)) = frame.following {
            let mut after_end = after;
            if let Some(span) = parens(id) {
                start = span.start;
                while after_end > first && self.comments[after_end - 1].span.end > start {
                    after_end -= 1;
                }
            }
            self.precedes_range(first, after_end, start)
        } else {
            (usize::MAX, after)
        };
        let trailing_end = if preceding.is_some()
            && frame.following.is_some()
            && precedes_start < follows_end
        {
            trailing_prefix_end(self.comments, follows_start..after_end)
        } else {
            0
        };
        for i in first..after {
            let comment = &mut self.comments[i];
            if comment.node_id.get().is_some() {
                continue;
            }
            let (node, placement) = if i < follows_end && (i < precedes_start || i < trailing_end) {
                (preceding.unwrap(), CommentPlacement::Trailing)
            } else if i >= precedes_start {
                (frame.following.unwrap().0, CommentPlacement::Leading)
            } else {
                (frame.owner, CommentPlacement::Dangling)
            };
            comment.node_id.set(Some(raw_node_id(node)));
            comment.placement = placement;
        }
    }

    fn follows_range(
        &self,
        first_comment: usize,
        last_comment: usize,
        preceding_end: u32,
    ) -> (usize, usize) {
        if first_comment > last_comment
            || self.comments[first_comment].span.start < preceding_end
        {
            return (first_comment, first_comment);
        }
        let mut follows_start = first_comment;
        while follows_start > 0 && self.comments[follows_start - 1].span.start >= preceding_end {
            follows_start -= 1;
        }
        let mut pos = preceding_end;
        let mut saw_comma = false;
        let mut follows_end = follows_start;
        for index in follows_start..=last_comment {
            let comment = &self.comments[index];
            let gap = &self.source_text[pos as usize..comment.span.start as usize];
            if saw_comma {
                if !is_horizontal_whitespace_str(gap) {
                    break;
                }
                follows_end = index + 1;
                if comment.followed_by_newline() {
                    break;
                }
            } else {
                match classify_gap_before_comment(gap, self.stripped_parens.is_some()) {
                    GapKind::Whitespace => {
                        follows_end = index + 1;
                    }
                    GapKind::SameLineComma => {
                        saw_comma = true;
                        follows_end = index + 1;
                        if comment.followed_by_newline() {
                            break;
                        }
                    }
                    GapKind::Other => break,
                }
            }
            pos = comment.span.end;
        }
        (follows_start, follows_end)
    }

    fn precedes_range(
        &self,
        first_comment: usize,
        mut after_end: usize,
        following_start: u32,
    ) -> (usize, usize) {
        while after_end < self.comments.len()
            && self.comments[after_end].span.start < following_start
        {
            after_end += 1;
        }
        let mut pos = following_start;
        let mut precedes_start = after_end;
        while precedes_start > first_comment {
            let comment = &self.comments[precedes_start - 1];
            if comment.span.end > pos {
                break;
            }
            if !is_whitespace_str(&self.source_text[comment.span.end as usize..pos as usize]) {
                break;
            }
            pos = comment.span.start;
            precedes_start -= 1;
        }
        (precedes_start, after_end)
    }
}

fn trailing_prefix_end(comments: &[Comment], range: Range<usize>) -> usize {
    let mut same_line_end = range.start;
    while same_line_end < range.end && !comments[same_line_end].preceded_by_newline() {
        same_line_end += 1;
    }
    if same_line_end == range.start {
        return range.start;
    }
    if comments[same_line_end..range.end].iter().any(Comment::followed_by_newline) {
        return same_line_end;
    }
    let mut end = same_line_end;
    while end > range.start && !comments[end - 1].followed_by_newline() {
        end -= 1;
    }
    end
}

#[inline]
fn is_whitespace(c: char) -> bool {
    is_white_space(c) || is_line_terminator(c)
}

#[inline]
fn is_horizontal_whitespace_str(s: &str) -> bool {
    for (i, &b) in s.as_bytes().iter().enumerate() {
        if !matches!(b, b' ' | b'\t' | b'\x0b' | b'\x0c') {
            return b >= 0x80 && s[i..].chars().all(is_white_space);
        }
    }
    true
}

#[inline]
fn is_whitespace_str(s: &str) -> bool {
    for (i, &b) in s.as_bytes().iter().enumerate() {
        if !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c') {
            return b >= 0x80 && s[i..].chars().all(is_whitespace);
        }
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GapKind {
    Whitespace,
    SameLineComma,
    Other,
}

fn classify_gap_before_comment(s: &str, allow_paren_before_comma: bool) -> GapKind {
    let bytes = s.as_bytes();
    let mut saw_paren = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c' => i += 1,
            b')' if allow_paren_before_comma => {
                saw_paren = true;
                i += 1;
            }
            b',' => {
                return if is_horizontal_whitespace_str(&s[i + 1..]) {
                    GapKind::SameLineComma
                } else {
                    GapKind::Other
                };
            }
            b if b >= 0x80 => {
                let ch = s[i..].chars().next().unwrap();
                if !is_whitespace(ch) {
                    return GapKind::Other;
                }
                i += ch.len_utf8();
            }
            _ => return GapKind::Other,
        }
    }
    if saw_paren { GapKind::Other } else { GapKind::Whitespace }
}
