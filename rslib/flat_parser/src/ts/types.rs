use oxc_ast::ast::{
    FormalParameterKind, TSMappedTypeModifierOperator, TSMethodSignatureKind,
    TSTypeOperatorOperator,
};
use oxc_span::{SPAN, Span};

use crate::{
    Context, ParserConfig as Config, ParserImpl, diagnostics,
    flat_builder::{self, Mark, Node, ZERO},
    lexer::{Kind, Token},
    modifiers::{ModifierKind, ModifierKinds, Modifiers},
    types::{self, Tag},
};

use super::{
    super::js::{FunctionKind, kind_to_precedence},
    statement::CallOrConstructorSignature,
    type_arguments::{TYPE_ARGUMENT_LOOKAHEAD_DEPTH, TypeArgumentFailure},
};

impl<'a, C: Config> ParserImpl<'a, C> {
    pub(crate) fn parse_ts_type(&mut self) -> Node {
        if self.ctx.intersects(Context::Await | Context::Yield) {
            return self.context_remove(Context::Await | Context::Yield, Self::parse_ts_type);
        }
        if self.at(Kind::Ident) {
            let mark = self.flat.mark();
            let start = self.cur_start();
            let ident = self.parse_identifier_leaf(Tag::IdentifierReference);
            return self.parse_ts_type_from_identifier(mark, start, ident);
        }
        if self.is_start_of_function_type_or_constructor_type() {
            return self.parse_function_or_constructor_type();
        }
        let mark = self.flat.mark();
        let start = self.cur_start();
        let ty = self.parse_union_type_or_higher();
        self.parse_conditional_type(mark, start, ty)
    }

    fn parse_conditional_type(&mut self, mark: Mark, start: u32, ty: Node) -> Node {
        if !self.ctx.has_disallow_conditional_types()
            && !self.cur_token().is_on_new_line()
            && self.eat(Kind::Extends)
        {
            let _extends_type =
                self.context_add(Context::DisallowConditionalTypes, Self::parse_ts_type);
            let question_span = self.token.span();
            self.expect(Kind::Question);
            let _true_type =
                self.context_remove(Context::DisallowConditionalTypes, Self::parse_ts_type);
            self.expect_conditional_alternative(question_span);
            let _false_type =
                self.context_remove(Context::DisallowConditionalTypes, Self::parse_ts_type);
            return self
                .flat
                .close(mark, Tag::TsConditionalType, self.end_span(start), ZERO)
                .expect("flat buffer fits");
        }
        ty
    }

    fn parse_function_or_constructor_type(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let r#abstract = self.eat(Kind::Abstract);
        let is_constructor_type = self.eat(Kind::New);
        let type_parameters = self.parse_ts_type_parameters();
        let this_param_span = self.context_remove(Context::DisallowConditionalTypes, |p| {
            if is_constructor_type {
                p.parse_formal_parameters_discard_this(
                    FunctionKind::Declaration,
                    FormalParameterKind::Signature,
                )
                .0
            } else {
                p.parse_formal_parameters(
                    FunctionKind::Declaration,
                    FormalParameterKind::Signature,
                )
                .0
                .map(|n| p.flat.span(n))
            }
        });
        {
            let return_type_mark = self.flat.mark();
            let return_type_start = self.cur_start();
            let _return_type = self.parse_return_type(Kind::Arrow);
            self.flat
                .close(
                    return_type_mark,
                    Tag::TsTypeAnnotation,
                    self.end_span(return_type_start),
                    ZERO,
                )
                .expect("flat buffer fits");
        }

        let span = self.end_span(start);
        if is_constructor_type {
            if let Some(this_param_span) = this_param_span {
                // type Foo = new (this: number) => any;
                self.error(diagnostics::ts_constructor_this_parameter(this_param_span));
                self.unassign_comments(this_param_span);
            }
            let mut data = ZERO;
            data.ts_constructor_type.is_abstract = r#abstract;
            self.flat
                .close(mark, Tag::TsConstructorType, span, data)
                .expect("flat buffer fits")
        } else {
            let mut data = ZERO;
            data.ts_function_type.has_type_parameters = type_parameters.is_some();
            self.flat
                .close(mark, Tag::TsFunctionType, span, data)
                .expect("flat buffer fits")
        }
    }

    fn is_start_of_function_type_or_constructor_type(&mut self) -> bool {
        match self.cur_kind() {
            Kind::LAngle | Kind::New => true,
            Kind::Abstract => self.lexer.peek_token().kind() == Kind::New,
            Kind::LParen => {
                // Ordinary parameter names need only token lookahead. Patterns and modifiers
                // still use the parser below, including its error checks.
                let checkpoint = self.lexer.checkpoint();
                let second = self.lexer.next_token().kind();
                let simple = if matches!(second, Kind::RParen | Kind::Dot3) {
                    Some(true)
                } else if (second.is_binding_identifier() && !second.is_modifier_kind())
                    || second == Kind::This
                {
                    let third = self.lexer.next_token().kind();
                    Some(
                        matches!(third, Kind::Colon | Kind::Comma | Kind::Question | Kind::Eq)
                            || (third == Kind::RParen
                                && self.lexer.next_token().kind() == Kind::Arrow),
                    )
                } else {
                    None
                };
                self.lexer.rewind(checkpoint);
                if let Some(is_function) = simple {
                    return is_function;
                }
                let checkpoint = self.checkpoint();
                self.bump_any();

                if self.skip_parameter_start() {
                    // ( xxx :
                    // ( xxx ,
                    // ( xxx ?
                    // ( xxx =
                    if matches!(
                        self.cur_kind(),
                        Kind::Colon | Kind::Comma | Kind::Question | Kind::Eq
                    ) {
                        self.rewind(checkpoint);
                        return true;
                    }
                    // ( xxx ) =>
                    if self.eat(Kind::RParen) && self.at(Kind::Arrow) {
                        self.rewind(checkpoint);
                        return true;
                    }
                }

                self.rewind(checkpoint);
                false
            }
            _ => false,
        }
    }

    fn skip_parameter_start(&mut self) -> bool {
        // Skip modifiers
        if self.cur_kind().is_modifier_kind() {
            self.parse_modifiers(false, false);
        }
        let kind = self.cur_kind();
        if kind.is_binding_identifier() || kind == Kind::This {
            self.bump_any();
            return true;
        }
        if matches!(kind, Kind::LBrack | Kind::LCurly) {
            let errors_count = self.errors_count();
            let _ = self.parse_binding_pattern();
            if !self.has_fatal_error() && errors_count == self.errors_count() {
                return true;
            }
        }
        false
    }

    pub(crate) fn parse_ts_type_parameters(&mut self) -> Option<Node> {
        self.parse_ts_type_parameters_impl(false).0
    }

    pub(crate) fn parse_ts_type_parameters_with_variance(&mut self) -> Option<Node> {
        self.parse_ts_type_parameters_impl(true).0
    }

    /// Parse TypeScript type parameters and return whether there was a trailing comma.
    /// Used for arrow functions to check for TS7060 (JSX-like type parameters in .mts/.cts).
    pub(crate) fn parse_ts_type_parameters_with_trailing_comma(&mut self) -> (Option<Node>, bool) {
        self.parse_ts_type_parameters_impl(false)
    }

    #[inline]
    fn parse_ts_type_parameters_impl(&mut self, allow_variance: bool) -> (Option<Node>, bool) {
        if !self.is_ts || !self.at(Kind::LAngle) {
            return (None, false);
        }
        self.parse_ts_type_parameters_worker(allow_variance)
    }

    fn parse_ts_type_parameters_worker(&mut self, allow_variance: bool) -> (Option<Node>, bool) {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.advance(Kind::LAngle);
        let (count, trailing_comma) =
            self.parse_delimited_list(Kind::RAngle, Kind::Comma, opening_span, |p| {
                let _ = p.parse_ts_type_parameter(allow_variance);
            });
        self.expect(Kind::RAngle);
        let span = self.end_span(start);
        if count == 0 {
            self.error(diagnostics::ts_empty_type_parameter_list(span));
        }
        let node = self
            .flat
            .close(mark, Tag::TsTypeParameterDeclaration, span, ZERO)
            .expect("flat buffer fits");
        (Some(node), trailing_comma.is_some())
    }

    pub(crate) fn parse_ts_implements_clause(&mut self) -> usize {
        self.expect(Kind::Implements);
        let _ = self.parse_ts_implement_name();
        let mut count = 1;
        while self.eat(Kind::Comma) {
            let _ = self.parse_ts_implement_name();
            count += 1;
        }
        count
    }

    fn parse_ts_type_parameter(&mut self, allow_variance: bool) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();

        let modifiers = self.parse_modifiers(true, false);
        let allowed_modifiers = if allow_variance {
            ModifierKinds::new([ModifierKind::In, ModifierKind::Out, ModifierKind::Const])
        } else {
            ModifierKinds::new([ModifierKind::Const])
        };
        self.verify_modifiers(
            &modifiers,
            allowed_modifiers,
            false,
            |modifier, allowed| match modifier.kind {
                ModifierKind::In | ModifierKind::Out => {
                    diagnostics::can_only_appear_on_a_type_parameter_of_a_class_interface_or_type_alias(
                        modifier.kind,
                        modifier.span(),
                    )
                }
                _ => diagnostics::cannot_appear_on_a_type_parameter(modifier, allowed),
            },
        );

        let _name = self.parse_ts_type_binding_identifier("Type parameter");
        let constraint = self.parse_ts_type_constraint();
        let default = self.parse_ts_default_type();

        let mut data = ZERO;
        data.ts_type_parameter.flags = types::TypeParameterFlags::new()
            .with_is_const(modifiers.contains(ModifierKind::Const))
            .with_is_in(modifiers.contains(ModifierKind::In))
            .with_is_out(modifiers.contains(ModifierKind::Out))
            .with_has_constraint(constraint.is_some())
            .with_has_default(default.is_some());
        self.flat
            .close(mark, Tag::TsTypeParameter, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_intersection_type_or_higher(&mut self) -> Node {
        self.parse_union_type_or_intersection_type(Kind::Amp, Self::parse_type_operator_or_higher)
    }

    fn parse_union_type_or_higher(&mut self) -> Node {
        self.parse_union_type_or_intersection_type(
            Kind::Pipe,
            Self::parse_intersection_type_or_higher,
        )
    }

    fn parse_union_type_or_intersection_type<F>(
        &mut self,
        kind: Kind,
        parse_constituent_type: F,
    ) -> Node
    where
        F: Fn(&mut Self) -> Node,
    {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let has_leading_operator = self.eat(kind);
        let ty = parse_constituent_type(self);
        if !self.at(kind) && !has_leading_operator {
            return ty;
        }
        self.parse_union_type_or_intersection_type_rest(mark, start, kind, parse_constituent_type)
    }

    fn parse_union_type_or_intersection_type_rest<F>(
        &mut self,
        mark: Mark,
        start: u32,
        kind: Kind,
        parse_constituent_type: F,
    ) -> Node
    where
        F: Fn(&mut Self) -> Node,
    {
        while self.eat(kind) {
            let _ = parse_constituent_type(self);
        }
        let span = self.end_span(start);
        let tag = match kind {
            Kind::Pipe => Tag::TsUnionType,
            Kind::Amp => Tag::TsIntersectionType,
            _ => unreachable!(),
        };
        self.flat.close(mark, tag, span, ZERO).expect("flat buffer fits")
    }

    fn parse_type_operator_or_higher(&mut self) -> Node {
        let token = self.cur_token();
        let kind = token.kind();
        if !matches!(kind, Kind::KeyOf | Kind::Unique | Kind::Readonly | Kind::Infer)
            // Escaped keywords are valid identifiers in qualified type names.
            || (token.escaped() && self.lexer.peek_token().kind() == Kind::Dot)
        {
            return self.context_remove(
                Context::DisallowConditionalTypes,
                Self::parse_postfix_type_or_higher,
            );
        }
        let mark = self.flat.mark();
        let span = token.span();
        self.bump_any();
        if self.at(Kind::Dot) {
            return self.context_remove(Context::DisallowConditionalTypes, |p| {
                let name = p
                    .flat
                    .push_text(Tag::IdentifierReference, span, p.token_source(&token), 0)
                    .expect("flat buffer fits");
                let _name = p.parse_ts_qualified_type_name(mark, span.start, name);
                let ty = p.parse_type_reference_with_name(mark, span.start);
                p.parse_postfix_type_rest(mark, span.start, ty)
            });
        }
        match kind {
            Kind::KeyOf => self.parse_type_operator(mark, span, TSTypeOperatorOperator::Keyof),
            Kind::Unique => self.parse_type_operator(mark, span, TSTypeOperatorOperator::Unique),
            Kind::Readonly => {
                self.parse_type_operator(mark, span, TSTypeOperatorOperator::Readonly)
            }
            Kind::Infer => self.parse_infer_type(mark, span.start),
            _ => unreachable!(),
        }
    }

    fn parse_type_operator(
        &mut self,
        mark: Mark,
        operator_span: Span,
        operator: TSTypeOperatorOperator,
    ) -> Node {
        let ty = self.parse_type_operator_or_higher();
        if operator == TSTypeOperatorOperator::Readonly
            && !matches!(self.flat.tag(ty), Tag::TsArrayType | Tag::TsTupleType)
        {
            self.error(diagnostics::readonly_in_array_or_tuple_type(operator_span));
        }
        let mut data = ZERO;
        data.ts_type_operator.operator = crate::convert::ts_type_operator_operator(operator);
        self.flat
            .close(mark, Tag::TsTypeOperator, self.end_span(operator_span.start), data)
            .expect("flat buffer fits")
    }

    fn parse_infer_type(&mut self, mark: Mark, start: u32) -> Node {
        let _type_parameter = self.parse_type_parameter_of_infer_type();
        self.flat
            .close(mark, Tag::TsInferType, self.end_span(start), ZERO)
            .expect("flat buffer fits")
    }

    fn parse_type_parameter_of_infer_type(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let _name = self.parse_ts_type_binding_identifier("Type parameter");
        let constraint = self.parse_constraint_of_infer_type();
        let span = self.end_span(start);

        let mut data = ZERO;
        data.ts_type_parameter.flags =
            types::TypeParameterFlags::new().with_has_constraint(constraint.is_some());
        self.flat.close(mark, Tag::TsTypeParameter, span, data).expect("flat buffer fits")
    }

    /// Parse the `extends U` constraint of an `infer T extends U` type.
    ///
    /// Returns `None` when:
    ///
    ///   * the current token is not `extends`, or
    ///   * we're in a conditional-type-allowed context and the constraint
    ///     we'd have parsed is followed by `?`, meaning `extends` actually
    ///     belongs to an enclosing conditional (`infer T extends U ? A : B`).
    ///     In this case the parsed constraint is rewound.
    fn parse_constraint_of_infer_type(&mut self) -> Option<Node> {
        if !self.at(Kind::Extends) {
            return None;
        }
        // When conditional types are already disallowed by the enclosing context — the normal case,
        // since `infer` lives in a conditional's `extends` clause which is parsed with
        // `DisallowConditionalTypes` — a trailing `?` cannot reinterpret `extends` as a conditional.
        // The constraint is then unambiguous, so parse it without a checkpoint/rewind.
        if self.ctx.has_disallow_conditional_types() {
            self.bump_any();
            return Some(self.parse_ts_type());
        }
        let checkpoint = self.checkpoint();
        self.bump_any();
        let constraint = self.context_add(Context::DisallowConditionalTypes, Self::parse_ts_type);
        if self.at(Kind::Question) {
            self.rewind(checkpoint);
            None
        } else {
            Some(constraint)
        }
    }

    fn parse_postfix_type_or_higher(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let ty = self.parse_non_array_type();
        self.parse_postfix_type_rest(mark, start, ty)
    }

    fn parse_postfix_type_rest(&mut self, mark: Mark, start: u32, mut ty: Node) -> Node {
        while !self.cur_token().is_on_new_line() {
            match self.cur_kind() {
                Kind::Bang => {
                    self.bump_any();
                    let mut data = ZERO;
                    data.js_doc_non_nullable_type.postfix = true;
                    ty = self
                        .flat
                        .close(mark, Tag::JsDocNonNullableType, self.end_span(start), data)
                        .expect("flat buffer fits");
                }
                Kind::Question => {
                    // If next token is start of a type we have a conditional type
                    if self.lookahead(|p| {
                        p.bump_any();
                        p.is_start_of_type()
                    }) {
                        return ty;
                    }
                    self.bump_any();
                    let mut data = ZERO;
                    data.js_doc_nullable_type.postfix = true;
                    ty = self
                        .flat
                        .close(mark, Tag::JsDocNullableType, self.end_span(start), data)
                        .expect("flat buffer fits");
                }
                Kind::LBrack => {
                    self.bump_any();
                    if self.eat(Kind::RBrack) {
                        ty = self
                            .flat
                            .close(mark, Tag::TsArrayType, self.end_span(start), ZERO)
                            .expect("flat buffer fits");
                    } else if self.is_start_of_type() {
                        let _index_type = self.parse_ts_type();
                        self.expect(Kind::RBrack);
                        ty = self
                            .flat
                            .close(mark, Tag::TsIndexedAccessType, self.end_span(start), ZERO)
                            .expect("flat buffer fits");
                    } else {
                        self.expect(Kind::RBrack);
                        ty = self
                            .flat
                            .close(mark, Tag::TsArrayType, self.end_span(start), ZERO)
                            .expect("flat buffer fits");
                    }
                }
                _ => return ty,
            }
        }
        ty
    }

    fn parse_non_array_type(&mut self) -> Node {
        match self.cur_kind() {
            Kind::Any
            | Kind::Unknown
            | Kind::String
            | Kind::Number
            | Kind::BigInt
            | Kind::Symbol
            | Kind::Boolean
            | Kind::Undefined
            | Kind::Never
            | Kind::Object => self.parse_keyword_type(),
            // Parse `null` as `TSNullKeyword` instead of null literal to align with typescript eslint.
            // Unlike the keywords above, it cannot begin a qualified name: `null.x`.
            Kind::Null => {
                let span = self.cur_token().span();
                self.bump_any();
                self.flat.leaf(Tag::TsNullKeyword, span, ZERO).expect("flat buffer fits")
            }
            Kind::Question => self.parse_js_doc_unknown_or_nullable_type(),
            Kind::Bang => self.parse_js_doc_non_nullable_type(),
            Kind::Str | Kind::True | Kind::False => self.parse_literal_type(),
            kind if kind.is_number() => self.parse_literal_type(),
            Kind::NoSubstitutionTemplate => {
                let mark = self.flat.mark();
                let start = self.cur_start();
                let _literal = self.parse_template_literal(false);
                self.flat
                    .close(mark, Tag::TsLiteralType, self.end_span(start), ZERO)
                    .expect("flat buffer fits")
            }
            Kind::Minus => {
                let outer_mark = self.flat.mark();
                let minus_start = self.cur_start();
                if self.eat_if_next(|next| next.kind().is_number()) {
                    self.parse_literal_type_negative(outer_mark, minus_start)
                } else {
                    self.parse_type_reference()
                }
            }
            Kind::Void => {
                let start = self.cur_start();
                self.bump_any();
                self.flat
                    .leaf(Tag::TsVoidKeyword, self.end_span(start), ZERO)
                    .expect("flat buffer fits")
            }
            Kind::This => {
                let mark = self.flat.mark();
                let start = self.cur_start();
                self.bump_any(); // bump `this`
                let this_type = self
                    .flat
                    .leaf(Tag::TsThisType, self.end_span(start), ZERO)
                    .expect("flat buffer fits");
                if self.at(Kind::Is) && !self.cur_token().is_on_new_line() {
                    self.parse_this_type_predicate(mark, start)
                } else {
                    this_type
                }
            }
            Kind::Typeof => self.parse_type_query(),
            Kind::LCurly => {
                let opening_span = self.cur_token().span();
                self.bump_any();
                if self.is_start_of_mapped_type() {
                    self.parse_mapped_type(opening_span.start)
                } else {
                    self.parse_type_literal(opening_span)
                }
            }
            Kind::LBrack => self.parse_tuple_type(),
            Kind::LParen => self.parse_parenthesized_type(),
            Kind::Import => self.parse_ts_import_type(),
            Kind::Asserts => {
                let asserts_start = self.cur_start();
                if self
                    .eat_if_next(|next| next.kind().is_identifier_name() && !next.is_on_new_line())
                {
                    self.parse_asserts_type_predicate(asserts_start)
                } else {
                    self.parse_type_reference()
                }
            }
            Kind::TemplateHead => self.parse_template_type(),
            _ => self.parse_type_reference(),
        }
    }

    fn parse_keyword_type(&mut self) -> Node {
        let token = self.cur_token();
        // Escaped keywords are allowed as the first part of a qualified type name,
        // but not as keyword types. Keep lookahead only for this uncommon case.
        if token.escaped() && self.lexer.peek_token().kind() == Kind::Dot {
            return self.parse_type_reference();
        }
        self.bump_any();
        self.parse_keyword_type_after_token(token)
    }

    #[inline]
    fn parse_keyword_type_after_token(&mut self, token: Token) -> Node {
        let span = token.span();
        // A keyword and a qualified name both consume the first token, so decide
        // between them afterwards instead of lexing the following token twice.
        if self.at(Kind::Dot) {
            let mark = self.flat.mark();
            let name = self
                .flat
                .push_text(Tag::IdentifierReference, span, self.token_source(&token), 0)
                .expect("flat buffer fits");
            let _name = self.parse_ts_qualified_type_name(mark, span.start, name);
            return self.parse_type_reference_with_name(mark, span.start);
        }
        let tag = match token.kind() {
            Kind::Any => Tag::TsAnyKeyword,
            Kind::BigInt => Tag::TsBigIntKeyword,
            Kind::Boolean => Tag::TsBooleanKeyword,
            Kind::Never => Tag::TsNeverKeyword,
            Kind::Number => Tag::TsNumberKeyword,
            Kind::Object => Tag::TsObjectKeyword,
            Kind::String => Tag::TsStringKeyword,
            Kind::Symbol => Tag::TsSymbolKeyword,
            Kind::Undefined => Tag::TsUndefinedKeyword,
            Kind::Unknown => Tag::TsUnknownKeyword,
            _ => unreachable!(),
        };
        self.flat.leaf(tag, span, ZERO).expect("flat buffer fits")
    }

    fn is_start_of_type(&mut self) -> bool {
        match self.cur_kind() {
            kind if kind.is_number() => true,
            Kind::Any
            | Kind::Unknown
            | Kind::String
            | Kind::Number
            | Kind::BigInt
            | Kind::Boolean
            | Kind::Readonly
            | Kind::Symbol
            | Kind::Unique
            | Kind::Void
            | Kind::Undefined
            | Kind::Null
            | Kind::This
            | Kind::Typeof
            | Kind::Never
            | Kind::LCurly
            | Kind::LBrack
            | Kind::LAngle
            | Kind::Pipe
            | Kind::Amp
            | Kind::New
            | Kind::Str
            | Kind::True
            | Kind::False
            | Kind::Object
            | Kind::Star
            | Kind::Question
            | Kind::Bang
            | Kind::Dot3
            | Kind::Infer
            | Kind::Import
            | Kind::Asserts
            | Kind::NoSubstitutionTemplate
            | Kind::TemplateHead
            | Kind::Await
            | Kind::Yield
            | Kind::Function => true,
            Kind::Minus => self.lexer.peek_token().kind().is_number(),
            Kind::LParen => self.lookahead(Self::is_start_of_parenthesized_or_function_type),
            kind => kind.is_identifier(),
        }
    }

    fn is_start_of_mapped_type(&mut self) -> bool {
        match self.cur_kind() {
            Kind::Plus | Kind::Minus => self.lexer.peek_token().kind() == Kind::Readonly,
            Kind::Readonly => {
                let checkpoint = self.lexer.checkpoint();
                let is_mapped = self.lexer.next_token().kind() == Kind::LBrack
                    && self.lexer.next_token().kind().is_binding_identifier()
                    && self.lexer.next_token().kind() == Kind::In;
                self.lexer.rewind(checkpoint);
                is_mapped
            }
            Kind::LBrack => {
                let checkpoint = self.lexer.checkpoint();
                let is_mapped = self.lexer.next_token().kind().is_binding_identifier()
                    && self.lexer.next_token().kind() == Kind::In;
                self.lexer.rewind(checkpoint);
                is_mapped
            }
            _ => false,
        }
    }

    fn is_start_of_parenthesized_or_function_type(&mut self) -> bool {
        self.bump_any();
        let kind = self.cur_kind();
        kind == Kind::RParen
            || kind.is_binding_identifier_or_private_identifier_or_pattern()
            || kind.is_modifier_kind()
            || kind == Kind::At
            || self.is_start_of_type()
    }

    fn parse_mapped_type(&mut self, start: u32) -> Node {
        let mark = self.flat.mark();
        let mut readonly = None;
        if self.eat(Kind::Readonly) {
            readonly = Some(TSMappedTypeModifierOperator::True);
        } else if self.eat(Kind::Plus) && self.eat(Kind::Readonly) {
            readonly = Some(TSMappedTypeModifierOperator::Plus);
        } else if self.eat(Kind::Minus) && self.eat(Kind::Readonly) {
            readonly = Some(TSMappedTypeModifierOperator::Minus);
        }

        self.expect(Kind::LBrack);
        if !self.cur_kind().is_identifier_name() {
            return self.ts_unexpected();
        }
        let _key = self.parse_binding_identifier();
        self.expect(Kind::In);
        let _constraint = self.parse_ts_type();

        let has_name_type = if self.eat(Kind::As) {
            let _ = self.parse_ts_type();
            true
        } else {
            false
        };
        self.expect(Kind::RBrack);

        let optional = match self.cur_kind() {
            Kind::Question => {
                self.bump_any();
                Some(TSMappedTypeModifierOperator::True)
            }
            Kind::Minus => {
                self.bump_any();
                self.expect(Kind::Question);
                Some(TSMappedTypeModifierOperator::Minus)
            }
            Kind::Plus => {
                self.bump_any();
                self.expect(Kind::Question);
                Some(TSMappedTypeModifierOperator::Plus)
            }
            _ => None,
        };

        let has_type_annotation = if self.eat(Kind::Colon) {
            let _ = self.parse_ts_type();
            true
        } else {
            false
        };
        self.bump(Kind::Semicolon);
        self.expect(Kind::RCurly);

        let mut data = ZERO;
        data.ts_mapped_type.readonly = flat_builder::encode_mapped_modifier(readonly);
        data.ts_mapped_type.optional = flat_builder::encode_mapped_modifier(optional);
        data.ts_mapped_type.has_name_type = has_name_type;
        data.ts_mapped_type.has_type_annotation = has_type_annotation;
        self.flat
            .close(mark, Tag::TsMappedType, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_type_literal(&mut self, opening_span: Span) -> Node {
        let mark = self.flat.mark();
        while !self.at(Kind::RCurly) && !self.has_fatal_error() {
            let _ = self.parse_ts_type_signature();
        }
        self.expect_closing(Kind::RCurly, opening_span);
        self.flat
            .close(mark, Tag::TsTypeLiteral, self.end_span(opening_span.start), ZERO)
            .expect("flat buffer fits")
    }

    fn parse_type_query(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `typeof`
        let has_type_arguments = if self.at(Kind::Import) {
            let _ = self.parse_ts_import_type();
            false
        } else {
            let _ = self.parse_ts_type_name();
            if self.cur_token().is_on_new_line() {
                false
            } else {
                self.try_parse_type_arguments().is_some()
            }
        };
        let mut data = ZERO;
        data.ts_type_query.has_type_arguments = has_type_arguments;
        self.flat
            .close(mark, Tag::TsTypeQuery, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_this_type_predicate(&mut self, mark: Mark, start: u32) -> Node {
        self.bump_any(); // bump `is`
        let ty_mark = self.flat.mark();
        let ty = self.parse_ts_type();
        self.flat
            .close(ty_mark, Tag::TsTypeAnnotation, self.flat.span(ty), ZERO)
            .expect("flat buffer fits");
        let mut data = ZERO;
        data.ts_type_predicate.asserts = false;
        self.flat
            .close(mark, Tag::TsTypePredicate, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_this_type_node(&mut self) -> Node {
        let start = self.cur_start();
        self.bump_any(); // bump `this`
        self.flat.leaf(Tag::TsThisType, self.end_span(start), ZERO).expect("flat buffer fits")
    }

    fn parse_ts_type_constraint(&mut self) -> Option<Node> {
        if !self.at(Kind::Extends) {
            return None;
        }
        self.bump_any();
        Some(self.parse_ts_type())
    }

    fn parse_ts_default_type(&mut self) -> Option<Node> {
        if !self.at(Kind::Eq) {
            return None;
        }
        self.bump_any();
        Some(self.parse_ts_type())
    }

    fn parse_template_type(&mut self) -> Node {
        debug_assert!(self.at(Kind::TemplateHead));
        let mark = self.flat.mark();
        let start = self.cur_start();
        let _ = self.parse_template_element(false);
        let _ = self.parse_ts_type();
        self.re_lex_template_substitution_tail();
        while self.fatal_error.is_none() {
            match self.cur_kind() {
                Kind::TemplateTail => {
                    let _ = self.parse_template_element(false);
                    break;
                }
                Kind::TemplateMiddle => {
                    let _ = self.parse_template_element(false);
                }
                Kind::Eof => {
                    self.expect(Kind::TemplateTail);
                    break;
                }
                _ => {
                    let _ = self.parse_ts_type();
                    self.re_lex_template_substitution_tail();
                }
            }
        }

        self.flat
            .close(mark, Tag::TsTemplateLiteralType, self.end_span(start), ZERO)
            .expect("flat buffer fits")
    }

    fn type_predicate_identifier(&mut self, kind: Kind, ident: Node) {
        if !kind.is_binding_identifier() {
            self.error(diagnostics::identifier_reserved_word(
                self.flat.span(ident),
                kind.to_str(),
            ));
        }
    }

    fn parse_asserts_type_predicate(&mut self, asserts_start: u32) -> Node {
        let mark = self.flat.mark();
        let kind = self.cur_kind();
        if kind == Kind::This {
            let _ = self.parse_this_type_node();
        } else {
            let ident = self.parse_known_identifier_name();
            self.type_predicate_identifier(kind, ident);
        }
        if self.eat(Kind::Is) {
            let type_mark = self.flat.mark();
            let type_start = self.cur_start();
            let _ty = self.parse_ts_type();
            self.flat
                .close(type_mark, Tag::TsTypeAnnotation, self.end_span(type_start), ZERO)
                .expect("flat buffer fits");
        }
        let mut data = ZERO;
        data.ts_type_predicate.asserts = true;
        self.flat
            .close(mark, Tag::TsTypePredicate, self.end_span(asserts_start), data)
            .expect("flat buffer fits")
    }

    pub(crate) fn parse_type_reference(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let _type_name = self.parse_ts_type_name();
        self.parse_type_reference_with_name(mark, start)
    }

    fn parse_type_reference_with_name(&mut self, mark: Mark, start: u32) -> Node {
        let type_parameters = self.parse_type_arguments_of_type_reference();
        let mut data = ZERO;
        data.ts_type_reference.has_type_arguments = type_parameters.is_some();
        self.flat
            .close(mark, Tag::TsTypeReference, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_ts_implement_name(&mut self) -> Node {
        let start = self.cur_start();
        let kind = self.cur_kind();
        if !kind.is_identifier_reference(false, false) {
            if matches!(kind, Kind::This | Kind::True | Kind::False | Kind::Null) {
                self.error(diagnostics::class_implements(self.cur_token().span()));
            } else {
                return self.unexpected_node();
            }
        }
        let mark = self.flat.mark();
        let _type_name = self.parse_ts_type_name();
        let type_parameters = self.try_parse_type_arguments();
        let mut data = ZERO;
        data.ts_class_implements.has_type_arguments = type_parameters.is_some();
        self.flat
            .close(mark, Tag::TsClassImplements, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    pub(crate) fn parse_ts_type_name(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let left = if self.at(Kind::This) {
            self.bump_any();
            self.flat.leaf(Tag::ThisExpression, self.end_span(start), ZERO).expect("flat buffer fits")
        } else if self.cur_kind().is_identifier_name() {
            self.parse_identifier_leaf(Tag::IdentifierReference)
        } else {
            return self.unexpected_node();
        };
        if self.at(Kind::Dot) {
            self.parse_ts_qualified_type_name(mark, start, left)
        } else {
            left
        }
    }

    pub(crate) fn parse_ts_qualified_type_name(
        &mut self,
        mark: Mark,
        start: u32,
        mut left_name: Node,
    ) -> Node {
        while self.eat(Kind::Dot) {
            let _right = self.parse_identifier_name();
            left_name = self
                .flat
                .close(mark, Tag::TsQualifiedName, self.end_span(start), ZERO)
                .expect("flat buffer fits");
        }
        left_name
    }

    /// Parse `TypeArguments` if the cursor is at their `<`.
    #[inline] // Most callers are not at `<`. Decide that without a call.
    pub(crate) fn try_parse_type_arguments(&mut self) -> Option<Node> {
        // The tokens which `re_lex_ts_l_angle` accepts.
        if matches!(self.cur_kind(), Kind::LAngle | Kind::ShiftLeft | Kind::ShiftLeftEq) {
            self.try_parse_type_arguments_at_l_angle()
        } else {
            None
        }
    }

    fn try_parse_type_arguments_at_l_angle(&mut self) -> Option<Node> {
        if self.re_lex_ts_l_angle() {
            let mark = self.flat.mark();
            let start = self.cur_start();
            let opening_span = self.cur_token().span();
            debug_assert!(self.at(Kind::LAngle));
            self.advance(Kind::LAngle);
            let (count, trailing_comma) = self.parse_delimited_list(
                Kind::RAngle,
                Kind::Comma,
                opening_span,
                |p| {
                    let _ = p.parse_type_argument();
                },
            );
            self.expect(Kind::RAngle);
            let span = self.end_span(start);
            if count == 0 {
                self.error(diagnostics::ts_empty_type_argument_list(span));
            } else if let Some(comma) = trailing_comma {
                self.error(diagnostics::trailing_comma_not_allowed(Span::sized(comma, 1)));
            }
            if !self.is_ts {
                self.error(diagnostics::type_arguments_in_ts(span));
            }
            return Some(
                self.flat
                    .close(mark, Tag::TsTypeParameterInstantiation, span, ZERO)
                    .expect("flat buffer fits"),
            );
        }
        None
    }

    #[inline]
    fn parse_type_arguments_of_type_reference(&mut self) -> Option<Node> {
        // Type references attach `<...>` only when `<` is on the same line as the name.
        // The contents of the list may span lines. The expression rule below is separate.
        if self.cur_token().is_on_new_line()
            || !matches!(self.cur_kind(), Kind::LAngle | Kind::ShiftLeft | Kind::ShiftLeftEq)
        {
            return None;
        }
        self.parse_type_arguments_of_type_reference_impl()
    }

    fn parse_type_arguments_of_type_reference_impl(&mut self) -> Option<Node> {
        let depth = self.state.type_argument_depth;
        if depth == 0 || self.fatal_error.is_some() {
            // Committed type syntax must keep its normal diagnostics. Also do not cache
            // a failure inherited from an earlier token as a failure of this type list.
            return self.parse_type_arguments_of_type_reference_worker();
        }
        let start = self.cur_start();
        let context = self.ctx;
        if self.state.type_argument_lookahead.as_ref().is_some_and(|lookahead| {
            lookahead.has_failed(start, context, TypeArgumentFailure::Type)
        }) || (depth >= TYPE_ARGUMENT_LOOKAHEAD_DEPTH
            && !self.speculative_type_arguments_can_close())
        {
            // We are still at an opening `<`, so expecting `>` marks this attempt fatal.
            // It belongs to an enclosing speculative expression parse, which rewinds it;
            // returning None alone would allow the enclosing type to appear successful.
            self.expect(Kind::RAngle);
            return None;
        }
        self.state.type_argument_depth = depth + 1;
        let result = self.parse_type_arguments_of_type_reference_worker();
        self.state.type_argument_depth = depth;
        // Recoverable diagnostics (for example an empty list) do not reject speculation.
        if self.fatal_error.is_some() {
            self.record_type_argument_failure(start, context, TypeArgumentFailure::Type, depth);
        }
        result
    }

    #[expect(clippy::inline_always)]
    #[inline(always)] // Avoid an extra call on the ordinary generic-type path.
    fn parse_type_arguments_of_type_reference_worker(&mut self) -> Option<Node> {
        if self.re_lex_ts_l_angle() {
            let mark = self.flat.mark();
            let start = self.cur_start();
            let opening_span = self.cur_token().span();
            debug_assert!(self.at(Kind::LAngle));
            self.advance(Kind::LAngle);
            let (count, trailing_comma) = self.parse_delimited_list(
                Kind::RAngle,
                Kind::Comma,
                opening_span,
                |p| {
                    let _ = p.parse_type_argument();
                },
            );
            self.expect(Kind::RAngle);
            let span = self.end_span(start);
            if count == 0 {
                self.error(diagnostics::ts_empty_type_argument_list(span));
            } else if let Some(comma) = trailing_comma {
                self.error(diagnostics::trailing_comma_not_allowed(Span::sized(comma, 1)));
            }
            return Some(
                self.flat
                    .close(mark, Tag::TsTypeParameterInstantiation, span, ZERO)
                    .expect("flat buffer fits"),
            );
        }
        None
    }

    /// Parse one type in a `TypeArguments` list.
    ///
    /// TypeScript parses a type argument only from a token which can start a type. A type
    /// reference otherwise accepts any identifier name, as in `let a: class`, but `A<class>`
    /// is not a type-argument list.
    fn parse_type_argument(&mut self) -> Node {
        if self.is_reserved_type_argument_start(self.cur_kind()) {
            return self.ts_unexpected();
        }
        self.parse_ts_type()
    }

    /// Whether `kind` is a reserved word which cannot start a type argument here.
    ///
    /// TypeScript checks the first token before it leaves the `await` and `yield` contexts
    /// for the type, so where they are reserved they rule out the list: `g<await>()`.
    fn is_reserved_type_argument_start(&self, kind: Kind) -> bool {
        is_reserved_non_type_start(kind)
            || (kind == Kind::Await && self.ctx.has_await())
            || (kind == Kind::Yield && self.ctx.has_yield())
    }

    /// Speculatively parse a `<T, U>` type-argument list in an expression
    /// position (e.g. `foo<T>(arg)` vs `foo < T`). Returns `None` if a cached failure
    /// rules it out, or rewinds to the checkpoint when a fresh attempt fails.
    pub(crate) fn parse_type_arguments_in_expression(&mut self) -> Option<Node> {
        // A type-argument list can only open with `<`, or `<<` for nested generics like
        // `f<<T>() => U>()`. This mirrors TypeScript's `reScanLessThanToken`, which re-scans only
        // `<`/`<<`.
        if !matches!(self.cur_kind(), Kind::LAngle | Kind::ShiftLeft) {
            return None;
        }
        // Most `<` in expressions are relational operators (`i < items.length`) and most `<<` are
        // shifts (`1 << 2`). The grammar rules those out within a few tokens, so decide from the
        // tokens alone rather than building a type and a diagnostic only to discard both.
        if !self.can_start_type_arguments_in_expression() {
            return None;
        }
        if self.state.type_argument_lookahead.as_ref().is_some_and(|lookahead| {
            // Missing delimiters rule out both contexts. Actual parse failures must also
            // match the grammar flags, and can include the expression-only follow rule.
            lookahead.cannot_close(self.cur_start())
                || lookahead.has_failed(self.cur_start(), self.ctx, TypeArgumentFailure::Expression)
        }) {
            return None;
        }
        let depth = self.state.type_argument_depth;
        if depth >= TYPE_ARGUMENT_LOOKAHEAD_DEPTH && !self.speculative_type_arguments_can_close() {
            return None;
        }
        let start = self.cur_start();
        let context = self.ctx;
        self.state.type_argument_depth = depth + 1;
        let result = self.parse_type_arguments_in_expression_worker();
        self.state.type_argument_depth = depth;
        if result.is_none() {
            self.record_type_argument_failure(
                start,
                context,
                TypeArgumentFailure::Expression,
                depth,
            );
        }
        result
    }

    #[expect(clippy::inline_always)]
    #[inline(always)] // Keep the existing grammar body inside the speculation wrapper.
    fn parse_type_arguments_in_expression_worker(&mut self) -> Option<Node> {
        let checkpoint = self.checkpoint();
        let mark = self.flat.mark();
        let start = self.cur_start();
        if !self.re_lex_ts_l_angle() {
            self.rewind(checkpoint);
            return None;
        }
        let opening_span = self.cur_token().span();
        debug_assert!(self.at(Kind::LAngle));
        self.advance(Kind::LAngle);
        let (count, trailing_comma) = self.parse_delimited_list(
            Kind::RAngle,
            Kind::Comma,
            opening_span,
            |p| {
                let _ = p.parse_type_argument();
            },
        );
        // A contiguous `>=` remains a relational operator: `a < b >= c`. A separated
        // `> =` can end an instantiation before `=`; assignment validity is checked later.
        // Re-lex before consuming `>` so whitespace between these spellings matters.
        if matches!(self.re_lex_right_angle(), Kind::GtEq) {
            self.rewind(checkpoint);
            return None;
        }
        self.re_lex_ts_r_angle();
        self.expect(Kind::RAngle);
        if self.fatal_error.is_some() || !self.can_follow_type_arguments_in_expr() {
            self.rewind(checkpoint);
            return None;
        }
        let span = self.end_span(start);
        if count == 0 {
            self.error(diagnostics::ts_empty_type_argument_list(span));
        } else if let Some(comma) = trailing_comma {
            self.error(diagnostics::trailing_comma_not_allowed(Span::sized(comma, 1)));
        }
        Some(
            self.flat
                .close(mark, Tag::TsTypeParameterInstantiation, span, ZERO)
                .expect("flat buffer fits"),
        )
    }

    /// Whether the tokens after the current `<` or `<<` can begin a `TypeArguments` production.
    ///
    /// ```text
    /// TypeArguments    : `<` TypeArgumentList `>`
    /// TypeArgumentList : Type (`,` Type)*
    /// ```
    ///
    /// Returns `false` only when [`Self::parse_type_arguments_in_expression`] is certain to fail,
    /// so that it need not speculate. Every shape not recognized here is left to that parse.
    /// Only lexer state changes, and it is restored.
    fn can_start_type_arguments_in_expression(&mut self) -> bool {
        let checkpoint = self.lexer.checkpoint();
        let first = self.lexer.next_token().kind();
        let can_start = if self.at(Kind::ShiftLeft) {
            self.can_start_type_parameters_after(first)
        } else {
            self.can_start_type_argument_after(first)
        };
        self.lexer.rewind(checkpoint);
        can_start
    }

    /// Whether a type argument can begin with `first`, the token after `<`.
    ///
    /// A `Type` which begins with a name, a literal or `this` is complete after that primary type
    /// unless the next token continues it, and a complete type argument is followed by `,` or `>`:
    ///
    /// ```text
    /// TypeReference     : TypeName [no LineTerminator here] TypeArguments?
    /// TypeName          : IdentifierReference | TypeName `.` IdentifierName
    /// ArrayType         : PrimaryType [no LineTerminator here] `[` `]`
    /// IndexedAccessType : PrimaryType [no LineTerminator here] `[` Type `]`
    /// IntersectionType  : Type `&` Type
    /// UnionType         : Type `|` Type
    /// ConditionalType   : Type `extends` Type `?` Type `:` Type
    /// TypePredicate     : `this` `is` Type
    /// ```
    ///
    /// plus the JSDoc postfix `!` and `?`, which the type parser accepts in order to report them.
    /// Any other token ends the list early: `a < b;`, `a < b.c)`, `a < 0 &&`, `a < this.b`.
    /// A reserved word which cannot start a type rules out the list at once: `a < class {}`.
    ///
    /// The lexer is positioned after `first`. The checks mirror `parse_non_array_type`,
    /// `parse_postfix_type_rest`, `parse_type_argument` and their callers, and must be kept in
    /// step with them.
    fn can_start_type_argument_after(&mut self, first: Kind) -> bool {
        let is_name = matches!(
            first,
            Kind::Ident
                | Kind::Any
                | Kind::Unknown
                | Kind::String
                | Kind::Number
                | Kind::BigInt
                | Kind::Symbol
                | Kind::Boolean
                | Kind::Undefined
                | Kind::Never
                | Kind::Object
        );
        if !is_name
            && !matches!(first, Kind::Null | Kind::This | Kind::Str | Kind::True | Kind::False)
            && !first.is_number()
        {
            return !self.is_reserved_type_argument_start(first);
        }
        let mut next = self.lexer.next_token().kind();
        while is_name && next == Kind::Dot {
            if !self.lexer.next_token().kind().is_identifier_name() {
                return false;
            }
            next = self.lexer.next_token().kind();
        }
        match next {
            Kind::RAngle
            | Kind::Comma
            | Kind::LAngle
            | Kind::ShiftLeft
            | Kind::ShiftLeftEq
            | Kind::LBrack
            | Kind::Bang
            | Kind::Amp
            | Kind::Pipe
            | Kind::Extends
            | Kind::Is => true,
            // JSDoc `T?` ends the primary type, so what follows it cannot start another type.
            // This tells it apart from a conditional expression: `a < b ? c : d`.
            Kind::Question => {
                matches!(self.lexer.next_token().kind(), Kind::RAngle | Kind::Comma | Kind::Extends)
            }
            _ => false,
        }
    }

    /// Whether a type parameter list can begin with `first`, the token after `<<`.
    ///
    /// The first type argument starts with the second `<`, so it must be a generic function
    /// type, whose type parameter list opens with a `TypeParameter`:
    ///
    /// ```text
    /// TypeParameter : Modifiers? BindingIdentifier (`extends` Type)? (`=` Type)?
    /// ```
    ///
    /// which rules out `1 << 2` at the first token, and `a << b;` at the second.
    ///
    /// The lexer is positioned after `first`. The checks mirror `parse_ts_type_parameter` and
    /// its callers, and must be kept in step with them.
    fn can_start_type_parameters_after(&mut self, first: Kind) -> bool {
        match first {
            Kind::Ident => matches!(
                self.lexer.next_token().kind(),
                Kind::Extends | Kind::Eq | Kind::Comma | Kind::RAngle
            ),
            // An empty list is only a recoverable error: `f<<>() => void>()`.
            Kind::RAngle => true,
            // Keywords may be modifiers (`const T`) or contextual names (`of`).
            kind => kind.is_identifier_name(),
        }
    }

    fn can_follow_type_arguments_in_expr(&mut self) -> bool {
        match self.cur_kind() {
            // Prefer generic calls and tagged templates over relational expressions:
            // `f<T>(x)`, ``f<T>`text` `` and ``f<T>`text${x}` ``.
            Kind::LParen | Kind::NoSubstitutionTemplate | Kind::TemplateHead => true,
            // `<` cannot continue an instantiation here; `>` may belong to a shift.
            // In `a < b > +c` / `a < b > -c`, preserve the unary operand of the comparison.
            // These exclusions take precedence even when there is a line break.
            Kind::LAngle | Kind::RAngle | Kind::Plus | Kind::Minus => false,
            _ => {
                // Instantiations need not be called: `const g = f<T>;` is valid. A line
                // break, another binary operator, or a token that cannot start an operand
                // favors that interpretation. A same-line operand as in `a < b > c`
                // instead leaves `<` and `>` to the relational-expression parser.
                self.cur_token().is_on_new_line()
                    || self.is_binary_operator()
                    || !self.is_start_of_expression()
            }
        }
    }

    fn parse_tuple_type(&mut self) -> Node {
        debug_assert!(self.at(Kind::LBrack));
        let mark = self.flat.mark();
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.advance(Kind::LBrack);

        let mut seen_optional_span: Option<Span> = None;
        let _ = self.parse_delimited_list(Kind::RBrack, Kind::Comma, opening_span, |me| {
            let tuple = me.parse_tuple_element();
            let tag = me.flat.tag(tuple);
            let is_optional_or_rest = match tag {
                Tag::TsOptionalType | Tag::TsRestType => true,
                // SAFETY: `tag` is `TsNamedTupleMember`.
                Tag::TsNamedTupleMember => unsafe { me.flat.data(tuple).ts_named_tuple_member }.optional,
                _ => false,
            };
            if !is_optional_or_rest && let Some(seen_optional_span) = seen_optional_span {
                me.error(diagnostics::required_element_cannot_follow_optional_element(
                    me.flat.span(tuple),
                    seen_optional_span,
                ));
            }

            let is_optional = match tag {
                Tag::TsOptionalType => true,
                // SAFETY: `tag` is `TsNamedTupleMember`.
                Tag::TsNamedTupleMember => unsafe { me.flat.data(tuple).ts_named_tuple_member }.optional,
                _ => false,
            };
            if is_optional {
                seen_optional_span = Some(me.flat.span(tuple));
            }
        });
        self.expect(Kind::RBrack);
        self.flat
            .close(mark, Tag::TsTupleType, self.end_span(start), ZERO)
            .expect("flat buffer fits")
    }

    pub(super) fn parse_tuple_element(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let is_rest_type = self.eat(Kind::Dot3);
        let member_mark = self.flat.mark();

        // A plain identifier begins either a label or a type reference. Consume the
        // shared prefix once and continue with the appropriate grammar.
        let label = if self.at(Kind::Ident) {
            let ident = self.parse_known_identifier_name();
            if self.at(Kind::Colon)
                || (self.at(Kind::Question) && self.lexer.peek_token().kind() == Kind::Colon)
            {
                Some(ident)
            } else {
                self.flat.patch_tag(ident, Tag::IdentifierReference);
                let ty =
                    self.parse_ts_type_from_identifier(member_mark, self.flat.start(ident), ident);
                return if is_rest_type {
                    self.flat
                        .close(mark, Tag::TsRestType, self.end_span(start), ZERO)
                        .expect("flat buffer fits")
                } else {
                    self.convert_type_to_tuple_element(ty)
                };
            }
        } else if self.cur_kind().is_identifier_name()
            && self.is_next_token_colon_or_question_colon()
        {
            Some(self.parse_known_identifier_name())
        } else {
            None
        };

        if let Some(label) = label {
            let member_start = self.flat.start(label);
            let optional = self.eat(Kind::Question);
            self.expect(Kind::Colon);
            let type_start = self.cur_start();
            let rest_after_tuple_member_name = self.eat(Kind::Dot3);
            let ty = self.parse_ts_type();
            let optional_after_tuple_member_name = self.flat.tag(ty) == Tag::JsDocNullableType;
            let _tuple_element = self.convert_type_to_tuple_element(ty);
            let member_span = self.end_span(member_start);
            let mut data = ZERO;
            data.ts_named_tuple_member.optional = optional;
            let named_tuple_member = self
                .flat
                .close(member_mark, Tag::TsNamedTupleMember, member_span, data)
                .expect("flat buffer fits");
            if rest_after_tuple_member_name {
                self.error(diagnostics::rest_after_tuple_member_name(self.end_span(type_start)));
            }
            if optional_after_tuple_member_name {
                self.error(diagnostics::optional_after_tuple_member_name(
                    self.end_span(type_start),
                ));
            }
            if is_rest_type {
                let span = self.end_span(start);
                if optional {
                    self.error(diagnostics::optional_and_rest_tuple_member(span));
                }
                self.flat.close(mark, Tag::TsRestType, span, ZERO).expect("flat buffer fits")
            } else {
                named_tuple_member
            }
        } else {
            let ty = self.parse_ts_type();
            if is_rest_type {
                self.flat
                    .close(mark, Tag::TsRestType, self.end_span(start), ZERO)
                    .expect("flat buffer fits")
            } else {
                self.convert_type_to_tuple_element(ty)
            }
        }
    }

    /// Continue a type after consuming its leading identifier (already emitted at `mark` as `IdentifierReference`).
    #[inline]
    fn parse_ts_type_from_identifier(&mut self, mark: Mark, start: u32, ident: Node) -> Node {
        let ty = self.context_remove(Context::DisallowConditionalTypes, |p| {
            let _name = if p.at(Kind::Dot) {
                p.parse_ts_qualified_type_name(mark, start, ident)
            } else {
                ident
            };
            let ty = p.parse_type_reference_with_name(mark, start);
            p.parse_postfix_type_rest(mark, start, ty)
        });
        self.parse_ts_type_after_postfix(mark, start, ty)
    }

    #[inline]
    fn parse_ts_type_after_postfix(&mut self, mark: Mark, start: u32, ty: Node) -> Node {
        let ty = if self.at(Kind::Amp) {
            self.parse_union_type_or_intersection_type_rest(
                mark,
                start,
                Kind::Amp,
                Self::parse_type_operator_or_higher,
            )
        } else {
            ty
        };
        let ty = if self.at(Kind::Pipe) {
            self.parse_union_type_or_intersection_type_rest(
                mark,
                start,
                Kind::Pipe,
                Self::parse_intersection_type_or_higher,
            )
        } else {
            ty
        };
        self.parse_conditional_type(mark, start, ty)
    }

    fn is_next_token_colon_or_question_colon(&mut self) -> bool {
        let checkpoint = self.lexer.checkpoint();
        let next = self.lexer.next_token().kind();
        let is_colon = next == Kind::Colon
            || (next == Kind::Question && self.lexer.next_token().kind() == Kind::Colon);
        self.lexer.rewind(checkpoint);
        is_colon
    }

    fn convert_type_to_tuple_element(&mut self, ty: Node) -> Node {
        // SAFETY: `tag` is checked to be `JsDocNullableType`.
        if self.flat.tag(ty) == Tag::JsDocNullableType
            && unsafe { self.flat.data(ty).js_doc_nullable_type }.postfix
        {
            let mut data = ZERO;
            data.subtree_size = self.flat.subtree_size(ty);
            self.flat.patch_tag(ty, Tag::TsOptionalType);
            self.flat.patch_data(ty, data);
        }
        ty
    }

    fn parse_parenthesized_type(&mut self) -> Node {
        let mark = self.flat.mark();
        let opening = self.cur_token();
        let start = opening.start();
        self.bump_any(); // bump `(`
        let ty = self.parse_ts_type();
        self.expect(Kind::RParen);
        if self.options.preserve_parens {
            self.flat
                .close(mark, Tag::TsParenthesizedType, self.end_span(start), ZERO)
                .expect("flat buffer fits")
        } else {
            self.record_stripped_parens(opening, ty);
            ty
        }
    }

    fn parse_literal_type(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let expression = self.parse_literal_expression();
        let span = self.end_span(start);
        if !matches!(
            self.flat.tag(expression),
            Tag::BooleanLiteral
                | Tag::NumericLiteral
                | Tag::BigIntLiteral
                | Tag::StringLiteral
        ) {
            return self.ts_unexpected();
        }
        self.flat.close(mark, Tag::TsLiteralType, span, ZERO).expect("flat buffer fits")
    }

    fn parse_literal_type_negative(&mut self, outer_mark: Mark, start: u32) -> Node {
        let unary_mark = self.flat.mark();
        let _literal_expr = self.parse_literal_expression();
        let span = self.end_span(start);
        let mut unary_data = ZERO;
        unary_data.unary_expression.operator = crate::types::UnaryOperator::UnaryNegation;
        self.flat
            .close(unary_mark, Tag::UnaryExpression, span, unary_data)
            .expect("flat buffer fits");
        self.flat.close(outer_mark, Tag::TsLiteralType, span, ZERO).expect("flat buffer fits")
    }

    fn parse_ts_import_type(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.expect(Kind::Import);
        self.expect(Kind::LParen);

        if self.at(Kind::Str) {
            let _ = self.parse_known_literal_string();
        } else {
            // `StringLiteral` is the only valid type for `TSImportType`'s `source` field. So this is an error.
            // Fallback to parsing a `TSType`, to obtain a good span for the diagnostic.
            // It's possible for `parse_ts_type` to produce an invalid span. Fallback to the current token span if so.
            let cp = self.flat.checkpoint(0);
            let comment_cp = self.comment_checkpoint();
            let ty = self.parse_ts_type();
            let mut span = self.flat.span(ty);
            self.discard_comments(comment_cp);
            self.flat.rewind(cp);
            if span.end <= span.start {
                span = self.cur_token().span();
            }
            self.error(diagnostics::ts_string_literal_expected(span));
            self.flat.push_text(Tag::StringLiteral, span, "", 1).expect("flat buffer fits");
        }

        let has_options = if self.eat(Kind::Comma) {
            let _ = self.parse_ts_import_type_options();
            true
        } else {
            false
        };
        self.expect(Kind::RParen);
        if self.eat(Kind::Dot) {
            let _ = self.parse_ts_import_type_qualifier();
        }
        let _type_arguments = self.parse_type_arguments_of_type_reference();
        let mut data = ZERO;
        data.ts_import_type.has_options = has_options;
        self.flat
            .close(mark, Tag::TsImportType, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_ts_import_type_qualifier(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let mut left = self.parse_identifier_name();

        while self.eat(Kind::Dot) {
            let _right = self.parse_identifier_name();
            left = self
                .flat
                .close(mark, Tag::TsImportTypeQualifiedName, self.end_span(start), ZERO)
                .expect("flat buffer fits");
        }

        left
    }

    /// Parse TypeScript import type options: `{ with: { type: "json" } }` or `{ assert: { ... } }`
    ///
    /// The options must have a property with key `with` or `assert` (as identifier, not string).
    /// If the value is an object literal, it must have only static key-value pairs
    /// (no computed keys, no spread elements).
    fn parse_ts_import_type_options(&mut self) -> Node {
        let obj_mark = self.flat.mark();
        let start = self.cur_start();
        self.expect(Kind::LCurly);

        // Expect `with` or `assert` as identifier (not string, not escaped)
        // TypeScript supports both: `with` is the current standard, `assert` is the older syntax
        let prop_mark = self.flat.mark();
        let key_span = self.cur_token().span();
        let is_with = self.at(Kind::With);
        let is_assert = self.at(Kind::Assert);
        if (!is_with && !is_assert) || self.cur_token().escaped() {
            self.error(diagnostics::ts_import_type_options_expected_with(key_span));
        }
        // Recover with an empty name for lone surrogates; the invalid key was diagnosed above.
        let key_name = if self.at(Kind::Str) {
            self.cur_js_string().as_str().unwrap_or_default()
        } else {
            self.cur_string()
        };
        let with_key_start = self.cur_start();
        self.bump_any();
        self.flat
            .push_text(Tag::IdentifierName, self.end_span(with_key_start), key_name, 0)
            .expect("flat buffer fits");

        self.expect(Kind::Colon);

        // Parse the value - if it's an object literal, validate it
        if self.at(Kind::LCurly) {
            let _ = self.parse_ts_import_type_attributes();
        } else {
            // Allow any expression (e.g., super.foo)
            let _ = self.parse_assignment_expression_or_higher();
        }

        // Create the outer `with: { ... }` property
        let mut prop_data = ZERO;
        prop_data.object_property.shorthand = false;
        self.flat
            .close(prop_mark, Tag::ObjectProperty, self.end_span(with_key_start), prop_data)
            .expect("flat buffer fits");

        // Allow optional trailing comma: `{ with: { type: "json" }, }`
        self.bump(Kind::Comma);

        self.expect(Kind::RCurly);
        self.flat
            .close(obj_mark, Tag::ObjectExpression, self.end_span(start), ZERO)
            .expect("flat buffer fits")
    }

    /// Parse TypeScript import type attributes object: `{ type: "json" }`
    /// Only allows static key-value pairs (no computed keys, no spread elements).
    fn parse_ts_import_type_attributes(&mut self) -> Node {
        debug_assert!(self.at(Kind::LCurly));
        let obj_mark = self.flat.mark();
        let start = self.cur_start();
        self.advance(Kind::LCurly);

        let mut first = true;
        while !self.at(Kind::RCurly) && !self.at(Kind::Eof) {
            if first {
                first = false;
            } else {
                self.expect(Kind::Comma);
                if self.at(Kind::RCurly) {
                    break;
                }
            }

            // Check for spread element
            if self.at(Kind::Dot3) {
                let spread_span = self.cur_token().span();
                self.error(diagnostics::ts_import_type_options_no_spread(spread_span));
                // Skip the spread and parse the expression to recover
                self.bump_any();
                let cp = self.flat.checkpoint(0);
                let comment_cp = self.comment_checkpoint();
                let _ = self.parse_assignment_expression_or_higher();
                self.discard_comments(comment_cp);
                self.flat.rewind(cp);
                continue;
            }

            let prop_mark = self.flat.mark();
            let prop_start = self.cur_start();

            if self.at(Kind::LBrack) {
                let bracket_span = self.cur_token().span();
                self.error(diagnostics::ts_import_type_options_invalid_key(bracket_span));
                // Parse as computed to recover
                self.bump_any();
                let cp = self.flat.checkpoint(0);
                let comment_cp = self.comment_checkpoint();
                let _ = self.parse_assignment_expression_or_higher();
                self.discard_comments(comment_cp);
                self.flat.rewind(cp);
                self.expect(Kind::RBrack);
                self.expect(Kind::Colon);
                self.flat
                    .push_text(Tag::StringLiteral, bracket_span, "", 1)
                    .expect("flat buffer fits");
                let _ = self.parse_assignment_expression_or_higher();
            } else {
                if self.at(Kind::Str) {
                    let _ = self.parse_known_literal_string();
                } else {
                    let _ = self.parse_identifier_name();
                }
                self.expect(Kind::Colon);
                let _ = self.parse_assignment_expression_or_higher();
            }

            let mut prop_data = ZERO;
            prop_data.object_property.shorthand = false;
            self.flat
                .close(prop_mark, Tag::ObjectProperty, self.end_span(prop_start), prop_data)
                .expect("flat buffer fits");
        }

        self.expect(Kind::RCurly);
        self.flat
            .close(obj_mark, Tag::ObjectExpression, self.end_span(start), ZERO)
            .expect("flat buffer fits")
    }

    pub(crate) fn parse_ts_return_type_annotation(&mut self) -> Option<Node> {
        if !self.at(Kind::Colon) {
            return None;
        }
        let mark = self.flat.mark();
        let start = self.cur_start();
        let _return_type = self.parse_return_type(Kind::Colon);
        Some(
            self.flat
                .close(mark, Tag::TsTypeAnnotation, self.end_span(start), ZERO)
                .expect("flat buffer fits"),
        )
    }

    fn parse_return_type(&mut self, separator: Kind) -> Node {
        self.expect(separator);
        self.context_remove(
            Context::DisallowConditionalTypes | Context::Await | Context::Yield,
            Self::parse_type_or_type_predicate,
        )
    }

    fn parse_type_or_type_predicate(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let has_predicate = if self.at(Kind::Ident) {
            // A plain identifier begins either a predicate parameter or a type reference.
            // Consume their shared prefix once instead of lexing the next token twice.
            let ident = self.parse_known_identifier_name();
            if !self.at(Kind::Is) || self.cur_token().is_on_new_line() {
                self.flat.patch_tag(ident, Tag::IdentifierReference);
                return self.parse_ts_type_from_identifier(mark, start, ident);
            }
            self.bump_any(); // bump `is`
            true
        } else {
            self.parse_type_predicate_prefix()
        };

        let ty_mark = self.flat.mark();
        let ty = self.parse_ts_type();
        if has_predicate {
            self.flat
                .close(ty_mark, Tag::TsTypeAnnotation, self.flat.span(ty), ZERO)
                .expect("flat buffer fits");
            let mut data = ZERO;
            data.ts_type_predicate.asserts = false;
            return self
                .flat
                .close(mark, Tag::TsTypePredicate, self.end_span(start), data)
                .expect("flat buffer fits");
        }
        ty
    }

    /// Parse `<ident> is` or `this is` prefix of a type predicate.
    /// Returns `false` (without consuming anything) when the current token is
    /// not followed by `is` on the same line.
    fn parse_type_predicate_prefix(&mut self) -> bool {
        if self.cur_kind() == Kind::Typeof || !self.cur_kind().is_identifier_name() {
            return false;
        }
        let next = self.lexer.peek_token();
        if next.kind() != Kind::Is || next.is_on_new_line() {
            return false;
        }
        let kind = self.cur_kind();
        if kind == Kind::This {
            let _ = self.parse_this_type_node();
        } else {
            let ident = self.parse_known_identifier_name();
            self.type_predicate_identifier(kind, ident);
        }
        self.bump_any(); // bump `is`
        true
    }

    fn parse_signature_parameters(&mut self) -> (Option<Node>, Node) {
        self.context_remove(Context::Await | Context::Yield, |p| {
            p.parse_formal_parameters(FunctionKind::Declaration, FormalParameterKind::Signature)
        })
    }

    pub(super) fn parse_signature_member(
        &mut self,
        start: u32,
        kind: CallOrConstructorSignature,
    ) -> Node {
        let mark = self.flat.mark();
        let _type_parameters = self.parse_ts_type_parameters();
        if kind == CallOrConstructorSignature::Constructor {
            let (this_param_span, _params) = self
                .context_remove(Context::Await, |p| {
                    p.parse_formal_parameters_discard_this(
                        FunctionKind::Declaration,
                        FormalParameterKind::Signature,
                    )
                });
            if let Some(this_param_span) = this_param_span {
                // interface Foo { new(this: number): Foo }
                self.error(diagnostics::ts_constructor_this_parameter(this_param_span));
                self.unassign_comments(this_param_span);
            }
        } else {
            let (_this_param, _params) = self.parse_signature_parameters();
        }
        let return_type = self.parse_ts_return_type_annotation();
        self.parse_type_member_semicolon();
        let mut data = ZERO;
        match kind {
            CallOrConstructorSignature::Call => {
                data.ts_call_signature_declaration.has_return_type = return_type.is_some();
                self.flat
                    .close(mark, Tag::TsCallSignatureDeclaration, self.end_span(start), data)
                    .expect("flat buffer fits")
            }
            CallOrConstructorSignature::Constructor => {
                data.ts_construct_signature_declaration.has_return_type = return_type.is_some();
                self.flat
                    .close(mark, Tag::TsConstructSignatureDeclaration, self.end_span(start), data)
                    .expect("flat buffer fits")
            }
        }
    }

    pub(crate) fn parse_getter_setter_signature_member(
        &mut self,
        start: u32,
        kind: TSMethodSignatureKind,
        modifiers: &Modifiers,
    ) -> Node {
        // TypeScript does not start a type member at modifiers followed by `get x`,
        // so any modifier on a getter or setter signature is a syntax error.
        if let Some(first) = modifiers.iter().min_by_key(|modifier| modifier.start) {
            self.error(diagnostics::ts_property_or_signature_expected(first.span()));
        }
        let mark = self.flat.mark();
        let (_key, _computed) = self.parse_property_name();
        let (this_param, params) = self.parse_signature_parameters();
        let return_type = self.parse_ts_return_type_annotation();
        self.parse_type_member_semicolon();

        if let Some(this_param) = this_param {
            self.error(diagnostics::accessor_cannot_have_this_parameter(self.flat.span(this_param)));
        }

        let first = self.flat.subtree_start(params);
        let mut end = params.0;
        let mut rest_span: Option<Span> = None;
        let mut item_count: usize = 0;
        let mut first_param: Option<Node> = None;
        while end > first {
            let child = Node(end - 1);
            if self.flat.tag(child) == Tag::FormalParameterRest {
                rest_span = Some(self.flat.span(child));
            } else {
                item_count += 1;
                first_param = Some(child);
            }
            end -= self.flat.subtree_size(child);
        }

        match kind {
            TSMethodSignatureKind::Get => {
                if item_count != 0 || rest_span.is_some() {
                    self.error(diagnostics::getter_parameters(self.flat.span(params)));
                }
            }
            TSMethodSignatureKind::Set => {
                if let Some(return_type) = return_type {
                    self.error(diagnostics::a_set_accessor_cannot_have_a_return_type_annotation(
                        self.flat.span(return_type),
                    ));
                }
                if let Some(rest_span) = rest_span {
                    self.error(diagnostics::setter_with_rest_parameter(rest_span));
                }
                if item_count != 1 {
                    self.error(diagnostics::setter_with_parameters(
                        self.flat.span(params),
                        item_count,
                    ));
                } else if let Some(param) = first_param
                    && self.flat.tag(param) == Tag::FormalParameter
                    // SAFETY: `param` has tag `FormalParameter`.
                    && unsafe { self.flat.data(param).formal_parameter.flags.optional() }
                {
                    self.error(diagnostics::setter_with_optional_parameter(self.flat.span(param)));
                }
            }
            TSMethodSignatureKind::Method => {}
        }

        let mut data = ZERO;
        data.ts_method_signature.kind = crate::convert::ts_method_signature_kind(kind);
        data.ts_method_signature.optional = false;
        self.flat
            .close(mark, Tag::TsMethodSignature, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    pub(super) fn parse_property_or_method_signature(
        &mut self,
        start: u32,
        modifiers: &Modifiers,
    ) -> Node {
        let mark = self.flat.mark();
        let (_key, _computed) = self.parse_property_name();
        let optional = self.eat(Kind::Question);

        let kind = self.cur_kind();
        if kind == Kind::LParen || kind == Kind::LAngle {
            self.verify_modifiers(
                modifiers,
                ModifierKinds::all_except([ModifierKind::Readonly]),
                false,
                diagnostics::modifier_only_on_property_declaration_or_index_signature,
            );

            let _type_parameters = self.parse_ts_type_parameters();
            let (_this_param, _params) = self.parse_signature_parameters();
            let _return_type = self.parse_ts_return_type_annotation();
            self.parse_type_member_semicolon();
            let mut data = ZERO;
            data.ts_method_signature.kind = crate::types::TSMethodSignatureKind::Method;
            data.ts_method_signature.optional = optional;
            self.flat
                .close(mark, Tag::TsMethodSignature, self.end_span(start), data)
                .expect("flat buffer fits")
        } else {
            let _type_annotation = self.parse_ts_type_annotation();
            self.parse_type_member_semicolon();
            let mut data = ZERO;
            data.ts_property_signature.readonly = modifiers.contains_readonly();
            data.ts_property_signature.optional = optional;
            self.flat
                .close(mark, Tag::TsPropertySignature, self.end_span(start), data)
                .expect("flat buffer fits")
        }
    }

    pub(crate) fn parse_index_signature_declaration(
        &mut self,
        start: u32,
        modifiers: &Modifiers,
    ) -> Node {
        let mark = self.flat.mark();
        let opening_span = self.cur_token().span();
        self.expect(Kind::LBrack);
        let mut parameter_count = 0;
        let mut comma_start = None;
        let (parameter, param_type_annotation) = if self.at(Kind::RBrack) || self.has_fatal_error()
        {
            let name_node = self
                .flat
                .push_text(Tag::TsIndexSignatureName, SPAN, "", 0)
                .expect("flat buffer fits");
            let ty_ann_mark = self.flat.mark();
            let _ty = self.flat.leaf(Tag::TsAnyKeyword, SPAN, ZERO).expect("flat buffer fits");
            let ann = self
                .flat
                .close(ty_ann_mark, Tag::TsTypeAnnotation, SPAN, ZERO)
                .expect("flat buffer fits");
            (name_node, Some(ann))
        } else {
            parameter_count = 1;
            let (parameter, param_type_annotation) = self.parse_ts_index_signature_name();
            while !self.at(Kind::RBrack) && !self.has_fatal_error() {
                if !self.at(Kind::Comma) {
                    self.set_fatal_error(diagnostics::expect_closing_or_separator(
                        Kind::RBrack,
                        Kind::Comma,
                        self.cur_kind(),
                        self.cur_token().span(),
                        opening_span,
                    ));
                    break;
                }
                self.advance(Kind::Comma);
                if self.at(Kind::RBrack) {
                    comma_start = Some(self.prev_token_end - 1);
                    break;
                }
                parameter_count += 1;
                let cp = self.flat.checkpoint(0);
                let comment_cp = self.comment_checkpoint();
                let _ = self.parse_ts_index_signature_name();
                self.discard_comments(comment_cp);
                self.flat.rewind(cp);
            }
            (parameter, param_type_annotation)
        };
        if let Some(comma_start) = comma_start {
            self.error(diagnostics::unexpected_trailing_comma(
                "Index signature declarations",
                self.end_span(comma_start),
            ));
        }
        self.expect(Kind::RBrack);
        if parameter_count == 1 {
            if let Some(ann) = param_type_annotation {
                let ty = Node(ann.0 - 1);
                match self.flat.tag(ty) {
                    Tag::TsLiteralType => {
                        self.error(diagnostics::index_signature_parameter_literal_type(
                            self.flat.span(ty),
                        ));
                    }
                    Tag::TsStringKeyword
                    | Tag::TsNumberKeyword
                    | Tag::TsSymbolKeyword
                    | Tag::TsAnyKeyword => {}
                    tag if is_ts_keyword_tag(tag) => {
                        self.error(diagnostics::index_signature_parameter_type(
                            self.flat.span(parameter),
                        ));
                    }
                    _ => {}
                }
            }
        } else {
            self.error(diagnostics::index_signature_one_parameter(self.end_span(start)));
        }
        let Some(_type_annotation) = self.parse_ts_type_annotation() else {
            return self
                .ts_fatal_error(diagnostics::index_signature_type_annotation(self.end_span(start)));
        };
        self.parse_type_member_semicolon();
        let mut data = ZERO;
        data.ts_index_signature.readonly = modifiers.contains(ModifierKind::Readonly);
        data.ts_index_signature.is_static = modifiers.contains(ModifierKind::Static);
        self.flat
            .close(mark, Tag::TsIndexSignature, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    pub(super) fn parse_type_member_semicolon(&mut self) {
        // We allow type members to be separated by commas or (possibly ASI) semicolons.
        // First check if it was a comma.  If so, we're done with the member.
        if self.eat(Kind::Comma) {
            return;
        }
        // Didn't have a comma.  We must have a (possible ASI) semicolon.
        self.asi();
    }

    /// Emits `TsIndexSignatureName` (with just the identifier's span) followed by
    /// its `TsTypeAnnotation` sibling.
    fn parse_ts_index_signature_name(&mut self) -> (Node, Option<Node>) {
        let node = self.parse_binding_identifier();
        if self.flat.tag(node) == Tag::BindingIdentifier {
            self.flat.patch_tag(node, Tag::TsIndexSignatureName);
        }
        if self.at(Kind::Question) {
            self.error(diagnostics::index_signature_question_mark(self.cur_token().span()));
            self.bump_any();
        }
        let type_annotation = self.parse_ts_type_annotation();
        if let Some(type_annotation) = type_annotation {
            (node, Some(type_annotation))
        } else {
            (self.ts_unexpected(), None)
        }
    }

    fn parse_js_doc_unknown_or_nullable_type(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `?`
        if matches!(
            self.cur_kind(),
            Kind::Comma | Kind::RCurly | Kind::RParen | Kind::RAngle | Kind::Eq | Kind::Pipe
        ) {
            return self
                .flat
                .leaf(Tag::JsDocUnknownType, self.end_span(start), ZERO)
                .expect("flat buffer fits");
        }
        let _type_annotation = self.parse_ts_type();
        let mut data = ZERO;
        data.js_doc_nullable_type.postfix = false;
        self.flat
            .close(mark, Tag::JsDocNullableType, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_js_doc_non_nullable_type(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `!`
        let _ty = self.parse_non_array_type();
        let mut data = ZERO;
        data.js_doc_non_nullable_type.postfix = false;
        self.flat
            .close(mark, Tag::JsDocNonNullableType, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn is_binary_operator(&self) -> bool {
        if !self.ctx.has_in() && self.at(Kind::In) {
            return false;
        }
        kind_to_precedence(self.cur_kind()).is_some()
    }

    fn is_start_of_expression(&mut self) -> bool {
        if self.is_start_of_left_hand_side_expression() {
            return true;
        }
        let kind = self.cur_kind();
        kind.is_unary_operator()
            || kind.is_update_operator()
            || matches!(
                kind,
                Kind::LAngle | Kind::Await | Kind::Yield | Kind::PrivateIdentifier | Kind::At
            )
    }

    fn is_start_of_left_hand_side_expression(&mut self) -> bool {
        match self.cur_kind() {
            kind if kind.is_literal() => true,
            kind if kind.is_template_start_of_tagged_template() => true,
            Kind::This
            | Kind::Super
            | Kind::LParen
            | Kind::LBrack
            | Kind::LCurly
            | Kind::Function
            | Kind::Class
            | Kind::New
            | Kind::Slash
            | Kind::SlashEq => true,
            Kind::Import => {
                matches!(self.lexer.peek_token().kind(), Kind::LParen | Kind::LAngle | Kind::Dot)
            }
            kind => kind.is_identifier_reference(self.ctx.has_yield(), self.ctx.has_await()),
        }
    }
}

/// Whether `tag` corresponds to a TypeScript keyword type (`TSType::is_keyword()`).
const fn is_ts_keyword_tag(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::TsAnyKeyword
            | Tag::TsBigIntKeyword
            | Tag::TsBooleanKeyword
            | Tag::TsIntrinsicKeyword
            | Tag::TsNeverKeyword
            | Tag::TsNullKeyword
            | Tag::TsNumberKeyword
            | Tag::TsObjectKeyword
            | Tag::TsStringKeyword
            | Tag::TsSymbolKeyword
            | Tag::TsUndefinedKeyword
            | Tag::TsUnknownKeyword
            | Tag::TsVoidKeyword
    )
}

/// Whether `kind` is a reserved word which cannot start a type.
///
/// `await` and `yield` are excluded because outside their own contexts they are identifiers.
const fn is_reserved_non_type_start(kind: Kind) -> bool {
    kind.is_reserved_keyword()
        && !matches!(
            kind,
            Kind::Await
                | Kind::False
                | Kind::Function
                | Kind::Import
                | Kind::New
                | Kind::Null
                | Kind::This
                | Kind::True
                | Kind::Typeof
                | Kind::Void
                | Kind::Yield
        )
}
