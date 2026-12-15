//! Helpers for `CoverParenthesizedExpressionAndArrowParameterList` and
//! `CoverCallExpressionAndAsyncArrowHead`.
//!
//! With direct flat-tree emission, cover ambiguities are resolved via O(1)
//! `ParserCheckpoint` + `rewind` instead of AST-rewriting cover element buffers.

use std::num::NonZeroU32;

use oxc_span::Span;

use crate::{
    Mark, Node, ParserConfig as Config, ParserImpl, Tag, ZERO, diagnostics, lexer::Kind,
};

impl<'a, C: Config> ParserImpl<'a, C> {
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
                data.arrow_function_expression.pife = true;
                if let Some(comments) = no_side_effects_comments {
                    data.arrow_function_expression.pure = true;
                    self.lexer.trivia_builder.mark_no_side_effects_comments_applied(comments);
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
