//! Re-parsing top-level statements once an unambiguous source's goal is known.
//!
//! In unambiguous mode, `await` is parsed as an identifier until ESM syntax shows
//! that the source is a module. When module syntax is found (or when the script
//! parse hits errors after encountering an `await` identifier), we rewind the
//! parser and `FlatBuilder` to the checkpoint before the first statement that
//! saw an `await` identifier and re-parse from there in `Module` mode, falling
//! back to `Script` mode if the module retry fails without finding module syntax.

use oxc_span::Span;

use crate::{
    Node, ParserConfig as Config, ParserImpl, StatementContext, Tag, cursor::ParserCheckpoint,
    diagnostics,
};

/// State before a top-level statement of the first parse.
///
/// The lengths outside `parser` are of output which `ParserImpl::rewind` does not truncate.
#[derive(Clone, Copy)]
pub struct StatementCheckpoint<'a> {
    parser: ParserCheckpoint<'a>,
    deferred_module_errors_len: usize,
    deferred_script_errors_len: usize,
    /// Whether the statement parsed `await` as an identifier.
    pub has_await_identifier: bool,
}

impl<'a, C: Config> ParserImpl<'a, C> {
    #[inline]
    pub(crate) fn statement_checkpoint(&self) -> StatementCheckpoint<'a> {
        StatementCheckpoint {
            parser: self.checkpoint(),
            deferred_module_errors_len: self.lexer.deferred_module_errors.len(),
            deferred_script_errors_len: self.deferred_script_errors.len(),
            has_await_identifier: false,
        }
    }

    /// Finish top-level statements after the first parse recorded checkpoints
    /// from the first statement with an `await` identifier onward.
    #[cold]
    #[inline(never)]
    pub(crate) fn finish_top_level_statements(&mut self, reported_ambient_statement: &mut bool) {
        let checkpoints = std::mem::take(&mut self.state.statement_checkpoints);
        let first = checkpoints[0];

        if self.module_record_builder.has_module_syntax() {
            // Module syntax was found: rewind to the first `await` statement and
            // re-parse the rest of the file in Module mode.
            self.rewind_to_statement(&first);
            self.ctx = self.ctx.and_await(true);
            self.parse_remaining_top_level_statements(reported_ambient_statement);
            self.module_record_builder.set_module_syntax();
            return;
        }

        let has_errors = self.fatal_error.is_some()
            || self.errors.len() > first.parser.errors_len()
            || self.lexer.errors.len() > first.parser.lexer().errors_len()
            || self.deferred_script_errors.len() > first.deferred_script_errors_len;

        if !has_errors {
            // Valid script with no module syntax: keep the first parse.
            if self.ctx.has_ambient() && !*reported_ambient_statement {
                self.check_ambient_statements_since(
                    first.parser.flat().len(),
                    reported_ambient_statement,
                );
            }
            return;
        }

        // Script parse hit errors after an `await` identifier (e.g. `await /x/; export {}`
        // or `await foo()`). Retry from `first` in Module mode; fall back to Script mode
        // if that fails without finding module syntax.
        let saved_reported_ambient = *reported_ambient_statement;
        self.rewind_to_statement(&first);
        self.module_record_builder.unset_module_syntax();
        self.ctx = self.ctx.and_await(true);
        self.parse_remaining_top_level_statements(reported_ambient_statement);

        let module_succeeded = self.module_record_builder.has_module_syntax()
            || (self.fatal_error.is_none()
                && self.errors.len() == first.parser.errors_len()
                && self.lexer.errors.len() == first.parser.lexer().errors_len()
                && self.lexer.deferred_module_errors.is_empty()
                && self.state.cover_initialized_name.is_empty());

        if module_succeeded {
            self.module_record_builder.set_module_syntax();
            return;
        }

        // Module retry failed without module syntax: restore Script mode and re-parse.
        *reported_ambient_statement = saved_reported_ambient;
        self.rewind_to_statement(&first);
        self.module_record_builder.unset_module_syntax();
        self.ctx = self.ctx.and_await(false);
        self.parse_remaining_top_level_statements(reported_ambient_statement);
    }

    fn rewind_to_statement(&mut self, cp: &StatementCheckpoint<'a>) {
        self.unassign_comments(Span::new(cp.parser.prev_token_end(), u32::MAX));
        self.rewind(cp.parser);
        self.module_record_builder.clear_exports();
        self.lexer.deferred_module_errors.truncate(cp.deferred_module_errors_len);
        self.deferred_script_errors.truncate(cp.deferred_script_errors_len);
        let start = cp.parser.token().start();
        self.state.not_parenthesized_arrow.retain(|&pos| pos < start);
        self.state.cover_initialized_name.retain(|&pos, _| pos < start);
        self.state.trailing_commas.retain(|&pos, _| pos < start);
        self.state.encountered_await_identifier = false;
    }

    /// Parse with `await` as a keyword or not from now on.
    pub(crate) fn set_await_context(&mut self, has_await: bool) {
        self.ctx = self.ctx.and_await(has_await);
        // Discard what lookahead found in the other context
        self.state.not_parenthesized_arrow.clear();
        self.state.type_argument_lookahead = None;
    }

    fn parse_remaining_top_level_statements(&mut self, reported_ambient_statement: &mut bool) {
        while !self.has_fatal_error() {
            let stmt = self.parse_statement_list_item(StatementContext::Program);
            if self.ctx.has_ambient() {
                self.check_ambient_statement(stmt, reported_ambient_statement);
            }
        }
    }

    fn check_ambient_statements_since(
        &mut self,
        start_len: u32,
        reported_ambient_statement: &mut bool,
    ) {
        let mut stmts = Vec::new();
        let mut cur = self.flat.len() as u32;
        while cur > start_len {
            let child = Node(cur - 1);
            stmts.push(child);
            cur -= self.flat.subtree_size(child);
        }
        for stmt in stmts.into_iter().rev() {
            self.check_ambient_statement(stmt, reported_ambient_statement);
            if *reported_ambient_statement {
                break;
            }
        }
    }

    /// Report the first statement of an ambient block which is not a declaration.
    pub(crate) fn check_ambient_statement(
        &mut self,
        statement: Node,
        reported_ambient_statement: &mut bool,
    ) {
        if !*reported_ambient_statement && !is_ambient_statement(self.flat.tag(statement)) {
            self.error(diagnostics::statement_in_ambient_context(self.flat.span(statement)));
            *reported_ambient_statement = true;
        }
    }
}

/// Whether `tag` is a declaration or module declaration allowed in an ambient context.
fn is_ambient_statement(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::VariableDeclaration
            | Tag::Function
            | Tag::Class
            | Tag::TsTypeAliasDeclaration
            | Tag::TsInterfaceDeclaration
            | Tag::TsEnumDeclaration
            | Tag::TsExternalModuleDeclaration
            | Tag::TsNamespaceDeclaration
            | Tag::TsGlobalDeclaration
            | Tag::TsImportEqualsDeclaration
            | Tag::ImportDeclaration
            | Tag::ExportDeclaration
            | Tag::ExportNamedDeclaration
            | Tag::ExportFromDeclaration
            | Tag::ExportDefaultDeclaration
            | Tag::ExportAllDeclaration
            | Tag::TsExportAssignment
            | Tag::TsNamespaceExportDeclaration
    )
}
