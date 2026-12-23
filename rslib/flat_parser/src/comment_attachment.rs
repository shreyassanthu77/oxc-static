//! Assign source comments to flat syntax tree node indices.
//!
//! The flat node index is stored in `Comment::node_id` as an opaque `NodeId`
//! value. The numeric value is the postorder flat node index, not an Oxc AST
//! node ID. `None` means the comment is still unassigned.

use std::ops::Range;

use oxc_ast::ast::{
    Comment, CommentContent, CommentPlacement,
};
use oxc_span::Span;
use oxc_syntax::{
    identifier::is_white_space,
    line_terminator::is_line_terminator,
    node::NodeId,
};

use crate::{
    Node,
    ParserConfig as Config,
    ParserImpl,
    Tag,
    flat_builder::FlatBuilder,
};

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
    pub(crate) fn attach_annotation_comments(
        &mut self,
        start: u32,
        end: u32,
        node: Node,
    ) {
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

    /// Assign all remaining comments by walking the final flat syntax tree.
    pub(crate) fn attach_remaining_comments(&mut self, program: Node) {
        let allow_paren_before_comma = !self.options.preserve_parens;
        let comments = &mut self.lexer.trivia_builder.comments;
        let unassigned_before = self.lexer.trivia_builder.unassigned_comments;
        let pending: Vec<u32> = comments
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.node_id.get().is_none().then_some(i as u32))
            .collect();
        if pending.is_empty() {
            return;
        }
        let flat = &self.flat;
        let source_text = self.source_text;
        let mut walker = FlatWalker::new(
            comments,
            &pending,
            source_text,
            allow_paren_before_comma,
        );
        walker.walk(flat, program);
        let remaining = comments.iter().filter(|c| c.node_id.get().is_none()).count() as u32;
        debug_assert_eq!(remaining, 0);
        self.lexer.trivia_builder.unassigned_comments = unassigned_before - pending.len() as u32;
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

pub fn attach_comments_to_program(comments: &mut [Comment]) {
    for comment in comments {
        comment.node_id.set(Some(NodeId::ROOT));
        comment.placement = CommentPlacement::Dangling;
    }
}

#[derive(Clone, Copy)]
struct Frame {
    node: u32,
    cursor: u32,
    end: u32,
    next_start: u32,
    preceding: Option<u32>,
    preceding_end: u32,
}

struct FlatWalker<'w> {
    comments: &'w mut [Comment],
    pending: &'w [u32],
    source_text: &'w str,
    allow_paren_before_comma: bool,
    frames: Vec<Frame>,
    root_node: u32,
    missing_nodes: Vec<u32>,
    hole_spans: Vec<(u32, Span)>,
}

impl<'w> FlatWalker<'w> {
    fn new(
        comments: &'w mut [Comment],
        pending: &'w [u32],
        source_text: &'w str,
        allow_paren_before_comma: bool,
    ) -> Self {
        Self {
            comments,
            pending,
            source_text,
            allow_paren_before_comma,
            frames: Vec::new(),
            root_node: 0,
            missing_nodes: Vec::new(),
            hole_spans: Vec::new(),
        }
    }

    fn comment_start(&self, position: u32) -> u32 {
        self.comments[self.pending[position as usize] as usize].span.start
    }

    fn next_comment_start(&self, cursor: u32, end: u32) -> u32 {
        if cursor < end { self.comment_start(cursor) } else { u32::MAX }
    }

    fn find_span_end(&self, frame_end: u32, start: u32, span_end: u32) -> u32 {
        let mut end = start;
        if end < frame_end && self.comment_start(end) < span_end {
            let linear_limit = (end + 8).min(frame_end);
            end += 1;
            while end < linear_limit && self.comment_start(end) < span_end {
                end += 1;
            }
            if end == linear_limit && end < frame_end {
                if self.comment_start(frame_end - 1) < span_end {
                    end = frame_end;
                } else {
                    let mut jump = 8u32;
                    while frame_end - end > jump && self.comment_start(end + jump) < span_end {
                        end += jump;
                        jump = jump.saturating_mul(2);
                    }
                    let hi = end.saturating_add(jump).min(frame_end);
                    end += self.pending[end as usize..hi as usize].partition_point(|&index| {
                        self.comments[index as usize].span.start < span_end
                    }) as u32;
                }
            }
        }
        end
    }

    fn push_frame(&mut self, node: u32, span_start: u32, start: u32, end: u32) {
        let next_start = self.comment_start(start);
        self.frames.push(Frame {
            node,
            cursor: start,
            end,
            next_start,
            preceding: None,
            preceding_end: span_start,
        });
    }

    fn walk(&mut self, flat: &FlatBuilder, program: Node) {
        let program_span = flat.span(program);
        let start = 0u32;
        let end = self.pending.len() as u32;
        let next_start = self.next_comment_start(start, end);
        self.root_node = program.0;
        self.frames.push(Frame {
            node: program.0,
            cursor: start,
            end,
            next_start,
            preceding: None,
            preceding_end: program_span.start,
        });
        self.walk_children(flat, program);
        self.finish_frame();
    }

    fn finish_frame(&mut self) {
        let frame = self.frames.pop().expect("walker frame");
        self.assign_rest(frame);
    }

    fn walk_logical_children(&mut self, flat: &FlatBuilder, children: Vec<Node>) {
        let mut i = 0;
        while i < children.len() {
            let child = children[i];
            let tag = flat.tag(child);
            // `this` parameter is visited inside FormalParameters in the AST walker.
            if tag == Tag::TsThisParameter
                && i + 1 < children.len()
                && flat.tag(children[i + 1]) == Tag::FormalParameters
            {
                let params = children[i + 1];
                if self.child_enter(params, flat.span(params)) {
                    self.visit_child(flat, child);
                    self.walk_children(flat, params);
                    self.finish_frame();
                }
                i += 2;
                continue;
            }
            self.visit_child(flat, child);
            i += 1;
        }
    }

    fn effective_span(&self, flat: &FlatBuilder, node: Node) -> Span {
        self.hole_spans
            .iter()
            .find_map(|&(n, span)| (n == node.0).then_some(span))
            .unwrap_or_else(|| flat.span(node))
    }

    fn prepare_pattern_hole_spans(&mut self, flat: &FlatBuilder, node: Node) {
        let span = flat.span(node);
        let bytes = self.source_text.as_bytes();
        let mut pos = span.start as usize;
        let mut prev_hole = false;
        let children = self.logical_children(flat, node);
        for (index, &child) in children.iter().enumerate() {
            if flat.tag(child) == Tag::MissingElement {
                let mut p = pos;
                if index == 0 {
                    if p < bytes.len() && matches!(bytes[p], b'[' | b'{' | b'(') {
                        p += 1;
                    }
                } else if !prev_hole {
                    p = skip_trivia(bytes, p);
                    if p < bytes.len() && bytes[p] == b',' {
                        p += 1;
                    }
                }
                p = skip_trivia(bytes, p);
                if p < bytes.len() && bytes[p] == b',' {
                    self.hole_spans.push((child.0, Span::new(p as u32, (p + 1) as u32)));
                    pos = p + 1;
                } else {
                    pos = p;
                }
                prev_hole = true;
            } else {
                let child_span = self.effective_span(flat, child);
                pos = child_span.end as usize;
                prev_hole = false;
            }
        }
    }

    fn walk_children(&mut self, flat: &FlatBuilder, node: Node) {
        if matches!(flat.tag(node), Tag::ArrayPattern | Tag::ArrayAssignmentTarget) {
            self.prepare_pattern_hole_spans(flat, node);
        }
        match flat.tag(node) {
            Tag::BindingProperty if unsafe { flat.data(node).binding_property.shorthand } => {
                // The AST comment walker visits only the value of a shorthand property.
                let children = self.logical_children(flat, node);
                if let Some(&value) = children.last() {
                    self.visit_child(flat, value);
                }
            }
            Tag::TsIndexSignature => {
                // The AST walker nests the parameter annotation inside TSIndexSignatureName,
                // while the flat tree emits it as a following sibling.
                self.walk_ts_index_signature_children(flat, node);
            }
            _ => {
                let children = self.logical_children(flat, node);
                self.walk_logical_children(flat, children);
            }
        }
    }

    fn logical_children(&mut self, flat: &FlatBuilder, node: Node) -> Vec<Node> {
        let mut out = Vec::new();
        self.collect_logical_children(flat, node, &mut out);
        out
    }

    fn collect_logical_children(&mut self, flat: &FlatBuilder, node: Node, out: &mut Vec<Node>) {
        let first = flat.subtree_start(node);
        let mut cur = node.0;
        let mut children = Vec::new();
        while cur > first {
            let child = Node(cur - 1);
            children.push(child);
            cur -= flat.subtree_size(child);
        }
        children.reverse();
        for child in children {
            match flat.tag(child) {
                Tag::MissingElement => {
                    self.missing_nodes.push(child.0);
                    out.push(child);
                }
                Tag::ComputedKey
                | Tag::ClassHeritage
                | Tag::ArgumentList
                | Tag::DecoratorList
                | Tag::ImplementsList
                | Tag::ExtendsList
                | Tag::SpecifierList
                | Tag::DirectiveList => {
                    self.collect_logical_children(flat, child, out);
                }
                _ => out.push(child),
            }
        }
    }

    fn walk_ts_index_signature_children(&mut self, flat: &FlatBuilder, sig: Node) {
        let children = self.logical_children(flat, sig);
        if children.len() >= 2
            && flat.tag(children[0]) == Tag::TsIndexSignatureName
            && flat.tag(children[1]) == Tag::TsTypeAnnotation
        {
            let name = children[0];
            let annotation = children[1];
            let combined = Span::new(flat.start(name), flat.end(annotation));
            if self.child_enter(name, combined) {
                self.visit_child(flat, annotation);
                self.finish_frame();
            }
            for &child in &children[2..] {
                self.visit_child(flat, child);
            }
        } else {
            self.walk_logical_children(flat, children);
        }
    }

    /// Visit one logical AST child of the innermost active frame.
    fn visit_child(&mut self, flat: &FlatBuilder, child: Node) {
        let span = self.effective_span(flat, child);
        if !self.child_enter(child, span) {
            return;
        }
        self.walk_children(flat, child);
        self.finish_frame();
    }

    fn child_enter(&mut self, node: Node, span: Span) -> bool {
        let frame = *self.frames.last().expect("walker frame");
        if frame.cursor == frame.end {
            return false;
        }
        if span.start < frame.preceding_end {
            return false;
        }
        if span.end <= frame.next_start {
            let frame = self.frames.last_mut().unwrap();
            frame.preceding = Some(node.0);
            frame.preceding_end = span.end;
            return false;
        }
        self.advance_gap_before(span.start, node);
        let frame = *self.frames.last().unwrap();
        let start = frame.cursor;
        let end = self.find_span_end(frame.end, start, span.end);
        let end_limit = frame.end;
        let next_start = self.next_comment_start(end, end_limit);
        {
            let frame = self.frames.last_mut().unwrap();
            frame.cursor = end;
            frame.next_start = next_start;
            frame.preceding = Some(node.0);
            frame.preceding_end = span.end;
        }
        if start == end {
            return false;
        }
        self.push_frame(node.0, span.start, start, end);
        true
    }

    fn advance_gap_before(&mut self, target_start: u32, target_id: Node) {
        let frame = *self.frames.last().unwrap();
        let before_start = frame.cursor;
        let mut cursor = frame.cursor;
        while cursor < frame.end {
            let index = self.pending[cursor as usize];
            if self.comments[index as usize].span.end > target_start {
                break;
            }
            cursor += 1;
        }
        if cursor != before_start {
            self.frames.last_mut().unwrap().cursor = cursor;
            let frame = *self.frames.last().unwrap();
            self.assign_gap(
                before_start..cursor,
                &frame,
                Some((target_id.0, target_start)),
            );
        }
    }

    fn assign_rest(&mut self, frame: Frame) {
        if frame.cursor < frame.end {
            self.assign_gap(frame.cursor..frame.end, &frame, None);
        }
    }

    fn assign_gap(
        &mut self,
        pending_range: Range<u32>,
        frame: &Frame,
        following: Option<(u32, u32)>,
    ) {
        let first_comment = self.pending[pending_range.start as usize] as usize;
        let last_comment = self.pending[(pending_range.end - 1) as usize] as usize;

        let (follows_start, follows_end) = if frame.preceding.is_some() {
            self.follows_range(first_comment, last_comment, frame.preceding_end)
        } else {
            (first_comment, first_comment)
        };

        let (precedes_start, after_end) = if let Some((_, following_start)) = following {
            self.precedes_range(first_comment, last_comment, following_start)
        } else {
            (usize::MAX, last_comment + 1)
        };

        let trailing_end =
            if frame.preceding.is_some() && following.is_some() && precedes_start < follows_end {
                trailing_prefix_end(self.comments, follows_start..after_end)
            } else {
                0
            };

        let map_owner = |node: u32| {
            if self.missing_nodes.contains(&node) { self.root_node } else { node }
        };
        let preceding_id = map_owner(frame.preceding.unwrap_or(frame.node));
        let following_id = map_owner(following.map_or(frame.node, |(id, _)| id));

        for position in pending_range {
            let index = self.pending[position as usize] as usize;
            let has_preceding = frame.preceding.is_some() && index < follows_end;
            let has_following = following.is_some() && index >= precedes_start;
            let (node, placement) = match (has_preceding, has_following) {
                (true, true) => {
                    if index < trailing_end {
                        (preceding_id, CommentPlacement::Trailing)
                    } else {
                        (following_id, CommentPlacement::Leading)
                    }
                }
                (true, false) => (preceding_id, CommentPlacement::Trailing),
                (false, true) => (following_id, CommentPlacement::Leading),
                (false, false) => (map_owner(frame.node), CommentPlacement::Dangling),
            };
            let comment = &mut self.comments[index];
            comment.node_id.set(Some(unsafe { NodeId::from_raw_unchecked(node) }));
            comment.placement = placement;
        }
    }

    fn follows_range(
        &self,
        first_comment: usize,
        last_comment: usize,
        preceding_end: u32,
    ) -> (usize, usize) {
        if self.comments[first_comment].span.start < preceding_end {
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
                match classify_gap_before_comment(gap, self.allow_paren_before_comma) {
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
        last_comment: usize,
        following_start: u32,
    ) -> (usize, usize) {
        let mut after_end = last_comment + 1;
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

fn skip_trivia(bytes: &[u8], mut i: usize) -> usize {
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        break;
    }
    i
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

