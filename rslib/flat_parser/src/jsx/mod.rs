//! [JSX](https://facebook.github.io/jsx)

use oxc_span::Span;

use crate::{
    Context, ParserConfig as Config, ParserImpl,
    cursor::ParserCheckpoint,
    diagnostics::{self, ParserDiagnostic},
    flat_builder::{FlatCheckpoint, Node, ZERO},
    js::Tristate,
    lexer::Kind,
    types::Tag,
};

/// Represents either a closing JSX element or fragment.
enum JSXClosing {
    /// [`Tag::JsxClosingElement`]
    Element { node: Node, name: Node, flat_cp: FlatCheckpoint },
    /// [`Tag::JsxClosingFragment`]
    Fragment(Node),
}

impl<'a, C: Config> ParserImpl<'a, C> {
    #[cold]
    fn jsx_unexpected(&mut self) -> Node {
        self.set_unexpected();
        self.flat.hole(self.cur_start()).expect("flat buffer fits")
    }

    #[cold]
    fn jsx_fatal_error(&mut self, error: ParserDiagnostic<'a>) -> Node {
        self.set_fatal_error(error);
        self.flat.hole(self.cur_start()).expect("flat buffer fits")
    }

    pub(crate) fn parse_jsx_expression(&mut self) -> Node {
        let start = self.cur_start();
        self.bump_any(); // bump `<`
        self.parse_jsx_expression_after_l_angle(start)
    }

    /// Parse a JSX element or fragment whose `<` has been consumed.
    fn parse_jsx_expression_after_l_angle(&mut self, start: u32) -> Node {
        let kind = self.cur_kind();
        let expr = if kind == Kind::RAngle {
            self.parse_jsx_fragment(start, false)
        } else if kind.is_identifier_or_keyword() {
            self.parse_jsx_element(start, false)
        } else {
            return self.jsx_unexpected();
        };
        self.check_adjacent_jsx_elements();
        expr
    }

    /// A top-level JSX element/fragment immediately followed by `<` is a second,
    /// adjacent JSX element that isn't wrapped in an enclosing tag, e.g.
    /// `<div></div><span></span>`.
    #[inline]
    fn check_adjacent_jsx_elements(&mut self) {
        if self.at(Kind::LAngle) && self.fatal_error.is_none() {
            self.set_fatal_error(diagnostics::adjacent_jsx_elements(self.cur_token().span()));
        }
    }

    /// Parse the JSX element or fragment, or the arrow function with type parameters,
    /// that the `<` at the start of an `AssignmentExpression` begins in a TSX file.
    ///
    /// ```text
    /// JSXFragment       : `<` `>` JSXChildren? `<` `/` `>`
    /// JSXOpeningElement : `<` JSXElementName TypeArguments? JSXAttributes? `/`? `>`
    /// ArrowFunction     : `<` TypeParameter (`,` TypeParameter)* `,`? `>` ArrowFormalParameters `=>` ConciseBody
    /// TypeParameter     : `const`? BindingIdentifier (`extends` Type)? (`=` Type)?
    /// ```
    ///
    /// The two differ at the token after the name, which a JSX element reads anyway, see
    /// [`Self::is_generic_arrow_function_expression_after_jsx_name`]. So parse `<` and the name
    /// as JSX, and go back to `<` only if `,`, `=` or `extends` follows the name and the name
    /// can be an identifier here, which a reserved `await` or `yield` can't. Every other JSX
    /// element or fragment is parsed without reading a token twice.
    ///
    /// Returns the expression, and whether it is an arrow function.
    pub(crate) fn parse_jsx_expression_or_generic_arrow_function(
        &mut self,
        allow_return_type_in_arrow_function: bool,
    ) -> (Node, bool) {
        debug_assert!(self.at(Kind::LAngle) && self.source_type.is_jsx() && self.is_ts);
        let checkpoint = self.checkpoint();
        let start = self.cur_start();
        self.bump_any(); // `<`
        let kind = self.cur_kind();

        // `<T`: an element name, or the name of a type parameter.
        if kind.is_binding_identifier() {
            let (name_span, name, contains_dash) = self.bump_jsx_identifier();
            // Only these tokens can follow the name of a type parameter and not that of an element.
            if matches!(self.cur_kind(), Kind::Comma | Kind::Eq | Kind::Extends)
                && !contains_dash
                && kind.is_identifier_reference(self.ctx.has_yield(), self.ctx.has_await())
            {
                let arrow = self.is_generic_arrow_function_expression_after_jsx_name();
                return self.parse_generic_arrow_function_or_jsx_expression(
                    checkpoint,
                    arrow,
                    allow_return_type_in_arrow_function,
                );
            }
            // It is an element name. No node has been created for it until now.
            let element =
                self.parse_jsx_element_with_first_ident(start, name_span, name, contains_dash, false);
            self.check_adjacent_jsx_elements();
            return (element, false);
        }

        // `<const T,>() => …`, or an element named `const`.
        if kind == Kind::Const {
            self.bump_any(); // `const`
            self.bump_any(); // the name
            let arrow = self.is_generic_arrow_function_expression_after_jsx_name();
            return self.parse_generic_arrow_function_or_jsx_expression(
                checkpoint,
                arrow,
                allow_return_type_in_arrow_function,
            );
        }

        // `<>`, or a name which cannot be the name of a type parameter: `<this.a />`.
        (self.parse_jsx_expression_after_l_angle(start), false)
    }

    /// Go back to the `<` at `checkpoint`, and parse the arrow function whose type parameters
    /// it starts according to `arrow`. If it does not start one, parse a JSX element.
    fn parse_generic_arrow_function_or_jsx_expression(
        &mut self,
        checkpoint: ParserCheckpoint<'a>,
        arrow: Tristate,
        allow_return_type_in_arrow_function: bool,
    ) -> (Node, bool) {
        self.rewind(checkpoint);
        match self
            .parse_generic_arrow_function_expression(arrow, allow_return_type_in_arrow_function)
        {
            Some(arrow) => (arrow, true),
            None => (self.parse_jsx_expression(), false),
        }
    }

    /// `JSXFragment` :
    ///   < > `JSXChildren_opt` < / >
    fn parse_jsx_fragment(&mut self, start: u32, in_jsx_child: bool) -> Node {
        debug_assert!(self.at(Kind::RAngle));
        let mark = self.flat.mark();
        self.advance_for_jsx_child();
        let opening_span = self.end_span(start);
        self.flat.leaf(Tag::JsxOpeningFragment, opening_span, ZERO).expect("flat buffer fits");
        let closing = self.parse_jsx_children_and_closing(in_jsx_child);
        if let JSXClosing::Element { node, name, flat_cp } = closing {
            // Got a closing element when expecting a closing fragment
            let e_span = self.flat.span(node);
            let name_span = self.flat.span(name);
            self.error(diagnostics::jsx_fragment_no_match(opening_span, name_span));
            self.flat.rewind(flat_cp);
            self.flat.leaf(Tag::JsxClosingFragment, e_span, ZERO).expect("flat buffer fits");
        }
        self.flat
            .close(mark, Tag::JsxFragment, self.end_span(start), ZERO)
            .expect("flat buffer fits")
    }

    /// `JSXElement` :
    ///   `JSXSelfClosingElement`
    ///   `JSXOpeningElement` `JSXChildren_opt` `JSXClosingElement`
    /// `in_jsx_child`:
    ///     used for telling `JSXClosingElement` to parse the next jsx child or not
    ///     true when inside jsx element, false when at top level expression
    fn parse_jsx_element(&mut self, start: u32, in_jsx_child: bool) -> Node {
        let elem_mark = self.flat.mark();
        let opening_mark = self.flat.mark();
        let name = self.parse_jsx_element_name();
        self.parse_jsx_element_rest(elem_mark, opening_mark, start, name, in_jsx_child)
    }

    fn parse_jsx_element_with_first_ident(
        &mut self,
        start: u32,
        name_span: Span,
        name: &'a str,
        contains_dash: bool,
        in_jsx_child: bool,
    ) -> Node {
        let elem_mark = self.flat.mark();
        let opening_mark = self.flat.mark();
        let name_node = self.parse_jsx_element_name_rest(name_span, name, contains_dash);
        self.parse_jsx_element_rest(elem_mark, opening_mark, start, name_node, in_jsx_child)
    }

    /// Parse the rest of a `JSXElement` after the `JSXElementName` of its opening element.
    fn parse_jsx_element_rest(
        &mut self,
        elem_mark: crate::Mark,
        opening_mark: crate::Mark,
        start: u32,
        opening_name: Node,
        in_jsx_child: bool,
    ) -> Node {
        let self_closing = self.parse_jsx_opening_element(opening_mark, start, in_jsx_child);
        if !self_closing {
            let closing = self.parse_jsx_children_and_closing(in_jsx_child);
            match closing {
                JSXClosing::Element { name: closing_name, .. } => {
                    if !self.jsx_element_name_eq(opening_name, closing_name) {
                        let opening_span = self.flat.span(opening_name);
                        self.error(diagnostics::jsx_element_no_match(
                            opening_span,
                            self.flat.span(closing_name),
                            opening_span.source_text(self.source_text),
                        ));
                    }
                }
                JSXClosing::Fragment(f) => {
                    // Got a closing fragment when expecting a closing element
                    let opening_span = self.flat.span(opening_name);
                    return self.jsx_fatal_error(diagnostics::jsx_element_no_match(
                        opening_span,
                        self.flat.span(f),
                        opening_span.source_text(self.source_text),
                    ));
                }
            }
        }
        let mut data = ZERO;
        data.jsx_element.self_closing = self_closing;
        self.flat
            .close(elem_mark, Tag::JsxElement, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    /// `JSXOpeningElement` :
    /// < `JSXElementName` `JSXAttributes_opt` >
    ///
    /// The cursor is after `name`, which was emitted starting at `opening_mark`.
    /// Returns `true` if self-closing.
    fn parse_jsx_opening_element(
        &mut self,
        opening_mark: crate::Mark,
        start: u32,
        in_jsx_child: bool,
    ) -> bool {
        // <Component<TsType> for tsx
        let type_arguments = if self.is_ts { self.try_parse_type_arguments() } else { None };
        self.parse_jsx_attributes();
        let self_closing = self.eat(Kind::Slash);
        if !self_closing || in_jsx_child {
            self.expect_jsx_child(Kind::RAngle);
        } else {
            self.expect(Kind::RAngle);
        }
        let mut data = ZERO;
        data.jsx_opening_element.has_type_arguments = type_arguments.is_some();
        self.flat
            .close(opening_mark, Tag::JsxOpeningElement, self.end_span(start), data)
            .expect("flat buffer fits");
        self_closing
    }

    /// `JSXElementName` :
    ///   `JSXIdentifier`
    ///   `JSXNamespacedName`
    ///   `JSXMemberExpression`
    fn parse_jsx_element_name(&mut self) -> Node {
        let kind = self.cur_kind();
        if kind != Kind::Ident && !kind.is_any_keyword() {
            return self.jsx_unexpected();
        }
        let (name_span, name, contains_dash) = self.bump_jsx_identifier();
        self.parse_jsx_element_name_rest(name_span, name, contains_dash)
    }

    /// Parse the rest of a `JSXElementName` after its first `JSXIdentifier`.
    #[expect(clippy::inline_always)]
    #[inline(always)] // One body for the two ways the first identifier is read.
    fn parse_jsx_element_name_rest(
        &mut self,
        name_span: Span,
        name: &'a str,
        contains_dash: bool,
    ) -> Node {
        // <namespace:property />
        if self.eat(Kind::Colon) {
            let mark = self.flat.mark();
            self.flat.push_text(Tag::JsxIdentifier, name_span, name, 0).expect("flat buffer fits");
            let (_property, _) = self.parse_jsx_identifier();
            return self
                .flat
                .close(mark, Tag::JsxNamespacedName, self.end_span(name_span.start), ZERO)
                .expect("flat buffer fits");
        }

        // <member.foo.bar />
        if self.at(Kind::Dot) {
            return self.parse_jsx_member_expression(name_span, name);
        }

        // Determine if this JSX element name is a reference (component) or an intrinsic element.
        // References (components) are:
        // - ASCII names that start with uppercase letter, `_` or `$`: `<Foo>`, `<_foo>`, `<$foo>`
        // - All non-ASCII names (e.g., Unicode identifiers like `<테스트>`)
        // - Names without hyphens (hyphenated names like `<my-element>` are custom elements)
        // https://babeljs.io/repl#?code_lz=DwMQ9mAED0B8DcAoYAzCMHIPpqnJwAJLhkkA&presets=react
        //
        // The identifier has already been validated by `bump_jsx_identifier`,
        // so it is non-empty and for ASCII characters we know it can only be `a-z`, `A-Z`, `_` or `$`.
        // The 3-arm match below compiles down to a single `cmp` instruction.
        // https://godbolt.org/z/jq3Gd7YrP
        let is_reference = !contains_dash
            && !name.is_empty()
            && match name.as_bytes()[0] {
                // Non-ASCII characters are always treated as references
                b if !b.is_ascii() => true,
                // Matches A-Z, _, $
                b if b < b'a' => true,
                // Matches a-z
                _ => false,
            };

        if is_reference {
            self.flat
                .push_text(Tag::IdentifierReference, name_span, name, 0)
                .expect("flat buffer fits")
        } else if name == "this" {
            self.flat.leaf(Tag::ThisExpression, name_span, ZERO).expect("flat buffer fits")
        } else {
            self.flat.push_text(Tag::JsxIdentifier, name_span, name, 0).expect("flat buffer fits")
        }
    }

    /// `JSXMemberExpression` :
    /// `JSXIdentifier` . `JSXIdentifier`
    /// `JSXMemberExpression` . `JSXIdentifier`
    fn parse_jsx_member_expression(&mut self, object_span: Span, object_name: &'a str) -> Node {
        let start = object_span.start;
        let mark = self.flat.mark();

        if object_name == "this" {
            self.flat.leaf(Tag::ThisExpression, object_span, ZERO).expect("flat buffer fits");
        } else {
            self.flat
                .push_text(Tag::IdentifierReference, object_span, object_name, 0)
                .expect("flat buffer fits");
        }

        let mut node = None;
        while self.eat(Kind::Dot) && self.fatal_error.is_none() {
            // <foo.bar>
            let (ident, contains_dash) = self.parse_jsx_identifier();
            // `<foo.bar- />` is a syntax error.
            if contains_dash {
                let error = diagnostics::identifier_expected_jsx_no_hyphen(self.flat.span(ident));
                return self.jsx_fatal_error(error);
            }
            node = Some(
                self.flat
                    .close(mark, Tag::JsxMemberExpression, self.end_span(start), ZERO)
                    .expect("flat buffer fits"),
            );
        }

        if let Some(node) = node {
            return node;
        }

        self.jsx_unexpected()
    }

    /// `JSXChildren` :
    ///   `JSXChild` `JSXChildren_opt`
    /// Parses children and the closing element/fragment in one pass.
    /// Emits children and the closing tag directly into `self.flat`.
    fn parse_jsx_children_and_closing(&mut self, in_jsx_child: bool) -> JSXClosing {
        loop {
            if self.fatal_error.is_some() {
                // Return dummy closing fragment on fatal error
                let node = self
                    .flat
                    .leaf(Tag::JsxClosingFragment, self.cur_token().span(), ZERO)
                    .expect("flat buffer fits");
                return JSXClosing::Fragment(node);
            }

            match self.cur_kind() {
                Kind::LAngle => {
                    let start = self.cur_start();
                    self.bump_any(); // bump `<`
                    let kind = self.cur_kind();

                    // <> open nested fragment
                    if kind == Kind::RAngle {
                        let _ = self.parse_jsx_fragment(start, true);
                    } else if kind == Kind::Ident || kind.is_any_keyword() {
                        // <ident open nested element
                        let _ = self.parse_jsx_element(start, true);
                    } else if kind == Kind::Slash {
                        // </ closing tag - parse it inline and return
                        self.bump_any(); // bump `/`
                        return self.parse_jsx_closing_inline(start, in_jsx_child);
                    } else {
                        // Unexpected token after `<`
                        let node = self.jsx_unexpected();
                        return JSXClosing::Fragment(node);
                    }
                }
                Kind::LCurly => {
                    let start = self.cur_start();
                    self.bump_any(); // bump `{`

                    // {...expr}
                    if self.eat(Kind::Dot3) {
                        let _ = self.parse_jsx_spread_child(start);
                    } else {
                        // {expr}
                        let _ =
                            self.parse_jsx_expression_container(start, /* in_jsx_child */ true);
                    }
                }
                // text
                Kind::JSXText => {
                    let _ = self.parse_jsx_text();
                }
                _ => {
                    // Unexpected token in JSX children
                    let node = self.jsx_unexpected();
                    return JSXClosing::Fragment(node);
                }
            }
        }
    }

    /// Parses the closing element or fragment after `</` has been consumed.
    fn parse_jsx_closing_inline(&mut self, open_angle_start: u32, in_jsx_child: bool) -> JSXClosing {
        if self.at(Kind::RAngle) {
            // Closing fragment: </>
            if in_jsx_child {
                self.advance_for_jsx_child();
            } else {
                self.advance(Kind::RAngle);
            }
            let node = self
                .flat
                .leaf(Tag::JsxClosingFragment, self.end_span(open_angle_start), ZERO)
                .expect("flat buffer fits");
            JSXClosing::Fragment(node)
        } else {
            // Closing element: </name>
            let flat_cp = self.flat.checkpoint(0);
            let mark = self.flat.mark();
            let name = self.parse_jsx_element_name();
            if in_jsx_child {
                self.expect_jsx_child(Kind::RAngle);
            } else {
                self.expect(Kind::RAngle);
            }
            let node = self
                .flat
                .close(mark, Tag::JsxClosingElement, self.end_span(open_angle_start), ZERO)
                .expect("flat buffer fits");
            JSXClosing::Element { node, name, flat_cp }
        }
    }

    ///   { `JSXChildExpression_opt` }
    fn parse_jsx_expression_container(&mut self, start: u32, in_jsx_child: bool) -> Node {
        let mark = self.flat.mark();
        if self.at(Kind::RCurly) {
            if in_jsx_child {
                self.advance_for_jsx_child();
            } else {
                self.advance(Kind::RCurly);
            }
            let span = self.end_span(start);

            // Empty expression is not allowed in JSX attribute value
            // e.g. `<C attr={} />`
            if !in_jsx_child {
                self.error(diagnostics::jsx_attribute_value_empty_expression(span));
            }

            // Handle comment between curly braces (ex. `{/* comment */}`)
            //                                            ^^^^^^^^^^^^^ span
            self.flat
                .leaf(Tag::JsxEmptyExpression, Span::new(span.start + 1, span.end - 1), ZERO)
                .expect("flat buffer fits");
        } else {
            let expr_start = self.cur_start();
            let expr = self.context_add(Context::In, Self::parse_expr);
            // JSX expressions may not use an unparenthesized comma operator.
            if self.flat.tag(expr) == Tag::SequenceExpression && self.flat.start(expr) == expr_start
            {
                self.error(diagnostics::jsx_expressions_may_not_use_the_comma_operator(
                    self.flat.span(expr),
                ));
            }
            if in_jsx_child {
                self.expect_jsx_child(Kind::RCurly);
            } else {
                self.expect(Kind::RCurly);
            }
        }

        self.flat
            .close(mark, Tag::JsxExpressionContainer, self.end_span(start), ZERO)
            .expect("flat buffer fits")
    }

    /// `JSXChildExpression` :
    ///   { ... `AssignmentExpression` }
    fn parse_jsx_spread_child(&mut self, start: u32) -> Node {
        let mark = self.flat.mark();
        let _expr = self.context_add(Context::In, Self::parse_expr);
        self.expect_jsx_child(Kind::RCurly);
        self.flat
            .close(mark, Tag::JsxSpreadChild, self.end_span(start), ZERO)
            .expect("flat buffer fits")
    }

    /// `JSXAttributes` :
    ///   `JSXSpreadAttribute` `JSXAttributes_opt`
    ///   `JSXAttribute` `JSXAttributes_opt`
    fn parse_jsx_attributes(&mut self) {
        loop {
            let kind = self.cur_kind();
            if matches!(kind, Kind::LAngle | Kind::RAngle | Kind::Slash)
                || self.fatal_error.is_some()
            {
                break;
            }
            match kind {
                Kind::LCurly => {
                    let _ = self.parse_jsx_spread_attribute();
                }
                _ => {
                    let _ = self.parse_jsx_attribute();
                }
            }
        }
    }

    /// `JSXAttribute` :
    ///   `JSXAttributeName` `JSXAttributeInitializer_opt`
    fn parse_jsx_attribute(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let _name = self.parse_jsx_attribute_name();
        let has_value = if self.at(Kind::Eq) {
            self.advance_for_jsx_attribute_value();
            let _ = self.parse_jsx_attribute_value();
            true
        } else {
            false
        };
        let mut data = ZERO;
        data.jsx_attribute.has_value = has_value;
        self.flat
            .close(mark, Tag::JsxAttribute, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    /// `JSXSpreadAttribute` :
    ///   { ... `AssignmentExpression` }
    fn parse_jsx_spread_attribute(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `{`
        self.expect(Kind::Dot3);
        let _argument = self.context(
            Context::In,
            Context::Decorator,
            Self::parse_assignment_expression_or_higher,
        );
        self.expect(Kind::RCurly);
        self.flat
            .close(mark, Tag::JsxSpreadAttribute, self.end_span(start), ZERO)
            .expect("flat buffer fits")
    }

    /// `JSXAttributeName` :
    ///   `JSXIdentifier`
    ///   `JSXNamespacedName`
    fn parse_jsx_attribute_name(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let (identifier, _) = self.parse_jsx_identifier();

        if self.eat(Kind::Colon) {
            let (_property, _) = self.parse_jsx_identifier();
            return self
                .flat
                .close(mark, Tag::JsxNamespacedName, self.end_span(start), ZERO)
                .expect("flat buffer fits");
        }

        identifier
    }

    fn parse_jsx_attribute_value(&mut self) -> Node {
        match self.cur_kind() {
            Kind::Str => self.parse_known_literal_string(),
            Kind::LCurly => {
                let start = self.cur_start();
                self.bump_any(); // bump `{`
                self.parse_jsx_expression_container(start, /* in_jsx_child */ false)
            }
            Kind::LAngle => {
                let node = self.parse_jsx_expression();
                if matches!(self.flat.tag(node), Tag::JsxFragment | Tag::JsxElement) {
                    node
                } else {
                    self.jsx_unexpected()
                }
            }
            _ => self.jsx_unexpected(),
        }
    }

    /// `JSXIdentifier` :
    ///   `IdentifierStart`
    ///   `JSXIdentifier` `IdentifierPart`
    ///   `JSXIdentifier` [no `WhiteSpace` or Comment here] -
    fn parse_jsx_identifier(
        &mut self,
    ) -> (
        Node, // JSX identifier
        bool, // `true` if contains `-`, or if parsing failed (see below)
    ) {
        let kind = self.cur_kind();
        if kind != Kind::Ident && !kind.is_any_keyword() {
            // Return `contains_dash = true`, so that `parse_jsx_element_name` does not read the first byte
            // of the dummy identifier's empty name. `parse_jsx_member_expression` treats a dash as an error,
            // but on this path its `fatal_error` call is a no-op, because a fatal error has already been recorded.
            return (self.jsx_unexpected(), true);
        }
        let (span, name, contains_dash) = self.bump_jsx_identifier();
        let node =
            self.flat.push_text(Tag::JsxIdentifier, span, name, 0).expect("flat buffer fits");
        (node, contains_dash)
    }

    /// Consume the `JSXIdentifier` at the cursor, which is at an identifier or keyword.
    ///
    /// Returns its span and its name, and `true` if it contains `-`. No node is created.
    #[expect(clippy::inline_always)]
    #[inline(always)] // A piece of `parse_jsx_identifier`, not a call from it.
    fn bump_jsx_identifier(&mut self) -> (Span, &'a str, bool) {
        debug_assert!(self.at(Kind::Ident) || self.cur_kind().is_any_keyword());
        // Re-lexing a dashed name replaces the token, so read its escaped flag first
        let escaped = self.cur_token().escaped();
        // Currently at a valid normal Ident or Keyword, keep on lexing for `-` in `<component-name />`
        let contains_dash = self.continue_lex_jsx_identifier();
        let span = self.cur_token().span();
        let name = self.cur_src();
        // `bump_any` reports an escaped keyword
        if escaped && !self.cur_kind().is_any_keyword() {
            self.error(diagnostics::escaped_jsx_identifier(span));
        }
        self.bump_any();
        (span, name, contains_dash)
    }

    fn parse_jsx_text(&mut self) -> Node {
        let span = self.cur_token().span();
        // `JSXText` has no escapes, so its value is its source text.
        let raw = self.cur_src();
        self.advance(Kind::JSXText);
        self.flat.push_text(Tag::JsxText, span, raw, 0).expect("flat buffer fits")
    }

    fn jsx_element_name_eq(&self, lhs: Node, rhs: Node) -> bool {
        let lhs_tag = self.flat.tag(lhs);
        if lhs_tag != self.flat.tag(rhs) {
            return false;
        }
        match lhs_tag {
            Tag::JsxIdentifier | Tag::IdentifierReference => {
                self.flat.span(lhs).source_text(self.source_text)
                    == self.flat.span(rhs).source_text(self.source_text)
            }
            Tag::ThisExpression => true,
            Tag::JsxNamespacedName | Tag::JsxMemberExpression => {
                let lhs_right = Node(lhs.0 - 1);
                let rhs_right = Node(rhs.0 - 1);
                let lhs_left = Node(lhs_right.0 - self.flat.subtree_size(lhs_right));
                let rhs_left = Node(rhs_right.0 - self.flat.subtree_size(rhs_right));
                self.jsx_element_name_eq(lhs_left, rhs_left)
                    && self.jsx_element_name_eq(lhs_right, rhs_right)
            }
            _ => false,
        }
    }
}
