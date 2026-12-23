use std::num::NonZeroU32;

use oxc_ast::ast::VariableDeclarationKind;
use oxc_span::Span;

use super::VariableDeclarationParent;
use crate::{
    Context, Mark, Node, ParserConfig as Config, ParserImpl, StatementContext, Tag, ZERO,
    diagnostics::{self, ParserDiagnostic},
    lexer::Kind,
    modifiers::Modifiers,
};

impl<'a, C: Config> ParserImpl<'a, C> {
    #[cold]
    pub(crate) fn fatal_node(&mut self, error: ParserDiagnostic<'a>) -> Node {
        self.set_fatal_error(error);
        self.dummy_node()
    }

    /// Return the direct child nodes of an interior node `parent` in source order.
    pub(crate) fn direct_children(&self, parent: Node) -> Vec<Node> {
        let first = self.flat.subtree_start(parent);
        let mut cur = parent.0;
        let mut children = Vec::new();
        while cur > first {
            let child = Node(cur - 1);
            children.push(child);
            cur -= self.flat.subtree_size(child);
        }
        children.reverse();
        children
    }

    /// Report a diagnostic for every decorator node inside a `Tag::DecoratorList` in source order.
    #[cold]
    pub(crate) fn report_decorator_list(
        &mut self,
        list: Node,
        diag: fn(Span) -> ParserDiagnostic<'a>,
    ) {
        debug_assert_eq!(self.flat.tag(list), Tag::DecoratorList);
        let first = Mark(self.flat.subtree_start(list));
        self.report_decorators_in_range(first, list.0, diag);
    }

    /// Report a diagnostic for every decorator node emitted in `[mark.0, end)` in source order.
    #[cold]
    pub(crate) fn report_decorators_in_range(
        &mut self,
        mark: Mark,
        end: u32,
        diag: fn(Span) -> ParserDiagnostic<'a>,
    ) {
        let mut spans = Vec::new();
        let mut cur = end;
        while cur > mark.0 {
            let child = Node(cur - 1);
            spans.push(self.flat.span(child));
            cur -= self.flat.subtree_size(child);
        }
        let unassign = diag as *const () == diagnostics::decorators_are_not_valid_here as *const ();
        for span in spans.into_iter().rev() {
            self.error(diag(span));
            if unassign {
                self.unassign_comments(span);
            }
        }
    }

    // Section 12
    // The InputElementHashbangOrRegExp goal is used at the start of a Script
    // or Module.
    pub(crate) fn parse_hashbang(&mut self) -> Option<Node> {
        if self.cur_kind() == Kind::HashbangComment {
            let start = self.cur_start();
            self.bump_any();
            let span = self.end_span(start);
            let src = &self.source_text[span.start as usize + 2..span.end as usize];
            Some(self.flat.push_text(Tag::Hashbang, span, src, 0).expect("flat buffer"))
        } else {
            None
        }
    }

    /// <https://tc39.es/ecma262/#prod-StatementList>
    /// `StatementList`[Yield, Await, Return] :
    ///     `StatementListItem`[?Yield, ?Await, ?Return]
    ///     `StatementList`[?Yield, ?Await, ?Return] `StatementListItem`[?Yield, ?Await, ?Return]
    ///
    /// Returns `(has_directives, has_use_strict)`.
    pub(crate) fn parse_directives_and_statements(
        &mut self,
        stmt_ctx: StatementContext,
    ) -> (bool, bool) {
        let is_top_level = stmt_ctx == StatementContext::Program;
        let in_ts_namespace_body = stmt_ctx == StatementContext::TSNamespace;
        let is_ambient_block = (is_top_level || in_ts_namespace_body) && self.ctx.has_ambient();
        let mut reported_ambient_statement = false;

        // In unambiguous mode, top-level `await` parses as an identifier until ESM
        // syntax commits to the Module goal. See `top_level_await.rs`.
        let mut track_await_reparse = is_top_level && self.source_type.is_unambiguous();

        let directives_mark = self.flat.mark();
        let mut directive_count: u32 = 0;
        let mut has_use_strict = false;
        let mut expecting_directives = true;
        while !self.has_fatal_error() && (is_top_level || !self.at(Kind::RCurly)) {
            // Section 11.2.1 Directive Prologue
            // Parse the complete expression statement before recognizing a directive:
            // a string followed by an operator or member access is not a directive.
            // See babel's core/categorized/not-directive fixture.
            // Starting at a string token also excludes parenthesized strings when
            // `preserve_parens = false`.
            if expecting_directives {
                if self.at(Kind::Str) {
                    let dir_cp = if directive_count > 0 { Some(self.checkpoint()) } else { None };
                    let await_cp = if directive_count == 0 && track_await_reparse {
                        self.state.encountered_await_identifier = false;
                        Some(self.statement_checkpoint())
                    } else {
                        None
                    };
                    let stmt_mark = self.flat.mark();
                    let start = self.cur_start();
                    let expression = self.parse_expr();
                    self.asi();
                    let span = self.end_span(start);
                    if self.flat.tag(expression) == Tag::StringLiteral {
                        let str_span = self.flat.span(expression);
                        if str_span.size() == 12
                            && &self.source_text
                                [str_span.start as usize + 1..str_span.end as usize - 1]
                                == "use strict"
                        {
                            has_use_strict = true;
                        }
                        self.flat.close(stmt_mark, Tag::Directive, span, ZERO).expect("flat buffer");
                        directive_count += 1;
                        continue;
                    }
                    if let Some(cp) = dir_cp {
                        // A string expression followed an existing directive prologue (e.g.
                        // `"use strict"; "foo" + 1;`). Rewind, close `DirectiveList`, then
                        // re-parse this statement normally so postorder stays valid.
                        self.rewind(cp);
                        let mut dl_data = ZERO;
                        dl_data.directive_list.has_use_strict = has_use_strict;
                        self.flat
                            .close_list(directives_mark, Tag::DirectiveList, dl_data)
                            .expect("flat buffer");
                        expecting_directives = false;
                        continue;
                    }
                    // No preceding directives: finish the already-parsed expression statement.
                    expecting_directives = false;
                    let stmt = self
                        .flat
                        .close(stmt_mark, Tag::ExpressionStatement, span, ZERO)
                        .expect("flat buffer");
                    let mut check_ambient_statement = is_ambient_block;
                    if let Some(mut checkpoint) = await_cp {
                        checkpoint.has_await_identifier = self.state.encountered_await_identifier;
                        if checkpoint.has_await_identifier
                            || !self.state.statement_checkpoints.is_empty()
                        {
                            self.state.statement_checkpoints.push(checkpoint);
                            check_ambient_statement = false;
                        }
                    }
                    if in_ts_namespace_body {
                        self.check_namespace_body_statement(stmt);
                    }
                    if check_ambient_statement {
                        self.check_ambient_statement(stmt, &mut reported_ambient_statement);
                    }
                    continue;
                }
                if directive_count > 0 {
                    let mut dl_data = ZERO;
                    dl_data.directive_list.has_use_strict = has_use_strict;
                    self.flat
                        .close_list(directives_mark, Tag::DirectiveList, dl_data)
                        .expect("flat buffer");
                }
                expecting_directives = false;
            }

            // Commit once module syntax is detected (`export` commits eagerly in
            // `parse_export_declaration`; `has_module_syntax()` excludes TS's
            // script-compatible `import x = ns.foo`). Until committed, checkpoint each
            // statement so the statements with an `await` identifier can be parsed again.
            let checkpoint = if track_await_reparse {
                if self.module_record_builder.has_module_syntax() {
                    track_await_reparse = false;
                    self.ctx = self.ctx.and_await(true);
                    if !self.state.statement_checkpoints.is_empty() {
                        break;
                    }
                    None
                } else {
                    self.state.encountered_await_identifier = false;
                    Some(self.statement_checkpoint())
                }
            } else {
                None
            };

            let stmt = self.parse_statement_list_item(stmt_ctx);

            // Record every statement from the first with an `await` identifier on
            let mut check_ambient_statement = is_ambient_block;
            if let Some(mut checkpoint) = checkpoint {
                checkpoint.has_await_identifier = self.state.encountered_await_identifier;
                if checkpoint.has_await_identifier || !self.state.statement_checkpoints.is_empty() {
                    self.state.statement_checkpoints.push(checkpoint);
                    // Checked by `finish_top_level_statements`, as it may be parsed again
                    check_ambient_statement = false;
                }
            }

            // In an internal namespace body, module-referencing `import`/`export` statements are
            // not permitted. Validated here as each direct statement is parsed (no second pass).
            if in_ts_namespace_body {
                self.check_namespace_body_statement(stmt);
            }
            if check_ambient_statement {
                self.check_ambient_statement(stmt, &mut reported_ambient_statement);
            }
        }

        if expecting_directives && directive_count > 0 {
            let mut dl_data = ZERO;
            dl_data.directive_list.has_use_strict = has_use_strict;
            self.flat
                .close_list(directives_mark, Tag::DirectiveList, dl_data)
                .expect("flat buffer");
        }

        if is_top_level && !self.state.statement_checkpoints.is_empty() {
            self.finish_top_level_statements(&mut reported_ambient_statement);
        }

        (directive_count > 0, has_use_strict)
    }

    /// `StatementListItem`[Yield, Await, Return] :
    ///     Statement[?Yield, ?Await, ?Return]
    ///     Declaration[?Yield, ?Await]
    pub(crate) fn parse_statement_list_item(&mut self, stmt_ctx: StatementContext) -> Node {
        let no_side_effects_comments =
            self.lexer.trivia_builder.previous_token_no_side_effects_comments();
        let parenthesized_targets_len = self.state.parenthesized_targets.len();

        let stmt = match self.cur_kind() {
            Kind::LCurly => self.parse_block_statement(),
            Kind::Semicolon => self.parse_empty_statement(),
            Kind::If => self.parse_if_statement(),
            Kind::Do => self.parse_do_while_statement(),
            Kind::While => self.parse_while_statement(),
            Kind::For => self.parse_for_statement(),
            Kind::Continue => self.parse_continue_statement(),
            Kind::Break => self.parse_break_statement(),
            Kind::With => self.parse_with_statement(),
            Kind::Switch => self.parse_switch_statement(),
            Kind::Throw => self.parse_throw_statement(),
            Kind::Try => self.parse_try_statement(),
            Kind::Debugger => self.parse_debugger_statement(),
            Kind::Class => {
                let mark = self.flat.mark();
                self.parse_class_statement(self.cur_start(), stmt_ctx, &Modifiers::empty(), mark)
            }
            Kind::Export => {
                let cp = self.flat.checkpoint(0);
                self.parse_export_declaration(self.cur_start(), cp, stmt_ctx)
            }
            // [+Return] ReturnStatement[?Yield, ?Await]
            Kind::Return => self.parse_return_statement(),
            Kind::Var => {
                let start = self.cur_start();
                self.bump_any();
                self.parse_variable_statement(start, VariableDeclarationKind::Var, stmt_ctx)
            }
            // Fast path
            Kind::Function => {
                self.parse_function_declaration(self.cur_start(), /* async */ false, stmt_ctx)
            }
            Kind::At => self.parse_decorated_statement(stmt_ctx),
            Kind::Let if !self.cur_token().escaped() => self.parse_let(stmt_ctx),
            Kind::Async => self.parse_async_statement(self.cur_start(), stmt_ctx),
            Kind::Import => self.parse_import_statement(stmt_ctx),
            Kind::Const => self.parse_const_statement(stmt_ctx),
            Kind::Using if self.is_using_declaration() => self.parse_using_statement(stmt_ctx),
            Kind::Await if self.is_using_statement() => self.parse_using_statement(stmt_ctx),
            Kind::Interface if self.is_ts => self.parse_ts_interface_statement(stmt_ctx),
            Kind::Type if self.is_ts => self.parse_ts_type_alias_statement(stmt_ctx),
            Kind::Enum if self.is_ts => self.parse_ts_enum_statement(stmt_ctx),
            Kind::Module
            | Kind::Namespace
            | Kind::Declare
            | Kind::Private
            | Kind::Protected
            | Kind::Public
            | Kind::Abstract
            | Kind::Accessor
            | Kind::Static
            | Kind::Readonly
            | Kind::Global
                if self.is_ts && self.at_start_of_ts_declaration() =>
            {
                self.parse_ts_declaration_statement(self.cur_start(), stmt_ctx)
            }
            _ => self.parse_expression_or_labeled_statement(),
        };
        self.state.parenthesized_targets.truncate(parenthesized_targets_len);

        if let Some(comments) = no_side_effects_comments {
            self.apply_no_side_effects_comments_to_statement(comments, stmt);
        }

        stmt
    }

    #[cold]
    #[inline(never)]
    pub(super) fn apply_no_side_effects_comments_to_statement(
        &mut self,
        comments: (u32, NonZeroU32),
        stmt: Node,
    ) {
        if let Some(node) = self.set_pure_on_function_stmt(stmt) {
            self.lexer.trivia_builder.mark_no_side_effects_comments_applied(comments);
            self.attach_annotation_comments(comments.0, comments.1.get(), node);
        }
    }

    fn set_pure_on_function_stmt(&mut self, stmt: Node) -> Option<Node> {
        match self.flat.tag(stmt) {
            Tag::Function => {
                let mut data = self.flat.data(stmt);
                unsafe { data.function.flags.set_pure(true) };
                self.flat.patch_data(stmt, data);
                Some(stmt)
            }
            Tag::ExportDefaultDeclaration => {
                let decl = Node(stmt.0 - 1);
                match self.flat.tag(decl) {
                    Tag::Function => {
                        let mut data = self.flat.data(decl);
                        unsafe { data.function.flags.set_pure(true) };
                        self.flat.patch_data(decl, data);
                        Some(decl)
                    }
                    Tag::ArrowFunctionExpression => {
                        let mut data = self.flat.data(decl);
                        unsafe { data.arrow_function_expression.flags.set_pure(true) };
                        self.flat.patch_data(decl, data);
                        Some(decl)
                    }
                    _ => None,
                }
            }
            Tag::ExportDeclaration => {
                let decl = Node(stmt.0 - 1);
                match self.flat.tag(decl) {
                    Tag::Function => {
                        let mut data = self.flat.data(decl);
                        unsafe { data.function.flags.set_pure(true) };
                        self.flat.patch_data(decl, data);
                        Some(decl)
                    }
                    Tag::VariableDeclaration
                        if unsafe { self.flat.data(decl).variable_declaration.kind }
                            == crate::types::VariableDeclarationKind::Const =>
                    {
                        self.set_pure_on_const_var_decl(decl)
                    }
                    _ => None,
                }
            }
            Tag::VariableDeclaration
                if unsafe { self.flat.data(stmt).variable_declaration.kind }
                    == crate::types::VariableDeclarationKind::Const =>
            {
                self.set_pure_on_const_var_decl(stmt)
            }
            _ => None,
        }
    }

    fn set_pure_on_const_var_decl(&mut self, var_decl: Node) -> Option<Node> {
        let children = self.direct_children(var_decl);
        let Some(&first) = children.first() else {
            return None;
        };
        if self.flat.tag(first) == Tag::VariableDeclarator
            && unsafe { self.flat.data(first).variable_declarator.has_init }
        {
            let init = Node(first.0 - 1);
            self.set_pure_on_function_expr(init)
        } else {
            None
        }
    }

    pub(crate) fn parse_expression_or_labeled_statement(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let expr = self.parse_expr();
        // Section 14.13 Labelled Statement
        // Avoids lookahead for a labeled statement, which is on a hot path
        // Without `preserve_parens`, the identifier from `(x)` starts after the `(`.
        if self.flat.tag(expr) == Tag::IdentifierReference
            && self.flat.start(expr) == start
            && self.eat(Kind::Colon)
        {
            self.flat.patch_tag(expr, Tag::LabelIdentifier);
            let _body = self.parse_statement_list_item(StatementContext::Label);
            return self
                .flat
                .close(mark, Tag::LabeledStatement, self.end_span(start), ZERO)
                .expect("flat buffer");
        }
        self.parse_expression_statement(start, expr)
    }

    /// Section 14.2 Block Statement
    pub(crate) fn parse_block(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let _count = self.parse_normal_list(Kind::LCurly, Kind::RCurly, |p| {
            p.parse_statement_list_item(StatementContext::StatementList);
        });
        self.flat.close(mark, Tag::BlockStatement, self.end_span(start), ZERO).expect("flat buffer")
    }

    pub(crate) fn parse_block_statement(&mut self) -> Node {
        self.parse_block()
    }

    /// Section 14.3.2 Variable Statement
    pub(crate) fn parse_variable_statement(
        &mut self,
        start: u32,
        kind: VariableDeclarationKind,
        stmt_ctx: StatementContext,
    ) -> Node {
        let decl = self.parse_variable_declaration(
            start,
            kind,
            VariableDeclarationParent::Statement,
            false,
        );

        if stmt_ctx.is_single_statement() && kind.is_lexical() {
            self.error(diagnostics::lexical_declaration_single_statement(self.flat.span(decl)));
        }

        decl
    }

    /// Section 14.4 Empty Statement
    fn parse_empty_statement(&mut self) -> Node {
        let start = self.cur_start();
        self.bump_any(); // bump `;`
        self.flat.leaf(Tag::EmptyStatement, self.end_span(start), ZERO).expect("flat buffer")
    }

    /// Section 14.5 Expression Statement
    pub(crate) fn parse_expression_statement(&mut self, start: u32, expression: Node) -> Node {
        let mark = Mark(self.flat.subtree_start(expression));
        self.asi();
        self.flat
            .close(mark, Tag::ExpressionStatement, self.end_span(start), ZERO)
            .expect("flat buffer")
    }

    /// Section 14.6 If Statement
    fn parse_if_statement(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `if`
        let _test = self.parse_paren_expression();
        let _consequent = self.parse_statement_list_item(StatementContext::If);
        let has_alternate = if self.eat(Kind::Else) {
            let _alternate = self.parse_statement_list_item(StatementContext::If);
            true
        } else {
            false
        };
        let mut data = ZERO;
        data.if_statement.has_alternate = has_alternate;
        self.flat.close(mark, Tag::IfStatement, self.end_span(start), data).expect("flat buffer")
    }

    /// Section 14.7.2 Do-While Statement
    fn parse_do_while_statement(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // advance `do`
        let _body = self.parse_statement_list_item(StatementContext::Do);
        self.expect(Kind::While);
        let _test = self.parse_paren_expression();
        self.bump(Kind::Semicolon);
        self.flat
            .close(mark, Tag::DoWhileStatement, self.end_span(start), ZERO)
            .expect("flat buffer")
    }

    /// Section 14.7.3 While Statement
    fn parse_while_statement(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `while`
        let _test = self.parse_paren_expression();
        let _body = self.parse_statement_list_item(StatementContext::While);
        self.flat.close(mark, Tag::WhileStatement, self.end_span(start), ZERO).expect("flat buffer")
    }

    /// Section 14.7.4 For Statement
    fn parse_for_statement(&mut self) -> Node {
        let for_mark = self.flat.mark();
        let for_start = self.cur_start();
        self.bump_any(); // bump `for`

        // [+Await]
        let r#await = if self.at(Kind::Await) {
            if !self.ctx.has_await() {
                if self.ctx.has_top_level() && self.source_type.is_unambiguous() {
                    // Top-level `for await` is module syntax in unambiguous mode.
                    self.module_record_builder.set_module_syntax();
                    self.set_await_context(true);
                } else {
                    self.error(diagnostics::for_await_statement(self.cur_token().span()));
                }
            }
            self.bump_any();
            true
        } else {
            false
        };

        let parenthesis_opening_span = self.cur_token().span();
        self.expect(Kind::LParen);

        let mut is_let = false;
        let mut is_async = false;
        let mut init_parenthesized = false;

        match self.cur_kind() {
            // `for (;..` or `for ()`
            Kind::Semicolon | Kind::RParen => {
                return self.parse_for_loop(
                    for_mark,
                    for_start,
                    parenthesis_opening_span,
                    None,
                    r#await,
                );
            }
            Kind::Const => {
                let decl_start = self.cur_start();
                self.bump_any();
                return self.parse_variable_declaration_for_statement(
                    for_mark,
                    for_start,
                    decl_start,
                    parenthesis_opening_span,
                    VariableDeclarationKind::Const,
                    r#await,
                );
            }
            Kind::Var => {
                let decl_start = self.cur_start();
                self.bump_any();
                return self.parse_variable_declaration_for_statement(
                    for_mark,
                    for_start,
                    decl_start,
                    parenthesis_opening_span,
                    VariableDeclarationKind::Var,
                    r#await,
                );
            }
            Kind::Let if !self.cur_token().escaped() => {
                // `for (let`
                let decl_start = self.cur_start();
                // disallow `for (let in ...`
                if self.eat_if_next(|next| next.kind().is_after_let()) {
                    return self.parse_variable_declaration_for_statement(
                        for_mark,
                        for_start,
                        decl_start,
                        parenthesis_opening_span,
                        VariableDeclarationKind::Let,
                        r#await,
                    );
                }
                // Should be a relatively cold branch, since most tokens after `let` will be allowed in most files
                is_let = true;
            }
            // [+Using, +Await] await [no LineTerminator here] using [no LineTerminator here] ForBinding[?Yield, ?Await, ~Pattern]
            Kind::Await => {
                if self.is_using_statement() {
                    return self.parse_using_declaration_for_statement(
                        for_mark,
                        for_start,
                        parenthesis_opening_span,
                        r#await,
                    );
                }
            }
            // [+Using] using [no LineTerminator here] ForBinding[?Yield, ?Await, ~Pattern]
            Kind::Using => {
                let checkpoint = self.lexer.checkpoint();
                let next = self.lexer.next_token();
                let is_using = !next.is_on_new_line() && {
                    let kind = next.kind();
                    // `for (using of` is only a using declaration if followed by `=`, `;`, or `:`
                    // to distinguish from `for (using of collection)` which is a for-of loop.
                    // An escaped `of` cannot be the delimiter, so it is parsed as the binding.
                    if kind == Kind::Of && !next.escaped() {
                        matches!(
                            self.lexer.next_token().kind(),
                            Kind::Eq | Kind::Semicolon | Kind::Colon
                        )
                    } else {
                        kind.is_binding_identifier()
                    }
                };
                self.lexer.rewind(checkpoint);
                if is_using {
                    return self.parse_using_declaration_for_statement(
                        for_mark,
                        for_start,
                        parenthesis_opening_span,
                        r#await,
                    );
                }
            }
            // `async` is allowed as `for (async of ...)` if `async` is escaped
            Kind::Async => {
                is_async = !self.cur_token().escaped();
            }
            Kind::LParen => {
                init_parenthesized = true;
            }
            _ => {}
        }

        let expr_start = self.cur_start();

        let lhs_checkpoint = matches!(self.cur_kind(), Kind::LParen | Kind::LBrack | Kind::LCurly)
            .then(|| self.checkpoint());
        let init_expression = self.context_remove(Context::In, ParserImpl::parse_expr);

        // Without `preserve_parens`, `([x])` parses to a bare array, which
        // `cover_assignment_target` would accept as a pattern in `for (([x]) of xs)`.
        if init_parenthesized
            && matches!(
                self.flat.tag(init_expression),
                Tag::ArrayExpression | Tag::ObjectExpression
            )
            && matches!(self.cur_kind(), Kind::In | Kind::Of)
        {
            return self.fatal_node(diagnostics::invalid_assignment(self.end_span(expr_start)));
        }

        match self.cur_kind() {
            Kind::In => {
                let _target = self.cover_assignment_target(init_expression, lhs_checkpoint);
                self.parse_for_in_loop(for_mark, for_start, parenthesis_opening_span, r#await)
            }
            Kind::Of => {
                if !r#await
                    && is_async
                    && self.flat.tag(init_expression) == Tag::IdentifierReference
                {
                    // `for (async of ...)` is not allowed
                    self.error(diagnostics::for_loop_async_of(self.end_span(expr_start)));
                }
                if is_let {
                    // `for (let of ...)`, `for (let.something of ...)` is not allowed
                    self.error(diagnostics::for_loop_let_reserved_word(self.end_span(expr_start)));
                }
                let _target = self.cover_assignment_target(init_expression, lhs_checkpoint);
                self.parse_for_of_loop(for_mark, for_start, parenthesis_opening_span, r#await)
            }
            _ => self.parse_for_loop(
                for_mark,
                for_start,
                parenthesis_opening_span,
                Some(init_expression),
                r#await,
            ),
        }
    }

    fn parse_variable_declaration_for_statement(
        &mut self,
        for_mark: Mark,
        for_start: u32,
        decl_start: u32,
        parenthesis_opening_span: Span,
        decl_kind: VariableDeclarationKind,
        r#await: bool,
    ) -> Node {
        let init_declaration = self.context_remove(Context::In, |p| {
            p.parse_variable_declaration(
                decl_start,
                decl_kind,
                VariableDeclarationParent::For,
                false,
            )
        });

        self.parse_any_for_loop(
            for_mark,
            for_start,
            parenthesis_opening_span,
            init_declaration,
            r#await,
        )
    }

    pub(crate) fn is_using_declaration(&mut self) -> bool {
        let token = self.lexer.peek_token();
        let kind = token.kind();
        (kind.is_binding_identifier() || kind == Kind::LCurly) && !token.is_on_new_line()
    }

    fn parse_using_declaration_for_statement(
        &mut self,
        for_mark: Mark,
        start: u32,
        parenthesis_opening_span: Span,
        r#await: bool,
    ) -> Node {
        let using_decl = self.context_remove(Context::In, |p| {
            p.parse_using_declaration(StatementContext::For, /* in_for_head */ true)
        });

        if matches!(self.cur_kind(), Kind::In) {
            let kind = unsafe { self.flat.data(using_decl).variable_declaration.kind };
            let span = self.flat.span(using_decl);
            if kind == crate::types::VariableDeclarationKind::AwaitUsing {
                self.error(diagnostics::await_using_declaration_not_allowed_in_for_in_statement(
                    span,
                ));
            } else {
                self.error(diagnostics::using_declaration_not_allowed_in_for_in_statement(span));
            }
        }

        self.parse_any_for_loop(for_mark, start, parenthesis_opening_span, using_decl, r#await)
    }

    fn parse_any_for_loop(
        &mut self,
        for_mark: Mark,
        start: u32,
        parenthesis_opening_span: Span,
        init_declaration: Node,
        r#await: bool,
    ) -> Node {
        let kind = self.cur_kind();
        if matches!(kind, Kind::In | Kind::Of) {
            self.check_for_in_or_of_variable_declaration(init_declaration, kind);
        }

        match kind {
            Kind::In => self.parse_for_in_loop(for_mark, start, parenthesis_opening_span, r#await),
            Kind::Of => self.parse_for_of_loop(for_mark, start, parenthesis_opening_span, r#await),
            _ => self.parse_for_loop(
                for_mark,
                start,
                parenthesis_opening_span,
                Some(init_declaration),
                r#await,
            ),
        }
    }

    fn check_for_in_or_of_variable_declaration(&mut self, declaration: Node, kind: Kind) {
        debug_assert!(matches!(kind, Kind::In | Kind::Of));
        let is_for_in = kind == Kind::In;
        let declarators = self.direct_children(declaration);
        let decl_span = self.flat.span(declaration);

        if declarators.len() > 1 {
            self.error(diagnostics::multiple_declarations_in_for_loop_head(is_for_in, decl_span));
            return;
        }

        let decl_kind = unsafe { self.flat.data(declaration).variable_declaration.kind };
        let has_init = declarators
            .iter()
            .any(|&d| unsafe { self.flat.data(d).variable_declarator.has_init });

        // Annex B.3.5 only permits `var BindingIdentifier Initializer` in non-strict code:
        // https://tc39.es/ecma262/#sec-initializers-in-forin-statement-heads
        // Reject lexical declarations here; semantic analysis checks strict mode and patterns.
        if is_for_in
            && matches!(
                decl_kind,
                crate::types::VariableDeclarationKind::Let
                    | crate::types::VariableDeclarationKind::Const
            )
            && has_init
        {
            self.error(diagnostics::initializer_in_for_in_lexical_declaration(decl_span));
        }
    }

    fn parse_for_loop(
        &mut self,
        for_mark: Mark,
        start: u32,
        parenthesis_opening_span: Span,
        init: Option<Node>,
        r#await: bool,
    ) -> Node {
        self.expect(Kind::Semicolon);
        if let Some(decl) = init
            && self.flat.tag(decl) == Tag::VariableDeclaration
        {
            let decl_kind = crate::convert::variable_declaration_kind_to_ast(unsafe {
                self.flat.data(decl).variable_declaration.kind
            });
            for d in self.direct_children(decl) {
                self.check_missing_initializer(d, decl_kind);
            }
        }
        let has_test = if matches!(self.cur_kind(), Kind::Semicolon | Kind::RParen) {
            false
        } else {
            let _test = self.context_add(Context::In, ParserImpl::parse_expr);
            true
        };
        self.expect(Kind::Semicolon);
        let has_update = if self.at(Kind::RParen) {
            false
        } else {
            let _update = self.context_add(Context::In, ParserImpl::parse_expr);
            true
        };
        self.expect_closing(Kind::RParen, parenthesis_opening_span);
        if r#await {
            self.error(diagnostics::for_await(self.end_span(start)));
        }
        let _body = self.parse_statement_list_item(StatementContext::For);
        let mut data = ZERO;
        data.for_statement.has_init = init.is_some();
        data.for_statement.has_test = has_test;
        data.for_statement.has_update = has_update;
        self.flat
            .close(for_mark, Tag::ForStatement, self.end_span(start), data)
            .expect("flat buffer")
    }

    fn parse_for_in_loop(
        &mut self,
        for_mark: Mark,
        start: u32,
        parenthesis_opening_span: Span,
        r#await: bool,
    ) -> Node {
        self.bump_any(); // bump `in`
        let _right = self.parse_expr();
        self.expect_closing(Kind::RParen, parenthesis_opening_span);

        if r#await {
            self.error(diagnostics::for_await(self.end_span(start)));
        }

        let _body = self.parse_statement_list_item(StatementContext::For);
        self.flat
            .close(for_mark, Tag::ForInStatement, self.end_span(start), ZERO)
            .expect("flat buffer")
    }

    fn parse_for_of_loop(
        &mut self,
        for_mark: Mark,
        start: u32,
        parenthesis_opening_span: Span,
        r#await: bool,
    ) -> Node {
        self.bump_any(); // bump `of`
        let _right = self.parse_assignment_expression_or_higher();
        self.expect_closing(Kind::RParen, parenthesis_opening_span);

        let _body = self.parse_statement_list_item(StatementContext::For);
        let mut data = ZERO;
        data.for_of_statement.is_await = r#await;
        self.flat
            .close(for_mark, Tag::ForOfStatement, self.end_span(start), data)
            .expect("flat buffer")
    }

    /// Section 14.8 Continue Statement
    fn parse_continue_statement(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `continue`
        let has_label = if self.can_insert_semicolon() {
            false
        } else {
            let _label = self.parse_label_identifier();
            true
        };
        self.asi();
        let mut data = ZERO;
        data.continue_statement.has_label = has_label;
        self.flat
            .close(mark, Tag::ContinueStatement, self.end_span(start), data)
            .expect("flat buffer")
    }

    /// Section 14.9 Break Statement
    fn parse_break_statement(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `break`
        let has_label = if self.can_insert_semicolon() {
            false
        } else {
            let _label = self.parse_label_identifier();
            true
        };
        self.asi();
        let mut data = ZERO;
        data.break_statement.has_label = has_label;
        self.flat.close(mark, Tag::BreakStatement, self.end_span(start), data).expect("flat buffer")
    }

    /// Section 14.10 Return Statement
    /// `ReturnStatement`[Yield, Await] :
    ///   return ;
    ///   return [no `LineTerminator` here] Expression[+In, ?Yield, ?Await] ;
    fn parse_return_statement(&mut self) -> Node {
        self.cur_function_has_return = true;
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // advance `return`
        let has_argument = if self.eat(Kind::Semicolon) || self.can_insert_semicolon() {
            false
        } else {
            let _expr = self.context_add(Context::In, ParserImpl::parse_expr);
            self.asi();
            true
        };
        if !self.ctx.has_return() {
            let span = Span::sized(start, 6);
            // Class static blocks enable `NewTarget` but disable `Return`.
            // Other contexts that allow `new.target` cannot directly contain
            // a return statement without entering a function body first.
            if self.ctx.has_new_target() {
                self.error(diagnostics::return_statement_in_class_static_block(span));
            } else {
                self.error(diagnostics::return_statement_only_in_function_body(span));
            }
        }
        let mut data = ZERO;
        data.return_statement.has_argument = has_argument;
        self.flat
            .close(mark, Tag::ReturnStatement, self.end_span(start), data)
            .expect("flat buffer")
    }

    /// Section 14.11 With Statement
    fn parse_with_statement(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `with`
        let _object = self.parse_paren_expression();
        let _body = self.parse_statement_list_item(StatementContext::With);
        self.flat.close(mark, Tag::WithStatement, self.end_span(start), ZERO).expect("flat buffer")
    }

    /// Section 14.12 Switch Statement
    fn parse_switch_statement(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // advance `switch`
        let _discriminant = self.parse_paren_expression();
        // A `switch` may contain at most one `default` clause. Track the first one
        // and report only the first duplicate, all in the single parsing pass.
        let mut first_default: Option<Span> = None;
        let mut reported_duplicate = false;
        let _count = self.parse_normal_list(Kind::LCurly, Kind::RCurly, |p| {
            let case = p.parse_switch_case();
            let has_test = unsafe { p.flat.data(case).switch_case.has_test };
            if !has_test {
                let case_span = p.flat.span(case);
                match first_default {
                    None => first_default = Some(case_span),
                    Some(first_span) if !reported_duplicate => {
                        p.error(diagnostics::switch_multiple_default_clause(first_span, case_span));
                        reported_duplicate = true;
                    }
                    Some(_) => {}
                }
            }
        });
        self.flat
            .close(mark, Tag::SwitchStatement, self.end_span(start), ZERO)
            .expect("flat buffer")
    }

    pub(crate) fn parse_switch_case(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let has_test = match self.cur_kind() {
            Kind::Default => {
                self.bump_any();
                false
            }
            Kind::Case => {
                self.bump_any();
                let _expression = self.parse_expr();
                true
            }
            _ => {
                return self
                    .fatal_node(diagnostics::expect_switch_clause(self.cur_token().span()));
            }
        };
        self.expect(Kind::Colon);
        loop {
            let kind = self.cur_kind();
            if matches!(
                kind,
                Kind::Case | Kind::Default | Kind::RCurly | Kind::Eof | Kind::Undetermined
            ) || self.fatal_error.is_some()
            {
                break;
            }
            let stmt = self.parse_statement_list_item(StatementContext::StatementList);
            if self.flat.tag(stmt) == Tag::VariableDeclaration {
                let var_kind = unsafe { self.flat.data(stmt).variable_declaration.kind };
                if matches!(
                    var_kind,
                    crate::types::VariableDeclarationKind::Using
                        | crate::types::VariableDeclarationKind::AwaitUsing
                ) {
                    let span = self.flat.span(stmt);
                    // It is a Syntax Error if UsingDeclaration is contained directly within the StatementList of either a CaseClause or DefaultClause.
                    // It is a Syntax Error if AwaitUsingDeclaration is contained directly within the StatementList of either a CaseClause or DefaultClause.
                    self.error(if var_kind == crate::types::VariableDeclarationKind::AwaitUsing {
                        diagnostics::await_using_declaration_not_allowed_in_switch_bare_case(span)
                    } else {
                        diagnostics::using_declaration_not_allowed_in_switch_bare_case(span)
                    });
                }
            }
        }
        let mut data = ZERO;
        data.switch_case.has_test = has_test;
        self.flat.close(mark, Tag::SwitchCase, self.end_span(start), data).expect("flat buffer")
    }

    /// Section 14.14 Throw Statement
    fn parse_throw_statement(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // advance `throw`
        if self.cur_token().is_on_new_line() {
            self.error(diagnostics::illegal_newline(
                "throw",
                self.end_span(start),
                self.cur_token().span(),
            ));
        }
        let _argument = self.parse_expr();
        self.asi();
        self.flat.close(mark, Tag::ThrowStatement, self.end_span(start), ZERO).expect("flat buffer")
    }

    /// Section 14.15 Try Statement
    fn parse_try_statement(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // bump `try`

        let block = self.parse_block();
        let has_handler = if self.at(Kind::Catch) {
            let _handler = self.parse_catch_clause();
            true
        } else {
            false
        };

        let has_finalizer = if self.eat(Kind::Finally) {
            let _finalizer = self.parse_block();
            true
        } else {
            false
        };

        if !has_handler && !has_finalizer {
            let range = Span::empty(self.flat.end(block));
            self.error(diagnostics::expect_catch_finally(range));
        }

        let mut data = ZERO;
        data.try_statement.has_finalizer = has_finalizer;
        self.flat.close(mark, Tag::TryStatement, self.end_span(start), data).expect("flat buffer")
    }

    fn parse_catch_clause(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // advance `catch`
        let has_param = if self.eat(Kind::LParen) {
            let param_mark = self.flat.mark();
            let (pattern, type_annotation) = self.parse_binding_pattern_with_type_annotation();
            self.expect(Kind::RParen);
            let param_span = Span::new(
                self.flat.start(pattern),
                type_annotation.map_or_else(|| self.flat.end(pattern), |ta| self.flat.end(ta)),
            );
            let mut param_data = ZERO;
            param_data.catch_parameter.has_type_annotation = type_annotation.is_some();
            self.flat
                .close(param_mark, Tag::CatchParameter, param_span, param_data)
                .expect("flat buffer");
            true
        } else {
            false
        };
        let _body = self.parse_block();
        let mut data = ZERO;
        data.catch_clause.has_param = has_param;
        self.flat.close(mark, Tag::CatchClause, self.end_span(start), data).expect("flat buffer")
    }

    /// Section 14.16 Debugger Statement
    fn parse_debugger_statement(&mut self) -> Node {
        let start = self.cur_start();
        self.bump_any();
        self.asi();
        self.flat.leaf(Tag::DebuggerStatement, self.end_span(start), ZERO).expect("flat buffer")
    }

    /// Parse const declaration or `const enum`.
    fn parse_const_statement(&mut self, stmt_ctx: StatementContext) -> Node {
        let start = self.cur_start();
        self.bump_any();
        if self.is_ts && self.at(Kind::Enum) {
            self.parse_ts_enum_declaration(start, &Modifiers::empty(), true)
        } else {
            self.parse_variable_statement(start, VariableDeclarationKind::Const, stmt_ctx)
        }
    }

    /// Parse import statement or import expression.
    fn parse_import_statement(&mut self, stmt_ctx: StatementContext) -> Node {
        let start = self.cur_start();
        // An `import` which starts a statement nearly always starts a declaration.
        // Keep the token read after it, instead of reading it again.
        let checkpoint = self.lexer.checkpoint();
        let next = self.lexer.next_token();
        if matches!(next.kind(), Kind::Dot | Kind::LParen) {
            self.lexer.rewind(checkpoint);
            // Parse the whole expression `import.meta.url`.
            self.parse_expression_or_labeled_statement()
        } else {
            self.check_module_declaration(stmt_ctx);
            self.advance_to(next); // bump `import`
            self.parse_import_declaration(start, self.ctx.has_top_level())
        }
    }

    /// Parse statements that start with `async`.
    fn parse_async_statement(&mut self, start: u32, stmt_ctx: StatementContext) -> Node {
        let token = self.lexer.peek_token();
        if token.kind() == Kind::Function && !token.is_on_new_line() {
            self.bump_any(); // bump `async`
            return self.parse_function_declaration(start, /* async */ true, stmt_ctx);
        }
        if self.is_ts && self.at_start_of_ts_declaration() {
            return self.parse_ts_declaration_statement(start, stmt_ctx);
        }
        self.parse_expression_or_labeled_statement()
    }

    /// Parse statements that start with `@`.
    fn parse_decorated_statement(&mut self, stmt_ctx: StatementContext) -> Node {
        let decorators_cp = self.flat.checkpoint(0);
        let decorators_mark = Mark(decorators_cp.len());
        let start = self.cur_start();
        let _decorator_count = self.parse_decorators();
        let kind = self.cur_kind();
        if kind == Kind::Export {
            // Export span.start starts after decorators.
            return self.parse_export_declaration(self.cur_start(), decorators_cp, stmt_ctx);
        }
        let modifiers = self.parse_modifiers(false, false);
        if self.at(Kind::Class) {
            // Class span.start starts before decorators.
            return self.parse_class_statement(start, stmt_ctx, &modifiers, decorators_mark);
        }
        self.unexpected_node()
    }
}
