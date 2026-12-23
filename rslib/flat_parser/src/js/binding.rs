use crate::{
    Context, Mark, Node, ParserConfig as Config, ParserImpl, Tag, ZERO, diagnostics, lexer::Kind,
};

impl<'a, C: Config> ParserImpl<'a, C> {
    /// `BindingElement`
    ///     `SingleNameBinding`
    ///     `BindingPattern`[?Yield, ?Await] `Initializer`[+In, ?Yield, ?Await]opt
    pub(super) fn parse_binding_pattern_with_initializer(&mut self) -> Node {
        let start = self.cur_start();
        let pattern = self.parse_binding_pattern();
        self.context_add(Context::In, |p| p.parse_initializer(start, pattern))
    }

    pub(super) fn parse_binding_pattern_with_type_annotation(&mut self) -> (Node, Option<Node>) {
        let pattern = self.parse_binding_pattern();
        let type_annotation = self.parse_ts_type_annotation();
        (pattern, type_annotation)
    }

    pub(crate) fn parse_binding_pattern(&mut self) -> Node {
        match self.cur_kind() {
            Kind::Ident => self.parse_plain_binding_identifier(),
            Kind::LCurly => self.parse_object_binding_pattern(),
            Kind::LBrack => self.parse_array_binding_pattern(),
            _ => self.parse_binding_pattern_identifier(),
        }
    }

    fn parse_binding_pattern_identifier(&mut self) -> Node {
        self.parse_binding_identifier()
    }

    /// Section 14.3.3 Object Binding Pattern
    fn parse_object_binding_pattern(&mut self) -> Node {
        debug_assert!(self.at(Kind::LCurly));
        let mark = self.flat.mark();
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.advance(Kind::LCurly);
        let (_count, rest) = self.parse_delimited_list_with_rest(
            Kind::RCurly,
            opening_span,
            |p| {
                p.parse_binding_property();
            },
            Self::parse_rest_element,
            diagnostics::binding_rest_element_last,
        );
        if let Some(rest) = rest
            && self.fatal_error.is_none()
            && rest.0 > 0
        {
            // `BindingRestElement`'s sole child is `argument` at `rest.0 - 1`.
            let arg = Node(rest.0 - 1);
            if self.flat.tag(arg) != Tag::BindingIdentifier {
                let error = diagnostics::invalid_binding_rest_element(self.flat.span(arg));
                return self.fatal_node(error);
            }
        }

        self.expect(Kind::RCurly);
        let mut data = ZERO;
        data.object_pattern.has_rest = rest.is_some();
        self.flat.close(mark, Tag::ObjectPattern, self.end_span(start), data).expect("flat buffer")
    }

    /// Section 14.3.3 Array Binding Pattern
    fn parse_array_binding_pattern(&mut self) -> Node {
        debug_assert!(self.at(Kind::LBrack));
        let mark = self.flat.mark();
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.advance(Kind::LBrack);
        let mut hole_offset = start;
        let (_count, rest) = self.parse_delimited_list_with_rest(
            Kind::RBrack,
            opening_span,
            |p| {
                if p.at(Kind::Comma) {
                    p.flat.hole(hole_offset).expect("flat buffer");
                } else {
                    let elem = p.parse_binding_pattern_with_initializer();
                    hole_offset = p.flat.end(elem);
                }
            },
            Self::parse_rest_element,
            diagnostics::binding_rest_element_last,
        );
        self.expect(Kind::RBrack);
        let mut data = ZERO;
        data.array_pattern.has_rest = rest.is_some();
        self.flat.close(mark, Tag::ArrayPattern, self.end_span(start), data).expect("flat buffer")
    }

    /// Section 14.3.3 Binding Rest Property
    pub(crate) fn parse_rest_element(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // advance `...`
        let init_start = self.cur_start();

        let pattern = self.parse_binding_pattern();
        // Rest element does not allow `?`, checked in checker/typescript.rs
        if self.at(Kind::Question) && self.is_ts {
            let span = self.cur_token().span();
            self.bump_any();
            self.error(diagnostics::a_rest_parameter_cannot_be_optional(span));
        }
        // In binding patterns, type annotation syntax is invalid (looks like property name).
        // Example: const { ...a: b } = {}; // Error: rest element cannot have property name
        if self.is_ts && self.at(Kind::Colon) {
            let flat_cp = self.flat.checkpoint(0);
            let comment_cp = self.comment_checkpoint();
            let type_annotation = self.parse_ts_type_annotation();
            if let Some(ty) = type_annotation {
                let ty_span = self.flat.span(ty);
                self.discard_comments(comment_cp);
                self.flat.rewind(flat_cp);
                self.error(diagnostics::rest_element_property_name(ty_span));
            }
        }

        // Rest element / parameter does not allow `= initializer`
        // function foo([...x = []]) { }
        //                    ^^^^ A rest element cannot have an initializer
        let argument = self.context_add(Context::In, |p| p.parse_initializer(init_start, pattern));
        if self.flat.tag(argument) == Tag::AssignmentPattern {
            self.error(diagnostics::a_rest_element_cannot_have_an_initializer(
                self.flat.span(argument),
            ));
        }

        self.flat
            .close(mark, Tag::BindingRestElement, self.end_span(start), ZERO)
            .expect("flat buffer")
    }

    /// Parse rest element for function parameters (type annotation NOT consumed)
    /// The type annotation will be parsed by the caller and stored on FormalParameterRest
    /// We don't consume it here so the caller can access it
    pub(crate) fn parse_rest_element_for_formal_parameter(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // advance `...`
        let init_start = self.cur_start();

        let pattern = self.parse_binding_pattern();
        // Rest element does not allow `?`, checked in checker/typescript.rs
        if self.at(Kind::Question) && self.is_ts {
            let span = self.cur_token().span();
            self.bump_any();
            self.error(diagnostics::a_rest_parameter_cannot_be_optional(span));
        }
        // For formal parameters, type annotation is NOT consumed here
        // It will be parsed by the caller (parse_formal_parameters_list) and attached to FormalParameterRest

        // Rest parameter does not allow `= initializer`
        // function foo(...x = []) { }
        //                 ^^^^^^ A rest parameter cannot have an initializer
        let argument = self.context_add(Context::In, |p| p.parse_initializer(init_start, pattern));
        if self.flat.tag(argument) == Tag::AssignmentPattern {
            self.error(diagnostics::a_rest_parameter_cannot_have_an_initializer(
                self.flat.span(argument),
            ));
        }

        self.flat
            .close(mark, Tag::BindingRestElement, self.end_span(start), ZERO)
            .expect("flat buffer")
    }

    /// `BindingProperty`[Yield, Await] :
    ///     `SingleNameBinding`[?Yield, ?Await]
    ///     `PropertyName`[?Yield, ?Await] : `BindingElement`[?Yield, ?Await]
    pub(super) fn parse_binding_property(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();

        let mut shorthand = false;
        let is_binding_identifier = self.cur_kind().is_binding_identifier();
        let key_cur_kind = self.cur_kind();
        let (key, computed) = self.parse_property_name();

        if is_binding_identifier && !self.at(Kind::Colon) {
            // let { a = b } = c
            // let { a } = b
            //       ^ BindingIdentifier
            if !computed && self.flat.tag(key) == Tag::IdentifierName {
                shorthand = true;
                let key_span = self.flat.span(key);
                self.check_identifier_with_span(key_cur_kind, self.ctx, key_span);
                let identifier = self
                    .flat
                    .leaf(Tag::BindingIdentifier, key_span, self.flat.data(key))
                    .expect("flat buffer");
                let _value =
                    self.context_add(Context::In, |p| p.parse_initializer(start, identifier));
            } else {
                return self.unexpected_node();
            }
        } else {
            // let { a: b } = c
            //       ^ IdentifierReference
            self.expect(Kind::Colon);
            let _value = self.parse_binding_pattern_with_initializer();
        }

        let mut data = ZERO;
        data.binding_property.shorthand = shorthand;
        self.flat.close(mark, Tag::BindingProperty, self.end_span(start), data).expect("flat buffer")
    }

    /// Initializer[In, Yield, Await] :
    ///   = `AssignmentExpression`[?In, ?Yield, ?Await]
    fn parse_initializer(&mut self, start: u32, left: Node) -> Node {
        if self.eat(Kind::Eq) {
            let mark = Mark(self.flat.subtree_start(left));
            let _expr = self.parse_assignment_expression_or_higher();
            self.flat
                .close(mark, Tag::AssignmentPattern, self.end_span(start), ZERO)
                .expect("flat buffer")
        } else {
            left
        }
    }
}
