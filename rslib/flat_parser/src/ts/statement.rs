use oxc_ast::ast::{
    FormalParameterKind, ImportOrExportKind, TSMethodSignatureKind, TSNamespaceDeclarationKind,
    WithClauseKeyword,
};
use oxc_span::{FileExtension, SPAN, Span};

use crate::{
    Context, ParserConfig as Config, ParserImpl, StatementContext,
    diagnostics::{self, ParserDiagnostic},
    flat_builder::{Mark, Node, ZERO},
    js::{FunctionKind, VariableDeclarationParent},
    lexer::Kind,
    modifiers::{ModifierKind, ModifierKinds, Modifiers},
    types::{self, Tag},
};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum CallOrConstructorSignature {
    Call,
    Constructor,
}

impl<'a, C: Config> ParserImpl<'a, C> {
    #[cold]
    pub(super) fn ts_unexpected(&mut self) -> Node {
        self.set_unexpected();
        self.flat.hole(self.cur_start()).expect("flat buffer fits")
    }

    #[cold]
    pub(super) fn ts_fatal_error(&mut self, error: ParserDiagnostic<'a>) -> Node {
        self.set_fatal_error(error);
        self.flat.hole(self.cur_start()).expect("flat buffer fits")
    }

    /* ------------------- Enum ------------------ */
    pub(crate) fn parse_ts_enum_statement(&mut self, stmt_ctx: StatementContext) -> Node {
        let start = self.cur_start();
        let decl = self.context_remove(Context::Await, |p| {
            p.parse_ts_enum_declaration(start, &Modifiers::empty(), false)
        });
        if stmt_ctx.is_single_statement() {
            self.error(diagnostics::declaration_single_statement(self.flat.span(decl)));
        }
        decl
    }

    /// `https://www.typescriptlang.org/docs/handbook/enums.html`
    pub(crate) fn parse_ts_enum_declaration(
        &mut self,
        start: u32,
        modifiers: &Modifiers,
        r#const: bool,
    ) -> Node {
        let mark = self.flat.mark();
        self.bump_any(); // bump `enum`
        let _id = self.parse_ts_type_binding_identifier("Enum");
        let _body = self.parse_ts_enum_body();
        let span = self.end_span(start);
        self.verify_modifiers(
            modifiers,
            ModifierKinds::new([ModifierKind::Declare, ModifierKind::Const]),
            true,
            diagnostics::modifier_cannot_be_used_here,
        );
        let mut data = ZERO;
        data.ts_enum_declaration.is_const = r#const;
        data.ts_enum_declaration.declare = modifiers.contains_declare();
        self.flat
            .close(mark, Tag::TsEnumDeclaration, span, data)
            .expect("flat buffer fits")
    }

    pub(crate) fn parse_ts_enum_body(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.expect(Kind::LCurly);
        let _ = self.context_remove(Context::Await | Context::Yield | Context::TopLevel, |p| {
            p.parse_delimited_list(Kind::RCurly, Kind::Comma, opening_span, |p| {
                let _ = p.parse_ts_enum_member();
            })
        });
        self.expect(Kind::RCurly);
        self.flat
            .close(mark, Tag::TsEnumBody, self.end_span(start), ZERO)
            .expect("flat buffer fits")
    }

    pub(crate) fn parse_ts_enum_member(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let id = self.parse_ts_enum_member_name();
        let name = match self.flat.tag(id) {
            Tag::IdentifierName => None,
            Tag::StringLiteral => self.flat.utf8_text(id),
            Tag::ComputedKey => {
                let inner = Node(id.0 - 1);
                match self.flat.tag(inner) {
                    Tag::StringLiteral => self.flat.utf8_text(inner),
                    Tag::TemplateLiteral => {
                        let element = Node(inner.0 - 1);
                        self.flat.template_element_cooked(element)
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(name) = name
            && matches!(name.as_bytes().first(), Some(b'0'..=b'9' | b'-'))
        {
            use oxc_ecmascript::StringToNumber;
            use oxc_syntax::number::ToJsString;
            let number = name.string_to_number();
            if number.is_finite() && number.to_js_compact_str() == name {
                self.error(diagnostics::enum_member_cannot_have_numeric_name(
                    self.flat.span(id),
                ));
            }
        }
        let has_initializer = if self.eat(Kind::Eq) {
            let _ = self.parse_assignment_expression_or_higher();
            true
        } else {
            false
        };
        let mut data = ZERO;
        data.ts_enum_member.has_initializer = has_initializer;
        self.flat
            .close(mark, Tag::TsEnumMember, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_ts_enum_member_name(&mut self) -> Node {
        match self.cur_kind() {
            Kind::Str => self.parse_known_literal_string(),
            Kind::LBrack => {
                let mark = self.flat.mark();
                let expr = self.parse_computed_property_name();
                match self.flat.tag(expr) {
                    Tag::StringLiteral => self
                        .flat
                        .close(mark, Tag::ComputedKey, self.flat.span(expr), ZERO)
                        .expect("flat buffer fits"),
                    Tag::TemplateLiteral if self.flat.subtree_size(expr) == 2 => self
                        .flat
                        .close(mark, Tag::ComputedKey, self.flat.span(expr), ZERO)
                        .expect("flat buffer fits"),
                    Tag::NumericLiteral => {
                        let error =
                            diagnostics::enum_member_cannot_have_numeric_name(self.flat.span(expr));
                        self.ts_fatal_error(error)
                    }
                    _ => {
                        let error = diagnostics::computed_property_names_not_allowed_in_enums(
                            self.flat.span(expr),
                        );
                        self.ts_fatal_error(error)
                    }
                }
            }
            Kind::NoSubstitutionTemplate | Kind::TemplateHead => {
                let error = diagnostics::computed_property_names_not_allowed_in_enums(
                    self.cur_token().span(),
                );
                self.ts_fatal_error(error)
            }
            kind if kind.is_number() => {
                let error =
                    diagnostics::enum_member_cannot_have_numeric_name(self.cur_token().span());
                self.ts_fatal_error(error)
            }
            _ => self.parse_identifier_name(),
        }
    }

    /* ------------------- Annotation ----------------- */

    pub(crate) fn parse_ts_type_annotation(&mut self) -> Option<Node> {
        if !self.is_ts {
            return None;
        }
        if !self.at(Kind::Colon) {
            return None;
        }
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump ':'
        let _type_annotation = self.parse_ts_type();
        Some(
            self.flat
                .close(mark, Tag::TsTypeAnnotation, self.end_span(start), ZERO)
                .expect("flat buffer fits"),
        )
    }

    pub(crate) fn parse_ts_type_alias_statement(
        &mut self,
        stmt_ctx: StatementContext,
    ) -> Node {
        let start = self.cur_start();
        if self.eat_if_next(|next| next.kind().is_binding_identifier() && !next.is_on_new_line()) {
            let decl = self.context_remove(Context::Await, |p| {
                p.parse_ts_type_alias_declaration(start, &Modifiers::empty())
            });
            if stmt_ctx.is_single_statement() {
                self.error(diagnostics::declaration_single_statement(self.flat.span(decl)));
            }
            return decl;
        }
        self.parse_expression_or_labeled_statement()
    }

    pub(crate) fn parse_ts_type_alias_declaration(
        &mut self,
        start: u32,
        modifiers: &Modifiers,
    ) -> Node {
        let mark = self.flat.mark();
        let _id = self.parse_ts_type_binding_identifier("Type alias");
        let params = self.parse_ts_type_parameters_with_variance();
        // A `const` modifier is only valid on a type parameter of a function, method, or class
        // (TS1277), so reject it on a type alias, e.g. `type T<const U> = ...`.
        if let Some(type_params) = params {
            self.check_no_const_type_parameters(type_params);
        }
        self.expect(Kind::Eq);

        if self.at(Kind::Intrinsic) && self.lexer.peek_token().kind() != Kind::Dot {
            let span = self.cur_token().span();
            self.bump_any();
            self.flat.leaf(Tag::TsIntrinsicKeyword, span, ZERO).expect("flat buffer fits");
        } else {
            let _ = self.parse_ts_type();
        }

        self.asi();
        let span = self.end_span(start);

        self.verify_modifiers(
            modifiers,
            ModifierKinds::new([ModifierKind::Declare]),
            true,
            diagnostics::modifier_cannot_be_used_here,
        );

        let mut data = ZERO;
        data.ts_type_alias_declaration.has_type_parameters = params.is_some();
        data.ts_type_alias_declaration.declare = modifiers.contains_declare();
        self.flat
            .close(mark, Tag::TsTypeAliasDeclaration, span, data)
            .expect("flat buffer fits")
    }

    fn check_no_const_type_parameters(&mut self, type_params: Node) {
        let first = self.flat.subtree_start(type_params);
        let mut end = type_params.0;
        let mut const_spans = Vec::new();
        while end > first {
            let child = Node(end - 1);
            // SAFETY: `child` is a `TsTypeParameter` when its tag matches.
            if self.flat.tag(child) == Tag::TsTypeParameter
                && unsafe { self.flat.data(child).ts_type_parameter }.flags.is_const()
            {
                const_spans.push(self.flat.span(child));
            }
            end -= self.flat.subtree_size(child);
        }
        for span in const_spans.into_iter().rev() {
            self.error(diagnostics::const_type_parameter(span));
        }
    }

    /* ---------------------  Interface  ------------------------ */

    /// Parse a type declaration's binding identifier and reject reserved built-in type names
    /// (`any`, `string`, `number`, ...).
    #[inline]
    pub(crate) fn parse_ts_type_binding_identifier(
        &mut self,
        syntax_name: &'static str,
    ) -> Node {
        let kind = self.cur_kind();
        if kind == Kind::Ident {
            return self.parse_plain_binding_identifier();
        }
        self.parse_ts_type_binding_identifier_slow(kind, syntax_name)
    }

    #[cold]
    fn parse_ts_type_binding_identifier_slow(
        &mut self,
        kind: Kind,
        syntax_name: &'static str,
    ) -> Node {
        let id = self.parse_binding_identifier();
        self.check_reserved_type_name(kind, self.flat.span(id), syntax_name);
        id
    }

    /// A type declaration's name may not be one of the reserved built-in type names
    /// (`any`, `string`, `number`, ...).
    ///
    /// `Kind::Void` is omitted because it is a reserved keyword and is already rejected
    /// before reaching a valid binding identifier.
    #[cold]
    pub(crate) fn check_reserved_type_name(
        &mut self,
        kind: Kind,
        span: Span,
        syntax_name: &'static str,
    ) {
        if matches!(
            kind,
            Kind::Any
                | Kind::Unknown
                | Kind::Never
                | Kind::Number
                | Kind::BigInt
                | Kind::Boolean
                | Kind::String
                | Kind::Symbol
                | Kind::Object
                | Kind::Undefined
        ) {
            self.error(diagnostics::reserved_type_name(span, kind.to_str(), syntax_name));
        }
    }

    pub(crate) fn parse_ts_interface_statement(
        &mut self,
        stmt_ctx: StatementContext,
    ) -> Node {
        let start = self.cur_start();
        if self.eat_if_next(|next| next.kind().is_binding_identifier() && !next.is_on_new_line()) {
            let decl = self.parse_ts_interface_declaration(start, &Modifiers::empty());
            if stmt_ctx.is_single_statement() {
                self.error(diagnostics::declaration_single_statement(self.flat.span(decl)));
            }
            return decl;
        }
        self.parse_expression_or_labeled_statement()
    }

    pub(crate) fn parse_ts_interface_declaration(
        &mut self,
        start: u32,
        modifiers: &Modifiers,
    ) -> Node {
        let mark = self.flat.mark();
        let saved_ctx = self.ctx;
        if self.ctx.has_top_level() {
            self.ctx = self.ctx.and_await(false);
        }
        let _id = self.parse_ts_type_binding_identifier("Interface");
        let type_parameters = self.parse_ts_type_parameters_with_variance();
        if let Some(type_parameters) = type_parameters {
            self.check_no_const_type_parameters(type_parameters);
        }

        let mut seen_extends = false;
        let mut has_extends = false;
        let mut implements_kw_span: Option<Span> = None;
        loop {
            match self.cur_kind() {
                Kind::Extends => {
                    let duplicate_extends = seen_extends;
                    if duplicate_extends {
                        self.error(diagnostics::extends_clause_already_seen(
                            self.cur_token().span(),
                        ));
                    } else if let Some(implements_span) = implements_kw_span {
                        self.error(diagnostics::extends_clause_must_precede_implements(
                            self.cur_token().span(),
                            implements_span,
                        ));
                    }
                    if duplicate_extends {
                        let cp = self.flat.checkpoint(0);
                        let comment_cp = self.comment_checkpoint();
                        let _ = self.parse_ts_interface_extends_clause();
                        self.discard_comments(comment_cp);
                        self.flat.rewind(cp);
                    } else {
                        let extends_mark = self.flat.mark();
                        let _ = self.parse_ts_interface_extends_clause();
                        has_extends = self
                            .flat
                            .close_list(extends_mark, Tag::ExtendsList, ZERO)
                            .expect("flat buffer fits")
                            .is_some();
                        seen_extends = true;
                    }
                }
                Kind::Implements => {
                    if let Some(implements_span) = implements_kw_span {
                        self.error(diagnostics::implements_clause_already_seen(
                            self.cur_token().span(),
                            implements_span,
                        ));
                    }
                    let kw_span = self.cur_token().span();
                    if !self.is_ts {
                        self.error(diagnostics::implements_clause_in_ts(kw_span));
                    }
                    let cp = self.flat.checkpoint(0);
                    let comment_cp = self.comment_checkpoint();
                    let _ = self.parse_ts_implements_clause();
                    self.discard_comments(comment_cp);
                    self.flat.rewind(cp);
                    if implements_kw_span.is_none() {
                        implements_kw_span = Some(kw_span);
                    }
                }
                _ => break,
            }
        }

        let _body = self.parse_ts_interface_body();
        self.ctx = saved_ctx;
        self.verify_modifiers(
            modifiers,
            ModifierKinds::new([ModifierKind::Declare]),
            true,
            |modifier, allowed| match modifier.kind {
                ModifierKind::Abstract => diagnostics::illegal_abstract_modifier(modifier.span()),
                _ => diagnostics::modifier_cannot_be_used_here(modifier, allowed),
            },
        );
        if let Some(implements_kw_span) = implements_kw_span {
            self.error(diagnostics::interface_implements(implements_kw_span));
        }
        let mut data = ZERO;
        data.ts_interface_declaration.has_type_parameters = type_parameters.is_some();
        data.ts_interface_declaration.has_extends = has_extends;
        data.ts_interface_declaration.declare = modifiers.contains_declare();
        self.flat
            .close(mark, Tag::TsInterfaceDeclaration, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_ts_interface_extends_clause(&mut self) -> usize {
        let extends_span = self.cur_token().span();
        self.bump_any(); // bump `extends`

        if self.at(Kind::LCurly) {
            self.error(diagnostics::empty_extends_clause(extends_span));
            return 0;
        }
        let mut count = 0;
        loop {
            let mark = self.flat.mark();
            let start = self.cur_start();
            let has_type_arguments = if self.at(Kind::This)
                || self
                    .cur_kind()
                    .is_identifier_reference(self.ctx.has_yield(), self.ctx.has_await())
            {
                let checkpoint = self.checkpoint();
                let has_this = self.at(Kind::This);
                let _type_name = self.parse_ts_interface_heritage_type_name(mark, start);
                let type_argument = self.try_parse_type_arguments();
                if matches!(
                    self.cur_kind(),
                    Kind::Comma | Kind::LCurly | Kind::Extends | Kind::Implements | Kind::Eof
                ) {
                    if has_this {
                        self.error(diagnostics::interface_extend(self.end_span(start)));
                    }
                    type_argument.is_some()
                } else {
                    self.rewind(checkpoint);
                    let _ = self.parse_invalid_ts_interface_heritage_type_name();
                    false
                }
            } else {
                let _ = self.parse_invalid_ts_interface_heritage_type_name();
                false
            };

            let mut data = ZERO;
            data.ts_interface_heritage.has_type_arguments = has_type_arguments;
            self.flat
                .close(mark, Tag::TsInterfaceHeritage, self.end_span(start), data)
                .expect("flat buffer fits");
            count += 1;

            if !self.at(Kind::Comma) {
                break;
            }
            let comma_span = self.cur_token().span();
            self.bump_any();
            if self.at(Kind::LCurly) {
                self.error(diagnostics::trailing_comma_not_allowed(comma_span));
                break;
            }
        }

        count
    }

    fn parse_ts_interface_heritage_type_name(&mut self, mark: Mark, start: u32) -> Node {
        let left = if self.at(Kind::This) {
            self.bump_any();
            self.flat.leaf(Tag::ThisExpression, self.end_span(start), ZERO).expect("flat buffer fits")
        } else {
            self.parse_identifier_reference()
        };
        if self.at(Kind::Dot) {
            self.parse_ts_qualified_type_name(mark, start, left)
        } else {
            left
        }
    }

    fn parse_invalid_ts_interface_heritage_type_name(&mut self) -> Node {
        let cp = self.flat.checkpoint(0);
        let comment_cp = self.comment_checkpoint();
        let expression = self.parse_assignment_expression_or_higher();
        let expression_span = self.flat.span(expression);
        self.discard_comments(comment_cp);
        self.flat.rewind(cp);
        self.error(diagnostics::interface_extend(expression_span));
        self.flat.leaf(Tag::ThisExpression, SPAN, ZERO).expect("flat buffer fits")
    }

    fn parse_ts_interface_body(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let _ = self.parse_normal_list(Kind::LCurly, Kind::RCurly, |p| {
            let _ = p.parse_ts_type_signature();
        });
        self.flat
            .close(mark, Tag::TsInterfaceBody, self.end_span(start), ZERO)
            .expect("flat buffer fits")
    }

    pub(crate) fn parse_ts_type_signature(&mut self) -> Node {
        let start = self.cur_start();
        let kind = self.cur_kind();

        if matches!(kind, Kind::LParen | Kind::LAngle) {
            return self.parse_signature_member(start, CallOrConstructorSignature::Call);
        }

        if kind == Kind::New
            && self.eat_if_next(|next| matches!(next.kind(), Kind::LParen | Kind::LAngle))
        {
            return self.parse_signature_member(start, CallOrConstructorSignature::Constructor);
        }

        let modifiers = self.parse_modifiers(
            /* permit_const_as_modifier */ true,
            /* stop_on_start_of_class_static_block */ false,
        );

        if self.is_index_signature() {
            self.verify_modifiers(
                &modifiers,
                ModifierKinds::new([ModifierKind::Readonly]),
                true,
                diagnostics::cannot_appear_on_an_index_signature,
            );
            return self.parse_index_signature_declaration(start, &modifiers);
        }

        if self.parse_contextual_modifier(Kind::Get) {
            return self.parse_getter_setter_signature_member(
                start,
                TSMethodSignatureKind::Get,
                &modifiers,
            );
        }

        if self.parse_contextual_modifier(Kind::Set) {
            return self.parse_getter_setter_signature_member(
                start,
                TSMethodSignatureKind::Set,
                &modifiers,
            );
        }

        self.verify_modifiers(
            &modifiers,
            ModifierKinds::new([ModifierKind::Readonly]),
            true,
            diagnostics::cannot_appear_on_a_type_member,
        );

        self.parse_property_or_method_signature(start, &modifiers)
    }

    pub(crate) fn is_index_signature(&mut self) -> bool {
        if !self.at(Kind::LBrack) {
            return false;
        }
        let checkpoint = self.lexer.checkpoint();
        let is_index = self.is_unambiguously_index_signature();
        self.lexer.rewind(checkpoint);
        is_index
    }

    fn is_unambiguously_index_signature(&mut self) -> bool {
        let mut kind = self.lexer.next_token().kind();
        if kind == Kind::Dot3 {
            return true;
        }
        if kind.is_modifier_kind() {
            kind = self.lexer.next_token().kind();
            if kind.is_binding_identifier() {
                return true;
            }
        } else if !kind.is_binding_identifier() {
            return false;
        } else {
            kind = self.lexer.next_token().kind();
        }
        if matches!(kind, Kind::Colon | Kind::Comma) {
            return true;
        }
        if kind != Kind::Question {
            return false;
        }
        matches!(self.lexer.next_token().kind(), Kind::Colon | Kind::Comma | Kind::RBrack)
    }

    /* ----------------------- Namespace & Module ----------------------- */

    fn parse_ts_module_declaration(&mut self, start: u32, modifiers: &Modifiers) -> Node {
        let kind = if self.eat(Kind::Namespace) {
            TSNamespaceDeclarationKind::Namespace
        } else {
            self.expect(Kind::Module);
            if self.at(Kind::Str) {
                return self.parse_ambient_external_module_declaration(start, modifiers);
            }
            TSNamespaceDeclarationKind::Module
        };
        let mark = self.flat.mark();
        let _id = self.parse_binding_identifier();
        self.parse_module_or_namespace_declaration(mark, start, kind, modifiers)
    }

    fn parse_ambient_external_module_declaration(
        &mut self,
        start: u32,
        modifiers: &Modifiers,
    ) -> Node {
        let mark = self.flat.mark();
        let id = self.parse_known_literal_string();
        if !self.ctx.has_ambient() {
            self.error(diagnostics::quoted_module_name_only_allowed_in_ambient_module(
                self.flat.span(id),
            ));
        }
        if self.eat(Kind::With) {
            let _attributes = self.parse_ts_module_declaration_attributes();
        }
        let has_body = if self.at(Kind::LCurly) {
            // External module body (`declare module "x" {}`); `import`/`export` are allowed here.
            let _ = self.parse_ts_module_block(StatementContext::TSModule);
            true
        } else {
            self.asi();
            false
        };
        self.verify_modifiers(
            modifiers,
            ModifierKinds::new([ModifierKind::Declare]),
            true,
            diagnostics::modifier_cannot_be_used_here,
        );
        let mut data = ZERO;
        data.ts_external_module_declaration.has_body = has_body;
        data.ts_external_module_declaration.declare = modifiers.contains_declare();
        self.flat
            .close(mark, Tag::TsExternalModuleDeclaration, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_ts_module_declaration_attributes(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let _ = self.parse_normal_list(Kind::LCurly, Kind::RCurly, |p| {
            let _ = p.parse_ts_module_declaration_attribute();
        });
        let mut data = ZERO;
        data.with_clause.keyword = crate::convert::with_clause_keyword(WithClauseKeyword::With);
        self.flat
            .close(mark, Tag::WithClause, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_ts_module_declaration_attribute(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        if self.parse_contextual_modifier(Kind::Readonly) {
            self.error(diagnostics::import_attribute_cannot_be_readonly(self.end_span(start)));
        }
        match self.cur_kind() {
            Kind::Str => {
                let key_span = self.cur_token().span();
                let is_resolution_mode = self.cur_js_string() == "resolution-mode";
                let _key = self.parse_known_literal_string();
                if is_resolution_mode {
                    self.error(diagnostics::invalid_ts_import_attribute_key(key_span));
                }
            }
            kind if kind.is_identifier_name() => {
                let _key = self.parse_identifier_name();
            }
            _ => return self.ts_unexpected(),
        };
        self.expect(Kind::Colon);
        match self.cur_kind() {
            Kind::Str => {
                let _value = self.parse_known_literal_string();
            }
            Kind::NoSubstitutionTemplate | Kind::TemplateHead => {
                let cp = self.flat.checkpoint(0);
                let template = self.parse_template_literal(false);
                let span = self.flat.span(template);
                self.orphan_comments(span);
                self.flat.rewind(cp);
                self.error(diagnostics::ts_import_attribute_value_must_be_string_literal(span));
                // Recover with a placeholder since attribute values can only be string literals.
                let _value = self
                    .flat
                    .push_text(Tag::StringLiteral, span, "", 1)
                    .expect("flat buffer fits");
            }
            _ => {
                return self.ts_fatal_error(
                    diagnostics::ts_import_attribute_value_must_be_string_literal(
                        self.cur_token().span(),
                    ),
                );
            }
        }
        let span = self.end_span(start);
        self.parse_type_member_semicolon();
        self.flat.close(mark, Tag::ImportAttribute, span, ZERO).expect("flat buffer fits")
    }

    /// Validate a statement that appears directly in an *internal* namespace body
    /// (`namespace N {}` / `module N {}`). Module-referencing `import`/`export` forms are not
    /// permitted there. Called inline from `parse_statement_list_item` while `Context::TsNamespace`
    /// is set, so the body is never iterated a second time. External modules
    /// (`declare module "x" {}`) never set the flag, so they remain unrestricted.
    pub(crate) fn check_namespace_body_statement(&mut self, stmt: Node) {
        let span = self.flat.span(stmt);
        match self.flat.tag(stmt) {
            Tag::ExportDefaultDeclaration => {
                self.error(diagnostics::default_export_in_namespace(span));
            }
            Tag::TsExportAssignment => {
                self.error(diagnostics::export_assignment_in_namespace(span));
            }
            // `export { ... } from "..."` (re-export from a module). A bare `export { ... }`
            // with no module source re-exports locals and is allowed in a namespace.
            Tag::ExportFromDeclaration | Tag::ExportAllDeclaration => {
                self.error(diagnostics::export_in_namespace(span));
            }
            // `export import x = require("...")` is wrapped in an export declaration.
            Tag::ExportDeclaration => {
                let decl = Node(stmt.0 - 1);
                if self.flat.tag(decl) == Tag::TsImportEqualsDeclaration {
                    let module_ref = Node(decl.0 - 1);
                    if self.flat.tag(module_ref) == Tag::TsExternalModuleReference {
                        self.error(diagnostics::import_in_namespace(span));
                    }
                }
            }
            Tag::TsNamespaceExportDeclaration => {
                self.error(diagnostics::global_export_in_namespace(span));
            }
            // ES `import "..."` / `import ... from "..."`.
            Tag::ImportDeclaration => {
                self.error(diagnostics::import_in_namespace(span));
            }
            // `import x = require("...")` references a module; `import x = A.B` is allowed.
            Tag::TsImportEqualsDeclaration => {
                let module_ref = Node(stmt.0 - 1);
                if self.flat.tag(module_ref) == Tag::TsExternalModuleReference {
                    self.error(diagnostics::import_in_namespace(span));
                }
            }
            _ => {}
        }
    }

    fn parse_ts_module_block(&mut self, stmt_ctx: StatementContext) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.expect(Kind::LCurly);
        // Remove TopLevel context for module block
        let (has_directives, has_use_strict) = self.context_remove(Context::TopLevel, |p| {
            p.parse_directives_and_statements(stmt_ctx)
        });
        self.expect(Kind::RCurly);
        let mut data = ZERO;
        data.ts_module_block.has_directives = has_directives;
        data.ts_module_block.has_use_strict = has_use_strict;
        self.flat
            .close(mark, Tag::TsModuleBlock, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_module_or_namespace_declaration(
        &mut self,
        mark: Mark,
        start: u32,
        kind: TSNamespaceDeclarationKind,
        modifiers: &Modifiers,
    ) -> Node {
        if self.eat(Kind::Dot) {
            let nested_mark = self.flat.mark();
            let nested_start = self.cur_start();
            if self.cur_kind().is_identifier_name() {
                let token = self.cur_token();
                let span = token.span();
                let name =
                    if token.escaped() { self.cur_string() } else { self.token_source(&token) };
                self.advance(Kind::Ident);
                self.flat
                    .push_text(Tag::BindingIdentifier, span, name, 0)
                    .expect("flat buffer fits");
            } else {
                let _ = self.ts_unexpected();
            }
            let _ = self.parse_module_or_namespace_declaration(
                nested_mark,
                nested_start,
                kind,
                &Modifiers::empty(),
            );
        } else {
            // Internal namespace body — validate each statement inline as it is parsed
            // (see `check_namespace_body_statement`), avoiding a second pass over the body.
            let _ = self.parse_ts_module_block(StatementContext::TSNamespace);
        }
        self.verify_modifiers(
            modifiers,
            ModifierKinds::new([ModifierKind::Declare]),
            true,
            diagnostics::modifier_cannot_be_used_here,
        );
        let mut data = ZERO;
        data.ts_namespace_declaration.kind = crate::convert::ts_namespace_declaration_kind(kind);
        data.ts_namespace_declaration.declare = modifiers.contains_declare();
        self.flat
            .close(mark, Tag::TsNamespaceDeclaration, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    fn parse_ts_global_declaration(&mut self, start: u32, modifiers: &Modifiers) -> Node {
        let mark = self.flat.mark();
        let keyword_start = self.cur_start();
        self.expect(Kind::Global);

        let _body = self.parse_ts_module_block(StatementContext::TSModule);

        self.verify_modifiers(
            modifiers,
            ModifierKinds::new([ModifierKind::Declare]),
            true,
            diagnostics::modifier_cannot_be_used_here,
        );

        let span = self.end_span(start);
        let mut data = ZERO;
        data.ts_global_declaration.keyword = types::GlobalKeyword::new()
            .with_declare(modifiers.contains_declare())
            .with_global_offset(keyword_start - span.start);
        self.flat
            .close(mark, Tag::TsGlobalDeclaration, span, data)
            .expect("flat buffer fits")
    }

    /* ----------------------- declare --------------------- */

    pub(crate) fn parse_ts_declaration_statement(
        &mut self,
        start: u32,
        stmt_ctx: StatementContext,
    ) -> Node {
        let reserved_ctx = self.ctx;
        let modifiers = self.eat_modifiers_before_declaration();
        if let Some(modifier) = modifiers.get(ModifierKind::Declare)
            && reserved_ctx.has_ambient()
            && !reserved_ctx.has_top_level()
        {
            self.error(diagnostics::declare_in_ambient_context(modifier.span()));
        }
        self.ctx = self
            .ctx
            .union_ambient_if(modifiers.contains_declare())
            .and_await(modifiers.contains_async());
        let decorators_mark = self.flat.mark();
        let decl = self.parse_declaration(start, &modifiers, decorators_mark);
        self.ctx = reserved_ctx;
        // A TypeScript declaration (`interface`, `type`, `enum`, `namespace`, …) is a
        // `Declaration`, not a `Statement`, so it cannot stand alone as the body of
        // `if`/`for`/`while`/`with`/a label — it must be wrapped in a block.
        if stmt_ctx.is_single_statement() {
            self.error(diagnostics::declaration_single_statement(self.flat.span(decl)));
        }
        decl
    }

    pub(crate) fn parse_declaration(
        &mut self,
        start: u32,
        modifiers: &Modifiers,
        decorators_mark: Mark,
    ) -> Node {
        let kind = self.cur_kind();
        if kind != Kind::Class && decorators_mark.0 < self.flat.mark().0 {
            let mut end = self.flat.mark().0;
            let mut spans = Vec::new();
            while end > decorators_mark.0 {
                let child = Node(end - 1);
                if self.flat.tag(child) == Tag::Decorator {
                    spans.push(self.flat.span(child));
                }
                end -= self.flat.subtree_size(child);
            }
            for span in spans.into_iter().rev() {
                self.error(diagnostics::decorators_are_not_valid_here(span));
            }
        }
        match kind {
            Kind::Var | Kind::Let | Kind::Const => {
                let decl_kind = self.get_variable_declaration_kind();
                self.bump_any();
                if kind == Kind::Const && self.is_ts && self.at(Kind::Enum) {
                    return self.parse_ts_enum_declaration(start, modifiers, true);
                }
                self.verify_modifiers(
                    modifiers,
                    ModifierKinds::new([ModifierKind::Declare]),
                    true,
                    diagnostics::modifier_cannot_be_used_here,
                );
                self.parse_variable_declaration(
                    start,
                    decl_kind,
                    VariableDeclarationParent::Statement,
                    modifiers.contains_declare(),
                )
            }
            Kind::Using if self.is_using_declaration() => {
                self.expect(Kind::Using);
                let token = self.cur_token();
                let identifier =
                    if token.escaped() { self.cur_string() } else { self.token_source(&token) };
                self.advance(self.cur_kind());
                self.ts_fatal_error(diagnostics::using_declaration_cannot_be_exported(
                    identifier,
                    self.end_span(start),
                ))
            }
            Kind::Await if self.is_using_statement() => {
                self.expect(Kind::Await);
                self.expect(Kind::Using);
                let token = self.cur_token();
                let identifier =
                    if token.escaped() { self.cur_string() } else { self.token_source(&token) };
                self.advance(self.cur_kind());
                self.ts_fatal_error(diagnostics::using_declaration_cannot_be_exported(
                    identifier,
                    self.end_span(start),
                ))
            }
            Kind::Class => self.parse_class_declaration(start, modifiers, decorators_mark),
            Kind::Import => {
                self.verify_modifiers(
                    modifiers,
                    ModifierKinds::new([ModifierKind::Export]),
                    true,
                    |modifier, allowed| match modifier.kind {
                        ModifierKind::Declare => {
                            diagnostics::declare_modifier_on_import(modifier.span())
                        }
                        ModifierKind::Abstract => {
                            diagnostics::illegal_abstract_modifier(modifier.span())
                        }
                        _ => diagnostics::modifier_cannot_be_used_here(modifier, allowed),
                    },
                );
                let mark = self.flat.mark();
                self.bump_any();
                let token = self.cur_token();
                let mut import_kind = ImportOrExportKind::Value;
                let cp = self.flat.checkpoint(0);
                let _identifier = self.parse_binding_identifier();
                if self.is_ts
                    && token.kind() == Kind::Type
                    && self.cur_kind().is_binding_identifier()
                {
                    // `import type something ...`
                    self.flat.rewind(cp);
                    let _ = self.parse_known_binding_identifier();
                    import_kind = ImportOrExportKind::Type;
                }
                self.parse_ts_import_equals_declaration(mark, import_kind, start)
            }
            Kind::Module | Kind::Namespace if self.is_ts => {
                self.parse_ts_module_declaration(start, modifiers)
            }
            Kind::Global if self.is_ts => self.parse_ts_global_declaration(start, modifiers),
            Kind::Type if self.is_ts => {
                self.bump_any();
                self.parse_ts_type_alias_declaration(start, modifiers)
            }
            Kind::Enum if self.is_ts => self.parse_ts_enum_declaration(start, modifiers, false),
            Kind::Interface if self.is_ts => {
                self.bump_any();
                self.parse_ts_interface_declaration(start, modifiers)
            }
            _ if self.at_function_with_async() => {
                let declare = modifiers.contains(ModifierKind::Declare);
                if declare {
                    self.parse_ts_declare_function(start, modifiers)
                } else if self.is_ts {
                    self.parse_ts_function_impl(start, FunctionKind::Declaration, modifiers)
                } else {
                    let start = self.cur_start();
                    let r#async = self.eat(Kind::Async);
                    self.parse_function_impl(start, r#async, FunctionKind::Declaration)
                }
            }
            _ => self.ts_unexpected(),
        }
    }

    pub(crate) fn parse_ts_declare_function(
        &mut self,
        start: u32,
        modifiers: &Modifiers,
    ) -> Node {
        let r#async = modifiers.contains(ModifierKind::Async);
        self.expect(Kind::Function);
        let generator = self.eat(Kind::Star).then_some(self.prev_token_end - 1);
        let func_kind = FunctionKind::TSDeclaration;
        let id = self.parse_function_id(func_kind, r#async, generator.is_some());
        self.parse_function(
            start,
            id,
            r#async,
            generator,
            func_kind,
            FormalParameterKind::FormalParameter,
            modifiers,
        )
    }

    pub(crate) fn parse_ts_type_assertion(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.expect(Kind::LAngle);
        let _type_annotation = self.parse_ts_type();
        self.expect(Kind::RAngle);
        let lhs_start = self.cur_start();
        let _expression = self.parse_unary_expression_or_higher(lhs_start);
        let span = self.end_span(start);

        if matches!(self.source_type.extension(), Some(FileExtension::Mts | FileExtension::Cts)) {
            self.error(diagnostics::jsx_type_assertion_in_mts_cts(span));
        }

        self.flat.close(mark, Tag::TsTypeAssertion, span, ZERO).expect("flat buffer fits")
    }

    pub(crate) fn parse_ts_import_equals_declaration(
        &mut self,
        mark: Mark,
        import_kind: ImportOrExportKind,
        start: u32,
    ) -> Node {
        self.expect(Kind::Eq);

        let reference_mark = self.flat.mark();
        let reference_start = self.cur_start();
        let is_external =
            if self.at(Kind::Require) && self.eat_if_next(|next| next.kind() == Kind::LParen) {
                self.advance(Kind::LParen);
                let _expression = self.parse_literal_string();
                self.expect(Kind::RParen);
                // `import x = require("x")` makes a TypeScript source a module, like `export =`.
                if self.ctx.has_top_level() {
                    self.module_record_builder.set_module_syntax();
                }
                self.flat
                    .close(
                        reference_mark,
                        Tag::TsExternalModuleReference,
                        self.end_span(reference_start),
                        ZERO,
                    )
                    .expect("flat buffer fits");
                true
            } else {
                let _ = self.parse_ts_module_reference(reference_start);
                false
            };

        self.asi();

        let span = self.end_span(start);

        if !self.is_ts {
            self.error(diagnostics::import_equals_can_only_be_used_in_typescript_files(span));
        }
        // `import type Foo = Bar.Baz` is not allowed; `import type Foo = require('./foo')` is.
        if import_kind.is_type() && !is_external {
            self.error(diagnostics::import_alias_cannot_use_import_type(span));
        }

        let mut data = ZERO;
        data.ts_import_equals_declaration.kind = crate::convert::import_or_export_kind(import_kind);
        self.flat
            .close(mark, Tag::TsImportEqualsDeclaration, span, data)
            .expect("flat buffer fits")
    }

    /// Parse `TSModuleReference` for `import x = foo` or `import x = foo.bar`.
    ///
    /// Reports reserved words such as `this` or `true` in any part of the name, and parses them
    /// as identifiers to recover.
    fn parse_ts_module_reference(&mut self, start: u32) -> Node {
        let mark = self.flat.mark();
        self.check_ts_module_reference_name();
        if !self.cur_kind().is_identifier_name() {
            return self.ts_unexpected();
        }
        let mut result = self.parse_identifier_leaf(Tag::IdentifierReference);
        while self.eat(Kind::Dot) {
            self.check_ts_module_reference_name();
            let _right = self.parse_identifier_name();
            result = self
                .flat
                .close(mark, Tag::TsQualifiedName, self.end_span(start), ZERO)
                .expect("flat buffer fits");
        }
        result
    }

    fn check_ts_module_reference_name(&mut self) {
        let kind = self.cur_kind();
        // TypeScript accepts `await` and `yield` here.
        if kind.is_reserved_keyword() && !matches!(kind, Kind::Await | Kind::Yield) {
            self.error(diagnostics::identifier_reserved_word(
                self.cur_token().span(),
                kind.to_str(),
            ));
        }
    }

    pub(crate) fn parse_ts_this_parameter(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any();

        let type_annotation = self.parse_ts_type_annotation();
        let mut data = ZERO;
        data.ts_this_parameter.has_type_annotation = type_annotation.is_some();
        self.flat
            .close(mark, Tag::TsThisParameter, self.end_span(start), data)
            .expect("flat buffer fits")
    }

    /// Check if the parser is at the start of a TypeScript declaration.
    pub(crate) fn at_start_of_ts_declaration(&mut self) -> bool {
        let mut kind = self.cur_kind();
        match kind {
            Kind::Var | Kind::Let | Kind::Const | Kind::Function | Kind::Class | Kind::Enum => {
                return true;
            }
            Kind::Interface
            | Kind::Type
            | Kind::Module
            | Kind::Namespace
            | Kind::Abstract
            | Kind::Accessor
            | Kind::Async
            | Kind::Declare
            | Kind::Private
            | Kind::Protected
            | Kind::Public
            | Kind::Readonly
            | Kind::Global
            | Kind::Import
            | Kind::Export
            | Kind::Static => {}
            _ => return false,
        }

        let checkpoint = self.lexer.checkpoint();
        let result = loop {
            match kind {
                Kind::Var | Kind::Let | Kind::Const | Kind::Function | Kind::Class | Kind::Enum => {
                    break true;
                }
                Kind::Interface | Kind::Type => {
                    let next = self.lexer.next_token();
                    break next.kind().is_binding_identifier() && !next.is_on_new_line();
                }
                Kind::Module | Kind::Namespace => {
                    let next = self.lexer.next_token();
                    break !next.is_on_new_line()
                        && (next.kind().is_binding_identifier() || next.kind() == Kind::Str);
                }
                Kind::Abstract
                | Kind::Accessor
                | Kind::Async
                | Kind::Declare
                | Kind::Private
                | Kind::Protected
                | Kind::Public
                | Kind::Readonly => {
                    let next = self.lexer.next_token();
                    if next.is_on_new_line() {
                        break false;
                    }
                    kind = next.kind();
                }
                Kind::Global => {
                    break matches!(
                        self.lexer.next_token().kind(),
                        Kind::Ident | Kind::LCurly | Kind::Export
                    );
                }
                Kind::Import => {
                    let next = self.lexer.next_token().kind();
                    break matches!(next, Kind::Str | Kind::Star | Kind::LCurly)
                        || next.is_identifier();
                }
                Kind::Export => {
                    let mut next = self.lexer.next_token().kind();
                    if next == Kind::Type {
                        next = self.lexer.next_token().kind();
                    }
                    // This allows constructs like
                    // `export *`, `export default`, `export {}`, `export = {}` along with all
                    // export [declaration]
                    if matches!(
                        next,
                        Kind::Eq | Kind::Star | Kind::Default | Kind::LCurly | Kind::At | Kind::As
                    ) {
                        break true;
                    }
                    kind = next;
                }
                Kind::Static => {
                    kind = self.lexer.next_token().kind();
                }
                _ => break false,
            }
        };
        self.lexer.rewind(checkpoint);
        result
    }
}
