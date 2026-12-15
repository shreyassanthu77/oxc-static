//! Native flat parser for JavaScript, TypeScript, JSX, and TSX.
//!
//! Forked from `oxc_parser` 0.163.0 and adapted to emit directly into the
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
mod regex_builder;
mod regions;
mod source;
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
use oxc_syntax::module_record::ModuleRecord;

pub use crate::{
    flat_builder::{BuildError, FlatBuilder, FlatCheckpoint, Mark, Node, ZERO},
    lexer::{Kind, Token},
    regex_builder::empty_regex_buffer,
    types::{Buffer, Data, RegexBuffer, Tag},
};
use crate::{
    config::{NoTokensParserConfig, ParserConfig, RuntimeParserConfig, TokensParserConfig},
    context::{Context, StatementContext},
    diagnostics::ParserDiagnostic,
    error_handler::FatalError,
    lexer::Lexer,
    module_record::ModuleRecordBuilder,
    regex_builder::RegexBuilder,
    source::ValidSource,
    state::ParserState,
};

/// Maximum length of source which can be parsed (in bytes).
/// ~4 GiB on 64-bit systems, ~2 GiB on 32-bit systems.
//
// Length is constrained by 2 factors:
// 1. `Span`'s `start` and `end` are `u32`s, which limits length to `u32::MAX` bytes.
// 2. Rust's allocator APIs limit allocations to `isize::MAX`.
//
// The limit is 256 bytes below Rust's limit so that `padded` length can still fit in a `u32`,
// and so that counts of tokens, comments and errors cannot overflow.
const PADDING_HEADROOM: usize = 256;
const MAX_LEN: usize = cfg_select! {
    target_pointer_width = "64" => u32::MAX as usize - PADDING_HEADROOM,
    _ => isize::MAX as usize - PADDING_HEADROOM,
};

static MAX_LEN_ERROR: &str = cfg_select! {
    target_pointer_width = "64" => "Source length exceeds 4 GiB limit",
    _ => "Source length exceeds 2 GiB limit",
};

/// Return value of [`Parser::parse`].
#[non_exhaustive]
pub struct FlatParserReturn<'a> {
    /// Owned flat syntax tree buffer in postorder.
    ///
    /// On fatal error, contains an empty `Program` node.
    pub buffer: Buffer,

    /// Owned flat regex AST buffer in postorder (empty when `parse_regular_expression` is false).
    pub regex: RegexBuffer,

    /// Import/export records borrowing the source and parser arena.
    pub module_record: ModuleRecord<'a>,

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

// SAFETY: Only the module record borrows the source and arena. Like upstream's
// ParserReturn, it contains no branded lexer types or references to parser state.
unsafe impl Unbranded for FlatParserReturn<'_> {
    type WithLifetime<'a> = FlatParserReturn<'a>;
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

    /// Collect static import/export entries in addition to tracking module syntax.
    pub module_record: bool,

    /// Emit preorder structural regions alongside the postorder AST.
    pub regions: bool,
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
            module_record: false,
            regions: true,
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
    pub fn parse(self) -> FlatParserReturn<'a> {
        let Self { allocator, source_text, source_type, options, config } = self;
        let config_any: &dyn Any = &config;
        let Ok(source) = ValidSource::from_str(source_text, source_type, allocator) else {
            return invalid_flat_parser_return(
                diagnostics::overlong_source(),
                source_type,
                allocator,
                options.regions,
            );
        };

        if config_any.is::<NoTokensParserConfig>() {
            #[inline(never)]
            fn parse(source: ValidSource<'_>, options: ParseOptions) -> FlatParserReturn<'_> {
                ParserImpl::parse(source, options, NoTokensParserConfig)
            }
            parse(source, options)
        } else if config_any.is::<TokensParserConfig>() {
            #[inline(never)]
            fn parse(source: ValidSource<'_>, options: ParseOptions) -> FlatParserReturn<'_> {
                ParserImpl::parse(source, options, TokensParserConfig)
            }
            parse(source, options)
        } else if let Some(&config) = config_any.downcast_ref::<RuntimeParserConfig>() {
            #[inline(never)]
            fn parse(
                source: ValidSource<'_>,
                options: ParseOptions,
                config: RuntimeParserConfig,
            ) -> FlatParserReturn<'_> {
                ParserImpl::parse(source, options, config)
            }
            parse(source, options, config)
        } else {
            ParserImpl::parse(source, options, config)
        }
    }

    /// Parse a single expression directly into a flat [`Buffer`] and [`RegexBuffer`].
    ///
    /// # Errors
    /// If the source code being parsed has syntax errors.
    pub fn parse_expression(self) -> Result<(Buffer, RegexBuffer), Diagnostics> {
        let Self { allocator, source_text, source_type, options, config } = self;
        let source = ValidSource::from_str(source_text, source_type, allocator)
            .map_err(ParserDiagnostic::into_diagnostic)?;
        let config_any: &dyn Any = &config;

        if config_any.is::<NoTokensParserConfig>() {
            #[inline(never)]
            fn parse(
                source: ValidSource<'_>,
                options: ParseOptions,
            ) -> Result<(Buffer, RegexBuffer), Diagnostics> {
                ParserImpl::parse_expression(source, options, NoTokensParserConfig)
            }
            parse(source, options)
        } else if config_any.is::<TokensParserConfig>() {
            #[inline(never)]
            fn parse(
                source: ValidSource<'_>,
                options: ParseOptions,
            ) -> Result<(Buffer, RegexBuffer), Diagnostics> {
                ParserImpl::parse_expression(source, options, TokensParserConfig)
            }
            parse(source, options)
        } else if let Some(&config) = config_any.downcast_ref::<RuntimeParserConfig>() {
            #[inline(never)]
            fn parse(
                source: ValidSource<'_>,
                options: ParseOptions,
                config: RuntimeParserConfig,
            ) -> Result<(Buffer, RegexBuffer), Diagnostics> {
                ParserImpl::parse_expression(source, options, config)
            }
            parse(source, options, config)
        } else {
            ParserImpl::parse_expression(source, options, config)
        }
    }
}

/// Parse a standalone regular expression pattern and flags directly into a flat [`RegexBuffer`].
#[cfg(feature = "regular_expression")]
pub fn parse_regex(
    allocator: &Allocator,
    pattern: &str,
    flags: Option<&str>,
) -> Result<RegexBuffer, oxc_diagnostics::OxcDiagnostic> {
    use oxc_regular_expression::{LiteralParser, Options};
    let parsed = LiteralParser::new(allocator, pattern, flags, Options::default())
        .parse()
        .map_err(Into::<oxc_diagnostics::OxcDiagnostic>::into)?;
    let mut builder = RegexBuilder::new();
    let _ = builder.push_pattern(&parsed).expect("flat regex buffer capacity exceeded");
    Ok(builder.finish())
}

/// Create the return value for a source which failed validation (see [`ValidSource`]).
#[cold]
#[inline(never)]
fn invalid_flat_parser_return<'a>(
    error: ParserDiagnostic<'_>,
    source_type: SourceType,
    allocator: &'a Allocator,
    regions: bool,
) -> FlatParserReturn<'a> {
    let source_type =
        if source_type.is_unambiguous() { source_type.with_script(true) } else { source_type };
    let mut flat = FlatBuilder::for_parser(&[], regions);
    let mark = flat.region_mark();
    let mut data = ZERO;
    data.program.source_type = flat_builder::encode_source_type(source_type);
    let _ = flat
        .close(mark, Tag::Program, Span::new(0, 0), data)
        .expect("empty program fits in flat buffer");
    let (buffer, regex) = flat.finish(&[]);
    FlatParserReturn {
        buffer,
        regex,
        module_record: ModuleRecord::new(allocator),
        errors: error.into_diagnostic().into(),
        irregular_whitespaces: Box::default(),
        panicked: true,
        is_flow_language: false,
        source_type,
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
    /// Create a new [`ParserImpl`].
    ///
    /// `brand_origin` is for the `LexerSource` in the `ParserImpl`'s [`Lexer`] (see [`brands`]).
    ///
    /// [`brands`]: oxc_data_structures::brands
    #[inline]
    #[expect(clippy::needless_pass_by_value)]
    fn new(
        source: ValidSource<'a>,
        options: ParseOptions,
        config: C,
        brand_origin: BrandOrigin<'a>,
    ) -> Self {
        let allocator = source.allocator();
        let source_text = source.source_text();
        let source_type = source.source_type();

        Self {
            allocator,
            options,
            lexer: Lexer::new(&source, config.lexer_config(), brand_origin),
            source_type,
            source_text,
            errors: vec![],
            deferred_script_errors: vec![],
            fatal_error: None,
            token: Token::default(),
            prev_token_end: 0,
            state: ParserState::new(allocator),
            ctx: Self::default_context(source_type, options),
            flat: FlatBuilder::for_parser(source_text.as_bytes(), options.regions),
            module_record_builder: ModuleRecordBuilder::new(allocator, source_type),
            is_ts: source_type.is_typescript(),
        }
    }

    /// Main entry point.
    ///
    /// Returns an empty `Program` on unrecoverable error.
    /// Recoverable errors are stored inside `errors`.
    fn parse(source: ValidSource<'a>, options: ParseOptions, config: C) -> FlatParserReturn<'a> {
        BrandOrigin::scope_within(|brand_origin, brand_scope: BrandScope<'_, 'a>| {
            let ret = ParserImpl::parse_impl(source, options, config, brand_origin);
            brand_scope.extend_lifetime::<FlatParserReturn>(ret)
        })
    }

    /// Parse `source` as a program.
    fn parse_impl(
        source: ValidSource<'a>,
        options: ParseOptions,
        config: C,
        brand_origin: BrandOrigin<'a>,
    ) -> FlatParserReturn<'a> {
        let mut parser = Self::new(source, options, config, brand_origin);

        let mut program_node = parser.parse_program();
        let mut has_fatal_error = false;

        if let Some(fatal_error) = parser.fatal_error.take() {
            has_fatal_error = true;
            parser.errors.truncate(fatal_error.errors_len);
            if !parser.lexer.errors.is_empty() && parser.cur_kind().is_eof() {
                // Noop
            } else {
                parser.error(fatal_error.error);
            }

            // Reset flat buffer to an empty Program node on fatal error.
            parser.flat = FlatBuilder::for_parser(&[], options.regions);
            let mark = parser.flat.region_mark();
            let span = Span::new(0, 0);
            let mut data = ZERO;
            data.program.source_type = flat_builder::encode_source_type(parser.source_type);
            program_node = parser
                .flat
                .close(mark, Tag::Program, span, data)
                .expect("empty program fits in flat buffer");
        }

        parser.check_unfinished_errors();

        let mut is_flow_language = false;
        let mut errors = Diagnostics::new();
        // Only check for `@flow` if the file failed to parse.
        if (!parser.lexer.errors.is_empty() || !parser.errors.is_empty())
            && let Some(error) = parser.flow_error()
        {
            is_flow_language = true;
            errors.push(error.into_diagnostic());
        }
        let (module_record, mut module_record_errors) = parser.module_record_builder.build();
        if errors.len() != 1 {
            errors.reserve(
                parser.lexer.errors.len() + parser.errors.len() + module_record_errors.len(),
            );
            errors.extend(parser.lexer.errors.drain(..).map(ParserDiagnostic::into_diagnostic));
            errors.extend(parser.errors.drain(..).map(ParserDiagnostic::into_diagnostic));
            errors.append(&mut module_record_errors);
        }
        let irregular_whitespaces =
            std::mem::take(&mut parser.lexer.trivia_builder.irregular_whitespaces)
                .into_boxed_slice();

        let mut resolved_source_type = parser.source_type;
        if resolved_source_type.is_unambiguous() {
            if module_record.has_module_syntax {
                resolved_source_type = resolved_source_type.with_module(true);
                errors.extend(
                    parser
                        .lexer
                        .deferred_module_errors
                        .drain(..)
                        .map(ParserDiagnostic::into_diagnostic),
                );
            } else {
                resolved_source_type = resolved_source_type.with_script(true);
                errors.extend(
                    parser
                        .deferred_script_errors
                        .into_iter()
                        .map(ParserDiagnostic::into_diagnostic),
                );
            }
            let mut data = parser.flat.data(program_node);
            data.program.source_type = flat_builder::encode_source_type(resolved_source_type);
            parser.flat.patch_data(program_node, data);
        }

        let (buffer, regex) = parser.flat.finish(&parser.lexer.trivia_builder.comments);

        FlatParserReturn {
            buffer,
            regex,
            module_record,
            errors,
            irregular_whitespaces,
            panicked: has_fatal_error,
            is_flow_language,
            source_type: resolved_source_type,
        }
    }

    fn parse_expression(
        source: ValidSource<'a>,
        options: ParseOptions,
        config: C,
    ) -> Result<(Buffer, RegexBuffer), Diagnostics> {
        struct ExpressionParserReturn(Result<(Buffer, RegexBuffer), Diagnostics>);

        // SAFETY: `ExpressionParserReturn` has no lifetime parameters and does
        // not contain any branded types.
        unsafe impl Unbranded for ExpressionParserReturn {
            type WithLifetime<'a> = ExpressionParserReturn;
        }

        BrandOrigin::scope_within(|brand_origin, brand_scope: BrandScope<'_, 'a>| {
            let ret = ParserImpl::parse_expression_impl(source, options, config, brand_origin);
            brand_scope.extend_lifetime::<ExpressionParserReturn>(ExpressionParserReturn(ret)).0
        })
    }

    /// Parse `source` as a single expression.
    fn parse_expression_impl(
        source: ValidSource<'a>,
        options: ParseOptions,
        config: C,
        brand_origin: BrandOrigin<'a>,
    ) -> Result<(Buffer, RegexBuffer), Diagnostics> {
        let mut parser = Self::new(source, options, config, brand_origin);

        // Initialize by moving onto the first token
        parser.token = parser.lexer.first_token_without_hashbang();
        let _expr = parser.parse_expr();
        if !parser.at(Kind::Eof) {
            parser.set_unexpected();
        }
        if let Some(FatalError { error, .. }) = parser.fatal_error.take() {
            return Err(error.into_diagnostic().into());
        }
        parser.check_unfinished_errors();
        let errors = parser
            .lexer
            .errors
            .into_iter()
            .chain(parser.errors)
            .map(ParserDiagnostic::into_diagnostic)
            .collect::<Diagnostics>();
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(parser.flat.finish(&[]))
    }

    #[expect(clippy::cast_possible_truncation)]
    fn parse_program(&mut self) -> Node {
        let mark = self.flat.region_mark();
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
}

impl<'a, C: ParserConfig> GetAllocator<'a> for ParserImpl<'a, C> {
    #[inline]
    fn allocator(&self) -> &'a Allocator {
        self.allocator
    }
}
