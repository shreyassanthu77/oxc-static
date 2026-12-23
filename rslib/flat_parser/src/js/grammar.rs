//! Assignment target validation and direct destructuring assignment target parsing
//! via checkpoint + rewind (replacing AST-rewriting `CoverGrammar`).

use oxc_span::Span;
use oxc_syntax::{operator::AssignmentOperator, precedence::Precedence};

use super::operator::map_assignment_operator;
use crate::{
    Context, Node, ParserConfig as Config, ParserImpl, Tag, ZERO, cursor::ParserCheckpoint,
    diagnostics, lexer::Kind, modifiers::ModifierKinds,
};

impl<'a, C: Config> ParserImpl<'a, C> {
    /// Remove any transient `cover_initialized_name` and `trailing_commas` entries
    /// recorded at or after `start` before rewinding to a checkpoint at `start`.
    #[inline]
    pub(super) fn clear_cover_state_from(&mut self, start: u32) {
        if !self.state.cover_initialized_name.is_empty() {
            self.state.cover_initialized_name.retain(|&s, _| s < start);
        }
        if !self.state.trailing_commas.is_empty() {
            self.state.trailing_commas.retain(|&s, _| s < start);
        }
    }

    /// The span to report if `node` is in `ParserState::parenthesized_targets`.
    fn parenthesized_target_error_span(&self, node: Node) -> Option<Span> {
        let targets = &self.state.parenthesized_targets;
        if targets.is_empty() {
            return None;
        }
        let start = self.flat.start(node);
        let index = targets.binary_search_by_key(&start, |&(start, _)| start).ok()?;
        Some(targets[index].1)
    }

    /// Convert/validate an already-parsed expression `lhs` as an `AssignmentTarget`.
    ///
    /// For destructuring targets (`[...]`, `{...}`), rewinds to `lhs_checkpoint` and
    /// parses directly into `Tag::ArrayAssignmentTarget` / `Tag::ObjectAssignmentTarget`.
    /// For simple targets (`x`, `a.b`, `(a.b)`, `a as T`, `a!`, `a satisfies T`),
    /// validates the emitted node (and strips outer `ParenthesizedExpression`s if any).
    pub(crate) fn cover_assignment_target(
        &mut self,
        lhs: Node,
        lhs_checkpoint: Option<ParserCheckpoint<'a>>,
    ) -> Node {
        if self.fatal_error.is_some() {
            return lhs;
        }
        match self.flat.tag(lhs) {
            Tag::ArrayExpression => {
                if let Some(cp) = lhs_checkpoint {
                    let start = cp.token().start();
                    self.clear_cover_state_from(start);
                    self.rewind(cp);
                    let mut parens = 0u32;
                    while self.eat(Kind::LParen) {
                        parens += 1;
                    }
                    let target = self.parse_array_assignment_target();
                    for _ in 0..parens {
                        self.expect(Kind::RParen);
                    }
                    target
                } else {
                    self.fatal_error_node(diagnostics::invalid_assignment(self.flat.span(lhs)))
                }
            }
            Tag::ObjectExpression => {
                if let Some(cp) = lhs_checkpoint {
                    let start = cp.token().start();
                    self.clear_cover_state_from(start);
                    self.rewind(cp);
                    let mut parens = 0u32;
                    while self.eat(Kind::LParen) {
                        parens += 1;
                    }
                    let target = self.parse_object_assignment_target();
                    for _ in 0..parens {
                        self.expect(Kind::RParen);
                    }
                    target
                } else {
                    self.fatal_error_node(diagnostics::invalid_assignment(self.flat.span(lhs)))
                }
            }
            _ => self.cover_simple_assignment_target(lhs, lhs_checkpoint),
        }
    }

    /// Validate an already-parsed expression `lhs` as a `SimpleAssignmentTarget`.
    ///
    /// If `lhs` is wrapped in outer `Tag::ParenthesizedExpression` nodes, rewinds to
    /// `lhs_checkpoint` and re-parses the inner expression without those outer wrappers,
    /// matching Oxc's AST where `SimpleAssignmentTarget` does not wrap in `ParenthesizedExpression`.
    pub(crate) fn cover_simple_assignment_target(
        &mut self,
        lhs: Node,
        lhs_checkpoint: Option<ParserCheckpoint<'a>>,
    ) -> Node {
        if self.fatal_error.is_some() {
            return lhs;
        }
        if self.flat.tag(lhs) == Tag::ParenthesizedExpression {
            let outer_span = self.flat.span(lhs);
            let mut parens = 0u32;
            let mut cur = lhs;
            while self.flat.tag(cur) == Tag::ParenthesizedExpression {
                parens += 1;
                if self.flat.subtree_size(cur) <= 1 {
                    return self.fatal_error_node(diagnostics::invalid_assignment(outer_span));
                }
                cur = Node(cur.0 - 1);
            }
            if matches!(self.flat.tag(cur), Tag::ObjectExpression | Tag::ArrayExpression) {
                return self.fatal_error_node(diagnostics::invalid_assignment(outer_span));
            }
            if !self.validate_simple_assignment_target(cur) {
                return cur;
            }
            if let Some(cp) = lhs_checkpoint {
                let start = cp.token().start();
                self.clear_cover_state_from(start);
                self.rewind(cp);
                for _ in 0..parens {
                    self.bump_any(); // `(`
                }
                let inner = self.context(Context::In, Context::Decorator, |p| {
                    p.parse_binary_expression_or_higher(Precedence::Comma)
                });
                for _ in 0..parens {
                    self.expect(Kind::RParen);
                }
                return inner;
            }
            return cur;
        }

        self.validate_simple_assignment_target(lhs);
        lhs
    }

    /// Validate that an unparenthesized `node` is a valid `SimpleAssignmentTarget`.
    /// Records a fatal error and returns `false` if invalid.
    fn validate_simple_assignment_target(&mut self, node: Node) -> bool {
        match self.flat.tag(node) {
            Tag::IdentifierReference
            | Tag::StaticMemberExpression
            | Tag::ComputedMemberExpression
            | Tag::PrivateFieldExpression => true,
            Tag::TsAsExpression
            | Tag::TsSatisfiesExpression
            | Tag::TsNonNullExpression
            | Tag::TsTypeAssertion => {
                let inner = self.get_inner_expression(node);
                if matches!(
                    self.flat.tag(inner),
                    Tag::IdentifierReference
                        | Tag::StaticMemberExpression
                        | Tag::ComputedMemberExpression
                        | Tag::PrivateFieldExpression
                ) {
                    true
                } else {
                    self.set_fatal_error(diagnostics::invalid_assignment(self.flat.span(node)));
                    false
                }
            }
            Tag::TsInstantiationExpression => {
                self.set_fatal_error(diagnostics::invalid_lhs_assignment(self.flat.span(node)));
                false
            }
            _ => {
                self.set_fatal_error(diagnostics::invalid_assignment(self.flat.span(node)));
                false
            }
        }
    }

    /// Parse `[a, b = 1, , ...c]` directly into `Tag::ArrayAssignmentTarget`.
    pub(crate) fn parse_array_assignment_target(&mut self) -> Node {
        debug_assert!(self.at(Kind::LBrack));
        let mark = self.flat.mark();
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.advance(Kind::LBrack);

        let mut has_rest = false;
        let mut rest_span: Option<Span> = None;
        let mut hole_offset = start;
        let mut trailing_comma_after_rest: Option<Span> = None;

        self.context_add(Context::In, |p| {
            let mut first = true;
            while !p.at(Kind::RBrack) && !p.has_fatal_error() {
                if first {
                    first = false;
                } else {
                    let comma_span = p.cur_token().span();
                    if !p.at(Kind::Comma) {
                        p.set_fatal_error(diagnostics::expect_closing_or_separator(
                            Kind::RBrack,
                            Kind::Comma,
                            p.cur_kind(),
                            comma_span,
                            opening_span,
                        ));
                        break;
                    }
                    p.bump_any(); // `,`
                    if p.at(Kind::RBrack) {
                        if rest_span.is_some() {
                            trailing_comma_after_rest = Some(comma_span);
                        }
                        break;
                    }
                    if matches!(p.cur_kind(), Kind::Eof | Kind::Undetermined) {
                        break;
                    }
                }

                if let Some(span) = rest_span {
                    p.set_fatal_error(diagnostics::spread_last_element(span));
                    break;
                }

                match p.cur_kind() {
                    Kind::Comma => {
                        p.flat_hole(hole_offset);
                    }
                    Kind::Dot3 => {
                        let rest = p.parse_assignment_target_rest(/* allow_destructuring */ true);
                        rest_span = Some(p.flat.span(rest));
                        has_rest = true;
                    }
                    _ => {
                        let elem = p.parse_assignment_target_maybe_default();
                        hole_offset = p.flat.end(elem);
                    }
                }
            }
        });

        if let Some(span) = trailing_comma_after_rest {
            self.error(diagnostics::rest_element_trailing_comma(span));
        }

        self.expect(Kind::RBrack);
        let mut data = ZERO;
        data.array_assignment_target.has_rest = has_rest;
        self.flat_close(mark, Tag::ArrayAssignmentTarget, self.end_span(start), data)
    }

    /// Parse `{ a, b = 1, c: d = 2, [k]: v, ...rest }` directly into `Tag::ObjectAssignmentTarget`.
    pub(crate) fn parse_object_assignment_target(&mut self) -> Node {
        debug_assert!(self.at(Kind::LCurly));
        let mark = self.flat.mark();
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.advance(Kind::LCurly);

        let mut has_rest = false;
        let mut rest_span: Option<Span> = None;
        let mut trailing_comma_after_rest: Option<Span> = None;

        self.context_add(Context::In, |p| {
            let mut first = true;
            while !p.at(Kind::RCurly) && !p.has_fatal_error() {
                if first {
                    first = false;
                } else {
                    let comma_span = p.cur_token().span();
                    if !p.at(Kind::Comma) {
                        p.set_fatal_error(diagnostics::expect_closing_or_separator(
                            Kind::RCurly,
                            Kind::Comma,
                            p.cur_kind(),
                            comma_span,
                            opening_span,
                        ));
                        break;
                    }
                    p.bump_any(); // `,`
                    if p.at(Kind::RCurly) {
                        if rest_span.is_some() {
                            trailing_comma_after_rest = Some(comma_span);
                        }
                        break;
                    }
                    if matches!(p.cur_kind(), Kind::Eof | Kind::Undetermined) {
                        break;
                    }
                }

                if let Some(span) = rest_span {
                    p.set_fatal_error(diagnostics::spread_last_element(span));
                    break;
                }

                if p.at(Kind::Dot3) {
                    let rest = p.parse_assignment_target_rest(/* allow_destructuring */ false);
                    rest_span = Some(p.flat.span(rest));
                    has_rest = true;
                } else {
                    let _prop = p.parse_assignment_target_property();
                }
            }
        });

        if let Some(span) = trailing_comma_after_rest {
            self.error(diagnostics::rest_element_trailing_comma(span));
        }

        self.expect(Kind::RCurly);
        let mut data = ZERO;
        data.object_assignment_target.has_rest = has_rest;
        self.flat_close(mark, Tag::ObjectAssignmentTarget, self.end_span(start), data)
    }

    fn parse_assignment_target_property(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let modifiers = self.parse_modifiers(
            /* permit_const_as_modifier */ false,
            /* stop_on_start_of_class_static_block */ false,
        );
        self.verify_modifiers(
            &modifiers,
            ModifierKinds::none(),
            true,
            diagnostics::modifier_cannot_be_used_here,
        );
        let kind = self.cur_kind();

        // Match object literal shorthand during cover reparsing. Reserved
        // await/yield still get their identifier diagnostic instead of a fatal `:`.
        let is_ident_ref = kind.is_identifier_reference(self.ctx.has_yield(), self.ctx.has_await())
            || (matches!(kind, Kind::Await | Kind::Yield) && self.state.cover_depth > 0);
        if is_ident_ref {
            let next = self.lexer.peek_token().kind();
            if matches!(next, Kind::Comma | Kind::RCurly | Kind::Eq) {
                let _binding = if kind == Kind::Ident {
                    self.parse_plain_identifier_expression()
                } else {
                    self.parse_identifier_reference()
                };
                let has_init = if self.eat(Kind::Eq) {
                    let _init = self.parse_assignment_expression_or_higher();
                    true
                } else {
                    false
                };
                let mut data = ZERO;
                data.assignment_target_property_identifier.has_init = has_init;
                return self.flat_close(
                    mark,
                    Tag::AssignmentTargetPropertyIdentifier,
                    self.end_span(start),
                    data,
                );
            }
        }

        let (_key, _computed) = self.parse_property_name();
        if matches!(self.cur_kind(), Kind::LParen | Kind::LAngle) {
            return self.fatal_error_node(diagnostics::invalid_assignment(self.cur_token().span()));
        }
        self.expect(Kind::Colon);
        let _binding = self.parse_assignment_target_maybe_default();
        self.flat_close(mark, Tag::AssignmentTargetPropertyProperty, self.end_span(start), ZERO)
    }

    fn parse_assignment_target_maybe_default(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let kind = self.cur_kind();
        let lhs_cp = matches!(kind, Kind::LParen | Kind::LBrack | Kind::LCurly)
            .then(|| self.checkpoint());
        let lhs = self.parse_binary_expression_or_higher(Precedence::Comma);
        if let Some(span) = self.parenthesized_target_error_span(lhs) {
            return self.fatal_error_node(diagnostics::invalid_assignment(span));
        }
        let target = self.cover_assignment_target(lhs, lhs_cp);
        if self.cur_kind().is_assignment_operator() {
            // The rewind erased the diagnostic from the original assignment.
            self.check_ts_assignment_target(target, start);
            let op = map_assignment_operator(self.cur_kind());
            self.bump_any(); // `=` (or invalid compound operator)
            let _init = self.parse_assignment_expression_or_higher();
            let span = self.end_span(start);
            if op != AssignmentOperator::Assign {
                self.error(diagnostics::invalid_assignment_target_default_value_operator(span));
            }
            return self.flat_close(mark, Tag::AssignmentTargetWithDefault, span, ZERO);
        }
        target
    }

    fn parse_assignment_target_rest(&mut self, allow_destructuring: bool) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // `...`
        let arg_kind = self.cur_kind();
        let arg_cp = matches!(arg_kind, Kind::LParen | Kind::LBrack | Kind::LCurly)
            .then(|| self.checkpoint());
        let argument = self.parse_assignment_expression_or_higher();
        if let Some(span) = self.parenthesized_target_error_span(argument) {
            return self.fatal_error_node(diagnostics::invalid_assignment(span));
        }
        if self.fatal_error.is_none() {
            let inner = self.get_inner_expression(argument);
            let valid = match self.flat.tag(inner) {
                Tag::IdentifierReference
                | Tag::StaticMemberExpression
                | Tag::ComputedMemberExpression
                | Tag::PrivateFieldExpression => true,
                Tag::ArrayExpression | Tag::ObjectExpression => allow_destructuring,
                _ => false,
            };
            let invalid_rest_span = (!valid).then(|| self.flat.span(argument));
            let errs_before = self.errors.len();
            let _target = self.cover_assignment_target(argument, arg_cp);
            if let Some(rest_span) = invalid_rest_span {
                let pos = errs_before.min(self.errors.len());
                self.errors.insert(pos, diagnostics::invalid_rest_assignment_target(rest_span));
                if let Some(fatal) = &mut self.fatal_error {
                    fatal.errors_len += 1;
                }
            }
        }
        self.flat_close(mark, Tag::AssignmentTargetRest, self.end_span(start), ZERO)
    }
}
