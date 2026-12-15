//! Native flat parser for JavaScript, TypeScript, JSX, and TSX.
//!
//! Forked from `oxc_parser` 0.161.0 and adapted to emit directly into the
//! postorder flat syntax tree ABI (`crate::types::Buffer`) without building
//! an intermediate arena AST.

use std::any::Any;

pub mod types;

pub mod config;
mod context;
pub mod convert;
mod cursor;
mod diagnostics;
mod error_handler;
pub mod flat_builder;
mod list;
mod modifiers;
mod module_record;
mod state;
mod top_level_await;

mod js;
mod jsx;
mod ts;

// Expose lexer only in benchmarks
#[cfg(not(feature = "benchmarking"))]
mod lexer;
#[cfg(feature = "benchmarking")]
#[doc(hidden)]
pub mod lexer;

use oxc_allocator::{Allocator, GetAllocator};
use oxc_data_structures::brands::{BrandOrigin, BrandScope, Unbranded};
use oxc_diagnostics::Diagnostics;
use oxc_span::{SourceType, Span};

pub use crate::{
    flat_builder::{BuildError, FlatBuilder, FlatCheckpoint, Mark, Node, ZERO},
    lexer::{Kind, Token},
    types::{Buffer, Data, Tag},
};
use crate::{
    config::{NoTokensParserConfig, ParserConfig, RuntimeParserConfig, TokensParserConfig},
    context::{Context, StatementContext},
    diagnostics::ParserDiagnostic,
    error_handler::FatalError,
    lexer::Lexer,
    module_record::ModuleRecordBuilder,
    state::ParserState,
};

/// Maximum length of source which can be parsed (in bytes).
/// ~4 GiB on 64-bit systems, ~2 GiB on 32-bit systems.
const MAX_LEN: usize = if size_of::<usize>() >= 8 {
    u32::MAX as usize - 256
} else {
    isize::MAX as usize
};

const MAX_LEN_ERROR: &str = if size_of::<usize>() >= 8 {
    "Source length exceeds 4 GiB limit"
} else {
    "Source length exceeds 2 GiB limit"
};

/// Return value of [`Parser::parse`].
#[non_exhaustive]
pub struct FlatParserReturn {
    /// Owned flat syntax tree buffer in postorder.
    ///
    /// On fatal error, contains an empty `Program` node.
    pub buffer: Buffer,

    /// Syntax errors encountered while parsing.
    pub errors: Diagnostics,

    /// Irregular whitespaces for `Oxlint`.
    pub irregular_whitespaces: Box<[Span]>,

    /// Whether the parser encountered a fatal error and terminated early.
    pub panicked: bool,

    /// Whether the file is Flow.
    pub is_flow_language: bool,

    /// Resolved source type (`Unambiguous` resolved to `Module` or `Script`).
    pub source_type: SourceType,
}

// SAFETY: `FlatParserReturn` has no lifetime parameters and does not contain
// any branded types (`BrandOrigin`, `Brand`, `Source`, `SourcePosition`).
unsafe impl Unbranded for FlatParserReturn {
    type WithLifetime<'a> = FlatParserReturn;
}

/// Parse options.
///
/// Provide options to [`Parser`] using [`Parser::with_options`].
#[derive(Debug, Clone, Copy)]
pub struct ParseOptions {
    /// Whether to parse regular expressions or not.
    ///
    /// Default: `false`
    #[cfg(feature = "regular_expression")]
    pub parse_regular_expression: bool,

    /// Allow `return` statements outside of functions.
    ///
    /// Default: `false`
    pub allow_return_outside_function: bool,

    /// Emit `ParenthesizedExpression` and `TSParenthesizedType` nodes.
    ///
    /// Default: `true`
    pub preserve_parens: bool,

    /// Allow V8 runtime calls (`%Intrinsic(...)`).
    ///
    /// Default: `false`
    pub allow_v8_intrinsics: bool,

    /// Precompute hashes for identifier names.
    ///
    /// Default: `true`
    pub enable_ident_hashes: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            #[cfg(feature = "regular_expression")]
            parse_regular_expression: false,
            allow_return_outside_function: false,
            preserve_parens: true,
            allow_v8_intrinsics: false,
            enable_ident_hashes: true,
        }
    }
}

/// Recursive Descent Flat Parser for ECMAScript and TypeScript.
pub struct Parser<'a, C: ParserConfig = NoTokensParserConfig> {
    allocator: &'a Allocator,
    source_text: &'a str,
    source_type: SourceType,
    options: ParseOptions,
    config: C,
}

impl<'a> Parser<'a> {
    /// Create a new [`Parser`].
    ///
    /// `allocator` is used for lexer scratch allocations (unescaped strings,
    /// trivia, module record scratch buffers).
    pub fn new(allocator: &'a Allocator, source_text: &'a str, source_type: SourceType) -> Self {
        let options = ParseOptions::default();
        Self { allocator, source_text, source_type, options, config: NoTokensParserConfig }
    }
}

impl<'a, C: ParserConfig> Parser<'a, C> {
    /// Set parse options.
    #[must_use]
    pub fn with_options(mut self, options: ParseOptions) -> Self {
        self.options = options;
        self
    }

    /// Set parser config.
    #[must_use]
    pub fn with_config<Config: ParserConfig>(self, config: Config) -> Parser<'a, Config> {
        Parser {
            allocator: self.allocator,
            source_text: self.source_text,
            source_type: self.source_type,
            options: self.options,
            config,
        }
    }

    /// Main entry point: parse a program directly into a flat [`Buffer`].
    pub fn parse(self) -> FlatParserReturn {
        let Self { allocator, source_text, source_type, options, config } = self;

        let config_any: &dyn Any = &config;
        if config_any.is::<NoTokensParserConfig>() {
            #[inline(never)]
            fn parse(
                allocator: &Allocator,
                source_text: &str,
                source_type: SourceType,
                options: ParseOptions,
            ) -> FlatParserReturn {
                ParserImpl::parse(
                    allocator,
                    source_text,
                    source_type,
                    options,
                    NoTokensParserConfig,
                )
            }
            parse(allocator, source_text, source_type, options)
        } else if config_any.is::<TokensParserConfig>() {
            #[inline(never)]
            fn parse(
                allocator: &Allocator,
                source_text: &str,
                source_type: SourceType,
                options: ParseOptions,
            ) -> FlatParserReturn {
                ParserImpl::parse(allocator, source_text, source_type, options, TokensParserConfig)
            }
            parse(allocator, source_text, source_type, options)
        } else if let Some(&config) = config_any.downcast_ref::<RuntimeParserConfig>() {
            #[inline(never)]
            fn parse(
                allocator: &Allocator,
                source_text: &str,
                source_type: SourceType,
                options: ParseOptions,
                config: RuntimeParserConfig,
            ) -> FlatParserReturn {
                ParserImpl::parse(allocator, source_text, source_type, options, config)
            }
            parse(allocator, source_text, source_type, options, config)
        } else {
            ParserImpl::parse(allocator, source_text, source_type, options, config)
        }
    }

    /// Parse a single expression directly into a flat [`Buffer`].
    ///
    /// # Errors
    /// If the source code being parsed has syntax errors.
    pub fn parse_expression(self) -> Result<Buffer, Diagnostics> {
        let Self { allocator, source_text, source_type, options, config } = self;

        let config_any: &dyn Any = &config;
        if config_any.is::<NoTokensParserConfig>() {
            #[inline(never)]
            fn parse(
                allocator: &Allocator,
                source_text: &str,
                source_type: SourceType,
                options: ParseOptions,
            ) -> Result<Buffer, Diagnostics> {
                ParserImpl::parse_expression(
                    allocator,
                    source_text,
                    source_type,
                    options,
                    NoTokensParserConfig,
                )
            }
            parse(allocator, source_text, source_type, options)
        } else if config_any.is::<TokensParserConfig>() {
            #[inline(never)]
            fn parse(
                allocator: &Allocator,
                source_text: &str,
                source_type: SourceType,
                options: ParseOptions,
            ) -> Result<Buffer, Diagnostics> {
                ParserImpl::parse_expression(
                    allocator,
                    source_text,
                    source_type,
                    options,
                    TokensParserConfig,
                )
            }
            parse(allocator, source_text, source_type, options)
        } else if let Some(&config) = config_any.downcast_ref::<RuntimeParserConfig>() {
            #[inline(never)]
            fn parse(
                allocator: &Allocator,
                source_text: &str,
                source_type: SourceType,
                options: ParseOptions,
                config: RuntimeParserConfig,
            ) -> Result<Buffer, Diagnostics> {
                ParserImpl::parse_expression(allocator, source_text, source_type, options, config)
            }
            parse(allocator, source_text, source_type, options, config)
        } else {
            ParserImpl::parse_expression(allocator, source_text, source_type, options, config)
        }
    }
}

/// Implementation of the flat parser.
pub(crate) struct ParserImpl<'a, C: ParserConfig> {
    /// Arena allocator for lexer scratch allocations and transient parser state.
    allocator: &'a Allocator,

    /// Options
    options: ParseOptions,

    pub(crate) lexer: Lexer<'a, C::LexerConfig>,

    /// SourceType: JavaScript or TypeScript, Script or Module, jsx support?
    source_type: SourceType,

    /// Source Code
    source_text: &'a str,

    /// All syntax errors from parser and lexer.
    errors: Vec<ParserDiagnostic<'a>>,

    /// Errors that are only valid if the file is determined to be a Script (not a Module).
    deferred_script_errors: Vec<ParserDiagnostic<'a>>,

    fatal_error: Option<FatalError<'a>>,

    /// The current parsing token
    token: Token,

    /// The end range of the previous token
    prev_token_end: u32,

    /// Parser state
    state: ParserState<'a>,

    /// Parsing context
    ctx: Context,

    /// Direct postorder flat syntax tree builder
    pub(crate) flat: FlatBuilder<'a>,

    /// Module Record Builder
    module_record_builder: ModuleRecordBuilder<'a>,

    /// Precomputed typescript detection
    is_ts: bool,
}

impl<'a, C: ParserConfig> ParserImpl<'a, C> {
    #[inline]
    #[expect(clippy::needless_pass_by_value)]
    fn new(
        allocator: &'a Allocator,
        source_text: &'a str,
        source_type: SourceType,
        options: ParseOptions,
        config: C,
        brand_origin: BrandOrigin<'a>,
    ) -> Self {
        Self {
            allocator,
            options,
            lexer: Lexer::new(
                allocator,
                source_text,
                source_type,
                config.lexer_config(),
                brand_origin,
            ),
            source_type,
            source_text,
            errors: vec![],
            deferred_script_errors: vec![],
            fatal_error: None,
            token: Token::default(),
            prev_token_end: 0,
            state: ParserState::new(allocator),
            ctx: Self::default_context(source_type, options),
            flat: FlatBuilder::new(source_text.as_bytes()),
            module_record_builder: ModuleRecordBuilder::new(allocator, source_type),
            is_ts: source_type.is_typescript(),
        }
    }

    fn parse(
        allocator: &'a Allocator,
        source_text: &'a str,
        source_type: SourceType,
        options: ParseOptions,
        config: C,
    ) -> FlatParserReturn {
        BrandOrigin::scope_within(|brand_origin, brand_scope: BrandScope<'_, 'a>| {
            let parser =
                ParserImpl::new(allocator, source_text, source_type, options, config, brand_origin);
            let ret = parser.parse_impl();
            brand_scope.extend_lifetime::<FlatParserReturn>(ret)
        })
    }

    #[inline]
    fn parse_impl(mut self) -> FlatParserReturn {
        let mut program_node = self.parse_program();
        let mut has_fatal_error = false;

        if let Some(fatal_error) = self.fatal_error.take() {
            has_fatal_error = true;
            self.errors.truncate(fatal_error.errors_len);
            if !self.lexer.errors.is_empty() && self.cur_kind().is_eof() {
                // Noop
            } else {
                self.error(fatal_error.error);
            }

            // Reset flat buffer to an empty Program node on fatal error.
            self.flat = FlatBuilder::new(self.source_text.as_bytes());
            let mark = self.flat.mark();
            let span = Span::new(0, 0);
            let mut data = ZERO;
            data.program.source_type = flat_builder::encode_source_type(self.source_type);
            program_node = self
                .flat
                .close(mark, Tag::Program, span, data)
                .expect("empty program fits in flat buffer");
        }

        self.check_unfinished_errors();

        if let Some(overlong_error) = self.overlong_error() {
            has_fatal_error = true;
            self.lexer.errors.clear();
            self.errors.clear();
            self.error(overlong_error);
        }

        let mut is_flow_language = false;
        let mut errors = Diagnostics::new();
        // Only check for `@flow` if the file failed to parse.
        if (!self.lexer.errors.is_empty() || !self.errors.is_empty())
            && let Some(error) = self.flow_error()
        {
            is_flow_language = true;
            errors.push(error.into_diagnostic());
        }
        let (module_record, mut module_record_errors) = self.module_record_builder.build();
        if errors.len() != 1 {
            errors
                .reserve(self.lexer.errors.len() + self.errors.len() + module_record_errors.len());
            errors.extend(self.lexer.errors.drain(..).map(ParserDiagnostic::into_diagnostic));
            errors.extend(self.errors.drain(..).map(ParserDiagnostic::into_diagnostic));
            errors.append(&mut module_record_errors);
        }
        let irregular_whitespaces =
            std::mem::take(&mut self.lexer.trivia_builder.irregular_whitespaces).into_boxed_slice();

        let mut resolved_source_type = self.source_type;
        if resolved_source_type.is_unambiguous() {
            if module_record.has_module_syntax {
                resolved_source_type = resolved_source_type.with_module(true);
                errors.extend(
                    self.lexer
                        .deferred_module_errors
                        .drain(..)
                        .map(ParserDiagnostic::into_diagnostic),
                );
            } else {
                resolved_source_type = resolved_source_type.with_script(true);
                errors.extend(
                    self.deferred_script_errors.into_iter().map(ParserDiagnostic::into_diagnostic),
                );
            }
            let mut data = self.flat.data(program_node);
            data.program.source_type = flat_builder::encode_source_type(resolved_source_type);
            self.flat.patch_data(program_node, data);
        }

        let buffer = self.flat.finish(&self.lexer.trivia_builder.comments);

        FlatParserReturn {
            buffer,
            errors,
            irregular_whitespaces,
            panicked: has_fatal_error,
            is_flow_language,
            source_type: resolved_source_type,
        }
    }

    fn parse_expression(
        allocator: &'a Allocator,
        source_text: &'a str,
        source_type: SourceType,
        options: ParseOptions,
        config: C,
    ) -> Result<Buffer, Diagnostics> {
        struct ExpressionParserReturn(Result<Buffer, Diagnostics>);

        // SAFETY: `ExpressionParserReturn` has no lifetime parameters and does
        // not contain any branded types.
        unsafe impl Unbranded for ExpressionParserReturn {
            type WithLifetime<'a> = ExpressionParserReturn;
        }

        BrandOrigin::scope_within(|brand_origin, brand_scope: BrandScope<'_, 'a>| {
            let parser =
                ParserImpl::new(allocator, source_text, source_type, options, config, brand_origin);
            let ret = parser.parse_expression_impl();
            brand_scope.extend_lifetime::<ExpressionParserReturn>(ExpressionParserReturn(ret)).0
        })
    }

    fn parse_expression_impl(mut self) -> Result<Buffer, Diagnostics> {
        self.token = self.lexer.first_token_without_hashbang();
        let _expr = self.parse_expr();
        if !self.at(Kind::Eof) {
            self.set_unexpected();
        }
        if let Some(FatalError { error, .. }) = self.fatal_error.take() {
            let error = self.overlong_error().unwrap_or(error);
            return Err(error.into_diagnostic().into());
        }
        self.check_unfinished_errors();
        let errors = self
            .lexer
            .errors
            .into_iter()
            .chain(self.errors)
            .map(ParserDiagnostic::into_diagnostic)
            .collect::<Diagnostics>();
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(self.flat.finish(&[]))
    }

    #[expect(clippy::cast_possible_truncation)]
    fn parse_program(&mut self) -> Node {
        let mark = self.flat.mark();
        self.token = self.lexer.first_token();

        self.parse_hashbang();
        self.ctx |= Context::TopLevel;
        self.parse_directives_and_statements(/* in_ts_namespace_body */ false);

        let span = Span::new(0, self.source_text.len() as u32);
        let mut data = ZERO;
        data.program.source_type = flat_builder::encode_source_type(self.source_type);
        self.flat.close(mark, Tag::Program, span, data).expect("program fits in flat buffer")
    }

    fn default_context(source_type: SourceType, options: ParseOptions) -> Context {
        let mut ctx = Context::default().and_ambient(source_type.is_typescript_definition());
        if source_type.is_module() {
            ctx = ctx.and_await(true);
        }
        if options.allow_return_outside_function || source_type.is_commonjs() {
            ctx = ctx.and_return(true);
        }
        if source_type.is_commonjs() {
            ctx = ctx.and_new_target(true);
        }
        ctx
    }

    fn flow_error(&mut self) -> Option<ParserDiagnostic<'a>> {
        if !self.source_type.is_javascript() {
            return None;
        }
        let span = self.lexer.trivia_builder.comments.first()?.span;
        if span.source_text(self.source_text).contains("@flow") {
            self.errors.clear();
            Some(diagnostics::flow(span))
        } else {
            None
        }
    }

    fn check_unfinished_errors(&mut self) {
        for cover in self.state.cover_initialized_name.values() {
            self.errors.push(diagnostics::cover_initialized_name(cover.span));
        }
    }

    #[cold]
    fn overlong_error(&self) -> Option<ParserDiagnostic<'a>> {
        if self.source_text.len() > MAX_LEN {
            return Some(diagnostics::overlong_source());
        }
        None
    }
}

impl<'a, C: ParserConfig> GetAllocator<'a> for ParserImpl<'a, C> {
    #[inline]
    fn allocator(&self) -> &'a Allocator {
        self.allocator
    }
}
