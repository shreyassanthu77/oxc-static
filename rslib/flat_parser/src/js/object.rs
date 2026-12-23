use oxc_ast::ast::ObjectMethodKind;

use crate::{
    Context, Mark, Node, ParserConfig as Config, ParserImpl, Tag, ZERO, diagnostics,
    lexer::Kind,
    modifiers::{ModifierKind, ModifierKinds, Modifiers},
    state::CoverInitializedName,
};

use super::FunctionKind;

impl<'a, C: Config> ParserImpl<'a, C> {
    /// [Object Expression](https://tc39.es/ecma262/#sec-object-initializer)
    /// `ObjectLiteral`[Yield, Await] :
    ///     { }
    ///     { `PropertyDefinitionList`[?Yield, ?Await] }
    ///     { `PropertyDefinitionList`[?Yield, ?Await] , }
    pub(crate) fn parse_object_expression(&mut self) -> Node {
        debug_assert!(self.at(Kind::LCurly));
        let mark = self.flat.mark();
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.advance(Kind::LCurly);
        let mut last_prop: Option<Node> = None;
        let (_, comma_start) = self.context_add(Context::In, |p| {
            p.parse_delimited_list(Kind::RCurly, Kind::Comma, opening_span, |p| {
                last_prop = Some(p.parse_object_expression_property());
            })
        });
        if let Some(comma_start) = comma_start
            && last_prop.is_some_and(|node| self.flat.tag(node) == Tag::SpreadElement)
        {
            self.state.trailing_commas.insert(start, self.end_span(comma_start));
        }
        self.expect(Kind::RCurly);
        self.flat_close(mark, Tag::ObjectExpression, self.end_span(start), ZERO)
    }

    fn parse_object_expression_property(&mut self) -> Node {
        match self.cur_kind() {
            Kind::Ident => self.parse_object_literal_element_with_identifier_key(),
            Kind::Dot3 => self.parse_spread_element(),
            _ => self.parse_object_literal_element(),
        }
    }

    /// Parse a property whose key is an identifier that is not a keyword in any context,
    /// so it is not a modifier, `get` or `set`: `a`, `a: b`, `a = b` or `a() {}`.
    fn parse_object_literal_element_with_identifier_key(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let (span, name) = self.parse_identifier_kind(Kind::Ident);
        self.flat_push_text(Tag::IdentifierName, span, name.as_str(), 0);

        let kind = self.cur_kind();
        let shorthand = if kind == Kind::Colon {
            self.bump_any(); // `:`
            self.parse_after_delimiter(
                self.prev_token_end,
                Self::parse_assignment_expression_or_higher,
            );
            false
        } else if matches!(kind, Kind::LParen | Kind::LAngle) {
            let _method =
                self.parse_method(/* async */ false, None, FunctionKind::ObjectMethod);
            let mut data = ZERO;
            data.object_method_property.kind = crate::types::ObjectMethodKind::Method;
            return self.flat_close(mark, Tag::ObjectMethodProperty, self.end_span(start), data);
        } else {
            // CoverInitializedName ({ foo = bar })
            if kind == Kind::Eq {
                self.bump_any(); // `=`
                // Parse the initializer to preserve syntax diagnostics, but rewind only
                // the flat buffer so `ObjectProperty` retains its 2-child shape `(key, value)`.
                let flat_cp =
                    self.flat.checkpoint(self.lexer.trivia_builder.comments.len() as u32);
                let comment_cp = self.comment_checkpoint();
                let _initializer = self.parse_assignment_expression_or_higher();
                self.discard_comments(comment_cp);
                self.flat.rewind(flat_cp);
                let value = self.flat_push_text(Tag::IdentifierReference, span, name.as_str(), 0);
                let cover = CoverInitializedName { span: self.end_span(start), node: value };
                self.state.cover_initialized_name.insert(start, cover);
            } else {
                self.flat_push_text(Tag::IdentifierReference, span, name.as_str(), 0);
            }
            true
        };
        let mut data = ZERO;
        data.object_property.shorthand = shorthand;
        self.flat_close(mark, Tag::ObjectProperty, self.end_span(start), data)
    }

    /// `PropertyDefinition`[Yield, Await]
    fn parse_object_literal_element(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();

        let modifiers = self.parse_modifiers(
            /* permit_const_as_modifier */ false,
            /* stop_on_start_of_class_static_block */ false,
        );

        if self.parse_contextual_modifier(Kind::Get) {
            return self.parse_method_getter_setter(mark, start, ObjectMethodKind::Get, &modifiers);
        }

        if self.parse_contextual_modifier(Kind::Set) {
            return self.parse_method_getter_setter(mark, start, ObjectMethodKind::Set, &modifiers);
        }

        let asterisk_token = self.eat(Kind::Star).then_some(self.prev_token_end - 1);
        let key_token = self.cur_token();
        let key_kind = key_token.kind();
        let token_is_identifier = key_kind
            .is_identifier_reference(self.ctx.has_yield(), self.ctx.has_await())
            // In a list that may be the parameters of an arrow function, `({ await }) => {}`,
            // a reserved `await` or `yield` is reported as the binding it would be.
            || (matches!(key_kind, Kind::Await | Kind::Yield) && self.state.cover_depth > 0);
        let (key, _computed) = self.parse_property_name();

        if asterisk_token.is_some() || matches!(self.cur_kind(), Kind::LParen | Kind::LAngle) {
            self.verify_modifiers(
                &modifiers,
                ModifierKinds::new([ModifierKind::Async]),
                true,
                diagnostics::modifier_cannot_be_used_here,
            );
            let _method = self.parse_method(
                modifiers.contains_async(),
                asterisk_token,
                FunctionKind::ObjectMethod,
            );
            let mut data = ZERO;
            data.object_method_property.kind = crate::types::ObjectMethodKind::Method;
            return self.flat_close(mark, Tag::ObjectMethodProperty, self.end_span(start), data);
        }

        self.verify_modifiers(
            &modifiers,
            ModifierKinds::none(),
            true,
            diagnostics::modifier_cannot_be_used_here,
        );

        let shorthand = token_is_identifier && !self.at(Kind::Colon);
        if shorthand {
            if self.flat.tag(key) != Tag::IdentifierName {
                return self.unexpected_node();
            }
            let key_span = self.flat.span(key);
            if matches!(key_kind, Kind::Await | Kind::Yield) {
                self.check_identifier_with_span(key_kind, self.ctx, key_span);
            }
            let key_name = if key_token.escaped() {
                self.lexer.get_string(key_token)
            } else {
                self.token_source(&key_token)
            };
            // CoverInitializedName ({ foo = bar })
            if self.eat(Kind::Eq) {
                let flat_cp =
                    self.flat.checkpoint(self.lexer.trivia_builder.comments.len() as u32);
                let comment_cp = self.comment_checkpoint();
                let _initializer = self.parse_assignment_expression_or_higher();
                self.discard_comments(comment_cp);
                self.flat.rewind(flat_cp);
                let value = self.flat_push_text(Tag::IdentifierReference, key_span, key_name, 0);
                let cover = CoverInitializedName { span: self.end_span(start), node: value };
                self.state.cover_initialized_name.insert(start, cover);
            } else {
                self.flat_push_text(Tag::IdentifierReference, key_span, key_name, 0);
            }
        } else {
            self.expect(Kind::Colon);
            self.parse_after_delimiter(
                self.prev_token_end,
                Self::parse_assignment_expression_or_higher,
            );
        }
        let mut data = ZERO;
        data.object_property.shorthand = shorthand;
        self.flat_close(mark, Tag::ObjectProperty, self.end_span(start), data)
    }

    /// `PropertyDefinition`[Yield, Await] :
    ///   ... `AssignmentExpression`[+In, ?Yield, ?Await]
    pub(crate) fn parse_spread_element(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // advance `...`
        let _argument = self.parse_assignment_expression_or_higher();
        self.flat_close(mark, Tag::SpreadElement, self.end_span(start), ZERO)
    }

    /// `PropertyName`[Yield, Await] :
    ///    `LiteralPropertyName`
    ///    `ComputedPropertyName`[?Yield, ?Await]
    pub(crate) fn parse_property_name(&mut self) -> (Node, bool) {
        match self.cur_kind() {
            Kind::Ident => (self.parse_known_identifier_name(), false),
            Kind::Str => (self.parse_known_literal_string(), false),
            Kind::DecimalBigInt | Kind::BinaryBigInt | Kind::OctalBigInt | Kind::HexBigInt => {
                (self.parse_literal_bigint(), false)
            }
            kind if kind.is_number() => (self.parse_literal_number(), false),
            // { [foo]() {} }
            Kind::LBrack => {
                let mark = self.flat.mark();
                let expr = self.parse_computed_property_name();
                let span = self.flat.span(expr);
                (self.flat_close(mark, Tag::ComputedKey, span, ZERO), true)
            }
            Kind::PrivateIdentifier => {
                let name = self.cur_string();
                let span = self.cur_token().span();
                let node = self.parse_private_identifier();
                self.error(diagnostics::private_identifier_in_property_name(name, span));
                (node, false)
            }
            _ => (self.parse_identifier_name(), false),
        }
    }

    /// `ComputedPropertyName`[Yield, Await] : [ `AssignmentExpression`[+In, ?Yield, ?Await] ]
    pub(crate) fn parse_computed_property_name(&mut self) -> Node {
        self.bump_any(); // advance `[`

        let expression = self.context_add(Context::In, Self::parse_assignment_expression_or_higher);

        self.expect(Kind::RBrack);
        expression
    }

    /// `MethodDefinition`[Yield, Await] :
    ///   get `ClassElementName`[?Yield, ?Await] ( ) { `FunctionBody`[~Yield, ~Await] }
    ///   set `ClassElementName`[?Yield, ?Await] ( `PropertySetParameterList` ) { `FunctionBody`[~Yield, ~Await] }
    fn parse_method_getter_setter(
        &mut self,
        mark: Mark,
        start: u32,
        kind: ObjectMethodKind,
        modifiers: &Modifiers,
    ) -> Node {
        let (_key, _computed) = self.parse_property_name();
        let function = self.parse_method(false, None, FunctionKind::ObjectMethod);
        match kind {
            ObjectMethodKind::Get => self.check_getter(function),
            ObjectMethodKind::Set => self.check_setter(function),
            ObjectMethodKind::Method => {}
        }
        self.verify_modifiers(
            modifiers,
            ModifierKinds::none(),
            true,
            diagnostics::modifier_cannot_be_used_here,
        );
        let mut data = ZERO;
        data.object_method_property.kind = crate::convert::object_method_kind(kind);
        self.flat_close(mark, Tag::ObjectMethodProperty, self.end_span(start), data)
    }
}
