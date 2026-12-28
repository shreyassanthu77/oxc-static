use std::{borrow::Cow, num::NonZeroU32};

use cow_utils::CowUtils;
use oxc_ast::{
    Comment,
    ast::{AssignmentOperator, BinaryOperator, ImportPhase, LogicalOperator, RegExpFlags},
};
use oxc_span::Span;
use oxc_str::{Ident, JSStr};
use oxc_syntax::precedence::Precedence;

use super::operator::{
    kind_to_precedence, map_assignment_operator, map_binary_operator, map_logical_operator,
    map_unary_operator, map_update_operator,
};
use crate::{
    Context, Data, Mark, Node, ParserConfig as Config, ParserImpl, Tag, ZERO,
    cursor::ParserCheckpoint,
    diagnostics::{self, ParserDiagnostic},
    lexer::{Kind, Token, parse_big_int, parse_float, parse_int},
    modifiers::Modifiers,
    state::CoverError,
};

impl<'a, C: Config> ParserImpl<'a, C> {
    // ==================== FlatBuilder helpers ====================

    #[inline]
    pub(crate) fn flat_leaf(&mut self, tag: Tag, span: Span, data: Data) -> Node {
        self.flat.leaf(tag, span, data).expect("flat buffer capacity exceeded")
    }

    #[inline]
    pub(crate) fn flat_close(&mut self, mark: Mark, tag: Tag, span: Span, data: Data) -> Node {
        self.flat.close(mark, tag, span, data).expect("flat buffer capacity exceeded")
    }

    #[inline]
    pub(crate) fn flat_push_text(
        &mut self,
        tag: Tag,
        span: Span,
        value: &str,
        prefix_bytes: u32,
    ) -> Node {
        self.flat
            .push_text(tag, span, value, prefix_bytes)
            .expect("flat buffer capacity exceeded")
    }

    #[inline]
    pub(crate) fn flat_push_text_bytes(
        &mut self,
        tag: Tag,
        span: Span,
        value: &[u8],
        prefix_bytes: u32,
    ) -> Node {
        self.flat
            .push_text_bytes(tag, span, value, prefix_bytes)
            .expect("flat buffer capacity exceeded")
    }

    #[inline]
    pub(crate) fn flat_hole(&mut self, offset: u32) -> Node {
        self.flat.hole(offset).expect("flat buffer capacity exceeded")
    }

    /// Emit a zero-width placeholder leaf after a fatal error so callers always
    /// receive a valid `Node` index during error unwinding.
    #[cold]
    pub(crate) fn dummy_node(&mut self) -> Node {
        let pos = self.cur_start();
        self.flat_leaf(Tag::NullLiteral, Span::empty(pos), ZERO)
    }

    #[cold]
    pub(crate) fn unexpected_node(&mut self) -> Node {
        self.set_unexpected();
        self.dummy_node()
    }

    #[cold]
    pub(crate) fn fatal_error_node(&mut self, error: ParserDiagnostic<'a>) -> Node {
        self.set_fatal_error(error);
        self.dummy_node()
    }

    /// Return the first direct child of an interior node, or `None` if it has no children.
    #[inline]
    pub(crate) fn flat_first_child(&self, node: Node) -> Option<Node> {
        let start = self.flat.subtree_start(node);
        if start == node.0 {
            return None;
        }
        let mut cur = Node(node.0 - 1);
        loop {
            let cur_start = self.flat.subtree_start(cur);
            if cur_start == start {
                return Some(cur);
            }
            cur = Node(cur_start - 1);
        }
    }

    /// Unwrap `ParenthesizedExpression`, `TSAsExpression`, `TSSatisfiesExpression`,
    /// `TSInstantiationExpression`, `TSNonNullExpression`, and `TSTypeAssertion`.
    pub(crate) fn get_inner_expression(&self, mut node: Node) -> Node {
        loop {
            match self.flat.tag(node) {
                Tag::ParenthesizedExpression
                | Tag::TsNonNullExpression
                | Tag::TsTypeAssertion => {
                    if self.flat.subtree_size(node) <= 1 {
                        return node;
                    }
                    node = Node(node.0 - 1);
                }
                Tag::TsAsExpression
                | Tag::TsSatisfiesExpression
                | Tag::TsInstantiationExpression => {
                    let Some(first) = self.flat_first_child(node) else {
                        return node;
                    };
                    node = first;
                }
                _ => return node,
            }
        }
    }

    fn is_import_expression_or_member_access_on_import_expression(&self, mut node: Node) -> bool {
        loop {
            match self.flat.tag(node) {
                Tag::ImportExpression => return true,
                Tag::StaticMemberExpression
                | Tag::ComputedMemberExpression
                | Tag::PrivateFieldExpression
                | Tag::TaggedTemplateExpression
                | Tag::TsInstantiationExpression => {
                    let Some(first) = self.flat_first_child(node) else {
                        return false;
                    };
                    node = first;
                }
                Tag::TsNonNullExpression => {
                    if self.flat.subtree_size(node) <= 1 {
                        return false;
                    }
                    node = Node(node.0 - 1);
                }
                _ => return false,
            }
        }
    }

    fn is_unparenthesized_instantiation(&self, node: Node, start: u32) -> bool {
        self.flat.tag(node) == Tag::TsInstantiationExpression && self.flat.start(node) == start
    }

    fn is_decorator_member_expression(&self, mut node: Node) -> bool {
        loop {
            match self.flat.tag(node) {
                Tag::IdentifierReference => return true,
                Tag::StaticMemberExpression | Tag::PrivateFieldExpression => {
                    let Some(obj) = self.flat_first_child(node) else {
                        return false;
                    };
                    node = obj;
                }
                _ => return false,
            }
        }
    }

    // ==================== Expressions ====================

    pub(crate) fn parse_paren_expression(&mut self) -> Node {
        let opening_span = self.cur_token().span();
        self.expect(Kind::LParen);
        let expression = self.parse_expr();
        self.expect_closing(Kind::RParen, opening_span);
        expression
    }

    /// Section [Expression](https://tc39.es/ecma262/#sec-ecmascript-language-expressions)
    pub(crate) fn parse_expr(&mut self) -> Node {
        self.context_remove(Context::Decorator, |p| {
            let mark = p.flat.mark();
            let start = p.cur_start();
            let lhs = p.parse_assignment_expression_or_higher();
            if !p.at(Kind::Comma) {
                return lhs;
            }
            p.parse_sequence_expression(mark, start)
        })
    }

    /// Consume a checked identifier without constructing an `Ident` or comparing
    /// the source slice to itself. Only escapes require the lexer's decoded text.
    #[inline]
    pub(crate) fn parse_identifier_leaf(&mut self, tag: Tag) -> Node {
        let token = self.cur_token();
        let span = token.span();
        if token.escaped() {
            let name = self.cur_string();
            self.advance(Kind::Ident);
            return self.flat_push_text(tag, span, name, 0);
        }
        self.advance(Kind::Ident);
        self.flat.push_plain_identifier(tag, span).expect("flat buffer capacity exceeded")
    }

    /// `PrimaryExpression`: Identifier Reference
    pub(crate) fn parse_identifier_expression(&mut self) -> Node {
        if self.at(Kind::Ident) {
            return self.parse_plain_identifier_expression();
        }
        self.parse_identifier_reference()
    }

    #[expect(clippy::inline_always)]
    #[inline(always)]
    pub(super) fn parse_plain_identifier_expression(&mut self) -> Node {
        debug_assert!(self.at(Kind::Ident));
        self.parse_identifier_leaf(Tag::IdentifierReference)
    }

    #[expect(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn parse_identifier_reference(&mut self) -> Node {
        // allow `await` and `yield`, let semantic analysis report error
        let kind = self.cur_kind();
        if !kind.is_identifier_reference(false, false) {
            if self.cur_token().escaped() && matches!(kind, Kind::In | Kind::Instanceof) {
                return self.fatal_error_node(diagnostics::escaped_keyword(self.cur_token().span()));
            }
            return self.unexpected_node();
        }
        self.check_identifier(kind, self.ctx);
        self.parse_identifier_leaf(Tag::IdentifierReference)
    }

    /// `BindingIdentifier` : Identifier
    pub(crate) fn parse_binding_identifier(&mut self) -> Node {
        let cur = self.cur_kind();
        if !cur.is_binding_identifier() {
            return if cur.is_reserved_keyword() {
                let error =
                    diagnostics::identifier_reserved_word(self.cur_token().span(), cur.to_str());
                self.fatal_error_node(error)
            } else {
                self.unexpected_node()
            };
        }
        self.parse_known_binding_identifier()
    }

    /// Parse a token already known to be a `BindingIdentifier`.
    /// Membership alone does not rule out the `Await` and `Yield` early errors.
    #[inline]
    pub(crate) fn parse_known_binding_identifier(&mut self) -> Node {
        let kind = self.cur_kind();
        debug_assert!(kind.is_binding_identifier());
        self.check_identifier(kind, self.ctx);
        self.parse_identifier_leaf(Tag::BindingIdentifier)
    }

    /// Ordinary identifiers cannot trigger the parser's `Await`/`Yield` checks.
    /// Strict-mode binding restrictions are still checked by semantic analysis.
    #[inline]
    pub(crate) fn parse_plain_binding_identifier(&mut self) -> Node {
        debug_assert!(self.at(Kind::Ident));
        self.parse_identifier_leaf(Tag::BindingIdentifier)
    }

    pub(crate) fn parse_label_identifier(&mut self) -> Node {
        let kind = self.cur_kind();
        if !kind.is_label_identifier(self.ctx.has_yield(), self.ctx.has_await()) {
            return self.unexpected_node();
        }
        // The grammar predicate already excludes `yield`/`await` in those contexts.
        if kind == Kind::Await {
            // In unambiguous mode, the statement is parsed again if the source is a module
            self.state.encountered_await_identifier = true;
        }
        self.parse_identifier_leaf(Tag::LabelIdentifier)
    }

    #[expect(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn parse_identifier_name(&mut self) -> Node {
        if !self.cur_kind().is_identifier_name() {
            return self.unexpected_node();
        }
        self.parse_known_identifier_name()
    }

    /// Parse an `IdentifierName` whose token kind has already been checked.
    #[inline]
    pub(crate) fn parse_known_identifier_name(&mut self) -> Node {
        debug_assert!(self.cur_kind().is_identifier_name());
        self.parse_identifier_leaf(Tag::IdentifierName)
    }

    #[inline]
    pub(crate) fn parse_identifier_kind(&mut self, kind: Kind) -> (Span, Ident<'a>) {
        let token = self.cur_token();
        let span = token.span();
        // Fast path: most identifiers are not escaped, so we can slice directly
        // from source text without going through `get_string`'s kind matching.
        let name = if token.escaped() { self.cur_string() } else { self.token_source(&token) };
        self.advance(kind);
        (span, self.ident(name))
    }

    /// Create an unhashed transient [`Ident`] (identifier interning happens in `FlatBuilder`).
    #[inline]
    pub(crate) fn ident(&self, name: &'a str) -> Ident<'a> {
        Ident::new_unhashed(name)
    }

    pub(crate) fn check_identifier(&mut self, kind: Kind, ctx: Context) {
        self.check_identifier_with_span(kind, ctx, self.cur_token().span());
    }

    pub(crate) fn check_identifier_with_span(&mut self, kind: Kind, ctx: Context, span: Span) {
        match kind {
            // It is a Syntax Error if this production has an [Await] parameter.
            Kind::Await if ctx.has_await() => {
                self.error(diagnostics::identifier_async("await", span));
            }
            Kind::Await => {
                self.state.mentions_await = true;
                // In unambiguous mode, the statement is parsed again if the source is a module
                self.state.encountered_await_identifier = true;
            }
            // It is a Syntax Error if this production has a [Yield] parameter.
            Kind::Yield if ctx.has_yield() => {
                let next_token = self.lexer.peek_token();
                let looks_like_yield_expression =
                    !next_token.is_on_new_line() && next_token.kind().is_after_await_or_yield();
                self.error(diagnostics::identifier_generator(
                    "yield",
                    span,
                    looks_like_yield_expression,
                ));
            }
            _ => {}
        }
    }

    /// Section [PrivateIdentifier](https://tc39.es/ecma262/#prod-PrivateIdentifier)
    /// `PrivateIdentifier` ::
    ///     # `IdentifierName`
    pub(crate) fn parse_private_identifier(&mut self) -> Node {
        let span = self.cur_token().span();
        let name = self.cur_string();
        self.advance(Kind::PrivateIdentifier);
        self.flat_push_text(Tag::PrivateIdentifier, span, name, 1)
    }

    /// [+In] PrivateIdentifier in ShiftExpression[?Yield, ?Await]
    fn parse_private_in_expression(
        &mut self,
        mark: Mark,
        lhs_start: u32,
        lhs_precedence: Precedence,
    ) -> Node {
        let left = self.parse_private_identifier();
        // Check if `in` operator precedence is allowed at current level.
        if lhs_precedence >= Precedence::Compare {
            return self.fatal_error_node(diagnostics::unexpected_private_identifier(
                self.flat.span(left),
            ));
        }
        self.expect(Kind::In);
        let _right = self.parse_binary_expression_or_higher(Precedence::Compare);
        self.flat_close(mark, Tag::PrivateInExpression, self.end_span(lhs_start), ZERO)
    }

    /// Section [Primary Expression](https://tc39.es/ecma262/#sec-primary-expression)
    #[expect(clippy::inline_always)]
    #[inline(always)]
    fn parse_primary_expression(&mut self) -> Node {
        // Ordinary identifiers do not need async-function or contextual-keyword disambiguation.
        if self.at(Kind::Ident) {
            return self.parse_plain_identifier_expression();
        }
        let kind = self.cur_kind();
        match kind {
            Kind::Function => self.parse_function_expression(self.cur_start(), false),
            Kind::Async => {
                let start = self.cur_start();
                if self.eat_if_next(|next| next.kind() == Kind::Function && !next.is_on_new_line())
                {
                    self.parse_function_expression(start, true)
                } else {
                    self.parse_identifier_expression()
                }
            }
            // ArrayLiteral
            Kind::LBrack => self.parse_array_expression(),
            // ObjectLiteral
            Kind::LCurly => self.parse_object_expression(),
            // ClassExpression
            Kind::Class => {
                let mark = self.flat.mark();
                self.parse_class_expression(self.cur_start(), &Modifiers::empty(), mark)
            }
            // This
            Kind::This => self.parse_this_expression(),
            // TemplateLiteral
            Kind::NoSubstitutionTemplate | Kind::TemplateHead => {
                self.parse_template_literal_expression(false)
            }
            Kind::Percent if self.options.allow_v8_intrinsics => {
                self.parse_v8_intrinsic_expression()
            }
            Kind::New => self.parse_new_expression(),
            Kind::Super => self.parse_super(),
            Kind::Import => self.parse_import_meta_or_call(),
            Kind::LParen => self.parse_parenthesized_expression(/* cover_retry */ false),
            Kind::Slash | Kind::SlashEq => self.parse_literal_regexp(),
            Kind::At => self.parse_decorated_expression(),
            Kind::LAngle if self.source_type.is_jsx() && !self.is_ts => self.parse_jsx_expression(),
            // Literal
            kind if kind.is_literal() => self.parse_literal_expression(),
            _ => self.parse_identifier_expression(),
        }
    }

    #[inline]
    fn leading_no_inline_comment(&self) -> Option<usize> {
        if !self.cur_token().follows_comment() {
            return None;
        }
        let trivia = &self.lexer.trivia_builder;
        let start = trivia.token_comments_start as usize;
        trivia.comments[start..]
            .iter()
            .rposition(Comment::is_no_inline_annotation)
            .map(|i| start + i)
    }

    #[cold]
    #[inline(never)]
    fn retarget_no_inline_comment(&mut self, index: usize, expr: Node) {
        // In `(f())()` and `(f())?.()` the opening parenthesis starts the outer call.
        if self.at(Kind::LParen)
            || (self.at(Kind::QuestionDot)
                && matches!(
                    self.lexer.peek_token().kind(),
                    Kind::LParen | Kind::LAngle | Kind::ShiftLeft
                ))
        {
            return;
        }
        let inner = self.get_inner_expression(expr);
        let call = match self.flat.tag(inner) {
            Tag::CallExpression => inner,
            Tag::ChainExpression => {
                if self.flat.subtree_size(inner) <= 1 {
                    return;
                }
                let child = Node(inner.0 - 1);
                if self.flat.tag(child) != Tag::CallExpression {
                    return;
                }
                child
            }
            _ => return,
        };
        self.lexer.trivia_builder.comments[index].attached_to = self.flat.start(call);
    }

    pub(super) fn parse_parenthesized_expression(&mut self, cover_retry: bool) -> Node {
        let mark = self.flat.mark();
        let opening = self.cur_token();
        let start = opening.start();
        let opening_span = opening.span();
        let no_inline = self.leading_no_inline_comment();
        // Capture annotation flags before bumping `(` since bump resets them
        let no_side_effects_comments =
            self.lexer.trivia_builder.previous_token_no_side_effects_comments();
        self.bump_any(); // bump `(`
        let expr_start = self.cur_start();
        let (expression, comma_start) = self.context(Context::In, Context::Decorator, |p| {
            if p.at(Kind::RParen) || p.fatal_error.is_some() {
                return (None, None);
            }
            let seq_mark = p.flat.mark();
            p.state.in_cover_element_head = p.state.cover_depth > 0;
            let first = p.parse_assignment_expression_or_higher();
            p.state.in_cover_element_head = false;
            if p.at(Kind::RParen) || p.fatal_error.is_some() {
                return (Some(first), None);
            }
            let mut count = 1usize;
            let mut comma_start = None;
            while !p.at(Kind::RParen) && p.fatal_error.is_none() {
                if !p.at(Kind::Comma) {
                    p.set_fatal_error(diagnostics::expect_closing_or_separator(
                        Kind::RParen,
                        Kind::Comma,
                        p.cur_kind(),
                        p.cur_token().span(),
                        opening_span,
                    ));
                    break;
                }
                let comma = p.cur_start();
                p.bump_any(); // `,`
                if p.at(Kind::RParen) {
                    comma_start = Some(comma);
                    break;
                }
                p.state.in_cover_element_head = p.state.cover_depth > 0;
                let _expr = p.parse_assignment_expression_or_higher();
                p.state.in_cover_element_head = false;
                count += 1;
            }
            let expression = if count == 1 {
                first
            } else {
                p.flat_close(seq_mark, Tag::SequenceExpression, p.end_span(expr_start), ZERO)
            };
            (Some(expression), comma_start)
        });

        if let Some(comma_start) = comma_start {
            let error = diagnostics::unexpected_trailing_comma(
                "Parenthesized expressions",
                self.end_span(comma_start),
            );
            return self.fatal_error_node(error);
        }

        let Some(expression) = expression else {
            self.expect(Kind::RParen);
            let error = diagnostics::empty_parenthesized_expression(self.end_span(start));
            return self.fatal_error_node(error);
        };
        self.expect(Kind::RParen);

        if cover_retry && self.fatal_error.is_some() {
            return self.dummy_node();
        }
        if let Some(index) = no_inline {
            self.retarget_no_inline_comment(index, expression);
        }
        if !self.options.preserve_parens {
            self.record_stripped_parens(opening, expression);
        }
        self.finish_parenthesized_expression(mark, start, expression, no_side_effects_comments)
    }

    /// Section 13.2.2 This Expression
    fn parse_this_expression(&mut self) -> Node {
        let start = self.cur_start();
        self.bump_any();
        self.flat_leaf(Tag::ThisExpression, self.end_span(start), ZERO)
    }

    /// [Literal Expression](https://tc39.es/ecma262/#prod-Literal)
    /// parses string | true | false | null | number
    pub(crate) fn parse_literal_expression(&mut self) -> Node {
        let kind = self.cur_kind();
        match kind {
            Kind::Str => self.parse_known_literal_string(),
            Kind::True | Kind::False => self.parse_literal_boolean(),
            Kind::Null => self.parse_literal_null(),
            Kind::DecimalBigInt | Kind::BinaryBigInt | Kind::OctalBigInt | Kind::HexBigInt => {
                self.parse_literal_bigint()
            }
            kind if kind.is_number() => self.parse_literal_number(),
            _ => self.unexpected_node(),
        }
    }

    pub(crate) fn parse_literal_boolean(&mut self) -> Node {
        let start = self.cur_start();
        let kind = self.cur_kind();
        debug_assert!(matches!(kind, Kind::True | Kind::False));
        let value = kind == Kind::True;
        self.bump_any();
        self.flat.push_bool(self.end_span(start), value).expect("flat buffer capacity exceeded")
    }

    pub(crate) fn parse_literal_null(&mut self) -> Node {
        let span = self.cur_token().span();
        self.bump_any(); // bump `null`
        self.flat_leaf(Tag::NullLiteral, span, ZERO)
    }

    pub(crate) fn parse_literal_number(&mut self) -> Node {
        let token = self.cur_token();
        let span = token.span();
        let kind = token.kind();
        let src = self.cur_src();
        let has_separator = token.has_separator();
        let value = match kind {
            Kind::Decimal | Kind::Binary | Kind::Octal | Kind::Hex => {
                parse_int(src, kind, has_separator)
            }
            Kind::Float | Kind::PositiveExponential | Kind::NegativeExponential => {
                parse_float(src, has_separator)
            }
            _ => unreachable!(),
        };
        let value = value.unwrap_or_else(|err| {
            self.set_fatal_error(diagnostics::invalid_number(err, span));
            0.0 // Dummy value
        });
        self.bump_any();
        self.flat.push_number(span, value).expect("flat buffer capacity exceeded")
    }

    pub(crate) fn parse_literal_bigint(&mut self) -> Node {
        let token = self.cur_token();
        let kind = token.kind();
        let has_separator = token.has_separator();
        let span = token.span();
        let raw = self.cur_src();
        let src = raw.strip_suffix('n').unwrap();
        let value = parse_big_int(src, kind, has_separator, self.allocator);

        self.bump_any();
        self.flat_push_text(Tag::BigIntLiteral, span, value.as_str(), 0)
    }

    pub(crate) fn parse_literal_regexp(&mut self) -> Node {
        let (pattern_end, flags) = self.read_regex();
        if !self.lexer.errors.is_empty() {
            return self.unexpected_node();
        }
        let span = self.cur_token().span();
        let pattern_start = span.start + 1; // +1 to exclude left `/`
        let pattern_text = &self.source_text[pattern_start as usize..pattern_end as usize];
        let flags_start = pattern_end + 1; // +1 to include right `/`
        let flags_text = &self.source_text[flags_start as usize..span.end as usize];
        self.bump_any();

        // Invalid or duplicate flags produce lexer errors, which were rejected above.
        #[cfg(feature = "regular_expression")]
        let pattern_root = if self.options.parse_regular_expression {
            self.parse_regex_pattern(pattern_start, pattern_text, flags_start, flags_text)
        } else {
            crate::types::OptRegexNode::NONE
        };
        #[cfg(not(feature = "regular_expression"))]
        let pattern_root = {
            let _ = (pattern_text, flags_start, flags_text);
            crate::types::OptRegexNode::NONE
        };

        if flags.contains(RegExpFlags::U | RegExpFlags::V) {
            self.error(diagnostics::reg_exp_flag_u_and_v(span));
        }

        self.flat
            .push_regex(span, pattern_root, flags)
            .expect("flat buffer capacity exceeded")
    }

    #[cfg(feature = "regular_expression")]
    fn parse_regex_pattern(
        &mut self,
        pattern_span_offset: u32,
        pattern: &'a str,
        flags_span_offset: u32,
        flags: &'a str,
    ) -> crate::types::OptRegexNode {
        use oxc_regular_expression::{LiteralParser, Options};
        match LiteralParser::new(
            self.allocator,
            pattern,
            Some(flags),
            Options { pattern_span_offset, flags_span_offset },
        )
        .parse()
        {
            Ok(parsed) => {
                let root = self
                    .flat
                    .push_regex_pattern(&parsed)
                    .expect("flat regex buffer capacity exceeded");
                crate::types::OptRegexNode(root.0)
            }
            Err(diagnostic) => {
                self.error(diagnostic.into());
                crate::types::OptRegexNode::NONE
            }
        }
    }

    pub(crate) fn parse_literal_string(&mut self) -> Node {
        if !self.at(Kind::Str) {
            return self.unexpected_node();
        }
        self.parse_known_literal_string()
    }

    /// Parse a string literal whose `Str` token kind has already been checked.
    #[inline]
    pub(crate) fn parse_known_literal_string(&mut self) -> Node {
        debug_assert!(self.at(Kind::Str));
        let token = self.cur_token();
        let span = token.span();
        let raw = self.cur_src();
        // Most strings have no escapes. Their value is the source text between the quotes.
        let value = if token.escaped() {
            self.cur_js_string()
        } else {
            JSStr::from(&raw[1..raw.len() - 1])
        };
        self.bump_any();
        self.flat_push_text_bytes(Tag::StringLiteral, span, value.as_bytes(), 1)
    }

    /// Section [Array Expression](https://tc39.es/ecma262/#prod-ArrayLiteral)
    pub(crate) fn parse_array_expression(&mut self) -> Node {
        debug_assert!(self.at(Kind::LBrack));
        let mark = self.flat.mark();
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.advance(Kind::LBrack);
        let mut last_elem: Option<Node> = None;
        let (_, comma_start) = self.context_add(Context::In, |p| {
            p.parse_delimited_list(Kind::RBrack, Kind::Comma, opening_span, |p| {
                last_elem = Some(
                    p.parse_after_delimiter(opening_span.end, Self::parse_array_expression_element),
                );
            })
        });
        if let Some(comma_start) = comma_start
            && last_elem.is_some_and(|node| self.flat.tag(node) == Tag::SpreadElement)
        {
            self.state.trailing_commas.insert(start, self.end_span(comma_start));
        }
        self.expect(Kind::RBrack);
        self.flat_close(mark, Tag::ArrayExpression, self.end_span(start), ZERO)
    }

    fn parse_array_expression_element(&mut self) -> Node {
        match self.cur_kind() {
            Kind::Comma => self.parse_elision(),
            Kind::Dot3 => self.parse_spread_element(),
            _ => self.parse_assignment_expression_or_higher(),
        }
    }

    /// Elision :
    ///     ,
    ///    Elision ,
    pub(crate) fn parse_elision(&mut self) -> Node {
        self.flat_leaf(Tag::Elision, self.cur_token().span(), ZERO)
    }

    /// Section [Template Literal](https://tc39.es/ecma262/#prod-TemplateLiteral)
    ///
    /// Emits quasis and expressions interleaved in parse order:
    /// `template_element, expr, template_element, expr, template_element`.
    pub(crate) fn parse_template_literal(&mut self, tagged: bool) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();

        match self.cur_kind() {
            Kind::NoSubstitutionTemplate => {
                let _quasi = self.parse_template_element(tagged);
            }
            Kind::TemplateHead => {
                let _quasi = self.parse_template_element(tagged);
                // TemplateHead Expression[+In, ?Yield, ?Await]
                let _expr = self.context_add(Context::In, Self::parse_expr);
                self.re_lex_template_substitution_tail();
                while self.fatal_error.is_none() {
                    match self.cur_kind() {
                        Kind::TemplateTail => {
                            let _quasi = self.parse_template_element(tagged);
                            break;
                        }
                        Kind::TemplateMiddle => {
                            let _quasi = self.parse_template_element(tagged);
                            // TemplateMiddle Expression[+In, ?Yield, ?Await]
                            let _expr = self.context_add(Context::In, Self::parse_expr);
                            self.re_lex_template_substitution_tail();
                        }
                        _ => {
                            self.expect(Kind::TemplateTail);
                            break;
                        }
                    }
                }
            }
            _ => unreachable!("parse_template_literal"),
        }

        self.flat_close(mark, Tag::TemplateLiteral, self.end_span(start), ZERO)
    }

    pub(crate) fn parse_template_literal_expression(&mut self, tagged: bool) -> Node {
        self.parse_template_literal(tagged)
    }

    fn parse_tagged_template(
        &mut self,
        mark: Mark,
        start: u32,
        in_optional_chain: bool,
        has_type_arguments: bool,
    ) -> Node {
        let quasi = self.parse_template_literal(true);
        let span = self.end_span(start);
        // OptionalChain :
        //   ?. TemplateLiteral
        //   OptionalChain TemplateLiteral
        // It is a Syntax Error if any source text is matched by this production.
        if in_optional_chain {
            self.error(diagnostics::optional_chain_tagged_template(self.flat.span(quasi)));
        }
        let mut data = ZERO;
        data.tagged_template_expression.has_type_arguments = has_type_arguments;
        self.flat_close(mark, Tag::TaggedTemplateExpression, span, data)
    }

    pub(crate) fn parse_template_element(&mut self, tagged: bool) -> Node {
        let start = self.cur_start();
        let cur_kind = self.cur_kind();
        let end_offset: u32 = match cur_kind {
            Kind::TemplateHead | Kind::TemplateMiddle => 2,
            Kind::NoSubstitutionTemplate | Kind::TemplateTail => 1,
            _ => unreachable!(),
        };

        let raw_span = self.cur_token().span();
        let raw_slice =
            &self.source_text[raw_span.start as usize + 1..(raw_span.end - end_offset) as usize];
        let mut raw: Cow<'a, str> = Cow::Borrowed(raw_slice);

        // Get `cooked`. Also normalize `\r\n` / `\r` to `\n` in `raw`.
        let cooked = if self.cur_token().escaped() {
            let cooked = self.cur_template_string();
            if raw.contains('\r') {
                raw = if raw.contains('\\') {
                    Cow::Owned(raw.cow_replace("\r\n", "\n").cow_replace('\r', "\n").into_owned())
                } else {
                    Cow::Borrowed(cooked.unwrap().as_str().unwrap())
                };
            }
            cooked
        } else {
            Some(JSStr::from(raw_slice))
        };

        self.advance(cur_kind);

        let mut span = self.end_span(start);
        span.start += 1;
        span.end -= end_offset;

        if !tagged && cooked.is_none() {
            self.error(diagnostics::template_literal(span));
        }

        let tail = matches!(cur_kind, Kind::TemplateTail | Kind::NoSubstitutionTemplate);
        self.flat
            .push_template_element_bytes(
                span,
                raw.as_bytes(),
                cooked.as_ref().map(|c| c.as_bytes()),
                tail,
            )
            .expect("flat buffer capacity exceeded")
    }

    /// Section 13.3 ImportCall or ImportMeta
    fn parse_import_meta_or_call(&mut self) -> Node {
        let start = self.cur_start();
        self.bump_any(); // bump `import`
        match self.cur_kind() {
            Kind::Dot => {
                self.bump_any(); // bump `.`
                match self.cur_kind() {
                    // `import.meta`
                    Kind::Meta => {
                        self.bump_any(); // bump `meta`
                        let span = self.end_span(start);
                        self.module_record_builder.visit_import_meta(span);
                        // `import.meta` is only allowed in module code.
                        if !self.source_type.is_module() {
                            self.error_on_script(diagnostics::import_meta(span));
                        }
                        self.flat_leaf(Tag::ImportMeta, span, ZERO)
                    }
                    // `import.source(expr)`
                    Kind::Source => {
                        self.bump_any();
                        self.parse_import_expression(start, Some(ImportPhase::Source))
                    }
                    // `import.defer(expr)`
                    Kind::Defer => {
                        self.bump_any();
                        self.parse_import_expression(start, Some(ImportPhase::Defer))
                    }
                    _ => {
                        self.bump_any();
                        self.fatal_error_node(diagnostics::invalid_import_property(
                            self.end_span(start),
                        ))
                    }
                }
            }
            Kind::LParen => self.parse_import_expression(start, None),
            _ => self.unexpected_node(),
        }
    }

    /// V8 Runtime calls.
    pub(crate) fn parse_v8_intrinsic_expression(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.expect(Kind::Percent);
        let _name = self.parse_identifier_name();

        let opening_span = self.cur_token().span();
        self.expect(Kind::LParen);
        let args_mark = self.flat.mark();
        let (_, _) = self.context(Context::In, Context::Decorator, |p| {
            p.parse_delimited_list(Kind::RParen, Kind::Comma, opening_span, |p| {
                p.parse_after_delimiter(opening_span.end, Self::parse_v8_intrinsic_argument);
            })
        });
        let has_arguments = self
            .flat
            .close_list(args_mark, Tag::ArgumentList, ZERO)
            .expect("flat buffer")
            .is_some();
        self.expect(Kind::RParen);
        let mut data = ZERO;
        data.v8_intrinsic_expression.has_arguments = has_arguments;
        self.flat_close(mark, Tag::V8IntrinsicExpression, self.end_span(start), data)
    }

    fn parse_v8_intrinsic_argument(&mut self) -> Node {
        if self.at(Kind::Dot3) {
            self.error(diagnostics::v8_intrinsic_spread_elem(self.cur_token().span()));
            self.parse_spread_element()
        } else {
            self.parse_assignment_expression_or_higher()
        }
    }

    /// Section 13.3 Left-Hand-Side Expression
    pub(crate) fn parse_lhs_expression_or_higher(&mut self) -> Node {
        let pure_comments = self.lexer.trivia_builder.previous_token_pure_comments();
        self.parse_lhs_expression_with_pure_comments(pure_comments)
    }

    #[expect(clippy::inline_always)]
    #[inline(always)]
    fn parse_lhs_expression_with_pure_comments(
        &mut self,
        pure_comments: Option<(u32, NonZeroU32)>,
    ) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        // `MemberExpression`
        let primary = self.parse_primary_expression();
        let lhs = self.parse_lhs_expression_rest(mark, start, primary);
        if let Some(comments) = pure_comments {
            self.apply_pure_comments_to_call(comments, lhs, primary);
        }
        lhs
    }

    #[inline]
    fn parse_lhs_expression_rest(&mut self, mark: Mark, start: u32, primary: Node) -> Node {
        let mut in_optional_chain = false;
        let (lhs, type_arguments) = self.parse_member_expression_rest(
            mark,
            start,
            primary,
            &mut in_optional_chain,
            /* allow_calls */ true,
            /* split_trailing_instantiation */ false,
        );
        debug_assert!(type_arguments.is_none());
        if !in_optional_chain {
            return lhs;
        }
        if self.ctx.has_decorator() {
            self.error(diagnostics::decorator_expression_not_parenthesized(self.flat.span(lhs)));
        }
        let span = self.end_span(start);
        self.map_to_chain_expression(mark, span, lhs)
    }

    /// Parse a TS type assertion `<T>expr`, applying pure comments before `<` to the result.
    #[expect(clippy::inline_always)]
    #[inline(always)]
    fn parse_ts_type_assertion_with_pure_comments(&mut self) -> Node {
        let pure_comments = self.lexer.trivia_builder.previous_token_pure_comments();
        let expr = self.parse_ts_type_assertion();
        if let Some(comments) = pure_comments {
            self.apply_pure_comments_to_call(comments, expr, Node(u32::MAX));
        }
        expr
    }

    fn map_to_chain_expression(&mut self, mark: Mark, span: Span, expr: Node) -> Node {
        match self.flat.tag(expr) {
            Tag::ComputedMemberExpression
            | Tag::StaticMemberExpression
            | Tag::PrivateFieldExpression
            | Tag::CallExpression
            | Tag::TsNonNullExpression => self.flat_close(mark, Tag::ChainExpression, span, ZERO),
            _ => expr,
        }
    }

    /// Section 13.3 Super Call
    fn parse_super(&mut self) -> Node {
        let start = self.cur_start();
        self.bump_any(); // bump `super`
        let span = self.end_span(start);

        if !matches!(self.cur_kind(), Kind::Dot | Kind::LBrack | Kind::LParen) {
            self.error(diagnostics::unexpected_super(span));
        }

        self.flat_leaf(Tag::Super, span, ZERO)
    }

    fn error_if_unparenthesized_instantiation_expression(&mut self, lhs: Node, lhs_start: u32) {
        if self.is_unparenthesized_instantiation(lhs, lhs_start) {
            self.error(
                diagnostics::ts_instantiation_expression_cannot_be_followed_by_property_access(
                    self.end_span(lhs_start),
                ),
            );
        }
    }

    /// Parse rhs of a member expression, starting from `lhs` emitted at `mark`.
    ///
    /// Returns `(lhs, type_arguments)` where `type_arguments` is `Some` when followed by `(`
    /// (or at the end of `new A<T>` when `split_trailing_instantiation` is true), in which
    /// case `type_arguments` has already been emitted right after `lhs` without closing
    /// `Tag::TsInstantiationExpression`.
    #[expect(clippy::inline_always)]
    #[inline(always)]
    fn parse_member_expression_rest(
        &mut self,
        mark: Mark,
        lhs_start: u32,
        mut lhs: Node,
        in_optional_chain: &mut bool,
        allow_calls: bool,
        split_trailing_instantiation: bool,
    ) -> (Node, Option<Node>) {
        loop {
            if self.fatal_error.is_some() {
                return (lhs, None);
            }

            match self.cur_kind() {
                Kind::Dot => {
                    self.bump_any();
                    self.error_if_unparenthesized_instantiation_expression(lhs, lhs_start);
                    lhs = self.parse_static_member_expression(mark, lhs_start, lhs, false);
                }
                Kind::LParen if allow_calls => {
                    lhs = self.parse_call_arguments(mark, lhs_start, false, false);
                }
                Kind::QuestionDot if allow_calls => {
                    *in_optional_chain = true;
                    lhs = self.parse_optional_chain_segment(mark, lhs_start, lhs);
                }
                Kind::LBrack if !self.ctx.has_decorator() => {
                    lhs = self.parse_computed_member_expression(mark, lhs_start, false);
                }
                kind if kind.is_template_start_of_tagged_template() => {
                    lhs = self.parse_tagged_template(mark, lhs_start, *in_optional_chain, false);
                }
                Kind::Bang if self.is_ts && !self.cur_token().is_on_new_line() => {
                    self.bump_any();
                    lhs = self.flat_close(
                        mark,
                        Tag::TsNonNullExpression,
                        self.end_span(lhs_start),
                        ZERO,
                    );
                }
                Kind::LAngle | Kind::ShiftLeft if self.is_ts => {
                    let before_type_args = (*in_optional_chain).then(|| self.checkpoint());
                    if let Some(arguments) = self.parse_type_arguments_in_expression() {
                        if !self.has_fatal_error() {
                            if self.at(Kind::LParen) {
                                if !allow_calls {
                                    return (lhs, Some(arguments));
                                }
                                lhs = self.parse_call_arguments(mark, lhs_start, false, true);
                                continue;
                            }
                            if self.cur_kind().is_template_start_of_tagged_template() {
                                lhs = self.parse_tagged_template(
                                    mark,
                                    lhs_start,
                                    *in_optional_chain,
                                    true,
                                );
                                continue;
                            }
                        }
                        if split_trailing_instantiation && self.fatal_error.is_none() {
                            let next = self.cur_kind();
                            let continues_member = matches!(
                                next,
                                Kind::Dot
                                    | Kind::LBrack
                                    | Kind::LAngle
                                    | Kind::ShiftLeft
                            ) || (next == Kind::Bang && !self.cur_token().is_on_new_line())
                                || next.is_template_start_of_tagged_template();
                            if !continues_member {
                                return (lhs, Some(arguments));
                            }
                        }
                        // As in TypeScript, `a?.b<c>` ends the optional chain, so `ChainExpression`
                        // must wrap `a?.b` before `<c>` is emitted.
                        if *in_optional_chain {
                            *in_optional_chain = false;
                            let inst_span = self.end_span(lhs_start);
                            if let Some(cp) = before_type_args {
                                self.rewind(cp);
                                let lhs_span = self.flat.span(lhs);
                                let _ = self.map_to_chain_expression(mark, lhs_span, lhs);
                                let _re_args = self.parse_type_arguments_in_expression();
                            }
                            if self.ctx.has_decorator() {
                                self.error(diagnostics::decorator_expression_not_parenthesized(
                                    inst_span,
                                ));
                            }
                        }
                        lhs = self.flat_close(
                            mark,
                            Tag::TsInstantiationExpression,
                            self.end_span(lhs_start),
                            ZERO,
                        );
                    } else {
                        self.lexer.rewrite_last_collected_token(self.token);
                        return (lhs, None);
                    }
                }
                _ => return (lhs, None),
            }
        }
    }

    /// Section 13.3 `MemberExpression`
    /// static member `a.b`
    #[expect(clippy::inline_always)]
    #[inline(always)]
    fn parse_static_member_expression(
        &mut self,
        mark: Mark,
        lhs_start: u32,
        lhs: Node,
        optional: bool,
    ) -> Node {
        if self.cur_kind() == Kind::PrivateIdentifier {
            let _private_ident = self.parse_private_identifier();
            let span = self.end_span(lhs_start);
            // `super.#field` is not allowed.
            if self.flat.tag(lhs) == Tag::Super {
                self.error(diagnostics::super_private(span));
            }
            let mut data = ZERO;
            data.private_field_expression.optional = optional;
            self.flat_close(mark, Tag::PrivateFieldExpression, span, data)
        } else {
            let _ident = self.parse_identifier_name();
            let mut data = ZERO;
            data.static_member_expression.optional = optional;
            self.flat_close(mark, Tag::StaticMemberExpression, self.end_span(lhs_start), data)
        }
    }

    /// Section 13.3 `MemberExpression`
    /// `MemberExpression`[Yield, Await] :
    ///   `MemberExpression`[?Yield, ?Await] [ Expression[+In, ?Yield, ?Await] ]
    fn parse_computed_member_expression(
        &mut self,
        mark: Mark,
        lhs_start: u32,
        optional: bool,
    ) -> Node {
        self.bump_any(); // advance `[`
        self.parse_after_delimiter(self.prev_token_end, |p| {
            p.context_add(Context::In, Self::parse_expr)
        });
        self.expect(Kind::RBrack);
        let mut data = ZERO;
        data.computed_member_expression.optional = optional;
        self.flat_close(mark, Tag::ComputedMemberExpression, self.end_span(lhs_start), data)
    }

    /// [NewExpression](https://tc39.es/ecma262/#sec-new-operator)
    fn parse_new_expression(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `new`

        if self.eat(Kind::Dot) {
            return if self.at(Kind::Target) {
                self.bump_any(); // bump `target`
                let span = self.end_span(start);
                if !self.ctx.has_new_target() {
                    self.error(diagnostics::new_target_outside_function(span));
                }
                self.flat_leaf(Tag::NewTarget, span, ZERO)
            } else {
                self.bump_any();
                self.fatal_error_node(diagnostics::new_target(self.end_span(start)))
            };
        }

        let rhs_mark = self.flat.mark();
        let rhs_start = self.cur_start();
        let is_import = self.at(Kind::Import);
        let mut optional = false;
        let (callee, type_arguments) = {
            let lhs = self.parse_primary_expression();
            self.parse_member_expression_rest(
                rhs_mark,
                rhs_start,
                lhs,
                &mut optional,
                /* allow_calls */ false,
                /* split_trailing_instantiation */ true,
            )
        };

        if self.at(Kind::QuestionDot) {
            let error = diagnostics::invalid_new_optional_chain(self.cur_token().span());
            return self.fatal_error_node(error);
        }

        let opening_span = self.cur_token().span();

        // parse `new ident` without arguments
        let has_arguments = if self.eat(Kind::LParen) {
            let args_mark = self.flat.mark();
            let (_, _) = self.context_add(Context::In, |p| {
                p.parse_delimited_list(Kind::RParen, Kind::Comma, opening_span, |p| {
                    p.parse_after_delimiter(opening_span.end, Self::parse_call_argument);
                })
            });
            let has_args = self
                .flat
                .close_list(args_mark, Tag::ArgumentList, ZERO)
                .expect("flat buffer")
                .is_some();
            self.expect(Kind::RParen);
            has_args
        } else {
            false
        };

        if is_import && self.is_import_expression_or_member_access_on_import_expression(callee) {
            self.error(diagnostics::new_dynamic_import(self.end_span(rhs_start)));
        }

        if self.flat.tag(callee) == Tag::Super {
            self.error(diagnostics::new_super(self.end_span(rhs_start)));
        }

        let span = self.end_span(start);
        debug_assert!(!optional);

        let mut data = ZERO;
        data.new_expression.pure = false;
        data.new_expression.has_type_arguments = type_arguments.is_some();
        data.new_expression.has_arguments = has_arguments;
        self.flat_close(mark, Tag::NewExpression, span, data)
    }

    /// Parse one optional chain segment starting at `?.`.
    fn parse_optional_chain_segment(
        &mut self,
        mark: Mark,
        lhs_start: u32,
        lhs: Node,
    ) -> Node {
        let question_dot_span = self.cur_token().span();
        self.bump_any();
        if self.cur_kind().is_identifier_or_keyword() {
            self.error_if_unparenthesized_instantiation_expression(lhs, lhs_start);
            return self.parse_static_member_expression(mark, lhs_start, lhs, true);
        }
        if self.at(Kind::LBrack) {
            return self.parse_computed_member_expression(mark, lhs_start, true);
        }

        let mut type_arguments = false;
        if self.is_ts && matches!(self.cur_kind(), Kind::LAngle | Kind::ShiftLeft) {
            type_arguments = self.parse_type_arguments_in_expression().is_some();
            if !type_arguments {
                // Rewinding restores the current token but can leave `<` in the token stream for `<<`.
                self.lexer.rewrite_last_collected_token(self.token);
            }
        }
        if self.cur_kind().is_template_start_of_tagged_template() {
            return self.parse_tagged_template(mark, lhs_start, true, type_arguments);
        }
        if type_arguments || self.at(Kind::LParen) {
            return self.parse_call_arguments(mark, lhs_start, true, type_arguments);
        }
        self.fatal_error_node(diagnostics::identifier_expected_after_question_dot(question_dot_span))
    }

    #[expect(clippy::inline_always)]
    #[inline(always)]
    fn parse_call_arguments(
        &mut self,
        mark: Mark,
        lhs_start: u32,
        optional: bool,
        has_type_arguments: bool,
    ) -> Node {
        let opening_span = self.cur_token().span();
        self.expect(Kind::LParen);
        let args_mark = self.flat.mark();
        let (_, _) = self.context(Context::In, Context::Decorator, |p| {
            p.parse_delimited_list(Kind::RParen, Kind::Comma, opening_span, |p| {
                p.parse_after_delimiter(opening_span.end, Self::parse_call_argument);
            })
        });
        let has_arguments = self
            .flat
            .close_list(args_mark, Tag::ArgumentList, ZERO)
            .expect("flat buffer")
            .is_some();
        self.expect(Kind::RParen);
        let mut data = ZERO;
        data.call_expression.optional = optional;
        data.call_expression.pure = false;
        data.call_expression.has_type_arguments = has_type_arguments;
        data.call_expression.has_arguments = has_arguments;
        self.flat_close(mark, Tag::CallExpression, self.end_span(lhs_start), data)
    }

    fn parse_call_argument(&mut self) -> Node {
        if self.at(Kind::Dot3) {
            self.parse_spread_element()
        } else {
            self.parse_assignment_expression_or_higher()
        }
    }

    /// Section 13.4 Update Expression
    #[expect(clippy::inline_always)]
    #[inline(always)]
    fn parse_update_expression(&mut self, lhs_start: u32) -> Node {
        let mark = self.flat.mark();
        let kind = self.cur_kind();
        // ++ -- prefix update expressions
        if kind.is_update_operator() {
            let operator = map_update_operator(kind);
            self.bump_any();
            let arg_cp = self.at(Kind::LParen).then(|| self.checkpoint());
            let argument = self.parse_unary_expression_or_higher(lhs_start);
            let _argument = self.cover_simple_assignment_target(argument, arg_cp);
            let mut data = ZERO;
            data.update_expression.operator = crate::convert::update_operator(operator);
            data.update_expression.prefix = true;
            return self.flat_close(mark, Tag::UpdateExpression, self.end_span(lhs_start), data);
        }

        if self.source_type.is_jsx() && self.at(Kind::LAngle) {
            return self.parse_jsx_operand();
        }

        let start = self.cur_start();
        let lhs_cp = self.at(Kind::LParen).then(|| self.checkpoint());
        let lhs = self.parse_lhs_expression_or_higher();
        self.parse_postfix_update_expression(mark, start, lhs, lhs_cp)
    }

    /// Parse a JSX element or fragment operand.
    fn parse_jsx_operand(&mut self) -> Node {
        if self.is_ts {
            return self.parse_jsx_expression();
        }
        let mark = self.flat.mark();
        let start = self.cur_start();
        let pure_comments = self.lexer.trivia_builder.previous_token_pure_comments();
        let element = self.parse_jsx_expression();
        self.parse_primary_expression_rest(mark, start, element, pure_comments, None)
    }

    #[expect(clippy::inline_always)]
    #[inline(always)]
    fn parse_postfix_update_expression(
        &mut self,
        mark: Mark,
        start: u32,
        lhs: Node,
        lhs_cp: Option<ParserCheckpoint<'a>>,
    ) -> Node {
        // ++ -- postfix update expressions
        let post_kind = self.cur_kind();
        if post_kind.is_update_operator() && !self.cur_token().is_on_new_line() {
            let operator = map_update_operator(post_kind);
            // Validate/strip outer parens BEFORE bumping `++`/`--` so a rewind stops at `++`/`--`.
            let _lhs = self.cover_simple_assignment_target(lhs, lhs_cp);
            self.bump_any();
            let mut data = ZERO;
            data.update_expression.operator = crate::convert::update_operator(operator);
            data.update_expression.prefix = false;
            return self.flat_close(mark, Tag::UpdateExpression, self.end_span(start), data);
        }
        lhs
    }

    /// Section 13.5 Unary Expression
    #[expect(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn parse_unary_expression_or_higher(&mut self, lhs_start: u32) -> Node {
        match self.cur_kind() {
            kind if kind.is_unary_operator() => self.parse_unary_expression(),
            Kind::LAngle if !self.source_type.is_jsx() => {
                if self.is_ts {
                    self.parse_ts_type_assertion_with_pure_comments()
                } else {
                    self.parse_jsx_in_non_jsx_error()
                }
            }
            Kind::Await => self.parse_await_expression(lhs_start),
            _ => self.parse_update_expression(lhs_start),
        }
    }

    fn parse_jsx_in_non_jsx_error(&mut self) -> Node {
        self.fatal_error_node(diagnostics::jsx_in_non_jsx(self.cur_token().span()))
    }

    fn parse_unary_expression(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let operator = map_unary_operator(self.cur_kind());
        self.bump_any();
        let _argument = self.parse_unary_expression_or_higher(self.cur_start());
        let mut data = ZERO;
        data.unary_expression.operator = crate::convert::unary_operator(operator);
        self.flat_close(mark, Tag::UnaryExpression, self.end_span(start), data)
    }

    #[expect(clippy::inline_always)]
    #[inline(always)]
    pub(crate) fn parse_binary_expression_or_higher(&mut self, lhs_precedence: Precedence) -> Node {
        let mark = self.flat.mark();
        let lhs_start = self.cur_start();

        let kind = self.cur_kind();
        let lhs_parenthesized = kind == Kind::LParen;
        let lhs = if kind == Kind::Ident {
            let pure_comments = self.lexer.trivia_builder.previous_token_pure_comments();
            let primary = self.parse_plain_identifier_expression();
            self.parse_primary_expression_rest(mark, lhs_start, primary, pure_comments, None)
        } else if self.ctx.has_in() && kind == Kind::PrivateIdentifier {
            self.parse_private_in_expression(mark, lhs_start, lhs_precedence)
        } else if kind.is_unary_operator()
            || kind.is_update_operator()
            || matches!(kind, Kind::Await | Kind::LAngle)
        {
            self.parse_unary_expression_or_higher(lhs_start)
        } else {
            let lhs_cp = lhs_parenthesized.then(|| self.checkpoint());
            let pure_comments = self.lexer.trivia_builder.previous_token_pure_comments();
            let primary = self.parse_primary_expression();
            self.parse_primary_expression_rest(mark, lhs_start, primary, pure_comments, lhs_cp)
        };

        let next_kind = self.cur_kind();
        let Some(next_precedence) = kind_to_precedence(next_kind) else {
            return lhs;
        };
        if next_precedence <= lhs_precedence && !matches!(next_kind, Kind::Star2 | Kind::RAngle) {
            return lhs;
        }
        self.parse_binary_expression_rest(mark, lhs_start, lhs, lhs_parenthesized, lhs_precedence)
    }

    #[expect(clippy::inline_always)]
    #[inline(always)]
    fn parse_primary_expression_rest(
        &mut self,
        mark: Mark,
        start: u32,
        primary: Node,
        pure_comments: Option<(u32, NonZeroU32)>,
        lhs_cp: Option<ParserCheckpoint<'a>>,
    ) -> Node {
        let has_lhs_rest = match self.cur_kind() {
            Kind::Dot
            | Kind::LBrack
            | Kind::LParen
            | Kind::QuestionDot
            | Kind::NoSubstitutionTemplate
            | Kind::TemplateHead => true,
            Kind::Bang | Kind::LAngle | Kind::ShiftLeft => self.is_ts,
            _ => false,
        };
        let lhs = if has_lhs_rest {
            self.parse_lhs_expression_rest(mark, start, primary)
        } else {
            primary
        };
        if let Some(comments) = pure_comments {
            self.apply_pure_comments_to_call(comments, lhs, primary);
        }
        self.parse_postfix_update_expression(mark, start, lhs, lhs_cp)
    }

    /// Section 13.6 - 13.13 Binary Expression
    fn parse_binary_expression_rest(
        &mut self,
        mark: Mark,
        lhs_start: u32,
        mut lhs: Node,
        lhs_parenthesized: bool,
        min_precedence: Precedence,
    ) -> Node {
        let mut last_operand_precedence: Option<Precedence> = None;
        loop {
            let kind = self.re_lex_right_angle();

            let Some(left_precedence) = kind_to_precedence(kind) else { break };

            let stop = if kind == Kind::Star2 {
                left_precedence < min_precedence
            } else {
                left_precedence <= min_precedence
            };

            if stop {
                break;
            }

            if kind == Kind::In && !self.ctx.has_in() {
                break;
            }

            if matches!(kind, Kind::In | Kind::Instanceof)
                && self.cur_token().escaped()
                && self.cur_token().is_on_new_line()
            {
                break;
            }

            if matches!(kind, Kind::As | Kind::Satisfies) {
                if self.cur_token().is_on_new_line() {
                    break;
                }
                self.bump_any();
                let _type_annotation = self.parse_ts_type();
                let span = self.end_span(lhs_start);
                lhs = if kind == Kind::As {
                    if !self.is_ts {
                        self.error(diagnostics::as_in_ts(span));
                    }
                    self.flat_close(mark, Tag::TsAsExpression, span, ZERO)
                } else {
                    if !self.is_ts {
                        self.error(diagnostics::satisfies_in_ts(span));
                    }
                    self.flat_close(mark, Tag::TsSatisfiesExpression, span, ZERO)
                };
                if let Some(last_precedence) = last_operand_precedence {
                    let next_kind = self.re_lex_right_angle();
                    if let Some(next_precedence) = kind_to_precedence(next_kind)
                        && (next_precedence > last_precedence
                            || (next_kind == Kind::Star2 && next_precedence == last_precedence))
                    {
                        break;
                    }
                }
                continue;
            }

            self.bump_any(); // bump operator
            let rhs_start = self.cur_start();
            let rhs = self.parse_binary_expression_or_higher(left_precedence);

            lhs = if kind.is_logical_operator() {
                let span = self.end_span(lhs_start);
                let op = map_logical_operator(kind);
                if op == LogicalOperator::Coalesce {
                    let is_unparenthesized_logical = |p: &Self, node: Node, start: u32| {
                        p.flat.tag(node) == Tag::LogicalExpression
                            && p.flat.start(node) == start
                            && matches!(
                                unsafe { p.flat.data(node).logical_expression.operator },
                                crate::types::LogicalOperator::And
                                    | crate::types::LogicalOperator::Or
                            )
                    };
                    if is_unparenthesized_logical(self, lhs, lhs_start)
                        || is_unparenthesized_logical(self, rhs, rhs_start)
                    {
                        self.error(diagnostics::mixed_coalesce(span));
                    }
                }
                let mut data = ZERO;
                data.logical_expression.operator = crate::convert::logical_operator(op);
                self.flat_close(mark, Tag::LogicalExpression, span, data)
            } else {
                debug_assert!(kind.is_binary_operator());
                let span = self.end_span(lhs_start);
                let op = map_binary_operator(kind);
                if op == BinaryOperator::Exponential && !lhs_parenthesized {
                    let mut operand = lhs;
                    while matches!(
                        self.flat.tag(operand),
                        Tag::TsAsExpression | Tag::TsSatisfiesExpression
                    ) {
                        let Some(first) = self.flat_first_child(operand) else { break };
                        operand = first;
                    }
                    let diagnostic = match self.flat.tag(operand) {
                        Tag::AwaitExpression => Some(
                            diagnostics::unary_exponentiation_left_operand(
                                "await",
                                self.flat.span(operand),
                            ),
                        ),
                        Tag::UnaryExpression => {
                            let unary_op = unsafe { self.flat.data(operand).unary_expression.operator };
                            Some(diagnostics::unary_exponentiation_left_operand(
                                crate::convert::unary_operator_as_str(unary_op),
                                self.flat.span(operand),
                            ))
                        }
                        Tag::TsTypeAssertion => Some(
                            diagnostics::type_assertion_exponentiation_left_operand(
                                self.flat.span(operand),
                            ),
                        ),
                        _ => None,
                    };
                    if let Some(diagnostic) = diagnostic {
                        self.error(diagnostic);
                    }
                }
                let mut data = ZERO;
                data.binary_expression.operator = crate::convert::binary_operator(op);
                self.flat_close(mark, Tag::BinaryExpression, span, data)
            };
            last_operand_precedence = Some(left_precedence);
        }

        lhs
    }

    /// Section 13.14 Conditional Expression
    #[expect(clippy::inline_always)]
    #[inline(always)]
    fn parse_conditional_expression_rest(
        &mut self,
        mark: Mark,
        lhs_start: u32,
        _lhs: Node,
        allow_return_type_in_arrow_function: bool,
    ) -> Node {
        let question_span = self.token.span();
        self.advance(Kind::Question);
        self.parse_conditional_expression_after_question(
            mark,
            lhs_start,
            question_span,
            allow_return_type_in_arrow_function,
        )
    }

    /// Parse the rest of a `ConditionalExpression` whose `?` has been consumed.
    #[expect(clippy::inline_always)]
    #[inline(always)]
    pub(super) fn parse_conditional_expression_after_question(
        &mut self,
        mark: Mark,
        lhs_start: u32,
        question_span: Span,
        allow_return_type_in_arrow_function: bool,
    ) -> Node {
        let _consequent = self.context_add(Context::In, |p| {
            p.parse_assignment_expression_or_higher_impl(
                /* allow_return_type_in_arrow_function */ false,
            )
        });
        self.expect_conditional_alternative(question_span);
        let _alternate =
            self.parse_assignment_expression_or_higher_impl(allow_return_type_in_arrow_function);
        self.flat_close(mark, Tag::ConditionalExpression, self.end_span(lhs_start), ZERO)
    }

    /// `AssignmentExpression`[In, Yield, Await] :
    pub(crate) fn parse_assignment_expression_or_higher(&mut self) -> Node {
        self.parse_assignment_expression_or_higher_impl(
            /* allow_return_type_in_arrow_function */ true,
        )
    }

    pub(crate) fn parse_assignment_expression_or_higher_impl(
        &mut self,
        allow_return_type_in_arrow_function: bool,
    ) -> Node {
        let cover_element_head = std::mem::replace(&mut self.state.in_cover_element_head, false);
        let no_side_effects_comments =
            self.lexer.trivia_builder.previous_token_no_side_effects_comments();
        let mark = self.flat.mark();
        let start = self.cur_start();
        let kind = self.cur_kind();
        let lhs_parenthesized = kind == Kind::LParen;
        let lhs_checkpoint = matches!(kind, Kind::LParen | Kind::LBrack | Kind::LCurly)
            .then(|| self.checkpoint());
        let lhs = if matches!(kind, Kind::Ident | Kind::This) || kind.is_literal() {
            let pure_comments = self.lexer.trivia_builder.previous_token_pure_comments();
            let primary = match kind {
                Kind::Ident => {
                    let ident = self.parse_plain_identifier_expression();
                    if self.at(Kind::Arrow) {
                        let arrow_expr = self.parse_simple_arrow_function_from_emitted_ident(
                            mark,
                            start,
                            ident,
                            allow_return_type_in_arrow_function,
                        );
                        if let Some(comments) = no_side_effects_comments {
                            self.apply_no_side_effects_comments_to_function(comments, arrow_expr);
                        }
                        return arrow_expr;
                    }
                    ident
                }
                Kind::This => self.parse_this_expression(),
                _ => self.parse_literal_expression(),
            };
            // The leaf is complete when the next token is an expression delimiter.
            if matches!(
                self.cur_kind(),
                Kind::Comma
                    | Kind::RParen
                    | Kind::RBrack
                    | Kind::RCurly
                    | Kind::Semicolon
                    | Kind::Colon
            ) {
                return primary;
            }
            let lhs = self.parse_primary_expression_rest(mark, start, primary, pure_comments, None);
            if kind_to_precedence(self.cur_kind()).is_none() {
                lhs
            } else {
                self.parse_binary_expression_rest(mark, start, lhs, false, Precedence::Comma)
            }
        } else {
            // [+Yield] YieldExpression
            if self.is_yield_expression() {
                return self.parse_yield_expression();
            }
            'parse_lhs: {
                let arrow_expr = match kind {
                    Kind::LParen => {
                        let pure_comments =
                            self.lexer.trivia_builder.previous_token_pure_comments();
                        let no_inline = self.leading_no_inline_comment();
                        let opening = self.cur_token();
                        let (expression, is_arrow) = self
                            .parse_parenthesized_expression_or_arrow_function(
                                allow_return_type_in_arrow_function,
                                no_side_effects_comments,
                            );
                        if !is_arrow {
                            if !self.options.preserve_parens {
                                self.record_stripped_parens(opening, expression);
                            }
                            if let Some(index) = no_inline {
                                self.retarget_no_inline_comment(index, expression);
                            }
                            break 'parse_lhs self.parse_cover_expression_rest(
                                mark,
                                start,
                                expression,
                                pure_comments,
                                /* lhs_parenthesized */ true,
                                lhs_checkpoint,
                            );
                        }
                        Some(expression)
                    }
                    Kind::Async => {
                        let pure_comments =
                            self.lexer.trivia_builder.previous_token_pure_comments();
                        match self.try_parse_async_arrow_function_or_call(
                            allow_return_type_in_arrow_function,
                        ) {
                            Some((expression, /* is_arrow */ false)) => {
                                break 'parse_lhs self.parse_cover_expression_rest(
                                    mark,
                                    start,
                                    expression,
                                    pure_comments,
                                    /* lhs_parenthesized */ false,
                                    None,
                                );
                            }
                            Some((expression, _)) => Some(expression),
                            None => None,
                        }
                    }
                    // `<div />`, `<T,>(x) => {}`
                    Kind::LAngle if self.source_type.is_jsx() => {
                        let (expression, is_arrow) = if self.is_ts {
                            self.parse_jsx_expression_or_generic_arrow_function(
                                allow_return_type_in_arrow_function,
                            )
                        } else {
                            (self.parse_jsx_operand(), false)
                        };
                        if !is_arrow {
                            break 'parse_lhs if kind_to_precedence(self.cur_kind()).is_none() {
                                expression
                            } else {
                                self.parse_binary_expression_rest(
                                    mark,
                                    start,
                                    expression,
                                    /* lhs_parenthesized */ false,
                                    Precedence::Comma,
                                )
                            };
                        }
                        Some(expression)
                    }
                    Kind::LAngle => self.try_parse_generic_arrow_function_expression(
                        allow_return_type_in_arrow_function,
                    ),
                    _ => None,
                };
                if let Some(arrow_expr) = arrow_expr {
                    if let Some(comments) = no_side_effects_comments {
                        self.apply_no_side_effects_comments_to_function(comments, arrow_expr);
                    }
                    return arrow_expr;
                }
                self.parse_binary_expression_or_higher(Precedence::Comma)
            }
        };
        let lhs_parenthesized_span = lhs_parenthesized.then(|| self.end_span(start));
        let kind = self.cur_kind();

        // `x => {}` (contextual keyword identifier like `yield => {}`, `async => {}`, `of => {}`)
        if kind == Kind::Arrow && self.flat.tag(lhs) == Tag::IdentifierReference {
            let arrow_expr = self.parse_simple_arrow_function_from_emitted_ident(
                mark,
                start,
                lhs,
                allow_return_type_in_arrow_function,
            );
            if let Some(comments) = no_side_effects_comments {
                self.apply_no_side_effects_comments_to_function(comments, arrow_expr);
            }
            return arrow_expr;
        }

        if kind.is_assignment_operator() {
            return self.parse_assignment_expression_recursive(
                mark,
                start,
                lhs,
                lhs_checkpoint,
                lhs_parenthesized_span,
                allow_return_type_in_arrow_function,
                cover_element_head,
            );
        }

        let expr = if self.at(Kind::Question) {
            // Leave the optional parameter marker for the cover list, but
            // continue to parse an actual conditional expression as usual.
            if cover_element_head
                && self.is_ts
                && matches!(self.flat.tag(lhs), Tag::ObjectExpression | Tag::ArrayExpression)
                && matches!(
                    self.lexer.peek_token().kind(),
                    Kind::Colon | Kind::Comma | Kind::RParen | Kind::Eq
                )
            {
                return lhs;
            }
            self.parse_conditional_expression_rest(
                mark,
                start,
                lhs,
                allow_return_type_in_arrow_function,
            )
        } else {
            lhs
        };

        if let Some(comments) = no_side_effects_comments {
            self.apply_no_side_effects_comments_to_function(comments, expr);
        }

        expr
    }

    #[inline(never)]
    fn parse_cover_expression_rest(
        &mut self,
        mark: Mark,
        start: u32,
        primary: Node,
        pure_comments: Option<(u32, NonZeroU32)>,
        lhs_parenthesized: bool,
        lhs_cp: Option<ParserCheckpoint<'a>>,
    ) -> Node {
        let lhs = self.parse_primary_expression_rest(mark, start, primary, pure_comments, lhs_cp);
        if kind_to_precedence(self.cur_kind()).is_none() {
            lhs
        } else {
            self.parse_binary_expression_rest(mark, start, lhs, lhs_parenthesized, Precedence::Comma)
        }
    }

    #[cold]
    #[inline(never)]
    fn apply_pure_comments_to_call(
        &mut self,
        comments: (u32, NonZeroU32),
        expr: Node,
        primary: Node,
    ) {
        if let Some(node) = self.set_pure_on_call_or_new_expr(expr, primary) {
            self.lexer.trivia_builder.mark_pure_comments_applied(comments);
            self.attach_annotation_comments(comments.0, comments.1.get(), node);
        }
    }

    #[cold]
    #[inline(never)]
    fn apply_no_side_effects_comments_to_function(
        &mut self,
        comments: (u32, NonZeroU32),
        expr: Node,
    ) {
        if let Some(node) = self.set_pure_on_function_expr(expr) {
            self.lexer.trivia_builder.mark_no_side_effects_comments_applied(comments);
            self.attach_annotation_comments(comments.0, comments.1.get(), node);
        }
    }

    /// Mark the call or `new` that a pure annotation before `expr` refers to.
    fn set_pure_on_call_or_new_expr(&mut self, node: Node, primary: Node) -> Option<Node> {
        let mut node = node;
        let mut in_primary = false;
        loop {
            in_primary |= node == primary;
            match self.flat.tag(node) {
                Tag::CallExpression => {
                    let mut data = self.flat.data(node);
                    data.call_expression.pure = true;
                    self.flat.patch_data(node, data);
                    return Some(node);
                }
                Tag::NewExpression => {
                    let mut data = self.flat.data(node);
                    data.new_expression.pure = true;
                    self.flat.patch_data(node, data);
                    return Some(node);
                }
                Tag::StaticMemberExpression
                | Tag::ComputedMemberExpression
                | Tag::PrivateFieldExpression
                    if !in_primary =>
                {
                    node = self.flat_first_child(node)?;
                }
                Tag::ChainExpression => {
                    if self.flat.subtree_size(node) <= 1 {
                        return None;
                    }
                    let child = Node(node.0 - 1);
                    match self.flat.tag(child) {
                        Tag::CallExpression => {
                            let mut data = self.flat.data(child);
                            data.call_expression.pure = true;
                            self.flat.patch_data(child, data);
                            return Some(child);
                        }
                        Tag::StaticMemberExpression
                        | Tag::ComputedMemberExpression
                        | Tag::PrivateFieldExpression
                            if !in_primary =>
                        {
                            node = self.flat_first_child(child)?;
                        }
                        Tag::TsNonNullExpression => {
                            if self.flat.subtree_size(child) <= 1 {
                                return None;
                            }
                            node = Node(child.0 - 1);
                        }
                        _ => return None,
                    }
                }
                Tag::ParenthesizedExpression
                | Tag::TsAsExpression
                | Tag::TsSatisfiesExpression
                | Tag::TsInstantiationExpression
                | Tag::TsNonNullExpression => {
                    node = self.flat_first_child(node)?;
                }
                Tag::TsTypeAssertion => {
                    if self.flat.subtree_size(node) <= 1 {
                        return None;
                    }
                    node = Node(node.0 - 1);
                }
                _ => return None,
            }
        }
    }

    pub(crate) fn set_pure_on_function_expr(&mut self, node: Node) -> Option<Node> {
        match self.flat.tag(node) {
            Tag::Function => {
                let mut data = self.flat.data(node);
                // SAFETY: `node` has tag `Tag::Function`.
                unsafe { data.function.flags.set_pure(true) };
                self.flat.patch_data(node, data);
                Some(node)
            }
            Tag::ArrowFunctionExpression => {
                let mut data = self.flat.data(node);
                // SAFETY: `node` has tag `Tag::ArrowFunctionExpression`.
                unsafe { data.arrow_function_expression.flags.set_pure(true) };
                self.flat.patch_data(node, data);
                Some(node)
            }
            _ => None,
        }
    }

    fn parse_assignment_expression_recursive(
        &mut self,
        mark: Mark,
        start: u32,
        lhs: Node,
        lhs_checkpoint: Option<ParserCheckpoint<'a>>,
        left_parenthesized_span: Option<Span>,
        allow_return_type_in_arrow_function: bool,
        cover_element_head: bool,
    ) -> Node {
        let operator = map_assignment_operator(self.cur_kind());
        self.check_ts_assignment_target(lhs, start);
        let is_destructuring_literal =
            matches!(self.flat.tag(lhs), Tag::ObjectExpression | Tag::ArrayExpression);
        if let Some(span) = left_parenthesized_span
            && is_destructuring_literal
        {
            // `({}) = x;`, `([]) = x;` (with `preserve_parens: false`)
            return self.fatal_error_node(diagnostics::invalid_assignment(span));
        }
        // Cover conversion rewinds and reparses the literal, discarding diagnostics.
        // Save its span before the rewind and report the compound operator afterwards.
        let compound_pattern = (operator != AssignmentOperator::Assign && is_destructuring_literal)
            .then(|| self.flat.span(lhs));
        let defer_cover_errors = cover_element_head
            && is_destructuring_literal
            && operator == AssignmentOperator::Assign
            && self.fatal_error.is_none();
        let errs_before_cover = self.errors.len();
        let left = self.cover_assignment_target(lhs, lhs_checkpoint);
        if let Some(span) = compound_pattern {
            self.error(diagnostics::assignment_is_not_simple(span));
        }
        if left_parenthesized_span.is_some() && self.lexer.trivia_builder.unassigned_comments != 0 {
            self.attach_parenthesized_target_comments(start, left);
        }
        if defer_cover_errors {
            if let Some(fatal) = &self.fatal_error
                && let Some(cp) = lhs_checkpoint
            {
                // `({ m() {} } = x)` could still be an arrow head. Restore the
                // literal so the binding check can report the whole method.
                let error = fatal.error.clone();
                self.clear_cover_state_from(start);
                self.rewind(cp);
                if self.at(Kind::LCurly) {
                    self.parse_object_expression();
                } else {
                    self.parse_array_expression();
                }
                self.state.deferred_cover_errors.push(CoverError::Fatal(error));
            } else if self.errors.len() > errs_before_cover {
                self.state.deferred_cover_errors.extend(
                    self.errors.drain(errs_before_cover..).map(CoverError::Recoverable),
                );
            }
        }
        self.bump_any();
        let _right =
            self.parse_assignment_expression_or_higher_impl(allow_return_type_in_arrow_function);
        let mut data = ZERO;
        data.assignment_expression.operator = crate::convert::assignment_operator(operator);
        self.flat_close(mark, Tag::AssignmentExpression, self.end_span(start), data)
    }

    /// Assignment to a TypeScript assertion requires parentheses.
    pub(super) fn check_ts_assignment_target(&mut self, lhs: Node, start: u32) {
        if matches!(
            self.flat.tag(lhs),
            Tag::TsAsExpression | Tag::TsSatisfiesExpression | Tag::TsTypeAssertion
        ) && self.flat.start(lhs) == start
        {
            self.error(diagnostics::invalid_assignment(self.flat.span(lhs)));
        }
    }

    /// Section 13.16 Sequence Expression
    fn parse_sequence_expression(&mut self, mark: Mark, start: u32) -> Node {
        while self.eat(Kind::Comma) {
            let _expr = self.parse_assignment_expression_or_higher();
        }
        self.flat_close(mark, Tag::SequenceExpression, self.end_span(start), ZERO)
    }

    fn is_unambiguous_await(&mut self) -> bool {
        let token = self.lexer.peek_token();

        if token.is_on_new_line() {
            return false;
        }

        let kind = token.kind();

        if kind == Kind::Of {
            return false;
        }

        if kind == Kind::Using && self.is_using_statement() {
            return false;
        }

        if kind == Kind::Tilde || (kind == Kind::Bang && !self.is_ts) {
            return true;
        }

        kind.is_after_await_or_yield()
    }

    /// `AwaitExpression`[Yield] :
    ///     await `UnaryExpression`[?Yield, +Await]
    fn parse_await_expression(&mut self, lhs_start: u32) -> Node {
        if self.ctx.has_await() {
            let mark = self.flat.mark();
            let start = self.cur_start();
            let await_token = self.cur_token();
            self.bump_any(); // consume `await`
            if matches!(
                self.cur_kind(),
                Kind::RParen | Kind::RBrack | Kind::RCurly | Kind::Comma | Kind::Colon | Kind::Eq
            ) && self.state.cover_depth > 0
            {
                return self.parse_await_as_identifier(await_token);
            }
            let _argument = self.parse_unary_expression_or_higher(self.cur_start());
            return self.flat_close(mark, Tag::AwaitExpression, self.end_span(start), ZERO);
        }

        self.state.mentions_await = true;

        if self.is_unambiguous_await() {
            let mark = self.flat.mark();
            let start = self.cur_start();

            if self.ctx.has_top_level() {
                self.module_record_builder.set_module_syntax();
                self.error_on_script(diagnostics::await_expression(self.cur_token().span()));
            } else {
                self.error(diagnostics::await_expression(self.cur_token().span()));
            }

            self.bump_any(); // consume `await`
            self.ctx = self.ctx.and_await(true);
            let _argument = self.parse_unary_expression_or_higher(self.cur_start());
            self.ctx = self.ctx.and_await(false);
            return self.flat_close(mark, Tag::AwaitExpression, self.end_span(start), ZERO);
        }

        self.parse_update_expression(lhs_start)
    }

    #[cold]
    #[inline(never)]
    fn parse_await_as_identifier(&mut self, await_token: Token) -> Node {
        let span = await_token.span();
        self.error(diagnostics::identifier_async("await", span));
        let name = if await_token.escaped() {
            self.lexer.get_string(await_token)
        } else {
            self.token_source(&await_token)
        };
        self.flat_push_text(Tag::IdentifierReference, span, name, 0)
    }

    fn parse_decorated_expression(&mut self) -> Node {
        let decorators_mark = self.flat.mark();
        let start = self.cur_start();
        let _decorators_count = self.parse_decorators();
        let modifiers = self.parse_modifiers(false, false);
        if self.at(Kind::Class) {
            self.parse_class_expression(start, &modifiers, decorators_mark)
        } else {
            self.unexpected_node()
        }
    }

    pub(crate) fn parse_decorators(&mut self) -> usize {
        let mut count = 0;
        while self.at(Kind::At) {
            let _decorator = self.parse_decorator();
            count += 1;
        }
        count
    }

    /// `Decorator`[Yield, Await]:
    ///   @ `DecoratorMemberExpression`[?Yield, ?Await]
    ///   @ `DecoratorParenthesizedExpression`[?Yield, ?Await]
    ///   @ `DecoratorCallExpression`[?Yield, ?Await]
    pub(crate) fn parse_decorator(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump @
        let expr_start = self.cur_start();
        let is_parenthesized = self.at(Kind::LParen);
        let expr = self.context_add(Context::Decorator, Self::parse_lhs_expression_or_higher);
        if !self.is_ts && !self.has_fatal_error() {
            self.check_decorator_expression(expr, expr_start, is_parenthesized);
        }
        self.flat_close(mark, Tag::Decorator, self.end_span(start), ZERO)
    }

    fn check_decorator_expression(&mut self, expr: Node, expr_start: u32, is_parenthesized: bool) {
        if self.flat.tag(expr) == Tag::ChainExpression {
            return;
        }
        let error = if is_parenthesized {
            let is_parenthesized_head = |p: &Self, node: Node| {
                p.flat.tag(node) == Tag::ParenthesizedExpression
                    || p.flat.start(node) != expr_start
            };
            if is_parenthesized_head(self, expr) {
                return;
            }
            if self.flat.tag(expr) == Tag::CallExpression
                && let Some(callee) = self.flat_first_child(expr)
                && is_parenthesized_head(self, callee)
            {
                diagnostics::decorator_arguments_outside_parentheses(self.flat.span(expr))
            } else {
                diagnostics::decorator_expression_not_parenthesized(self.flat.span(expr))
            }
        } else {
            let is_valid = if self.flat.tag(expr) == Tag::CallExpression {
                self.flat_first_child(expr)
                    .is_some_and(|callee| self.is_decorator_member_expression(callee))
            } else {
                self.is_decorator_member_expression(expr)
            };
            if is_valid {
                return;
            }
            diagnostics::decorator_expression_not_parenthesized(self.flat.span(expr))
        };
        self.error(error);
    }

    fn is_yield_expression(&mut self) -> bool {
        if self.at(Kind::Yield) {
            if self.ctx.has_yield() {
                return true;
            }
            let token = self.lexer.peek_token();
            let kind = token.kind();
            return !token.is_on_new_line()
                && kind.is_after_await_or_yield()
                && (kind != Kind::Of || self.ctx.has_in());
        }
        false
    }
}
