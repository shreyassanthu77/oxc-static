//! Helpers for `CoverParenthesizedExpressionAndArrowParameterList` and
//! `CoverCallExpressionAndAsyncArrowHead`.
//!
//! With direct flat-tree emission, cover ambiguities are resolved via O(1)
//! `ParserCheckpoint` + `rewind` instead of AST-rewriting cover element buffers.

use std::num::NonZeroU32;

use oxc_span::Span;

use crate::{
    Mark, Node, ParserConfig as Config, ParserImpl, Tag, ZERO,
    diagnostics::{self, ParserDiagnostic},
    lexer::Kind,
    state::CoverError,
    types::AssignmentOperator,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CoverList {
    Parameters,
    Object,
    Array,
}

impl<'a, C: Config> ParserImpl<'a, C> {
    /// A parenthesized expression or async call keeps the assignment diagnostics.
    pub(super) fn commit_cover_errors(&mut self, base: usize) {
        if self.state.deferred_cover_errors.len() == base {
            return;
        }
        let mut errors = self.state.deferred_cover_errors.drain(base..);
        for error in errors.by_ref() {
            match error {
                CoverError::Recoverable(error) => self.errors.push(error),
                CoverError::Fatal(error) => {
                    drop(errors);
                    self.set_fatal_error(error);
                    return;
                }
            }
        }
    }

    /// Once `=>` or parameter-only syntax commits a cover list, check the original
    /// expressions before rewind loses the offending node and its full span.
    pub(super) fn cover_parameter_error(&mut self, mark: Mark) -> Option<ParserDiagnostic<'a>> {
        self.cover_list_error(CoverList::Parameters, mark.0, self.flat.mark().0)
    }

    fn cover_list_error(
        &mut self,
        list: CoverList,
        start: u32,
        end: u32,
    ) -> Option<ParserDiagnostic<'a>> {
        // Postorder gives us siblings right-to-left. Keep the leftmost error
        // without allocating a list of children or walking default values.
        let mut error = None;
        let mut cursor = end;
        while cursor > start {
            let node = Node(cursor - 1);
            cursor = self.flat.subtree_start(node);
            let binding = match self.flat.tag(node) {
                Tag::ThisExpression
                    if list == CoverList::Parameters && cursor == start && self.is_ts =>
                {
                    // Normally reported during reparse, unless a later parameter
                    // failed validation and we won't reach the formal parser.
                    if error.is_some() {
                        let span = self.flat.span(node);
                        self.error(diagnostics::ts_arrow_function_this_parameter(span));
                        self.unassign_comments(span);
                    }
                    continue;
                }
                Tag::Elision | Tag::MissingElement | Tag::AssignmentTargetPropertyIdentifier => {
                    continue;
                }
                Tag::ObjectProperty => {
                    // SAFETY: the tag selects the object_property payload.
                    if unsafe { self.flat.data(node).object_property.shorthand } {
                        continue;
                    }
                    Node(node.0 - 1) // value, not the (possibly computed) key
                }
                Tag::AssignmentTargetPropertyProperty => Node(node.0 - 1),
                Tag::SpreadElement | Tag::AssignmentTargetRest => {
                    if node.0 + 1 != end {
                        let span = self.flat.span(node);
                        error = Some(if list == CoverList::Parameters {
                            diagnostics::rest_parameter_last(span)
                        } else {
                            diagnostics::binding_rest_element_last(span)
                        });
                        continue;
                    }
                    let argument = Node(node.0 - 1);
                    if list == CoverList::Object
                        && (self.flat.tag(argument) != Tag::IdentifierReference
                            || self.is_cover_parenthesized(argument))
                    {
                        let span = self.flat.span(argument);
                        error = Some(diagnostics::invalid_binding_rest_element(span));
                        continue;
                    }
                    argument
                }
                _ => node,
            };
            error = self.cover_binding_error(binding).or(error);
        }
        error
    }

    fn cover_binding_error(&mut self, node: Node) -> Option<ParserDiagnostic<'a>> {
        if self.is_cover_parenthesized(node) {
            return Some(diagnostics::invalid_arrow_function_parameter(self.flat.span(node)));
        }
        match self.flat.tag(node) {
            Tag::IdentifierReference => None,
            // A bare `yield` in a generator gets a more precise identifier error.
            Tag::YieldExpression if self.flat.subtree_size(node) == 1 => None,
            Tag::ObjectExpression | Tag::ObjectAssignmentTarget => {
                self.cover_list_error(CoverList::Object, self.flat.subtree_start(node), node.0)
            }
            Tag::ArrayExpression | Tag::ArrayAssignmentTarget => {
                self.cover_list_error(CoverList::Array, self.flat.subtree_start(node), node.0)
            }
            Tag::AssignmentExpression | Tag::AssignmentTargetWithDefault => {
                // SAFETY: only read the operator for an AssignmentExpression.
                if self.flat.tag(node) == Tag::AssignmentExpression
                    && unsafe { self.flat.data(node).assignment_expression.operator }
                        != AssignmentOperator::Assign
                {
                    return Some(diagnostics::invalid_arrow_function_parameter(self.flat.span(node)));
                }
                let left = self.flat_first_child(node).unwrap();
                // Assignment targets discard parentheses even with preserve_parens.
                if self.flat.start(left) != self.flat.start(node) {
                    return Some(diagnostics::invalid_arrow_function_parameter(self.flat.span(left)));
                }
                self.cover_binding_error(left)
            }
            _ => Some(diagnostics::invalid_arrow_function_parameter(self.flat.span(node))),
        }
    }

    fn is_cover_parenthesized(&self, node: Node) -> bool {
        let starts = &self.state.cover_parenthesized;
        !starts.is_empty() && starts.binary_search(&self.flat.start(node)).is_ok()
    }

    /// Complete `( expression )`, whose `)` has been consumed.
    #[inline]
    pub(super) fn finish_parenthesized_expression(
        &mut self,
        mark: Mark,
        start: u32,
        expression: Node,
        no_side_effects_comments: Option<(u32, NonZeroU32)>,
    ) -> Node {
        match self.flat.tag(expression) {
            Tag::ArrowFunctionExpression => {
                let mut data = self.flat.data(expression);
                // SAFETY: `expression` has tag `Tag::ArrowFunctionExpression`.
                unsafe {
                    data.arrow_function_expression.flags.set_pife(true);
                    if let Some(comments) = no_side_effects_comments {
                        data.arrow_function_expression.flags.set_pure(true);
                        self.lexer.trivia_builder.mark_no_side_effects_comments_applied(comments);
                        self.attach_annotation_comments(comments.0, comments.1.get(), expression);
                    }
                }
                self.flat.patch_data(expression, data);
            }
            Tag::Function => {
                let mut data = self.flat.data(expression);
                // SAFETY: `expression` has tag `Tag::Function`.
                unsafe {
                    data.function.flags.set_pife(true);
                    if let Some(comments) = no_side_effects_comments {
                        data.function.flags.set_pure(true);
                        self.lexer.trivia_builder.mark_no_side_effects_comments_applied(comments);
                        self.attach_annotation_comments(comments.0, comments.1.get(), expression);
                    }
                }
                self.flat.patch_data(expression, data);
            }
            _ => {}
        }

        if self.options.preserve_parens {
            self.flat_close(mark, Tag::ParenthesizedExpression, self.end_span(start), ZERO)
        } else {
            let target_span = match self.flat.tag(expression) {
                Tag::ArrayExpression | Tag::ObjectExpression => Some(self.end_span(start)),
                Tag::AssignmentExpression => Some(self.flat.span(expression)),
                _ => None,
            };
            let expression_start = self.flat.start(expression);
            if self.state.cover_depth > 0 {
                let starts = &mut self.state.cover_parenthesized;
                while starts.last().is_some_and(|&pos| pos >= expression_start) {
                    starts.pop();
                }
                starts.push(expression_start);
            }
            let targets = &mut self.state.parenthesized_targets;
            while targets.last().is_some_and(|&(start, _)| start > expression_start) {
                targets.pop();
            }
            if let Some(span) = target_span
                && targets.last().is_none_or(|&(start, _)| start != expression_start)
            {
                targets.push((expression_start, span));
            }
            expression
        }
    }

    /// Quick check for whether an already-parsed expression inside `( ... )` could
    /// possibly be an arrow function parameter list when followed by `:` in TypeScript.
    ///
    /// Rejects obvious non-parameters like `a + b`, `a.b`, `1`, `f()` without rewinding.
    #[inline]
    pub(super) fn can_be_arrow_parameter_list_node(&self, node: Node) -> bool {
        matches!(
            self.flat.tag(node),
            Tag::IdentifierReference
                | Tag::SequenceExpression
                | Tag::AssignmentExpression
                | Tag::ObjectExpression
                | Tag::ArrayExpression
                | Tag::ThisExpression
                | Tag::YieldExpression
        )
    }

    /// Report `()` and `(a,)`, which are only valid as arrow function parameters.
    #[cold]
    #[inline(never)]
    pub(super) fn report_invalid_parenthesized_expression(
        &mut self,
        start: u32,
        trailing_comma: Option<u32>,
    ) -> Node {
        if let Some(comma) = trailing_comma {
            return self.fatal_error_node(diagnostics::unexpected_trailing_comma(
                "Parenthesized expressions",
                Span::sized(comma, 1),
            ));
        }
        if self.at(Kind::LCurly) {
            // `() {}`: most likely an arrow function that is missing its `=>`.
            self.expect(Kind::Arrow);
            return self.dummy_node();
        }
        self.fatal_error_node(diagnostics::empty_parenthesized_expression(self.end_span(start)))
    }
}
