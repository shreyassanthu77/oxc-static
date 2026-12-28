use oxc_ast::ast::{FormalParameterKind, FunctionType};
use oxc_span::Span;

use super::FunctionKind;
use crate::{
    Context, Mark, Node, ParserConfig as Config, ParserImpl, StatementContext, Tag, ZERO,
    diagnostics, flat_builder,
    lexer::Kind,
    modifiers::{ModifierKind, ModifierKinds, Modifiers},
    types::{FormalParameterFlags, FunctionFlags},
};

impl FunctionKind {
    pub(crate) fn is_id_required(self) -> bool {
        matches!(self, Self::Declaration | Self::TSDeclaration)
    }

    pub(crate) fn is_expression(self) -> bool {
        self == Self::Expression
    }
}

/// Direct child nodes of a `Tag::Function` node, recovered in O(1) from `self.flat`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FunctionParts {
    pub id: Option<Node>,
    pub type_parameters: Option<Node>,
    pub this_param: Option<Node>,
    pub params: Node,
    pub return_type: Option<Node>,
    pub body: Option<Node>,
}

impl<'a, C: Config> ParserImpl<'a, C> {
    /// Recover the direct children of an already-emitted `Tag::Function`.
    pub(crate) fn function_parts(&self, func: Node) -> FunctionParts {
        debug_assert_eq!(self.flat.tag(func), Tag::Function);
        let first = self.flat.subtree_start(func);
        let mut cur = func.0;
        let mut id = None;
        let mut type_parameters = None;
        let mut this_param = None;
        let mut params = func;
        let mut return_type = None;
        let mut body = None;

        while cur > first {
            let child = Node(cur - 1);
            match self.flat.tag(child) {
                Tag::FunctionBody => body = Some(child),
                Tag::TsTypeAnnotation => return_type = Some(child),
                Tag::FormalParameters => params = child,
                Tag::TsThisParameter => this_param = Some(child),
                Tag::TsTypeParameterDeclaration => type_parameters = Some(child),
                Tag::BindingIdentifier => id = Some(child),
                _ => {}
            }
            cur -= self.flat.subtree_size(child);
        }

        FunctionParts { id, type_parameters, this_param, params, return_type, body }
    }

    pub(crate) fn at_function_with_async(&mut self) -> bool {
        self.at(Kind::Function)
            || self.at(Kind::Async) && {
                let token = self.lexer.peek_token();
                token.kind() == Kind::Function && !token.is_on_new_line()
            }
    }

    pub(crate) fn parse_function_body(&mut self) -> (Node, bool) {
        let mark = self.flat.mark();
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.expect(Kind::LCurly);

        if self.at(Kind::RCurly) {
            // `{}`: there are no directives or statements to parse.
            self.advance(Kind::RCurly);
            let body = self
                .flat
                .close(mark, Tag::FunctionBody, self.end_span(start), ZERO)
                .expect("flat buffer");
            return (body, false);
        }

        // Statements are never part of the binding pattern an enclosing cover list
        // may become.
        let cover_depth = std::mem::replace(&mut self.state.cover_depth, 0);
        let prev_has_return = std::mem::replace(&mut self.cur_function_has_return, false);

        // Add Return context, remove TopLevel context
        let (has_directives, has_use_strict) =
            self.context(Context::Return, Context::TopLevel | Context::Decorator, |p| {
                p.parse_directives_and_statements(StatementContext::StatementList)
            });

        let has_return = std::mem::replace(&mut self.cur_function_has_return, prev_has_return);
        self.state.cover_depth = cover_depth;

        self.expect_closing(Kind::RCurly, opening_span);
        let mut data = ZERO;
        data.function_body.has_directives = has_directives;
        data.function_body.has_use_strict = has_use_strict;
        let body =
            self.flat.close(mark, Tag::FunctionBody, self.end_span(start), data).expect("flat buffer");
        (body, has_return)
    }

    pub(crate) fn parse_formal_parameters(
        &mut self,
        func_kind: FunctionKind,
        params_kind: FormalParameterKind,
    ) -> (Option<Node>, Node) {
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.expect(Kind::LParen);
        // `this_param` is emitted BEFORE `params_mark` so it is a sibling before
        // `Tag::FormalParameters` in `Tag::Function` (matching Oxc visitor order).
        let this_param = if self.is_ts && self.at(Kind::This) {
            let param = self.parse_ts_this_parameter();
            if !self.at(Kind::RParen) {
                self.expect(Kind::Comma);
            }
            Some(param)
        } else {
            None
        };
        let params_mark = self.flat.mark();
        let (_count, rest, is_simple) = self.parse_formal_parameters_list(func_kind, opening_span);
        self.expect(Kind::RParen);

        let mut data = ZERO;
        data.formal_parameters.kind = crate::convert::formal_parameter_kind(params_kind);
        data.formal_parameters.has_rest = rest.is_some();
        data.formal_parameters.is_simple = is_simple;
        let formal_parameters = self
            .flat
            .close(params_mark, Tag::FormalParameters, self.end_span(start), data)
            .expect("flat buffer");
        if params_kind == FormalParameterKind::Signature {
            self.check_signature_parameters(formal_parameters);
        }
        (this_param, formal_parameters)
    }

    /// Like [`Self::parse_formal_parameters`], but discards any parsed `this` parameter
    /// from the flat buffer after recording its span (matching AST nodes such as
    /// `ArrowFunctionExpression`, `TSConstructorType`, and `TSConstructSignatureDeclaration`
    /// that report a diagnostic on `this` parameters without retaining them in the AST).
    pub(crate) fn parse_formal_parameters_discard_this(
        &mut self,
        func_kind: FunctionKind,
        params_kind: FormalParameterKind,
    ) -> (Option<Span>, Node) {
        let start = self.cur_start();
        let opening_span = self.cur_token().span();
        self.expect(Kind::LParen);
        let this_param_span = if self.is_ts && self.at(Kind::This) {
            let cp = self.flat.checkpoint(0);
            let param = self.parse_ts_this_parameter();
            let span = self.flat.span(param);
            self.flat.rewind(cp);
            if !self.at(Kind::RParen) {
                self.expect(Kind::Comma);
            }
            Some(span)
        } else {
            None
        };
        let params_mark = self.flat.mark();
        let (_count, rest, is_simple) = self.parse_formal_parameters_list(func_kind, opening_span);
        self.expect(Kind::RParen);

        let mut data = ZERO;
        data.formal_parameters.kind = crate::convert::formal_parameter_kind(params_kind);
        data.formal_parameters.has_rest = rest.is_some();
        data.formal_parameters.is_simple = is_simple;
        let formal_parameters = self
            .flat
            .close(params_mark, Tag::FormalParameters, self.end_span(start), data)
            .expect("flat buffer");
        if params_kind == FormalParameterKind::Signature {
            self.check_signature_parameters(formal_parameters);
        }
        (this_param_span, formal_parameters)
    }

    fn check_signature_parameters(&mut self, params: Node) {
        let first = self.flat.subtree_start(params);
        let mut cur = params.0;
        while cur > first {
            let child = Node(cur - 1);
            if self.flat.tag(child) == Tag::FormalParameter {
                let flags = unsafe { self.flat.data(child).formal_parameter.flags };
                if flags.has_initializer() && !flags.optional() {
                    self.error(diagnostics::parameter_initializer_in_signature(
                        self.flat.span(child),
                    ));
                }
            }
            cur -= self.flat.subtree_size(child);
        }
    }

    #[expect(clippy::inline_always)]
    #[inline(always)]
    fn parse_formal_parameters_list(
        &mut self,
        func_kind: FunctionKind,
        opening_span: Span,
    ) -> (usize, Option<Node>, bool) {
        self.parse_formal_parameters_list_after::<false>(
            func_kind,
            opening_span,
            true,
            None,
            |_| None,
        )
    }

    /// Parse a parameter list whose leading parameters were already parsed as something else.
    ///
    /// When `PARSED` is `true`, `parsed` yields those parameters in order until it returns `None`.
    /// `at_parameter_start` is `false` if the cursor is after a parameter (or after `rest`)
    /// instead of at the start of one, so that `,` or `)` comes next.
    #[expect(clippy::inline_always)]
    #[inline(always)]
    pub(super) fn parse_formal_parameters_list_after<const PARSED: bool>(
        &mut self,
        func_kind: FunctionKind,
        opening_span: Span,
        at_parameter_start: bool,
        mut rest: Option<Node>,
        mut parsed: impl FnMut(&mut Self) -> Option<Node>,
    ) -> (usize, Option<Node>, bool) {
        let mut first = at_parameter_start;
        let mut has_optional = false;
        let mut is_simple = rest.is_none();
        let mut count = 0usize;

        if PARSED {
            while let Some(param) = parsed(self) {
                let flags = unsafe { self.flat.data(param).formal_parameter.flags };
                has_optional |= flags.optional();
                if flags.has_initializer() {
                    is_simple = false;
                } else {
                    let mut children = self.direct_children(param).into_iter();
                    if flags.has_decorators() {
                        let _ = children.next();
                    }
                    if !children.next().is_some_and(|p| self.flat.tag(p) == Tag::BindingIdentifier) {
                        is_simple = false;
                    }
                }
                count += 1;
            }
        }

        loop {
            let kind = self.cur_kind();
            if kind == Kind::RParen
                || matches!(kind, Kind::Eof | Kind::Undetermined)
                || self.fatal_error.is_some()
            {
                break;
            }

            if first {
                first = false;
            } else {
                let comma_span = self.cur_token().span();
                if kind != Kind::Comma {
                    let error = diagnostics::expect_closing_or_separator(
                        Kind::RParen,
                        Kind::Comma,
                        kind,
                        comma_span,
                        opening_span,
                    );
                    self.set_fatal_error(error);
                    break;
                }
                self.bump_any();
                let kind = self.cur_kind();
                if kind == Kind::RParen {
                    if rest.is_some() && !self.ctx.has_ambient() {
                        self.error(diagnostics::rest_element_trailing_comma(comma_span));
                    }
                    break;
                }
            }

            if let Some(r) = rest {
                let rest_span = self.formal_parameter_rest_diagnostic_span(r);
                self.set_fatal_error(diagnostics::rest_parameter_last(rest_span));
                break;
            }

            let param_mark = self.flat.mark();
            let start = self.cur_start();
            // A parameter that starts with an identifier or a pattern has no decorators
            // or modifiers, which are all keywords or `@`.
            let (param, optional, has_init, is_binding_ident) =
                if matches!(self.cur_kind(), Kind::Ident | Kind::LCurly | Kind::LBrack) {
                    self.parse_formal_parameter_without_modifiers(param_mark, start)
                } else {
                    let decorator_count = self.parse_decorators();
                    let dec_list = self
                        .flat
                        .close_list(param_mark, Tag::DecoratorList, ZERO)
                        .expect("flat buffer");

                    if self.at(Kind::Dot3) {
                        let _rest_element = self.parse_rest_element_for_formal_parameter();
                        let type_annotation =
                            if self.is_ts { self.parse_ts_type_annotation() } else { None };

                        let are_decorators_allowed = matches!(
                            func_kind,
                            FunctionKind::ClassMethod | FunctionKind::Constructor
                        ) && self.is_ts;
                        if !are_decorators_allowed
                            && decorator_count > 0
                            && let Some(list) = dec_list
                        {
                            self.report_decorator_list(
                                list,
                                diagnostics::decorators_are_not_valid_here,
                            );
                        }

                        let mut data = ZERO;
                        data.formal_parameter_rest.has_type_annotation = type_annotation.is_some();
                        data.formal_parameter_rest.has_decorators = dec_list.is_some();
                        let rest_node = self
                            .flat
                            .close(param_mark, Tag::FormalParameterRest, self.end_span(start), data)
                            .expect("flat buffer");
                        rest = Some(rest_node);
                        is_simple = false;
                        continue;
                    }
                    self.parse_formal_parameter_with_decorators(
                        func_kind,
                        param_mark,
                        start,
                        dec_list,
                    )
                };
            if !is_binding_ident || has_init {
                is_simple = false;
            }
            if optional {
                has_optional = true;
            } else if has_optional && !has_init {
                self.error(diagnostics::required_parameter_after_optional_parameter(
                    self.flat.span(param),
                ));
            }
            count += 1;
        }

        (count, rest, is_simple)
    }

    fn formal_parameter_rest_diagnostic_span(&self, r: Node) -> Span {
        debug_assert_eq!(self.flat.tag(r), Tag::FormalParameterRest);
        let has_ta = unsafe { self.flat.data(r).formal_parameter_rest.has_type_annotation };
        if has_ta {
            let ta = Node(r.0 - 1);
            let rest_elem = Node(r.0 - 1 - self.flat.subtree_size(ta));
            self.flat.span(rest_elem).merge(self.flat.span(ta))
        } else {
            let rest_elem = Node(r.0 - 1);
            self.flat.span(rest_elem)
        }
    }

    /// Parse a parameter that has no decorators or modifiers: `a`, `a: T = b`, `{ a }?: T`.
    fn parse_formal_parameter_without_modifiers(
        &mut self,
        mark: Mark,
        start: u32,
    ) -> (Node, bool, bool, bool) {
        let pattern = self.parse_binding_pattern();
        let is_binding_ident = self.flat.tag(pattern) == Tag::BindingIdentifier;
        if matches!(self.cur_kind(), Kind::Comma | Kind::RParen) {
            let node = self
                .flat
                .close(mark, Tag::FormalParameter, self.end_span(start), ZERO)
                .expect("flat buffer");
            return (node, false, false, is_binding_ident);
        }

        let optional = self.is_ts && self.eat(Kind::Question);
        let type_annotation = self.parse_ts_type_annotation();
        let has_init = if self.eat(Kind::Eq) {
            let _init =
                self.context_add(Context::In, ParserImpl::parse_assignment_expression_or_higher);
            if optional {
                self.error(diagnostics::a_parameter_cannot_have_question_mark_and_initializer(
                    self.flat.span(pattern),
                ));
            }
            true
        } else {
            false
        };
        let mut data = ZERO;
        data.formal_parameter.flags = FormalParameterFlags::new()
            .with_optional(optional)
            .with_has_type_annotation(type_annotation.is_some())
            .with_has_initializer(has_init);
        let node = self
            .flat
            .close(mark, Tag::FormalParameter, self.end_span(start), data)
            .expect("flat buffer");
        (node, optional, has_init, is_binding_ident)
    }

    fn parse_formal_parameter_with_decorators(
        &mut self,
        func_kind: FunctionKind,
        mark: Mark,
        start: u32,
        dec_list: Option<Node>,
    ) -> (Node, bool, bool, bool) {
        let modifiers = self.parse_modifiers(false, false);
        if self.is_ts {
            let allowed_modifiers = if func_kind == FunctionKind::Constructor {
                ModifierKinds::new([
                    ModifierKind::Public,
                    ModifierKind::Private,
                    ModifierKind::Protected,
                    ModifierKind::Override,
                    ModifierKind::Readonly,
                ])
            } else {
                ModifierKinds::none()
            };
            self.verify_modifiers(
                &modifiers,
                allowed_modifiers,
                true,
                diagnostics::cannot_appear_on_a_parameter,
            );
        } else {
            self.verify_modifiers(
                &modifiers,
                ModifierKinds::none(),
                true,
                diagnostics::parameter_modifiers_in_ts,
            );
        }
        let is_constructor_ident =
            self.cur_kind().is_binding_identifier() && self.cur_string() == "constructor";
        let pattern = self.parse_binding_pattern();
        let is_binding_ident = self.flat.tag(pattern) == Tag::BindingIdentifier;

        let optional = self.is_ts && self.eat(Kind::Question);
        let type_annotation = self.parse_ts_type_annotation();

        // Now parse the initializer if present
        let has_init = if self.eat(Kind::Eq) {
            let _init =
                self.context_add(Context::In, ParserImpl::parse_assignment_expression_or_higher);
            if optional {
                self.error(diagnostics::a_parameter_cannot_have_question_mark_and_initializer(
                    self.flat.span(pattern),
                ));
            }
            true
        } else {
            false
        };

        let is_parameter_property = modifiers.contains_accessibility()
            || modifiers.contains_readonly()
            || modifiers.contains_override();
        if is_parameter_property {
            if is_binding_ident {
                if func_kind == FunctionKind::Constructor && is_constructor_ident {
                    self.error(diagnostics::constructor_cannot_be_parameter_property_name(
                        self.flat.span(pattern),
                    ));
                }
            } else {
                self.error(diagnostics::parameter_property_cannot_be_binding_pattern(Span::new(
                    start,
                    self.prev_token_end,
                )));
            }
        }

        let are_decorators_allowed =
            matches!(func_kind, FunctionKind::ClassMethod | FunctionKind::Constructor)
                && self.is_ts;
        if !are_decorators_allowed
            && let Some(list) = dec_list
        {
            self.report_decorator_list(list, diagnostics::decorators_are_not_valid_here);
        }

        let mut data = ZERO;
        data.formal_parameter.accessibility =
            flat_builder::encode_accessibility(modifiers.accessibility());
        data.formal_parameter.flags = FormalParameterFlags::new()
            .with_readonly(modifiers.contains_readonly())
            .with_optional(optional)
            .with_is_override(modifiers.contains_override())
            .with_has_decorators(dec_list.is_some())
            .with_has_type_annotation(type_annotation.is_some())
            .with_has_initializer(has_init);
        let node = self
            .flat
            .close(mark, Tag::FormalParameter, self.end_span(start), data)
            .expect("flat buffer");
        (node, optional, has_init, is_binding_ident)
    }

    pub(crate) fn parse_function(
        &mut self,
        start: u32,
        id: Option<Node>,
        r#async: bool,
        generator: Option<u32>,
        func_kind: FunctionKind,
        param_kind: FormalParameterKind,
        modifiers: &Modifiers,
    ) -> Node {
        let mark = id.map_or_else(|| self.flat.mark(), |id| Mark(self.flat.subtree_start(id)));
        let ctx = self.ctx;
        // `new.target` is allowed in a function's parameters and body (but not arrow
        // functions, which are parsed via `parse_function_body` directly). Neither is at
        // the top level, so `await` in them is not top-level `await`.
        self.ctx = self
            .ctx
            .and_in(true)
            .and_await(r#async)
            .and_yield(generator.is_some())
            .and_new_target(true)
            .and_top_level(false);
        let _type_parameters = self.parse_ts_type_parameters();
        let (_this_param, params) = self.parse_formal_parameters(func_kind, param_kind);
        let _return_type = if self.is_ts { self.parse_ts_return_type_annotation() } else { None };
        let (body, has_return) = if self.at(Kind::LCurly) || func_kind == FunctionKind::Expression {
            let (b, hr) = self.parse_function_body();
            (Some(b), hr)
        } else {
            (None, false)
        };
        self.ctx = ctx;
        if (!self.is_ts || matches!(func_kind, FunctionKind::ObjectMethod)) && body.is_none() {
            let span = self.end_span(start);
            self.set_fatal_error(diagnostics::expect_function_body(span));
            return self.flat.close(mark, Tag::Function, span, ZERO).expect("flat buffer");
        }
        if body.is_none() {
            self.check_signature_parameters(params);
            // Only class members allow parameter decorators, and only on implementations.
            if matches!(func_kind, FunctionKind::ClassMethod | FunctionKind::Constructor) {
                for param in self.direct_children(params) {
                    let has_decorators = match self.flat.tag(param) {
                        Tag::FormalParameter => {
                            unsafe { self.flat.data(param).formal_parameter.flags.has_decorators() }
                        }
                        Tag::FormalParameterRest => {
                            unsafe { self.flat.data(param).formal_parameter_rest.has_decorators }
                        }
                        _ => false,
                    };
                    if has_decorators
                        && let Some(list) = self
                            .direct_children(param)
                            .into_iter()
                            .find(|&child| self.flat.tag(child) == Tag::DecoratorList)
                    {
                        let first = self.flat.subtree_start(list);
                        let mut cur = list.0;
                        let mut spans = Vec::new();
                        while cur > first {
                            let child = Node(cur - 1);
                            spans.push(self.flat.span(child));
                            cur -= self.flat.subtree_size(child);
                        }
                        for span in spans.into_iter().rev() {
                            self.error(diagnostics::decorators_are_not_valid_here(span));
                        }
                    }
                }
            }
        }
        let function_type = match func_kind {
            FunctionKind::Declaration | FunctionKind::DefaultExport => {
                if body.is_none() {
                    FunctionType::TSDeclareFunction
                } else {
                    FunctionType::FunctionDeclaration
                }
            }
            FunctionKind::Expression
            | FunctionKind::ClassMethod
            | FunctionKind::Constructor
            | FunctionKind::ObjectMethod => {
                if body.is_none() {
                    FunctionType::TSEmptyBodyFunctionExpression
                } else {
                    FunctionType::FunctionExpression
                }
            }
            FunctionKind::TSDeclaration => FunctionType::TSDeclareFunction,
        };

        if FunctionType::TSDeclareFunction == function_type
            || FunctionType::TSEmptyBodyFunctionExpression == function_type
        {
            self.asi();
        }

        // A function declaration's implementation (body) cannot be declared in an ambient context,
        // whether the ambient context comes from the function's own `declare` modifier or is
        // inherited from an enclosing `declare module`/`declare namespace` or a `.d.ts` file
        // (TS1183). Class methods are checked separately in `check_method_definition`, so they are
        // excluded here to avoid a duplicate diagnostic.
        if ctx.has_ambient()
            && matches!(
                func_kind,
                FunctionKind::Declaration
                    | FunctionKind::DefaultExport
                    | FunctionKind::TSDeclaration
            )
            && let Some(body) = body
        {
            self.error(diagnostics::implementation_in_ambient(Span::empty(self.flat.start(body))));
        }

        if let Some(generator) = generator {
            if ctx.has_ambient() {
                self.error(diagnostics::generator_in_ambient_context(self.end_span(generator)));
            } else if body.is_none() {
                self.error(diagnostics::overload_signature_generator(
                    self.end_span(start.min(generator)),
                ));
            }
        }
        self.verify_modifiers(
            modifiers,
            ModifierKinds::new([ModifierKind::Declare, ModifierKind::Async]),
            true,
            diagnostics::modifier_cannot_be_used_here,
        );

        let mut data = ZERO;
        data.function.kind = crate::convert::function_type(function_type);
        data.function.flags = FunctionFlags::new()
            .with_is_async(r#async)
            .with_generator(generator.is_some())
            .with_declare(modifiers.contains_declare())
            .with_has_body(body.is_some())
            .with_has_return(has_return);
        self.flat.close(mark, Tag::Function, self.end_span(start), data).expect("flat buffer")
    }

    /// [Function Declaration](https://tc39.es/ecma262/#prod-FunctionDeclaration)
    pub(crate) fn parse_function_declaration(
        &mut self,
        start: u32,
        r#async: bool,
        stmt_ctx: StatementContext,
    ) -> Node {
        let func_kind = FunctionKind::Declaration;
        let decl = self.parse_function_impl(start, r#async, func_kind);
        if stmt_ctx.is_single_statement() {
            let flags = unsafe { self.flat.data(decl).function.flags };
            let params_end = self.flat.end(self.function_parts(decl).params);
            let decl_start = self.flat.start(decl);
            if flags.is_async() {
                self.error(diagnostics::async_function_declaration(Span::new(
                    decl_start, params_end,
                )));
            } else if flags.generator() {
                self.error(diagnostics::generator_function_declaration(Span::new(
                    decl_start, params_end,
                )));
            }
        }
        decl
    }

    /// Parse function implementation in Javascript, cursor
    /// at `function` or `async function`
    pub(crate) fn parse_function_impl(
        &mut self,
        start: u32,
        r#async: bool,
        func_kind: FunctionKind,
    ) -> Node {
        self.expect(Kind::Function);
        let generator = self.eat(Kind::Star).then_some(self.prev_token_end - 1);
        let id = self.parse_function_id(func_kind, r#async, generator.is_some());
        self.parse_function(
            start,
            id,
            r#async,
            generator,
            func_kind,
            FormalParameterKind::FormalParameter,
            &Modifiers::empty(),
        )
    }

    /// Parse function implementation in Typescript, cursor
    /// at `function`
    pub(crate) fn parse_ts_function_impl(
        &mut self,
        start: u32,
        func_kind: FunctionKind,
        modifiers: &Modifiers,
    ) -> Node {
        let r#async = modifiers.contains(ModifierKind::Async);
        self.expect(Kind::Function);
        let generator = self.eat(Kind::Star).then_some(self.prev_token_end - 1);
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

    /// [Function Expression](https://tc39.es/ecma262/#prod-FunctionExpression)
    pub(crate) fn parse_function_expression(&mut self, start: u32, r#async: bool) -> Node {
        self.parse_function_impl(start, r#async, FunctionKind::Expression)
    }

    /// Section 15.4 Method Definitions
    /// `ClassElementName` ( `UniqueFormalParameters` ) { `FunctionBody` }
    /// * `GeneratorMethod`
    ///   * `ClassElementName`
    /// * `AsyncMethod`
    ///   async `ClassElementName`
    /// * `AsyncGeneratorMethod`
    ///   async * `ClassElementName`
    pub(crate) fn parse_method(
        &mut self,
        r#async: bool,
        generator: Option<u32>,
        func_kind: FunctionKind,
    ) -> Node {
        let start = self.cur_start();
        self.parse_function(
            start,
            None,
            r#async,
            generator,
            func_kind,
            FormalParameterKind::UniqueFormalParameters,
            &Modifiers::empty(),
        )
    }

    /// Section 15.5 Yield Expression
    /// yield
    /// yield [no `LineTerminator` here] `AssignmentExpression`
    /// yield [no `LineTerminator` here] * `AssignmentExpression`
    pub(crate) fn parse_yield_expression(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.bump_any(); // advance `yield`

        let has_yield = self.ctx.has_yield();
        if !has_yield {
            self.error(diagnostics::yield_expression(Span::sized(start, 5)));
        }

        let mut delegate = false;

        if !self.cur_token().is_on_new_line() {
            delegate = self.eat(Kind::Star);
            let not_assignment_expr = matches!(
                self.cur_kind(),
                Kind::Semicolon
                    | Kind::Eof
                    | Kind::RCurly
                    | Kind::RParen
                    | Kind::RBrack
                    | Kind::Colon
                    | Kind::Comma
            ) || (self.at(Kind::In) && !self.ctx.has_in());
            if !not_assignment_expr || delegate {
                self.ctx = self.ctx.and_yield(true);
                let _argument = self.parse_assignment_expression_or_higher();
                self.ctx = self.ctx.and_yield(has_yield);
            }
        }

        let mut data = ZERO;
        data.yield_expression.delegate = delegate;
        self.flat.close(mark, Tag::YieldExpression, self.end_span(start), data).expect("flat buffer")
    }

    // id: None - for AnonymousDefaultExportedFunctionDeclaration
    pub(crate) fn parse_function_id(
        &mut self,
        func_kind: FunctionKind,
        r#async: bool,
        generator: bool,
    ) -> Option<Node> {
        let kind = self.cur_kind();
        if kind == Kind::Ident {
            return Some(self.parse_plain_binding_identifier());
        }
        if kind.is_binding_identifier() {
            let mut ctx = self.ctx;
            if func_kind.is_expression() {
                ctx = ctx.and_await(r#async).and_yield(generator);
            }
            self.check_identifier(kind, ctx);

            Some(self.parse_identifier_leaf(Tag::BindingIdentifier))
        } else {
            if func_kind.is_id_required() {
                if kind == Kind::LParen || (kind == Kind::LAngle && self.is_ts) {
                    self.error(diagnostics::expect_function_name(self.cur_token().span()));
                } else if kind.is_reserved_keyword() {
                    self.expect_without_advance(Kind::Ident);
                }
            }

            None
        }
    }
}
