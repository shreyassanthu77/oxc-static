//! Arrow functions.
//!
//! `( … )` and `async ( … )` are parsed speculatively and resolved via
//! `ParserCheckpoint` + `rewind` when `=>` or parameter-only syntax follows.

use std::num::NonZeroU32;

use oxc_ast::ast::FormalParameterKind;
use oxc_span::{FileExtension, Span};
use oxc_str::Ident;
use oxc_syntax::precedence::Precedence;

use super::{FunctionKind, Tristate};
use crate::{
    Context, Mark, Node, ParserConfig as Config, ParserImpl, Tag, ZERO,
    cursor::ParserCheckpoint, diagnostics, lexer::Kind, types::ArrowFunctionFlags,
};

struct ArrowFunctionHead {
    mark: Mark,
    has_return_type: bool,
    r#async: bool,
    start: u32,
}

impl<'a, C: Config> ParserImpl<'a, C> {
    /// `CoverParenthesizedExpressionAndArrowParameterList`[Yield, Await] :
    ///     ( `Expression`[+In, ?Yield, ?Await] )
    ///     ( `Expression`[+In, ?Yield, ?Await] , )
    ///     ( )
    ///     ( ... `BindingIdentifier`[?Yield, ?Await] )
    ///     ( ... `BindingPattern`[?Yield, ?Await] )
    ///     ( `Expression`[+In, ?Yield, ?Await] , ... `BindingIdentifier`[?Yield, ?Await] )
    ///     ( `Expression`[+In, ?Yield, ?Await] , ... `BindingPattern`[?Yield, ?Await] )
    ///
    /// Returns the expression node, and whether it is an arrow function.
    pub(super) fn parse_parenthesized_expression_or_arrow_function(
        &mut self,
        allow_return_type_in_arrow_function: bool,
        no_side_effects_comments: Option<(u32, NonZeroU32)>,
    ) -> (Node, bool) {
        debug_assert!(self.at(Kind::LParen));
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        let cp = self.checkpoint();
        let mark = self.flat.mark();
        self.bump_any(); // `(`

        // Fast path 1: `()` — empty arrow parameter list or empty parenthesized expression error.
        if self.at(Kind::RParen) {
            self.bump_any(); // `)`
            if self.at(Kind::Arrow) {
                self.close_simple_arrow_params(mark, self.end_span(start));
                let arrow = self.parse_arrow_function_rest(
                    mark,
                    start,
                    false,
                    false,
                    allow_return_type_in_arrow_function,
                );
                return (arrow, true);
            }
            if self.is_ts && self.at(Kind::Colon) {
                self.close_simple_arrow_params(mark, self.end_span(start));
                let return_type = self.parse_ts_return_type_annotation();
                let arrow = self.parse_arrow_function_rest(
                    mark,
                    start,
                    false,
                    return_type.is_some(),
                    allow_return_type_in_arrow_function,
                );
                return (arrow, true);
            }
            return (self.report_invalid_parenthesized_expression(start, None), false);
        }

        // Fast path 2: `(...` — parenthesized expressions cannot contain spread elements.
        if self.at(Kind::Dot3) {
            self.rewind(cp);
            let arrow = self.parse_parenthesized_arrow_function_expression(
                allow_return_type_in_arrow_function,
            );
            return (arrow, true);
        }

        // Fast path 3: `(a)` / `(a) => ...` / `(a): T => ...`
        if self.at(Kind::Ident) && self.lexer.peek_token().kind() == Kind::RParen {
            let (ident_span, ident_name) = self.parse_identifier_kind(Kind::Ident);
            self.bump_any(); // `)`
            match self.cur_kind() {
                Kind::Arrow => {
                    let param_mark = self.flat.mark();
                    self.flat_push_text(
                        Tag::BindingIdentifier,
                        ident_span,
                        ident_name.as_str(),
                        0,
                    );
                    self.flat_close(param_mark, Tag::FormalParameter, ident_span, ZERO);
                    self.close_simple_arrow_params(mark, self.end_span(start));
                    let arrow = self.parse_arrow_function_rest(
                        mark,
                        start,
                        false,
                        false,
                        allow_return_type_in_arrow_function,
                    );
                    return (arrow, true);
                }
                Kind::Colon if self.is_ts && !self.state.not_parenthesized_arrow.contains(&start) => {
                    self.rewind(cp);
                    if let Some(arrow) = self.parse_possible_parenthesized_arrow_function_expression(
                        allow_return_type_in_arrow_function,
                    ) {
                        return (arrow, true);
                    }
                    // Confirmed not an arrow (e.g. `c ? (a) : b`); parse `(a)` directly.
                    self.bump_any(); // `(`
                    let (span, name) = self.parse_identifier_kind(Kind::Ident);
                    let expr =
                        self.flat_push_text(Tag::IdentifierReference, span, name.as_str(), 0);
                    self.bump_any(); // `)`
                    return (
                        self.finish_parenthesized_expression(
                            mark,
                            start,
                            expr,
                            no_side_effects_comments,
                        ),
                        false,
                    );
                }
                _ => {
                    let expr = self.flat_push_text(
                        Tag::IdentifierReference,
                        ident_span,
                        ident_name.as_str(),
                        0,
                    );
                    return (
                        self.finish_parenthesized_expression(
                            mark,
                            start,
                            expr,
                            no_side_effects_comments,
                        ),
                        false,
                    );
                }
            }
        }

        // General path: parse comma-separated expressions inside `(...)`.
        let ctx = self.ctx;
        self.ctx = ctx.and_in(true).and_decorator(false);
        let deferred_cover_len = self.state.deferred_cover_errors.len();
        let parenthesized_base = self.state.cover_parenthesized.len();
        self.state.cover_depth += 1;

        let seq_mark = self.flat.mark();
        let first_start = self.cur_start();
        let mut count = 0usize;
        let mut last_expr = None;
        let mut trailing_comma = None;
        let mut saw_param_syntax = false;

        while !self.at(Kind::RParen) && self.fatal_error.is_none() {
            if self.at(Kind::Dot3) || self.starts_modified_parameter() {
                saw_param_syntax = true;
                break;
            }
            self.state.in_cover_element_head = true;
            let expr = self.parse_assignment_expression_or_higher();
            self.state.in_cover_element_head = false;
            count += 1;
            last_expr = Some(expr);
            if self.fatal_error.is_some() {
                break;
            }
            if self.at(Kind::Comma) {
                let comma = self.cur_start();
                self.bump_any(); // `,`
                if self.at(Kind::RParen) {
                    trailing_comma = Some(comma);
                    break;
                }
                continue;
            }
            if self.at(Kind::RParen) {
                break;
            }
            if self.is_ts
                && matches!(self.cur_kind(), Kind::Colon | Kind::Question)
                && self.can_be_arrow_parameter_list_node(expr)
            {
                saw_param_syntax = true;
                break;
            }
            self.reject_async_modifier(start, expr);
            self.set_fatal_error(diagnostics::expect_closing_or_separator(
                Kind::RParen,
                Kind::Comma,
                self.cur_kind(),
                self.cur_token().span(),
                opening_span,
            ));
            self.bump_any();
            break;
        }

        self.state.cover_depth -= 1;
        self.ctx = ctx;

        if self.fatal_error.is_some() {
            self.state.deferred_cover_errors.truncate(deferred_cover_len);
            if self.is_ts && !self.state.not_parenthesized_arrow.contains(&start) {
                self.clear_cover_state_from(start);
                self.rewind(cp);
                if let Some(arrow) = self.parse_possible_parenthesized_arrow_function_expression(
                    allow_return_type_in_arrow_function,
                ) {
                    return (arrow, true);
                }
                self.state.cover_depth += 1;
                let expr = self.parse_parenthesized_expression(/* cover_retry */ true);
                self.state.cover_depth -= 1;
                if self.fatal_error.is_some() {
                    self.state.deferred_cover_errors.truncate(deferred_cover_len);
                } else {
                    self.commit_cover_errors(deferred_cover_len);
                }
                return (expr, false);
            }
            // An abandoned cover list is not its final expression: annotations
            // preceding `(` must not be applied to an incomplete child.
            self.bump_any();
            return (self.dummy_node(), false);
        }

        let inner_end = self.prev_token_end;
        if !saw_param_syntax {
            self.expect(Kind::RParen);
        }
        if saw_param_syntax || self.at(Kind::Arrow) {
            self.state.deferred_cover_errors.truncate(deferred_cover_len);
            if let Some(error) = self.cover_parameter_error(seq_mark) {
                return (self.fatal_error_node(error), true);
            }
            self.clear_cover_state_from(start);
            self.rewind(cp);
            let arrow = self.parse_parenthesized_arrow_function_expression(
                allow_return_type_in_arrow_function,
            );
            return (arrow, true);
        }

        self.state.cover_parenthesized.truncate(parenthesized_base);
        let inner_expr = if count > 1 {
            self.flat_close(
                seq_mark,
                Tag::SequenceExpression,
                Span::new(first_start, inner_end),
                ZERO,
            )
        } else {
            last_expr.unwrap_or_else(|| self.dummy_node())
        };

        if self.is_ts
            && self.at(Kind::Colon)
            && !self.state.not_parenthesized_arrow.contains(&start)
            && (trailing_comma.is_some() || self.can_be_arrow_parameter_list_node(inner_expr))
        {
            self.state.deferred_cover_errors.truncate(deferred_cover_len);
            self.clear_cover_state_from(start);
            self.rewind(cp);
            if let Some(arrow) = self.parse_possible_parenthesized_arrow_function_expression(
                allow_return_type_in_arrow_function,
            ) {
                return (arrow, true);
            }
            return (self.parse_parenthesized_expression(/* cover_retry */ true), false);
        }

        self.commit_cover_errors(deferred_cover_len);

        if trailing_comma.is_some() {
            return (self.report_invalid_parenthesized_expression(start, trailing_comma), false);
        }

        (
            self.finish_parenthesized_expression(mark, start, inner_expr, no_side_effects_comments),
            false,
        )
    }

    /// `AsyncArrowFunction`[In, Yield, Await] :
    ///     async [no `LineTerminator` here] `AsyncArrowBindingIdentifier`[?Yield] [no `LineTerminator` here] => `AsyncConciseBody`[?In]
    ///     `CoverCallExpressionAndAsyncArrowHead`[?Yield, ?Await] [no `LineTerminator` here] => `AsyncConciseBody`[?In]
    ///
    /// Returns the expression, and whether it is an arrow function. If it is not, it is the
    /// call `async(…)`. Returns `None` with the cursor at `async` if `async` is an identifier.
    pub(super) fn try_parse_async_arrow_function_or_call(
        &mut self,
        allow_return_type_in_arrow_function: bool,
    ) -> Option<(Node, bool)> {
        debug_assert!(self.at(Kind::Async));
        if self.fatal_error.is_some() {
            return None;
        }
        let start = self.cur_start();
        let checkpoint = self.checkpoint();
        // An escaped `async` is only an error in an arrow function.
        let is_escaped = self.cur_token().escaped();
        let (async_span, async_name) = self.parse_identifier_kind(Kind::Ident);

        let token = self.cur_token();
        if !token.is_on_new_line() {
            let kind = token.kind();
            if kind == Kind::LParen {
                return self.parse_async_call_or_arrow_function(
                    checkpoint,
                    async_span,
                    async_name,
                    allow_return_type_in_arrow_function,
                );
            }
            if kind == Kind::Ident {
                // `async a => …`
                let (ident_span, ident_name) = self.parse_identifier_kind(Kind::Ident);
                if self.at(Kind::Arrow) {
                    if is_escaped {
                        self.error(diagnostics::escaped_keyword(async_span));
                    }
                    let arrow = self.parse_simple_arrow_function_expression(
                        start,
                        ident_span,
                        ident_name,
                        /* async */ true,
                        allow_return_type_in_arrow_function,
                    );
                    return Some((arrow, true));
                }
            } else if kind == Kind::LAngle && self.is_ts {
                // `async <T>(x) => ...`.
                // `is_ts` check above because in JS/JSX, `async <` is a comparison
                // (`f(async < b, c)`).
                self.rewind(checkpoint);
                return self
                    .try_parse_generic_arrow_function_expression(
                        allow_return_type_in_arrow_function,
                    )
                    .map(|arrow| (arrow, true));
            } else if kind.is_binding_identifier() {
                // `async yield => …`
                self.bump_any();
                if self.at(Kind::Arrow) {
                    self.rewind(checkpoint);
                    let arrow = self.parse_async_simple_arrow_function_expression(
                        allow_return_type_in_arrow_function,
                    );
                    return Some((arrow, true));
                }
            }
        }
        self.rewind(checkpoint);
        None
    }

    /// Two adjacent identifiers like `readonly x` commit a cover list to
    /// parameters, even if the head is malformed. Keep `async x => x` and
    /// TypeScript's `as` and `satisfies` operators on the expression path.
    fn starts_modified_parameter(&mut self) -> bool {
        let kind = self.cur_kind();
        if !kind.is_modifier_kind() || kind == Kind::Async {
            return false;
        }
        let next = self.lexer.peek_token().kind();
        next.is_binding_identifier() && !matches!(next, Kind::As | Kind::Satisfies)
    }

    // `async x` can start a nested arrow expression, but `async` is never
    // a parameter modifier. Don't reinterpret a failed expression as one.
    fn reject_async_modifier(&mut self, start: u32, node: Node) {
        if self.is_ts
            && self.cur_kind().is_binding_identifier()
            && self.flat.tag(node) == Tag::IdentifierReference
            && self.flat.text_str(node) == "async"
        {
            self.state.not_parenthesized_arrow.insert(start);
        }
    }

    /// `CoverCallExpressionAndAsyncArrowHead`[Yield, Await] :
    ///     `MemberExpression`[?Yield, ?Await] `Arguments`[?Yield, ?Await]
    ///
    /// The cursor is at `(`, and `checkpoint` is at `async`.
    fn parse_async_call_or_arrow_function(
        &mut self,
        checkpoint: ParserCheckpoint<'a>,
        async_span: Span,
        async_name: Ident<'a>,
        allow_return_type_in_arrow_function: bool,
    ) -> Option<(Node, bool)> {
        let start = async_span.start;
        let lparen = self.cur_start();
        let opening_span = self.cur_token().span();
        let had_module_syntax = self.module_record_builder.has_module_syntax();
        let deferred_script_errors_len = self.deferred_script_errors.len();

        let mark = self.flat.mark();
        self.flat_push_text(Tag::IdentifierReference, async_span, async_name.as_str(), 0);
        let args_mark = self.flat.mark();
        self.bump_any(); // `(`
        let outer_mentions_await = std::mem::take(&mut self.state.mentions_await);

        let ctx = self.ctx;
        self.ctx = ctx.and_in(true).and_decorator(false);
        let deferred_cover_len = self.state.deferred_cover_errors.len();
        let parenthesized_base = self.state.cover_parenthesized.len();
        self.state.cover_depth += 1;

        let mut saw_param_syntax = false;
        while !self.at(Kind::RParen) && self.fatal_error.is_none() {
            if self.starts_modified_parameter() {
                saw_param_syntax = true;
                break;
            }
            let arg = if self.at(Kind::Dot3) {
                self.parse_spread_element()
            } else {
                self.state.in_cover_element_head = true;
                let arg = self.parse_assignment_expression_or_higher();
                self.state.in_cover_element_head = false;
                arg
            };
            if self.fatal_error.is_some() {
                break;
            }
            if self.at(Kind::Comma) {
                self.bump_any(); // `,`
                if self.at(Kind::RParen) {
                    break;
                }
                continue;
            }
            if self.at(Kind::RParen) {
                break;
            }
            if self.is_ts
                && matches!(self.cur_kind(), Kind::Colon | Kind::Question)
                && self.can_be_arrow_parameter_list_node(arg)
            {
                saw_param_syntax = true;
                break;
            }
            self.reject_async_modifier(start, arg);
            self.set_fatal_error(diagnostics::expect_closing_or_separator(
                Kind::RParen,
                Kind::Comma,
                self.cur_kind(),
                self.cur_token().span(),
                opening_span,
            ));
            self.bump_any();
            break;
        }

        self.state.cover_depth -= 1;
        self.ctx = ctx;

        let retry_await = !ctx.has_await() && self.state.mentions_await;
        self.state.mentions_await |= outer_mentions_await;
        let rewind_to_async = |p: &mut Self| {
            p.state.deferred_cover_errors.truncate(deferred_cover_len);
            p.clear_cover_state_from(lparen);
            p.deferred_script_errors.truncate(deferred_script_errors_len);
            if !had_module_syntax {
                p.module_record_builder.unset_module_syntax();
            }
            p.rewind(checkpoint);
        };

        if self.fatal_error.is_some() {
            self.state.deferred_cover_errors.truncate(deferred_cover_len);
            // `await` may be an identifier in a call but reserved in async parameters.
            if (self.is_ts || retry_await) && !self.state.not_parenthesized_arrow.contains(&start) {
                rewind_to_async(self);
                if let Some(arrow) = self.parse_possible_parenthesized_arrow_function_expression(
                    allow_return_type_in_arrow_function,
                ) {
                    return Some((arrow, true));
                }
                return None;
            }
            // Like `expect`, leave the cursor at the end of the file after a fatal error.
            self.bump_any();
            return Some((self.dummy_node(), false));
        }

        if !saw_param_syntax {
            self.expect(Kind::RParen);
        }
        if saw_param_syntax || self.at(Kind::Arrow) {
            if let Some(error) = self.cover_parameter_error(args_mark) {
                self.state.deferred_cover_errors.truncate(deferred_cover_len);
                return Some((self.fatal_error_node(error), true));
            }
            rewind_to_async(self);
            let arrow = self.parse_parenthesized_arrow_function_expression(
                allow_return_type_in_arrow_function,
            );
            return Some((arrow, true));
        }

        self.state.cover_parenthesized.truncate(parenthesized_base);
        if self.is_ts
            && self.at(Kind::Colon)
            && !self.state.not_parenthesized_arrow.contains(&start)
        {
            rewind_to_async(self);
            if let Some(arrow) = self.parse_possible_parenthesized_arrow_function_expression(
                allow_return_type_in_arrow_function,
            ) {
                return Some((arrow, true));
            }
            return None;
        }

        self.commit_cover_errors(deferred_cover_len);

        let has_arguments = self
            .flat
            .close_list(args_mark, Tag::ArgumentList, ZERO)
            .expect("flat buffer")
            .is_some();
        let mut data = ZERO;
        data.call_expression.optional = false;
        data.call_expression.pure = false;
        data.call_expression.has_type_arguments = false;
        data.call_expression.has_arguments = has_arguments;
        Some((self.flat_close(mark, Tag::CallExpression, self.end_span(start), data), false))
    }

    fn close_simple_arrow_params(&mut self, mark: Mark, span: Span) {
        let mut data = ZERO;
        data.formal_parameters.kind = crate::types::FormalParameterKind::ArrowFormalParameters;
        data.formal_parameters.has_rest = false;
        data.formal_parameters.is_simple = true;
        self.flat_close(mark, Tag::FormalParameters, span, data);
    }

    pub(crate) fn parse_simple_arrow_function_expression(
        &mut self,
        start: u32,
        ident_span: Span,
        ident_name: Ident<'a>,
        r#async: bool,
        allow_return_type_in_arrow_function: bool,
    ) -> Node {
        let mark = self.flat.mark();
        self.flat_push_text(Tag::BindingIdentifier, ident_span, ident_name.as_str(), 0);
        self.flat_close(mark, Tag::FormalParameter, ident_span, ZERO);
        self.close_simple_arrow_params(mark, ident_span);

        self.parse_arrow_function_rest(
            mark,
            start,
            r#async,
            false,
            allow_return_type_in_arrow_function,
        )
    }

    /// Complete a single-identifier arrow function whose `IdentifierReference` node
    /// was already emitted at `mark`.
    pub(super) fn parse_simple_arrow_function_from_emitted_ident(
        &mut self,
        mark: Mark,
        start: u32,
        ident: Node,
        allow_return_type_in_arrow_function: bool,
    ) -> Node {
        let ident_span = self.flat.span(ident);
        self.flat.patch_tag(ident, Tag::BindingIdentifier);
        self.flat_close(mark, Tag::FormalParameter, ident_span, ZERO);
        self.close_simple_arrow_params(mark, ident_span);

        self.parse_arrow_function_rest(
            mark,
            start,
            false,
            false,
            allow_return_type_in_arrow_function,
        )
    }

    fn parse_async_simple_arrow_function_expression(
        &mut self,
        allow_return_type_in_arrow_function: bool,
    ) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `async`
        let ident_kind = self.cur_kind();
        let ident = if ident_kind == Kind::Ident {
            self.parse_plain_binding_identifier()
        } else if ident_kind.is_identifier() {
            self.parse_known_binding_identifier()
        } else {
            let expr = self.parse_binary_expression_or_higher(Precedence::Comma);
            if self.flat.tag(expr) != Tag::IdentifierReference {
                return self.unexpected_node();
            }
            self.flat.patch_tag(expr, Tag::BindingIdentifier);
            expr
        };
        let ident_span = self.flat.span(ident);
        // It is a Syntax Error if ArrowParameters Contains AwaitExpression is true.
        if ident_kind == Kind::Await {
            self.error(diagnostics::identifier_async("await", ident_span));
        }
        self.flat_close(mark, Tag::FormalParameter, ident_span, ZERO);
        self.close_simple_arrow_params(mark, ident_span);

        self.parse_arrow_function_rest(
            mark,
            start,
            /* async */ true,
            false,
            allow_return_type_in_arrow_function,
        )
    }

    /// Parse an arrow function with type parameters, if `<` starts one: `<T>(a: T) => a`.
    ///
    /// The cursor is at `<`, or at an `async` that is followed by `<` on the same line.
    pub(super) fn try_parse_generic_arrow_function_expression(
        &mut self,
        allow_return_type_in_arrow_function: bool,
    ) -> Option<Node> {
        let kind = self.lookahead(|p| {
            let is_async = p.eat(Kind::Async);
            p.is_generic_arrow_function_expression(is_async)
        });
        // Most `<` do not start type parameters. Decide that here, without a call.
        if kind == Tristate::False {
            return None;
        }
        self.parse_generic_arrow_function_expression(kind, allow_return_type_in_arrow_function)
    }

    /// Parse an arrow function with type parameters, given whether the tokens at the cursor
    /// start one.
    ///
    /// The cursor is at `<`, or at an `async` that is followed by `<` on the same line.
    pub(crate) fn parse_generic_arrow_function_expression(
        &mut self,
        kind: Tristate,
        allow_return_type_in_arrow_function: bool,
    ) -> Option<Node> {
        match kind {
            Tristate::False => None,
            Tristate::True => Some(self.parse_parenthesized_arrow_function_expression(
                allow_return_type_in_arrow_function,
            )),
            Tristate::Maybe => self.parse_possible_parenthesized_arrow_function_expression(
                allow_return_type_in_arrow_function,
            ),
        }
    }

    /// Whether the `<` at the cursor starts the type parameters of an arrow function.
    /// `is_async` is whether the `<` follows `async`.
    fn is_generic_arrow_function_expression(&mut self, is_async: bool) -> Tristate {
        debug_assert!(self.at(Kind::LAngle));
        self.bump_any(); // `<`
        let second = self.cur_kind();

        if !second.is_binding_identifier() && second != Kind::Const {
            return Tristate::False;
        }

        if self.source_type.is_jsx() {
            debug_assert!(self.is_ts);
            self.bump(Kind::Const);
            self.bump_any(); // the name
            return self.is_generic_arrow_function_expression_after_jsx_name();
        }

        if !self.is_ts || second == Kind::Const {
            return Tristate::Maybe;
        }
        self.bump_any(); // the name
        match self.cur_kind() {
            Kind::Comma => {
                if is_async {
                    Tristate::Maybe
                } else {
                    Tristate::True
                }
            }
            Kind::Dot | Kind::LBrack | Kind::Pipe | Kind::Amp | Kind::LAngle => Tristate::False,
            Kind::RAngle => {
                self.bump_any(); // `>`
                let operand = self.cur_kind();
                if operand.is_identifier_name()
                    || operand.is_literal()
                    || operand.is_template_start_of_tagged_template()
                    || matches!(operand, Kind::LCurly | Kind::LBrack)
                {
                    Tristate::False
                } else {
                    Tristate::Maybe
                }
            }
            _ => Tristate::Maybe,
        }
    }

    #[expect(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn is_generic_arrow_function_expression_after_jsx_name(&mut self) -> Tristate {
        debug_assert!(self.is_ts);
        match self.cur_kind() {
            Kind::Extends => {
                self.bump_any();
                let next = self.cur_kind();
                if matches!(next, Kind::Eq | Kind::RAngle | Kind::Slash) {
                    Tristate::False
                } else {
                    Tristate::True
                }
            }
            Kind::Eq | Kind::Comma => Tristate::True,
            _ => Tristate::False,
        }
    }

    fn parse_parenthesized_arrow_function_head(&mut self) -> ArrowFunctionHead {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let r#async = self.eat(Kind::Async);

        let ctx = self.ctx;
        self.ctx = ctx.union_await_if(r#async);

        let (type_parameters, has_trailing_comma) =
            self.parse_ts_type_parameters_with_trailing_comma();

        if let Some(type_params) = type_parameters
            && matches!(self.source_type.extension(), Some(FileExtension::Mts | FileExtension::Cts))
            && !has_trailing_comma
            && let Some(first_param) = self.flat_first_child(type_params)
            && first_param == Node(type_params.0 - 1)
            && !unsafe { self.flat.data(first_param).ts_type_parameter.flags.has_constraint() }
            && let Some(param_name) = self.flat_first_child(first_param)
        {
            self.error(diagnostics::jsx_type_parameter_in_mts_cts(self.flat.span(param_name)));
        }

        let errors_before_params = self.errors.len();
        let (this_param_span, _params) = self.parse_formal_parameters_discard_this(
            FunctionKind::Expression,
            FormalParameterKind::ArrowFormalParameters,
        );
        if let Some(span) = this_param_span {
            // Upstream checks `this` first in a cover list, but after the
            // whole parameter list for an unambiguous generic arrow head.
            let error = diagnostics::ts_arrow_function_this_parameter(span);
            if type_parameters.is_none() && self.fatal_error.is_none() {
                self.errors.insert(errors_before_params, error);
            } else {
                self.error(error);
            }
            self.unassign_comments(span);
        }

        let return_type = if self.is_ts { self.parse_ts_return_type_annotation() } else { None };

        self.ctx = ctx;

        ArrowFunctionHead {
            mark,
            has_return_type: return_type.is_some(),
            r#async,
            start,
        }
    }

    /// Section [Arrow Function](https://tc39.es/ecma262/#sec-arrow-function-definitions)
    /// `ArrowFunction`[In, Yield, Await] :
    ///     `ArrowParameters`[?Yield, ?Await] [no `LineTerminator` here] => `ConciseBody`[?In]
    fn parse_parenthesized_arrow_function_expression(
        &mut self,
        allow_return_type_in_arrow_function: bool,
    ) -> Node {
        let head = self.parse_parenthesized_arrow_function_head();
        self.expect_arrow();
        self.parse_arrow_function_expression_body(head, allow_return_type_in_arrow_function)
    }

    fn parse_possible_parenthesized_arrow_function_expression(
        &mut self,
        allow_return_type_in_arrow_function: bool,
    ) -> Option<Node> {
        let pos = self.cur_token().start();
        if self.state.not_parenthesized_arrow.contains(&pos) {
            return None;
        }

        let checkpoint = self.checkpoint();

        let head = self.parse_parenthesized_arrow_function_head();
        // Rejected heads are rewound, so do not construct an error for the missing arrow.
        if !self.at(Kind::Arrow) {
            self.state.not_parenthesized_arrow.insert(pos);
            self.rewind(checkpoint);
            return None;
        }
        self.expect_arrow();
        if self.has_fatal_error() {
            self.state.not_parenthesized_arrow.insert(pos);
            self.rewind(checkpoint);
            return None;
        }

        let has_return_type = head.has_return_type;

        let body =
            self.parse_arrow_function_expression_body(head, allow_return_type_in_arrow_function);

        if !allow_return_type_in_arrow_function && has_return_type && !self.at(Kind::Colon) {
            self.state.not_parenthesized_arrow.insert(pos);
            self.rewind(checkpoint);
            return None;
        }

        Some(body)
    }

    fn expect_arrow(&mut self) {
        if self.at(Kind::Arrow) && self.cur_token().is_on_new_line() {
            self.error(diagnostics::lineterminator_before_arrow(self.cur_token().span()));
        }
        self.expect(Kind::Arrow);
    }

    /// [ConciseBody](https://tc39.es/ecma262/#prod-ConciseBody)
    ///     [lookahead ≠ {] `ExpressionBody`[?In, ~Await]
    ///     { `FunctionBody`[~Yield, ~Await] }
    #[inline]
    fn parse_arrow_function_body(
        &mut self,
        r#async: bool,
        allow_return_type_in_arrow_function: bool,
    ) -> (Node, bool, bool) {
        let ctx = self.ctx;
        self.ctx = ctx.and_await(r#async).and_yield(false);

        let result = if self.at(Kind::LCurly) {
            let (body, has_return) = self.context_add(Context::In, Self::parse_function_body);
            (body, false, has_return)
        } else {
            let body = self.context_remove(Context::TopLevel, |p| {
                p.parse_assignment_expression_or_higher_impl(allow_return_type_in_arrow_function)
            });
            (body, true, false)
        };

        self.ctx = ctx;
        result
    }

    /// Parse `=> ConciseBody` after the parameters and return type.
    fn parse_arrow_function_rest(
        &mut self,
        mark: Mark,
        start: u32,
        r#async: bool,
        has_return_type: bool,
        allow_return_type_in_arrow_function: bool,
    ) -> Node {
        self.expect_arrow();
        let head = ArrowFunctionHead { mark, has_return_type, r#async, start };
        self.parse_arrow_function_expression_body(head, allow_return_type_in_arrow_function)
    }

    fn parse_arrow_function_expression_body(
        &mut self,
        arrow_function_head: ArrowFunctionHead,
        allow_return_type_in_arrow_function: bool,
    ) -> Node {
        let ArrowFunctionHead { mark, r#async, start, .. } = arrow_function_head;
        let (_body, is_expression, has_return) =
            self.parse_arrow_function_body(r#async, allow_return_type_in_arrow_function);
        let mut data = ZERO;
        data.arrow_function_expression.flags = ArrowFunctionFlags::new()
            .with_is_async(r#async)
            .with_expression(is_expression)
            .with_has_return(has_return);
        self.flat_close(mark, Tag::ArrowFunctionExpression, self.end_span(start), data)
    }
}
