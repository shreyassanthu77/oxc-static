use oxc_allocator::GetAllocator;
use oxc_ast::ast::{ImportOrExportKind, ImportPhase, WithClauseKeyword};
use oxc_span::Span;
use oxc_str::JSStr;
use oxc_syntax::module_record::{
    DynamicImport, ExportEntry, ExportExportName, ExportImportName, ExportLocalName, ImportEntry,
    ImportImportName, NameSpan,
};
use rustc_hash::FxHashMap;

use super::FunctionKind;
use crate::{
    Context, FlatCheckpoint, Mark, Node, ParserConfig as Config, ParserImpl, StatementContext, Tag,
    ZERO, diagnostics, flat_builder,
    lexer::Kind,
    modifiers::{Modifier, ModifierKind, Modifiers},
    types::ImportFlags,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportOrExport {
    /// Some kind of `import` statement/declaration
    Import,
    /// Some kind of `export` statement/declaration
    Export,
}

#[derive(Clone, Copy)]
enum ParsedModuleExportName<'a> {
    Identifier(Span, &'a str),
    String(Span, JSStr<'a>),
}

impl<'a> ParsedModuleExportName<'a> {
    fn span(self) -> Span {
        match self {
            Self::Identifier(span, _) | Self::String(span, _) => span,
        }
    }

    fn is_identifier(self) -> bool {
        matches!(self, Self::Identifier(..))
    }

    fn name_str(self) -> &'a str {
        match self {
            Self::Identifier(_, s) => s,
            Self::String(_, js) => js.as_str().unwrap_or(""),
        }
    }

    fn emit<C: Config>(self, p: &mut ParserImpl<'a, C>) -> Node {
        match self {
            Self::Identifier(span, name) => {
                p.flat.push_text(Tag::IdentifierName, span, name, 0).expect("flat buffer")
            }
            Self::String(span, value) => p
                .flat
                .push_text_bytes(Tag::StringLiteral, span, value.as_bytes(), 1)
                .expect("flat buffer"),
        }
    }
}

struct ExportSpecifierInfo<'a> {
    span: Span,
    is_type: bool,
    local_node: Option<Node>,
    local: ParsedModuleExportName<'a>,
    exported: ParsedModuleExportName<'a>,
}

impl<'a, C: Config> ParserImpl<'a, C> {
    /// [Import Call](https://tc39.es/ecma262/#sec-import-calls)
    /// `ImportCall` : import ( `AssignmentExpression` )
    pub(crate) fn parse_import_expression(
        &mut self,
        start: u32,
        phase: Option<ImportPhase>,
    ) -> Node {
        let mark = self.flat.mark();
        self.expect(Kind::LParen);
        if self.eat(Kind::RParen) {
            let error = diagnostics::import_requires_a_specifier(self.end_span(start));
            return self.fatal_node(error);
        }
        let has_in = self.ctx.has_in();
        self.ctx = self.ctx.and_in(true);
        let expression = self.parse_import_argument();
        let has_options = if self.eat(Kind::Comma) && !self.at(Kind::RParen) {
            let _options = self.parse_import_argument();
            true
        } else {
            false
        };
        // Allow trailing comma
        self.bump(Kind::Comma);
        if !self.eat(Kind::RParen) {
            let error = diagnostics::import_arguments(self.end_span(start));
            return self.fatal_node(error);
        }
        self.ctx = self.ctx.and_in(has_in);
        let span = self.end_span(start);
        let mut data = ZERO;
        data.import_expression.phase = flat_builder::encode_import_phase(phase);
        data.import_expression.has_options = has_options;
        let expr = self.flat.close(mark, Tag::ImportExpression, span, data).expect("flat buffer");
        self.module_record_builder
            .add_dynamic_import(DynamicImport { span, module_request: self.flat.span(expression) });
        expr
    }

    /// An argument of `ImportCall`. Spread elements are not allowed.
    fn parse_import_argument(&mut self) -> Node {
        if self.at(Kind::Dot3) {
            let error = diagnostics::dynamic_import_argument_spread(self.cur_token().span());
            return self.fatal_node(error);
        }
        self.parse_assignment_expression_or_higher()
    }

    /// Consume a known binding identifier token without emitting to `self.flat` yet,
    /// performing the same identifier validation as `parse_known_binding_identifier`.
    fn eat_known_binding_ident(&mut self) -> (Span, &'a str) {
        let kind = self.cur_kind();
        debug_assert!(kind.is_binding_identifier());
        self.check_identifier(kind, self.ctx);
        let token = self.cur_token();
        let span = token.span();
        let name = if token.escaped() { self.cur_string() } else { self.token_source(&token) };
        self.advance(Kind::Ident);
        (span, name)
    }

    fn emit_import_default_specifier(&mut self, span: Span, name: &'a str) -> Node {
        let mark = self.flat.mark();
        self.flat.push_text(Tag::BindingIdentifier, span, name, 0).expect("flat buffer");
        self.flat.close(mark, Tag::ImportDefaultSpecifier, span, ZERO).expect("flat buffer")
    }

    /// Section 16.2.2 Import Declaration
    pub(crate) fn parse_import_declaration(
        &mut self,
        start: u32,
        should_record_module_record: bool,
    ) -> Node {
        let mark = self.flat.mark();
        let token_after_import = self.cur_token();
        let mut identifier_after_import: Option<(Span, &'a str)> =
            if self.cur_kind().is_binding_identifier() {
                // `import something ...`
                Some(self.eat_known_binding_ident())
            } else {
                // `import ...`
                None
            };
        let mut has_default_specifier = identifier_after_import.is_some();
        let mut should_parse_specifiers = true;

        let mut phase = None;
        let mut import_kind = ImportOrExportKind::Value;

        if self.at(Kind::Eq)
            && let Some((id_span, id_name)) = identifier_after_import
        {
            // `import something = ...`
            self.flat.push_text(Tag::BindingIdentifier, id_span, id_name, 0).expect("flat buffer");
            return self.parse_ts_import_equals_declaration(mark, ImportOrExportKind::Value, start);
        } else if self.is_ts && token_after_import.kind() == Kind::Type {
            // `import type ...`

            let kind = self.cur_kind();
            if kind == Kind::LCurly || kind == Kind::Star {
                // `import type { ...`
                // `import type * ...`
                if token_after_import.escaped() {
                    self.error(diagnostics::escaped_keyword(token_after_import.span()));
                }
                import_kind = ImportOrExportKind::Type;
                has_default_specifier = false;
            } else if kind.is_binding_identifier() {
                // `import type something ...`
                let token = self.cur_token();
                let identifier_after_type = self.eat_known_binding_ident();
                if token.kind() == Kind::From && self.at(Kind::Str) {
                    // `import type from 'source'`
                    if token.escaped() {
                        self.error(diagnostics::escaped_keyword(token.span()));
                    }
                    has_default_specifier = true;
                    import_kind = ImportOrExportKind::Value;
                    should_parse_specifiers = false;
                } else {
                    if token_after_import.escaped() {
                        self.error(diagnostics::escaped_keyword(token_after_import.span()));
                    }
                    identifier_after_import = Some(identifier_after_type);
                    import_kind = ImportOrExportKind::Type;

                    if self.at(Kind::Eq) {
                        // `import type something = ...`
                        let (id_span, id_name) = identifier_after_import.unwrap();
                        self.flat
                            .push_text(Tag::BindingIdentifier, id_span, id_name, 0)
                            .expect("flat buffer");
                        return self.parse_ts_import_equals_declaration(
                            mark,
                            ImportOrExportKind::Type,
                            start,
                        );
                    } else if self.at(Kind::From) {
                        // `import type something from ...`
                        has_default_specifier = true;
                        should_parse_specifiers = false;
                    }
                }
            }
        } else if token_after_import.kind() == Kind::Defer {
            if self.at(Kind::Star) {
                // `import defer * ...`
                phase = Some(ImportPhase::Defer);
                has_default_specifier = false;
            } else if self.at(Kind::LCurly) {
                // `import defer { ... } from 'source'`
                self.error(diagnostics::named_import_not_allowed_in_defer(
                    token_after_import.span(),
                ));
                phase = Some(ImportPhase::Defer);
                has_default_specifier = false;
            } else if self.cur_kind().is_binding_identifier()
                && self.cur_kind() != Kind::From
                && self.cur_kind() != Kind::As
            {
                // `import defer x from 'source'`
                self.error(diagnostics::default_import_not_allowed_in_defer(
                    token_after_import.span(),
                ));
                // Parse the identifier as the default specifier to continue recovery
                identifier_after_import = Some(self.eat_known_binding_ident());
                phase = Some(ImportPhase::Defer);
            }
            // else: `import defer from 'source'` - defer is the binding name, no phase
        } else if token_after_import.kind() == Kind::Source {
            if self.cur_kind().is_binding_identifier() {
                // `import source something ...`
                let token = self.cur_token();
                let identifier_after_source = self.eat_known_binding_ident();
                if token.kind() == Kind::From && !self.at(Kind::From) {
                    // `import source from 'source'`
                    if token.escaped() {
                        self.error(diagnostics::escaped_keyword(token.span()));
                    }
                    self.expect_without_advance(Kind::Str);
                    should_parse_specifiers = false;
                } else {
                    self.expect_without_advance(Kind::From);
                    // `import source something from ...`
                    identifier_after_import = Some(identifier_after_source);
                    phase = Some(ImportPhase::Source);
                }
            } else if self.at(Kind::Star) {
                // `import source * as ns from 'source'`
                self.error(diagnostics::only_default_import_allowed_in_source_phase(
                    token_after_import.span(),
                ));
                phase = Some(ImportPhase::Source);
                has_default_specifier = false;
            } else if self.at(Kind::LCurly) {
                // `import source { ... } from 'source'`
                self.error(diagnostics::only_default_import_allowed_in_source_phase(
                    token_after_import.span(),
                ));
                phase = Some(ImportPhase::Source);
                has_default_specifier = false;
            }
            // else: `import source from 'source'` - source is the binding name, no phase
        }

        // The first identifier is a keyword only after resolving the import phase.
        if phase.is_some() && token_after_import.escaped() {
            self.error(diagnostics::escaped_keyword(token_after_import.span()));
        }

        let specifiers_mark = self.flat.mark();
        let empty_specifiers = if self.at(Kind::Str) {
            if has_default_specifier && !should_parse_specifiers {
                let (id_span, id_name) = identifier_after_import.unwrap();
                // Special case: `import type from 'source'` where we already consumed `type` and `from`
                self.emit_import_default_specifier(id_span, id_name);
                false
            } else {
                if has_default_specifier {
                    // `import something 'source'`
                    self.expect_without_advance(Kind::From);
                }
                false
            }
        } else {
            let default_specifier =
                if has_default_specifier { identifier_after_import } else { None };
            let count = self.parse_import_declaration_specifiers(default_specifier, import_kind);
            count == 0
        };
        let has_specifiers = self
            .flat
            .close_list(specifiers_mark, Tag::SpecifierList, ZERO)
            .expect("flat buffer")
            .is_some();

        let source = self.parse_literal_string();
        let with_clause = self.parse_import_attributes();
        self.asi();
        let span = self.end_span(start);

        let mut data = ZERO;
        data.import_declaration.kind = crate::convert::import_or_export_kind(import_kind);
        data.import_declaration.phase = flat_builder::encode_import_phase(phase);
        data.import_declaration.flags = ImportFlags::new()
            .with_empty_specifiers(empty_specifiers)
            .with_has_specifiers(has_specifiers)
            .with_has_with_clause(with_clause.is_some());
        let import_decl =
            self.flat.close(mark, Tag::ImportDeclaration, span, data).expect("flat buffer");

        if should_record_module_record {
            self.module_record_builder.set_module_syntax();
            if self.options.module_record
                && let Some(request) = self.module_request(source)
            {
                // Specifiers contain only name leaves, so scan their roots in source order.
                for i in mark.0..source.0 {
                    let spec = Node(i);
                    let tag = self.flat.tag(spec);
                    let mut is_type = import_kind.is_type();
                    let import_name = match tag {
                        Tag::ImportSpecifier => {
                            is_type |= unsafe { self.flat.data(spec).import_specifier.kind }
                                == crate::types::ImportOrExportKind::Type;
                            ImportImportName::Name(self.module_name(Node(i - 2)))
                        }
                        Tag::ImportNamespaceSpecifier => ImportImportName::NamespaceObject,
                        Tag::ImportDefaultSpecifier if phase == Some(ImportPhase::Source) => {
                            ImportImportName::Source(self.flat.span(spec))
                        }
                        Tag::ImportDefaultSpecifier => ImportImportName::Default(self.flat.span(spec)),
                        _ => continue,
                    };
                    self.module_record_builder.add_import_entry(ImportEntry {
                        statement_span: span,
                        module_request: request.clone(),
                        import_name,
                        local_name: self.module_name(Node(i - 1)),
                        is_type,
                    });
                }
            }
        }

        import_decl
    }

    fn module_request(&self, node: Node) -> Option<NameSpan<'a>> {
        if self.flat.tag(node) != Tag::StringLiteral {
            return None;
        }
        let name = self.allocator().alloc_str(self.flat.utf8_text(node)?);
        Some(NameSpan::new(name.into(), self.flat.span(node)))
    }

    fn module_name(&self, node: Node) -> NameSpan<'a> {
        if self.flat.tag(node) == Tag::NullLiteral {
            // Placeholder emitted during fatal error recovery.
            return NameSpan::new("".into(), Span::empty(0));
        }
        let name = self.allocator().alloc_str(self.flat.text_str(node));
        NameSpan::new(name.into(), self.flat.span(node))
    }

    // Full Syntax: <https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Statements/import#syntax>
    fn parse_import_declaration_specifiers(
        &mut self,
        // A default specifier, if we already saw any identifier after `import`
        default_specifier: Option<(Span, &'a str)>,
        import_kind: ImportOrExportKind,
    ) -> usize {
        let count = if let Some((default_span, default_name)) = default_specifier {
            self.emit_import_default_specifier(default_span, default_name);
            if self.eat(Kind::Comma) {
                match self.cur_kind() {
                    // import defaultExport, * as name from "module-name";
                    Kind::Star => {
                        if self.is_ts && import_kind == ImportOrExportKind::Type {
                            self.error(diagnostics::type_only_import_default_and_named(
                                default_span,
                            ));
                        }
                        self.parse_import_namespace_specifier();
                        2
                    }
                    // import defaultExport, { export1 [ , [...] ] } from "module-name";
                    Kind::LCurly => {
                        if self.is_ts && import_kind == ImportOrExportKind::Type {
                            self.error(diagnostics::type_only_import_default_and_named(
                                default_span,
                            ));
                        }
                        1 + self.parse_import_specifiers(import_kind)
                    }
                    _ => {
                        self.set_unexpected();
                        return 1;
                    }
                }
            } else {
                1
            }
        } else if self.at(Kind::Star) {
            // import * as name from "module-name";
            self.parse_import_namespace_specifier();
            1
        } else if self.at(Kind::LCurly) {
            // import { export1 , export2 as alias2 , [...] } from "module-name";
            self.parse_import_specifiers(import_kind)
        } else {
            0
        };

        self.expect(Kind::From);
        count
    }

    // import * as name from "module-name"
    fn parse_import_namespace_specifier(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // advance `*`
        self.expect(Kind::As);
        let _local = self.parse_binding_identifier();
        self.flat
            .close(mark, Tag::ImportNamespaceSpecifier, self.end_span(start), ZERO)
            .expect("flat buffer")
    }

    // import { export1 , export2 as alias2 , [...] } from "module-name";
    fn parse_import_specifiers(&mut self, import_kind: ImportOrExportKind) -> usize {
        debug_assert!(self.at(Kind::LCurly));
        let opening_span = self.cur_token().span();
        self.advance(Kind::LCurly);
        let (count, _) = self.context_remove(self.ctx, |p| {
            p.parse_delimited_list(Kind::RCurly, Kind::Comma, opening_span, |parser| {
                parser.parse_import_specifier(import_kind);
            })
        });
        self.expect(Kind::RCurly);
        count
    }

    /// [Import Attributes](https://tc39.es/proposal-import-attributes)
    fn parse_import_attributes(&mut self) -> Option<Node> {
        let keyword_kind = self.cur_kind();
        let keyword = match keyword_kind {
            Kind::With => WithClauseKeyword::With,
            Kind::Assert if !self.cur_token().is_on_new_line() => WithClauseKeyword::Assert,
            _ => return None,
        };
        self.advance(keyword_kind);

        let mark = self.flat.mark();
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.expect(Kind::LCurly);
        let mut attr_keys: Vec<(JSStr<'a>, Span)> = Vec::new();
        let (count, _) = self.context_remove(self.ctx, |p| {
            p.parse_delimited_list(Kind::RCurly, Kind::Comma, opening_span, |p| {
                if let Some((key, span)) = p.parse_import_attribute() {
                    attr_keys.push((key, span));
                }
            })
        });
        self.expect(Kind::RCurly);

        if count > 1 {
            let mut keys = FxHashMap::default();
            for (key, span) in attr_keys {
                if let Some(old_span) = keys.insert(key, span) {
                    let name = key.as_str().unwrap_or_else(|| span.source_text(self.source_text));
                    self.error(diagnostics::duplicate_import_attribute_key(name, old_span, span));
                }
            }
        }

        let mut data = ZERO;
        data.with_clause.keyword = crate::convert::with_clause_keyword(keyword);
        Some(self.flat.close(mark, Tag::WithClause, self.end_span(start), data).expect("flat buffer"))
    }

    fn parse_import_attribute(&mut self) -> Option<(JSStr<'a>, Span)> {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let (key_js, key_span) = match self.cur_kind() {
            Kind::Str => {
                let key_js = self.cur_js_string();
                let key_span = self.cur_token().span();
                let _key = self.parse_known_literal_string();
                (key_js, key_span)
            }
            _ => {
                let key_span = self.cur_token().span();
                let key_str = self.cur_string();
                let _key = self.parse_identifier_name();
                (JSStr::from(key_str), key_span)
            }
        };
        self.expect(Kind::Colon);
        if !self.at(Kind::Str) {
            self.set_fatal_error(diagnostics::import_attribute_value_must_be_string_literal(
                self.cur_token().span(),
            ));
            return None;
        }
        let _value = self.parse_known_literal_string();
        self.flat.close(mark, Tag::ImportAttribute, self.end_span(start), ZERO).expect("flat buffer");
        Some((key_js, key_span))
    }

    pub(crate) fn parse_ts_export_assignment_declaration(&mut self, start: u32) -> Node {
        debug_assert!(self.at(Kind::Eq));
        let mark = self.flat.mark();
        self.advance(Kind::Eq);
        let _expression = self.parse_assignment_expression_or_higher();
        self.asi();
        if self.ctx.has_top_level() {
            self.module_record_builder.set_module_syntax();
        }
        self.flat
            .close(mark, Tag::TsExportAssignment, self.end_span(start), ZERO)
            .expect("flat buffer")
    }

    pub(crate) fn parse_ts_export_namespace(&mut self, start: u32) -> Node {
        let mark = self.flat.mark();
        self.expect(Kind::Namespace);
        let id = self.parse_binding_identifier();
        // A missing name produces a recovery placeholder, not an identifier.
        if self.flat.tag(id) == Tag::BindingIdentifier {
            self.flat.patch_tag(id, Tag::IdentifierName);
        }
        self.asi();
        if self.ctx.has_top_level() {
            self.module_record_builder.set_module_syntax();
        }
        self.flat
            .close(mark, Tag::TsNamespaceExportDeclaration, self.end_span(start), ZERO)
            .expect("flat buffer")
    }

    /// Check the parse goal and placement of the `import` / `export` declaration at the current token.
    pub(crate) fn check_module_declaration(&mut self, stmt_ctx: StatementContext) {
        let statement = if self.at(Kind::Import) { "import statement" } else { "export statement" };
        let span = self.cur_token().span();
        if !matches!(
            stmt_ctx,
            StatementContext::Program | StatementContext::TSNamespace | StatementContext::TSModule
        ) {
            self.error(diagnostics::top_level(statement, span));
            return;
        }

        // TypeScript cannot tell script from module by syntax.
        if self.is_ts {
            return;
        }
        if self.source_type.is_script() || self.source_type.is_commonjs() {
            self.error(diagnostics::module_code(statement, span));
        } else if self.source_type.is_unambiguous()
            && !self.module_record_builder.has_module_syntax()
        {
            // Reported if no module syntax makes the source a module, e.g. `import a = B` in JS.
            self.error_on_script(diagnostics::module_code(statement, span));
        }
    }

    /// [Exports](https://tc39.es/ecma262/#sec-exports)
    pub(crate) fn parse_export_declaration(
        &mut self,
        start: u32,
        decorators_cp: FlatCheckpoint,
        stmt_ctx: StatementContext,
    ) -> Node {
        let decorators_mark = Mark(decorators_cp.len());
        let decorators_end = self.flat.len() as u32;
        self.check_module_declaration(stmt_ctx);
        self.bump_any(); // bump `export`
        // export /* @__NO_SIDE_EFFECTS__ */ ...
        let no_side_effects_comments =
            self.lexer.trivia_builder.previous_token_no_side_effects_comments();
        // `export` is unambiguously module syntax (ECMA-262 §16.2.3): commit to the
        // Module goal so the declaration parses under `Await` on the first pass and
        // isn't reparsed. e.g. `@foo export default class C { x = await + 1 }`
        if self.source_type.is_unambiguous() && self.ctx.has_top_level() {
            self.ctx = self.ctx.and_await(true);
        }
        let stmt = match self.cur_kind() {
            // `export import A = B`
            Kind::Import => {
                self.report_and_drop_decorators(decorators_cp, decorators_end);
                let export_mark = self.flat.mark();
                let import_start = self.cur_start();
                self.bump_any();
                // Pass `should_record_module_record: false` to prevent an `import` module record
                // being created. It's an export not an import.
                let inner = self.parse_import_declaration(import_start, false);
                if self.flat.tag(inner) == Tag::TsImportEqualsDeclaration {
                    let export_decl = self
                        .flat
                        .close(export_mark, Tag::ExportDeclaration, self.end_span(start), ZERO)
                        .expect("flat buffer");
                    if self.ctx.has_top_level() {
                        if self.options.module_record {
                            self.record_exported_declaration_bindings(inner, self.end_span(start));
                        }
                        self.module_record_builder.set_module_syntax();
                    }
                    export_decl
                } else {
                    return self.fatal_node(diagnostics::unexpected_export(self.flat.span(inner)));
                }
            }
            Kind::At => {
                let class_start = self.cur_start();
                let after_mark = self.flat.mark();
                let after_count = self.parse_decorators();
                let after_end = self.flat.len() as u32;
                if decorators_mark.0 < decorators_end && after_count > 0 {
                    self.report_decorators_in_range(
                        after_mark,
                        after_end,
                        diagnostics::decorators_in_export_and_class,
                    );
                }
                let modifiers = self.parse_modifiers(false, false);
                let class_decl =
                    self.parse_class_declaration(class_start, &modifiers, decorators_mark);
                let export_decl = self
                    .flat
                    .close(decorators_mark, Tag::ExportDeclaration, self.end_span(start), ZERO)
                    .expect("flat buffer");
                if self.ctx.has_top_level() {
                    self.record_exported_declaration_bindings(class_decl, self.end_span(start));
                    self.module_record_builder.set_module_syntax();
                }
                export_decl
            }
            Kind::Eq if self.is_ts => {
                self.report_and_drop_decorators(decorators_cp, decorators_end);
                self.parse_ts_export_assignment_declaration(start)
            }
            Kind::As if self.is_ts && self.eat_if_next(|next| next.kind() == Kind::Namespace) => {
                // `export as namespace ...`
                self.report_and_drop_decorators(decorators_cp, decorators_end);
                self.parse_ts_export_namespace(start)
            }
            Kind::Default => self.parse_export_default_declaration(start, decorators_cp),
            Kind::Star => {
                self.report_and_drop_decorators(decorators_cp, decorators_end);
                self.parse_export_all_declaration(start, ImportOrExportKind::Value)
            }
            Kind::LCurly => {
                self.report_and_drop_decorators(decorators_cp, decorators_end);
                self.parse_export_named_specifiers(start, ImportOrExportKind::Value)
            }
            Kind::Type if self.is_ts => {
                let next_kind = self.lexer.peek_token().kind();
                self.report_and_drop_decorators(decorators_cp, decorators_end);
                match next_kind {
                    // `export type { ...`
                    Kind::LCurly => {
                        self.bump_any(); // bump `type`
                        self.parse_export_named_specifiers(start, ImportOrExportKind::Type)
                    }
                    // `export type * as ...`
                    Kind::Star => {
                        self.bump_any(); // bump `type`
                        self.parse_export_all_declaration(start, ImportOrExportKind::Type)
                    }
                    _ => self.parse_exported_declaration(start, decorators_cp),
                }
            }
            _ => {
                if self.at(Kind::Export) {
                    self.error(diagnostics::modifier_already_seen(Modifier::new(
                        self.cur_token().start(),
                        ModifierKind::Export,
                    )));
                    self.bump_any();
                }
                self.parse_exported_declaration(start, decorators_cp)
            }
        };
        if let Some(comments) = no_side_effects_comments {
            self.apply_no_side_effects_comments_to_statement(comments, stmt);
        }
        stmt
    }

    fn report_and_drop_decorators(&mut self, decorators_cp: FlatCheckpoint, decorators_end: u32) {
        let mark = Mark(decorators_cp.len());
        if mark.0 < decorators_end {
            self.report_decorators_in_range(
                mark,
                decorators_end,
                diagnostics::decorators_are_not_valid_here,
            );
            self.flat.rewind(decorators_cp);
        }
    }

    // export NamedExports ;
    // NamedExports :
    //   { }
    //   { ExportsList }
    //   { ExportsList , }
    // ExportsList :
    //   ExportSpecifier
    //   ExportsList , ExportSpecifier
    // ExportSpecifier :
    //   ModuleExportName
    //   ModuleExportName as ModuleExportName
    fn parse_export_named_specifiers(
        &mut self,
        start: u32,
        export_kind: ImportOrExportKind,
    ) -> Node {
        let mark = self.flat.mark();
        let opening_span = self.cur_token().span();
        self.expect(Kind::LCurly);
        let mut specifier_infos: Vec<ExportSpecifierInfo<'a>> = Vec::new();
        let (_, _) = self.context_remove(self.ctx, |p| {
            p.parse_delimited_list(Kind::RCurly, Kind::Comma, opening_span, |parser| {
                let info = parser.parse_export_specifier(export_kind);
                specifier_infos.push(info);
            })
        });
        self.expect(Kind::RCurly);
        let has_specifiers = self
            .flat
            .close_list(mark, Tag::SpecifierList, ZERO)
            .expect("flat buffer")
            .is_some();
        let (source, has_with_clause) = if self.eat(Kind::From) {
            let source = self.parse_literal_string();
            let with_clause = self.parse_import_attributes();
            (Some(source), with_clause.is_some())
        } else {
            (None, false)
        };

        // ExportDeclaration : export NamedExports ;
        if source.is_none() {
            for info in &specifier_infos {
                match info.local {
                    // It is a Syntax Error if ReferencedBindings of NamedExports contains any StringLiterals.
                    ParsedModuleExportName::String(span, _) => {
                        let local = self.allocator().alloc_str(info.local.name_str());
                        let exported = self.allocator().alloc_str(info.exported.name_str());
                        self.error(diagnostics::export_named_string(local, exported, span));
                    }
                    // For each IdentifierName n in ReferencedBindings of NamedExports:
                    // It is a Syntax Error if StringValue of n is a ReservedWord or the StringValue of n
                    // is one of "implements", "interface", "let", "package", "private", "protected", "public", or "static".
                    ParsedModuleExportName::Identifier(span, name) => {
                        let match_result = Kind::match_keyword(name);
                        if match_result.is_reserved_keyword()
                            || match_result.is_future_reserved_keyword()
                        {
                            let local = self.allocator().alloc_str(name);
                            let exported = self.allocator().alloc_str(info.exported.name_str());
                            self.error(diagnostics::export_reserved_word(local, exported, span));
                        }

                        // `local` becomes a reference for `export { local }`.
                        if let Some(local_node) = info.local_node {
                            self.flat.patch_tag(local_node, Tag::IdentifierReference);
                        }
                    }
                }
            }
        }

        self.asi();
        let span = self.end_span(start);
        if self.ctx.has_top_level() {
            let request = source
                .filter(|_| self.options.module_record)
                .and_then(|node| self.module_request(node));
            for info in &specifier_infos {
                let name = info.exported.name_str().into();
                self.module_record_builder.record_export_binding(name, info.exported.span());
                if self.options.module_record && (source.is_none() || request.is_some()) {
                    let local = NameSpan::new(info.local.name_str().into(), info.local.span());
                    let (import_name, local_name) = if source.is_some() {
                        (ExportImportName::Name(local), ExportLocalName::Null)
                    } else {
                        (ExportImportName::Null, ExportLocalName::Name(local))
                    };
                    self.module_record_builder.add_export_entry(ExportEntry {
                        statement_span: span,
                        span: info.span,
                        module_request: request.clone(),
                        import_name,
                        export_name: ExportExportName::Name(NameSpan::new(name, info.exported.span())),
                        local_name,
                        is_type: export_kind.is_type() || info.is_type,
                    });
                }
            }
            self.module_record_builder.set_module_syntax();
        }
        let mut data = ZERO;
        if source.is_some() {
            data.export_from_declaration.kind = crate::convert::import_or_export_kind(export_kind);
            data.export_from_declaration.has_specifiers = has_specifiers;
            data.export_from_declaration.has_with_clause = has_with_clause;
            self.flat.close(mark, Tag::ExportFromDeclaration, span, data).expect("flat buffer")
        } else {
            data.export_named_declaration.kind = crate::convert::import_or_export_kind(export_kind);
            data.export_named_declaration.has_specifiers = has_specifiers;
            data.export_named_declaration.has_with_clause = false;
            self.flat.close(mark, Tag::ExportNamedDeclaration, span, data).expect("flat buffer")
        }
    }

    // export Declaration
    fn parse_exported_declaration(&mut self, start: u32, decorators_cp: FlatCheckpoint) -> Node {
        let decorators_mark = Mark(decorators_cp.len());
        let decl_start = self.cur_start();
        let reserved_ctx = self.ctx;
        let modifiers =
            if self.is_ts { self.eat_modifiers_before_declaration() } else { Modifiers::empty() };
        if modifiers.contains_declare() {
            self.ctx = self.ctx.union(Context::Ambient).and_await(false);
        }

        let declaration = self.parse_declaration(decl_start, &modifiers, decorators_mark);
        self.ctx = reserved_ctx;
        let export_decl = self
            .flat
            .close(decorators_mark, Tag::ExportDeclaration, self.end_span(start), ZERO)
            .expect("flat buffer");
        if self.ctx.has_top_level() {
            self.record_exported_declaration_bindings(declaration, self.end_span(start));
            self.module_record_builder.set_module_syntax();
        }
        export_decl
    }

    fn record_exported_declaration_bindings(&mut self, decl: Node, statement_span: Span) {
        if self.is_ts && !self.options.module_record {
            return;
        }
        let entry = ExportEntry {
            statement_span,
            span: self.flat.span(decl),
            is_type: self.export_is_type(decl, false),
            ..Default::default()
        };
        match self.flat.tag(decl) {
            Tag::VariableDeclaration => {
                let mut ids = Vec::new();
                let start = self.flat.subtree_start(decl);
                let mut cur = decl.0;
                while cur > start {
                    let child = Node(cur - 1);
                    if self.flat.tag(child) == Tag::VariableDeclarator
                        && let Some(id) = self.flat_first_child(child)
                    {
                        // Visit the first binding immediately. Only multi-declarator
                        // exports need scratch space to restore source order.
                        if self.flat.subtree_start(child) == start {
                            self.record_binding_pattern_exports(id, &entry);
                        } else {
                            ids.push(id);
                        }
                    }
                    cur = self.flat.subtree_start(child);
                }
                for id in ids.into_iter().rev() {
                    self.record_binding_pattern_exports(id, &entry);
                }
            }
            _ => {
                if let Some(id) = self.declaration_id(decl) {
                    self.record_binding_pattern_exports(id, &entry);
                }
            }
        }
    }

    fn declaration_id(&self, decl: Node) -> Option<Node> {
        // With preserve_parens off, `export default (class C {})` has a class
        // child too, but C belongs to the expression, not to this module.
        match self.flat.tag(decl) {
            Tag::Class if unsafe { self.flat.data(decl).class.kind }
                == crate::types::ClassType::ClassExpression => return None,
            Tag::Function if matches!(
                unsafe { self.flat.data(decl).function.kind },
                crate::types::FunctionType::FunctionExpression
                    | crate::types::FunctionType::TsEmptyBodyFunctionExpression
            ) => return None,
            _ => {}
        }
        let start = self.flat.subtree_start(decl);
        let mut cur = decl.0;
        while cur > start {
            let child = Node(cur - 1);
            if self.flat.tag(child) == Tag::BindingIdentifier {
                return Some(child);
            }
            cur = self.flat.subtree_start(child);
        }
        None
    }

    fn export_is_type(&self, decl: Node, default: bool) -> bool {
        let data = self.flat.data(decl);
        // SAFETY: read only the payload selected by the declaration tag.
        unsafe {
            let tag = self.flat.tag(decl);
            if default {
                return match tag {
                    Tag::Function => data.function.flags.declare(),
                    Tag::Class => data.class.flags.declare(),
                    Tag::TsInterfaceDeclaration => true,
                    _ => false,
                };
            }
            match tag {
                Tag::VariableDeclaration => data.variable_declaration.declare,
                Tag::Class => data.class.flags.declare(),
                Tag::Function => data.function.flags.declare(),
                Tag::TsEnumDeclaration => data.ts_enum_declaration.declare,
                Tag::TsNamespaceDeclaration => data.ts_namespace_declaration.declare,
                Tag::TsInterfaceDeclaration | Tag::TsTypeAliasDeclaration => true,
                _ => false,
            }
        }
    }

    fn record_binding_pattern_exports(&mut self, pattern: Node, entry: &ExportEntry<'a>) {
        match self.flat.tag(pattern) {
            Tag::BindingIdentifier => {
                let id = self.module_name(pattern);
                self.module_record_builder.record_export_binding(id.name, id.span);
                if self.options.module_record {
                    self.module_record_builder.add_export_entry(ExportEntry {
                        export_name: ExportExportName::Name(id.clone()),
                        local_name: ExportLocalName::Name(id),
                        ..entry.clone()
                    });
                }
            }
            Tag::AssignmentPattern | Tag::BindingRestElement => {
                if let Some(inner) = self.flat_first_child(pattern) {
                    self.record_binding_pattern_exports(inner, entry);
                }
            }
            Tag::BindingProperty => {
                // `BindingProperty` children are `[key, value]`; `value` is the last child.
                let start = self.flat.subtree_start(pattern);
                if pattern.0 > start {
                    let value = Node(pattern.0 - 1);
                    self.record_binding_pattern_exports(value, entry);
                }
            }
            Tag::ArrayPattern | Tag::ObjectPattern => {
                // Collect direct children in source order so duplicate-export diagnostics match.
                let start = self.flat.subtree_start(pattern);
                let mut children = Vec::new();
                let mut cur = pattern.0;
                while cur > start {
                    let child = Node(cur - 1);
                    children.push(child);
                    cur = self.flat.subtree_start(child);
                }
                for child in children.into_iter().rev() {
                    self.record_binding_pattern_exports(child, entry);
                }
            }
            _ => {}
        }
    }

    // export default HoistableDeclaration[~Yield, +Await, +Default]
    // export default ClassDeclaration[~Yield, +Await, +Default]
    // export default AssignmentExpression[+In, ~Yield, +Await] ;
    fn parse_export_default_declaration(
        &mut self,
        start: u32,
        decorators_cp: FlatCheckpoint,
    ) -> Node {
        let mark = Mark(decorators_cp.len());
        let default_keyword_span = self.cur_token().span();
        self.advance(Kind::Default);
        let declaration = self.parse_export_default_declaration_kind(decorators_cp);
        let span = self.end_span(start);
        let export_default_decl =
            self.flat.close(mark, Tag::ExportDefaultDeclaration, span, ZERO).expect("flat buffer");
        if self.ctx.has_top_level() {
            self.module_record_builder.record_default_export(default_keyword_span);
            if self.options.module_record {
                let local_name = match self.flat.tag(declaration) {
                    Tag::IdentifierReference => ExportLocalName::Default(self.module_name(declaration)),
                    Tag::Function | Tag::Class | Tag::TsInterfaceDeclaration => {
                        self.declaration_id(declaration).map_or(ExportLocalName::Null, |id| {
                            ExportLocalName::Name(self.module_name(id))
                        })
                    }
                    _ => ExportLocalName::Null,
                };
                self.module_record_builder.add_export_entry(ExportEntry {
                    statement_span: span,
                    span: self.flat.span(declaration),
                    export_name: ExportExportName::Default(default_keyword_span),
                    local_name,
                    is_type: self.export_is_type(declaration, true),
                    ..Default::default()
                });
            }
        }
        export_default_decl
    }

    fn parse_export_default_declaration_kind(&mut self, decorators_cp: FlatCheckpoint) -> Node {
        let decorators_mark = Mark(decorators_cp.len());
        let initial_decorators_end = self.flat.len() as u32;
        let decl_start = self.cur_start();

        // export default /* @__NO_SIDE_EFFECTS__ */ ...
        let no_side_effects_comments =
            self.lexer.trivia_builder.previous_token_no_side_effects_comments();

        // export default @decorator ...
        if self.at(Kind::At) {
            let after_mark = self.flat.mark();
            let after_count = self.parse_decorators();
            let after_end = self.flat.len() as u32;
            // @decorator export default @decorator ...
            if decorators_mark.0 < initial_decorators_end && after_count > 0 {
                self.report_decorators_in_range(
                    after_mark,
                    after_end,
                    diagnostics::decorators_in_export_and_class,
                );
            }
        }

        let decorators_end = self.flat.len() as u32;
        let function_start = self.cur_start();

        // ExportDeclaration :
        //   export default HoistableDeclaration
        //   export default ClassDeclaration
        //   export default [lookahead ∉ { function, async [no LineTerminator here] function, class }]
        //                  AssignmentExpression ;
        // <https://tc39.es/ecma262/#prod-ExportDeclaration>
        //
        // `abstract` (TS) and `async` are contextual keywords, so each can be the start of the
        // `AssignmentExpression` (`export default async;`). Peek the token after the keyword to
        // apply the lookahead restriction without consuming it, committing only when it confirms
        // a declaration. `[no LineTerminator here]` maps to `!next.is_on_new_line()`.
        let kind = self.cur_kind();
        // export default interface I {}
        // `interface` is reserved in module code, so in TypeScript it always starts a declaration,
        // even across a line break, as in `tsc`.
        if self.is_ts && kind == Kind::Interface {
            let interface_start = self.cur_start();
            self.bump_any();
            self.report_and_drop_decorators(decorators_cp, decorators_end);
            return self.parse_ts_interface_declaration(interface_start, &Modifiers::empty());
        }
        if matches!(kind, Kind::Abstract | Kind::Async) {
            let modifier_start = self.cur_start();
            let next = self.lexer.peek_token();
            if !next.is_on_new_line() {
                // export default abstract class C {}
                if self.is_ts && kind == Kind::Abstract && next.kind() == Kind::Class {
                    self.bump_any();
                    let modifiers = Modifiers::new_single(ModifierKind::Abstract, modifier_start);
                    return self.parse_class_declaration(decl_start, &modifiers, decorators_mark);
                }
                // export default async function f() {}
                if kind == Kind::Async && next.kind() == Kind::Function {
                    self.bump_any();
                    self.report_and_drop_decorators(decorators_cp, decorators_end);
                    let func = self.parse_function_impl(
                        function_start,
                        /* r#async */ true,
                        FunctionKind::DefaultExport,
                    );
                    if let Some(comments) = no_side_effects_comments {
                        let mut data = self.flat.data(func);
                        unsafe { data.function.flags.set_pure(true) };
                        self.flat.patch_data(func, data);
                        self.lexer.trivia_builder.mark_no_side_effects_comments_applied(comments);
                        self.attach_annotation_comments(comments.0, comments.1.get(), func);
                    }
                    return func;
                }
            }
            // Used as an identifier (`export default async;`); nothing consumed, so fall through.
        }

        // export default class C {}
        if kind == Kind::Class {
            return self.parse_class_declaration(decl_start, &Modifiers::empty(), decorators_mark);
        }

        self.report_and_drop_decorators(decorators_cp, decorators_end);

        // export default function f() {}
        if kind == Kind::Function {
            let func = self.parse_function_impl(
                function_start,
                /* r#async */ false,
                FunctionKind::DefaultExport,
            );
            if let Some(comments) = no_side_effects_comments {
                let mut data = self.flat.data(func);
                unsafe { data.function.flags.set_pure(true) };
                self.flat.patch_data(func, data);
                self.lexer.trivia_builder.mark_no_side_effects_comments_applied(comments);
                self.attach_annotation_comments(comments.0, comments.1.get(), func);
            }
            return func;
        }

        // export default 1 + 1;
        let decl = self.parse_assignment_expression_or_higher();
        self.asi();
        decl
    }

    // export ExportFromClause FromClause ;
    // ExportFromClause :
    //   *
    //   * as ModuleExportName
    //   NamedExports
    fn parse_export_all_declaration(
        &mut self,
        start: u32,
        export_kind: ImportOrExportKind,
    ) -> Node {
        let mark = self.flat.mark();
        self.bump_any(); // bump `star`
        let exported = if self.eat(Kind::As) { Some(self.parse_module_export_name()) } else { None };
        self.expect(Kind::From);
        let source = self.parse_literal_string();
        let _with_clause = self.parse_import_attributes();
        self.asi();
        let span = self.end_span(start);
        let mut data = ZERO;
        data.export_all_declaration.kind = crate::convert::import_or_export_kind(export_kind);
        let export_all_decl =
            self.flat.close(mark, Tag::ExportAllDeclaration, span, data).expect("flat buffer");
        if self.ctx.has_top_level() {
            let name = exported.map(|node| self.module_name(node));
            if let Some(name) = &name {
                self.module_record_builder.record_export_binding(name.name, name.span);
            }
            if self.options.module_record
                && let Some(request) = self.module_request(source)
            {
                self.module_record_builder.add_export_entry(ExportEntry {
                    statement_span: span,
                    span,
                    module_request: Some(request),
                    import_name: if name.is_some() {
                        ExportImportName::All
                    } else {
                        ExportImportName::AllButDefault
                    },
                    export_name: name.map_or(ExportExportName::Null, ExportExportName::Name),
                    is_type: export_kind.is_type(),
                    ..Default::default()
                });
            }
            self.module_record_builder.set_module_syntax();
        }
        export_all_decl
    }

    // ImportSpecifier :
    //   ImportedBinding
    //   ModuleExportName as ImportedBinding
    pub(crate) fn parse_import_specifier(&mut self, parent_import_kind: ImportOrExportKind) -> Node {
        let (node, _) =
            self.parse_import_or_export_specifier(ImportOrExport::Import, parent_import_kind);
        node
    }

    fn parse_export_specifier(
        &mut self,
        parent_export_kind: ImportOrExportKind,
    ) -> ExportSpecifierInfo<'a> {
        let (_, info) =
            self.parse_import_or_export_specifier(ImportOrExport::Export, parent_export_kind);
        info.unwrap()
    }

    fn parse_import_or_export_specifier(
        &mut self,
        specifier_type: ImportOrExport,
        parent_kind: ImportOrExportKind,
    ) -> (Node, Option<ExportSpecifierInfo<'a>>) {
        let mark = self.flat.mark();
        let specifier_start = self.cur_start();
        let type_or_name_token = self.cur_token();
        let type_or_name_token_kind = type_or_name_token.kind();
        let mut check_identifier_token = self.cur_token();

        let mut kind = ImportOrExportKind::Value;
        let mut property_name: Option<ParsedModuleExportName<'a>> = None;
        let Some(mut name) = self.eat_module_export_name() else {
            return (
                self.dummy_node(),
                (specifier_type == ImportOrExport::Export).then(|| ExportSpecifierInfo {
                    span: Span::empty(specifier_start),
                    is_type: false,
                    local_node: None,
                    local: ParsedModuleExportName::Identifier(Span::empty(specifier_start), ""),
                    exported: ParsedModuleExportName::Identifier(Span::empty(specifier_start), ""),
                }),
            );
        };

        if self.is_ts && type_or_name_token_kind == Kind::Type {
            // If the first token of an import/export specifier is 'type', there are a lot of possibilities,
            // especially if we see 'as' afterwards:
            //
            // import { type } from "mod";          - isTypeOnly: false,   name: type
            // import { type as } from "mod";       - isTypeOnly: true,    name: as
            // import { type as as } from "mod";    - isTypeOnly: false,   name: as,    propertyName: type
            // import { type as as as } from "mod"; - isTypeOnly: true,    name: as,    propertyName: as
            if self.at(Kind::As) {
                // { type as ...? }
                let mut as_keyword = self.cur_token();
                let (first_as_span, first_as_name) = self.eat_known_identifier_name();
                if self.at(Kind::As) {
                    // { type as as ...? }
                    let second_as_token = self.cur_token();
                    let (second_as_span, second_as_name) = self.eat_known_identifier_name();
                    if self.can_parse_module_export_name() {
                        // { type as as something }
                        // { type as as "something" }
                        as_keyword = second_as_token;
                        kind = ImportOrExportKind::Type;
                        property_name =
                            Some(ParsedModuleExportName::Identifier(first_as_span, first_as_name));
                        check_identifier_token = self.cur_token();
                        if let Some(parsed) = self.eat_module_export_name() {
                            name = parsed;
                        }
                    } else {
                        // { type as as }
                        property_name = Some(name);
                        name = ParsedModuleExportName::Identifier(second_as_span, second_as_name);
                    }
                } else if self.can_parse_module_export_name() {
                    // { type as something }
                    // { type as "something" }
                    property_name = Some(name);
                    check_identifier_token = self.cur_token();
                    if let Some(parsed) = self.eat_module_export_name() {
                        name = parsed;
                    }
                } else {
                    // { type as }
                    kind = ImportOrExportKind::Type;
                    name = ParsedModuleExportName::Identifier(first_as_span, first_as_name);
                }
                if property_name.is_some() && as_keyword.escaped() {
                    self.error(diagnostics::escaped_keyword(as_keyword.span()));
                }
            } else if self.can_parse_module_export_name() {
                // { type something ...? }
                // { type "something" ...? }
                kind = ImportOrExportKind::Type;
                check_identifier_token = self.cur_token();
                name = self.eat_module_export_name().unwrap_or_else(|| {
                    ParsedModuleExportName::Identifier(Span::empty(self.cur_start()), "")
                });
            }
        }

        if property_name.is_none() && self.eat(Kind::As) {
            property_name = Some(name);
            check_identifier_token = self.cur_token();
            name = self.eat_module_export_name().unwrap_or_else(|| {
                ParsedModuleExportName::Identifier(Span::empty(self.cur_start()), "")
            });
        }

        if kind == ImportOrExportKind::Type && type_or_name_token.escaped() {
            self.error(diagnostics::escaped_keyword(type_or_name_token.span()));
        }

        match specifier_type {
            ImportOrExport::Import => {
                // `import type { type } from 'mod';`
                if parent_kind == ImportOrExportKind::Type && kind == ImportOrExportKind::Type {
                    self.error(diagnostics::type_modifier_on_named_type_import(
                        type_or_name_token.span(),
                    ));
                }

                if !name.is_identifier() {
                    self.error(diagnostics::identifier_expected(name.span()));
                } else if check_identifier_token.kind().is_reserved_keyword() {
                    self.error(diagnostics::identifier_reserved_word(
                        check_identifier_token.span(),
                        check_identifier_token.kind().to_str(),
                    ));
                }

                let imported = property_name.unwrap_or(name);
                let _imported_node = imported.emit(self);
                let _local_node = self
                    .flat
                    .push_text(Tag::BindingIdentifier, name.span(), name.name_str(), 0)
                    .expect("flat buffer");
                let mut data = ZERO;
                data.import_specifier.kind = crate::convert::import_or_export_kind(kind);
                let node = self
                    .flat
                    .close(mark, Tag::ImportSpecifier, self.end_span(specifier_start), data)
                    .expect("flat buffer");
                (node, None)
            }
            ImportOrExport::Export => {
                // `export type { type } from 'mod';`
                if parent_kind == ImportOrExportKind::Type && kind == ImportOrExportKind::Type {
                    self.error(diagnostics::type_modifier_on_named_type_export(
                        type_or_name_token.span(),
                    ));
                }

                let local = property_name.unwrap_or(name);
                let local_node = local.emit(self);
                let _exported_node = name.emit(self);
                let mut data = ZERO;
                data.export_specifier.kind = crate::convert::import_or_export_kind(kind);
                let node = self
                    .flat
                    .close(mark, Tag::ExportSpecifier, self.end_span(specifier_start), data)
                    .expect("flat buffer");
                (node, Some(ExportSpecifierInfo {
                    span: self.flat.span(node),
                    is_type: kind.is_type(),
                    local_node: Some(local_node),
                    local,
                    exported: name,
                }))
            }
        }
    }

    fn eat_known_identifier_name(&mut self) -> (Span, &'a str) {
        let token = self.cur_token();
        let span = token.span();
        let name = if token.escaped() { self.cur_string() } else { self.token_source(&token) };
        self.advance(Kind::Ident);
        (span, name)
    }

    fn eat_module_export_name(&mut self) -> Option<ParsedModuleExportName<'a>> {
        match self.cur_kind() {
            Kind::Str => {
                let span = self.cur_token().span();
                let value = self.cur_js_string();
                self.advance(Kind::Str);
                // ModuleExportName : StringLiteral
                // It is a Syntax Error if IsStringWellFormedUnicode(the SV of StringLiteral) is false.
                // The error is fatal so that no AST ever carries an ill-formed export name.
                if value.as_str().is_none() {
                    self.set_fatal_error(diagnostics::export_lone_surrogate(span));
                    return None;
                }
                Some(ParsedModuleExportName::String(span, value))
            }
            kind if kind.is_identifier_name() => {
                let (span, name) = self.eat_known_identifier_name();
                Some(ParsedModuleExportName::Identifier(span, name))
            }
            _ => {
                self.set_unexpected();
                None
            }
        }
    }

    // ModuleExportName :
    //   IdentifierName
    //   StringLiteral
    pub(crate) fn parse_module_export_name(&mut self) -> Node {
        match self.eat_module_export_name() {
            Some(name) => name.emit(self),
            None => self.dummy_node(),
        }
    }

    fn can_parse_module_export_name(&self) -> bool {
        self.cur_kind().is_identifier_name() || self.at(Kind::Str)
    }
}
