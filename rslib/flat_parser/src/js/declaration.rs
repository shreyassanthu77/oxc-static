use oxc_ast::ast::VariableDeclarationKind;
use oxc_span::Span;

use super::VariableDeclarationParent;
use crate::{
    Node, ParserConfig as Config, ParserImpl, StatementContext, Tag, ZERO, diagnostics, lexer::Kind,
};

impl<'a, C: Config> ParserImpl<'a, C> {
    pub(crate) fn parse_let(&mut self, stmt_ctx: StatementContext) -> Node {
        let start = self.cur_start();
        let is_single_statement = stmt_ctx.is_single_statement();

        // `let [` cannot start an expression statement, even in a single-statement
        // position. Otherwise, a declaration needs a binding after `let`.
        let is_declaration = self.eat_if_next(|next| {
            let kind = next.kind();
            kind == Kind::LBrack
                || (!is_single_statement
                    && (kind == Kind::LCurly
                        || kind.is_binding_identifier()
                        || (!next.is_on_new_line() && kind.is_after_let())))
        });
        if is_declaration {
            return self.parse_variable_statement(start, VariableDeclarationKind::Let, stmt_ctx);
        }

        self.parse_expression_or_labeled_statement()
    }

    pub(crate) fn is_using_statement(&mut self) -> bool {
        // Inspect both declaration tokens under one lexer checkpoint.
        let checkpoint = self.lexer.checkpoint();
        let next = self.lexer.next_token();
        let is_using = next.kind() == Kind::Using && !next.is_on_new_line() && {
            let binding = self.lexer.next_token();
            // Also recognize object patterns so invalid declarations can recover.
            (binding.kind().is_binding_identifier() || binding.kind() == Kind::LCurly)
                && !binding.is_on_new_line()
        };
        self.lexer.rewind(checkpoint);
        is_using
    }

    pub(crate) fn parse_using_statement(&mut self, stmt_ctx: StatementContext) -> Node {
        let decl = self.parse_using_declaration(stmt_ctx, /* in_for_head */ false);
        debug_assert!(
            unsafe { self.flat.data(decl).variable_declaration.kind }
                != crate::types::VariableDeclarationKind::Var
        );
        if stmt_ctx.is_single_statement() {
            self.error(diagnostics::lexical_declaration_single_statement(self.flat.span(decl)));
        }
        decl
    }

    pub(crate) fn get_variable_declaration_kind(&self) -> VariableDeclarationKind {
        match self.cur_kind() {
            Kind::Var => VariableDeclarationKind::Var,
            Kind::Const => VariableDeclarationKind::Const,
            Kind::Let => VariableDeclarationKind::Let,
            _ => unreachable!(),
        }
    }

    pub(crate) fn parse_variable_declaration(
        &mut self,
        start: u32,
        kind: VariableDeclarationKind,
        decl_parent: VariableDeclarationParent,
        declare: bool,
    ) -> Node {
        let mark = self.flat.mark();
        let _count = self.parse_variable_declarators(decl_parent, kind);

        if matches!(decl_parent, VariableDeclarationParent::Statement) {
            self.asi();
        }
        let mut data = ZERO;
        data.variable_declaration.kind = crate::convert::variable_declaration_kind(kind);
        data.variable_declaration.declare = declare;
        self.flat
            .close(mark, Tag::VariableDeclaration, self.end_span(start), data)
            .expect("flat buffer")
    }

    fn parse_variable_declarators(
        &mut self,
        decl_parent: VariableDeclarationParent,
        kind: VariableDeclarationKind,
    ) -> usize {
        let mut count = 0;
        loop {
            if count > 0 && !self.eat(Kind::Comma) {
                break;
            }
            let (_decl, id) = self.parse_variable_declarator(decl_parent, kind);
            if kind.is_using() && self.flat.tag(id) != Tag::BindingIdentifier {
                self.error(diagnostics::invalid_identifier_in_using_declaration(self.flat.span(id)));
            }
            count += 1;
            if self.has_fatal_error() {
                break;
            }
        }
        count
    }

    fn parse_variable_declarator(
        &mut self,
        decl_parent: VariableDeclarationParent,
        kind: VariableDeclarationKind,
    ) -> (Node, Node) {
        let mark = self.flat.mark();
        let start = self.cur_start();

        let id = self.parse_binding_pattern();
        let is_binding_ident = self.flat.tag(id) == Tag::BindingIdentifier;

        let (type_annotation, definite_start) = if self.is_ts {
            // const x!: number = 1
            //        ^ definite
            let definite_start = if self.at(Kind::Bang)
                && is_binding_ident
                && !self.cur_token().is_on_new_line()
            {
                let definite_start = self.cur_token().start();
                self.bump_any();
                Some(definite_start)
            } else {
                None
            };
            if self.at(Kind::Question) {
                self.error(diagnostics::unexpected_optional_declaration(self.cur_token().span()));
                self.bump_any();
            }
            let type_annotation = self.parse_ts_type_annotation();
            (type_annotation, definite_start)
        } else {
            (None, None)
        };
        let init = self.eat(Kind::Eq).then(|| self.parse_assignment_expression_or_higher());
        let mut data = ZERO;
        data.variable_declarator.definite = definite_start.is_some();
        data.variable_declarator.has_init = init.is_some();
        let decl = self
            .flat
            .close(mark, Tag::VariableDeclarator, self.end_span(start), data)
            .expect("flat buffer");

        if self.ctx.has_ambient()
            && let Some(init) = init
            && !kind.is_using()
            && !(kind.is_const() && type_annotation.is_none())
        {
            self.error(diagnostics::initializers_not_allowed_in_ambient_contexts(
                self.flat.span(init),
            ));
        }
        if decl_parent == VariableDeclarationParent::Statement {
            self.check_missing_initializer_parts(id, init.is_some(), kind);
        }
        if let Some(definite_start) = definite_start {
            let span = Span::sized(definite_start, 1);
            if init.is_some() {
                self.error(diagnostics::variable_declarator_definite(span));
            } else if type_annotation.is_none() {
                self.error(diagnostics::variable_declarator_definite_type_assertion(span));
            } else if self.ctx.has_ambient() {
                self.error(diagnostics::definite_assignment_assertion_not_permitted(span));
            }
        }
        (decl, id)
    }

    pub(crate) fn check_missing_initializer(&mut self, decl: Node, kind: VariableDeclarationKind) {
        debug_assert_eq!(self.flat.tag(decl), Tag::VariableDeclarator);
        let has_init = unsafe { self.flat.data(decl).variable_declarator.has_init };
        if !has_init && !self.ctx.has_ambient() {
            let id = self.variable_declarator_id(decl);
            self.check_missing_initializer_parts(id, false, kind);
        }
    }

    fn check_missing_initializer_parts(
        &mut self,
        id: Node,
        has_init: bool,
        kind: VariableDeclarationKind,
    ) {
        if !has_init && !self.ctx.has_ambient() {
            if self.flat.tag(id) != Tag::BindingIdentifier {
                self.error(diagnostics::invalid_destructuring_declaration(self.flat.span(id)));
            } else if kind == VariableDeclarationKind::Const {
                // It is a Syntax Error if Initializer is not present and IsConstantDeclaration of the LexicalDeclaration containing this LexicalBinding is true.
                self.error(diagnostics::missing_initializer_in_const(self.flat.span(id)));
            } else if kind.is_using() {
                self.error(diagnostics::using_declarations_must_be_initialized(self.flat.span(id)));
            }
        }
    }

    /// Recover the `id` child of an already-emitted `Tag::VariableDeclarator`.
    pub(crate) fn variable_declarator_id(&self, declarator: Node) -> Node {
        debug_assert_eq!(self.flat.tag(declarator), Tag::VariableDeclarator);
        let mut cur = declarator.0;
        if unsafe { self.flat.data(declarator).variable_declarator.has_init } {
            let init = Node(cur - 1);
            cur -= self.flat.subtree_size(init);
        }
        let prev = Node(cur - 1);
        if self.flat.tag(prev) == Tag::TsTypeAnnotation {
            cur -= self.flat.subtree_size(prev);
        }
        Node(cur - 1)
    }

    /// Section 14.3.1 Let, Const, and Using Declarations
    /// UsingDeclaration[In, Yield, Await] :
    /// using [no LineTerminator here] [lookahead ≠ await] BindingList[?In, ?Yield, ?Await, ~Pattern] ;
    pub(crate) fn parse_using_declaration(
        &mut self,
        statement_ctx: StatementContext,
        in_for_head: bool,
    ) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();

        let is_await = self.eat(Kind::Await);
        let kind = if is_await {
            if !self.ctx.has_await() {
                let error = diagnostics::await_expression(Span::sized(start, 5));
                if self.ctx.has_top_level() {
                    // Top-level `await using` is module syntax in unambiguous mode.
                    self.module_record_builder.set_module_syntax();
                    self.error_on_script(error);
                } else {
                    self.error(error);
                }
            }
            VariableDeclarationKind::AwaitUsing
        } else {
            VariableDeclarationKind::Using
        };

        self.expect(Kind::Using);

        // BindingList[?In, ?Yield, ?Await, ~Pattern]
        let is_for = matches!(statement_ctx, StatementContext::For);
        let decl_parent =
            if is_for { VariableDeclarationParent::For } else { VariableDeclarationParent::Statement };
        let _count = self.parse_variable_declarators(decl_parent, kind);
        let span_before_asi = self.end_span(start);

        if self.ctx.has_ambient() {
            self.error(if kind.is_await_using() {
                diagnostics::await_using_declarations_not_allowed_in_ambient_contexts(
                    span_before_asi,
                )
            } else {
                diagnostics::using_declarations_not_allowed_in_ambient_contexts(span_before_asi)
            });
        }

        // A single-statement loop body also has StatementContext::For.
        // Only a declaration in the header leaves the separator to the loop.
        if !in_for_head {
            self.asi();
        }

        let mut data = ZERO;
        data.variable_declaration.kind = crate::convert::variable_declaration_kind(kind);
        data.variable_declaration.declare = false;
        self.flat
            .close(mark, Tag::VariableDeclaration, self.end_span(start), data)
            .expect("flat buffer")
    }
}
