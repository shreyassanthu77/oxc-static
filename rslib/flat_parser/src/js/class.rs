use oxc_allocator::GetAllocator;
use oxc_ast::ast::{
    AccessorPropertyType, ClassType, MethodDefinitionKind, MethodDefinitionType,
    PropertyDefinitionType,
};
use oxc_span::Span;

use super::FunctionKind;
use crate::{
    Context, Mark, Node, ParserConfig as Config, ParserImpl, StatementContext, Tag, ZERO,
    diagnostics, flat_builder,
    lexer::Kind,
    modifiers::{ModifierKind, ModifierKinds, Modifiers},
    types::{AccessorFlags, ClassFlags, MethodFlags, PropertyFlags},
};

#[derive(Debug, Clone, Copy)]
struct ClassElementKey<'a> {
    node: Node,
    computed: bool,
    static_name: Option<(&'a str, Span)>,
}

/// Section 15.7 Class Definitions
impl<'a, C: Config> ParserImpl<'a, C> {
    // `start` points at the start of all decorators and `class` keyword.
    pub(crate) fn parse_class_statement(
        &mut self,
        start: u32,
        stmt_ctx: StatementContext,
        modifiers: &Modifiers,
        decorators_mark: Mark,
    ) -> Node {
        let decl = self.parse_class_declaration(start, modifiers, decorators_mark);
        // A class declaration is never allowed as the body of `if`/`for`/`while`/`with`/a label.
        // Recovering would leave a class in a position that later passes (e.g. class lowering,
        // which inserts statements next to the class) cannot handle, so this is a fatal error.
        if stmt_ctx.is_single_statement() {
            // `ClassBody` is always the last child of `Tag::Class`.
            let body = Node(decl.0 - 1);
            self.set_fatal_error(diagnostics::class_declaration(Span::new(
                self.flat.start(decl),
                self.flat.start(body),
            )));
        }
        decl
    }

    /// Section 15.7 Class Definitions
    pub(crate) fn parse_class_declaration(
        &mut self,
        start: u32,
        modifiers: &Modifiers,
        decorators_mark: Mark,
    ) -> Node {
        self.parse_class(start, ClassType::ClassDeclaration, modifiers, decorators_mark)
    }

    /// Section [Class Definitions](https://tc39.es/ecma262/#prod-ClassExpression)
    /// `ClassExpression`[Yield, Await] :
    ///     class `BindingIdentifier`[?Yield, ?Await]opt `ClassTail`[?Yield, ?Await]
    pub(crate) fn parse_class_expression(
        &mut self,
        start: u32,
        modifiers: &Modifiers,
        decorators_mark: Mark,
    ) -> Node {
        self.parse_class(start, ClassType::ClassExpression, modifiers, decorators_mark)
    }

    fn parse_class(
        &mut self,
        start: u32,
        r#type: ClassType,
        modifiers: &Modifiers,
        decorators_mark: Mark,
    ) -> Node {
        let dec_list = self
            .flat
            .close_list(decorators_mark, Tag::DecoratorList, ZERO)
            .expect("flat buffer");
        self.expect(Kind::Class);

        // Move span start to decorator position if this is a class expression.
        let mut start = start;
        if r#type == ClassType::ClassExpression
            && let Some(list) = dec_list
        {
            start = self.flat.start(list);
        }

        let cur_kind = self.cur_kind();
        let id = if cur_kind == Kind::Ident {
            Some(self.parse_plain_binding_identifier())
        } else if cur_kind.is_binding_identifier()
            && !(cur_kind == Kind::Implements
                && self.lexer.peek_token().kind().is_identifier_or_keyword())
        {
            let id = self.parse_known_binding_identifier();
            // A class name may not be a reserved type name, but only in TypeScript
            // (`class string {}` is valid JavaScript).
            if self.is_ts {
                self.check_reserved_type_name(cur_kind, self.flat.span(id), "Class");
            }
            Some(id)
        } else {
            None
        };
        let type_parameters =
            if self.is_ts { self.parse_ts_type_parameters_with_variance() } else { None };
        let (extends_count, has_implements) =
            self.parse_heritage_clause(Self::parse_class_extends_clause);
        let _body = self.parse_class_body();

        let allowed = if self.is_ts {
            ModifierKinds::new([ModifierKind::Declare, ModifierKind::Abstract])
        } else {
            ModifierKinds::none()
        };
        self.verify_modifiers(modifiers, allowed, true, |modifier, allowed| match modifier.kind {
            ModifierKind::Declare | ModifierKind::Abstract => {
                diagnostics::modifier_in_ts(modifier.kind, modifier.span())
            }
            _ => diagnostics::modifier_cannot_be_used_here(modifier, allowed),
        });

        let mut data = ZERO;
        data.class.kind = crate::convert::class_type(r#type);
        data.class.flags = ClassFlags::new()
            .with_declare(modifiers.contains_declare())
            .with_is_abstract(modifiers.contains_abstract())
            .with_has_decorators(dec_list.is_some())
            .with_has_id(id.is_some())
            .with_has_type_parameters(type_parameters.is_some())
            .with_has_super(extends_count > 0)
            .with_has_implements(has_implements);
        self.flat.close(decorators_mark, Tag::Class, self.end_span(start), data).expect("flat buffer")
    }

    pub(crate) fn parse_heritage_clause<F>(
        &mut self,
        mut parse_extends_clause: F,
    ) -> (usize, bool)
    where
        F: FnMut(&mut Self) -> usize,
    {
        let mut extends_count: Option<usize> = None;
        let mut implements_kw_span: Option<Span> = None;
        let mut has_implements = false;

        loop {
            match self.cur_kind() {
                Kind::Extends => {
                    let duplicate_extends = extends_count.is_some();
                    let comment_cp = duplicate_extends.then(|| self.comment_checkpoint());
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
                        let flat_cp = self.flat.checkpoint(0);
                        let _ = parse_extends_clause(self);
                        self.discard_comments(comment_cp.unwrap());
                        self.flat.rewind(flat_cp);
                    } else {
                        extends_count = Some(parse_extends_clause(self));
                    }
                }
                Kind::Implements => {
                    let impl_mark = self.flat.mark();
                    while self.at(Kind::Implements) {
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
                        let _ = self.parse_ts_implements_clause();
                        if implements_kw_span.is_none() {
                            implements_kw_span = Some(kw_span);
                        }
                    }
                    if self
                        .flat
                        .close_list(impl_mark, Tag::ImplementsList, ZERO)
                        .expect("flat buffer")
                        .is_some()
                    {
                        has_implements = true;
                    }
                }
                _ => break,
            }
        }

        (extends_count.unwrap_or(0), has_implements)
    }

    /// `ClassHeritage`
    /// extends `LeftHandSideExpression`[?Yield, ?Await]
    fn parse_class_extends_clause(&mut self) -> usize {
        self.bump_any(); // bump `extends`

        let mut emitted = 0usize;
        loop {
            let start = self.cur_start();
            let heritage_mark = self.flat.mark();
            let flat_cp = if emitted > 0 { Some(self.flat.checkpoint(0)) } else { None };
            let comment_cp = (emitted > 0).then(|| self.comment_checkpoint());

            let extend = self.parse_lhs_expression_or_higher();
            if self.fatal_error.is_some() {
                if let Some(cp) = flat_cp {
                    if let Some(ccp) = comment_cp {
                        self.discard_comments(ccp);
                    }
                    self.flat.rewind(cp);
                }
                break;
            }

            if emitted == 0 {
                if self.flat.tag(extend) == Tag::TsInstantiationExpression
                    && self.flat.start(extend) == start
                {
                    // Unwrap unparenthesized `Foo<T>` into `ClassHeritage` in-place:
                    // both are interior `ZERO`-data tags with children `[expr, type_args]`.
                    self.flat.patch_tag(extend, Tag::ClassHeritage);
                } else {
                    let type_argument = self.try_parse_type_arguments();
                    let span = type_argument.map_or_else(
                        || self.flat.span(extend),
                        |ta| self.flat.span(extend).merge(self.flat.span(ta)),
                    );
                    self.flat
                        .close(heritage_mark, Tag::ClassHeritage, span, ZERO)
                        .expect("flat buffer");
                }
                emitted = 1;
            } else {
                let type_argument = if self.flat.tag(extend) == Tag::TsInstantiationExpression
                    && self.flat.start(extend) == start
                {
                    None
                } else {
                    self.try_parse_type_arguments()
                };
                let span = type_argument.map_or_else(
                    || self.flat.span(extend),
                    |ta| self.flat.span(extend).merge(self.flat.span(ta)),
                );
                if let Some(cp) = flat_cp {
                    if let Some(ccp) = comment_cp {
                        self.discard_comments(ccp);
                    }
                    self.flat.rewind(cp);
                }
                self.error(diagnostics::classes_can_only_extend_single_class(span));
            }

            if !self.eat(Kind::Comma) {
                break;
            }
        }

        emitted
    }

    fn parse_class_body(&mut self) -> Node {
        let mark = self.flat.mark();
        let start = self.cur_start();
        self.context_remove(Context::Decorator, |p| {
            p.parse_normal_list_breakable(Kind::LCurly, Kind::RCurly, |p| {
                // Skip empty class element `;`
                if p.eat(Kind::Semicolon) {
                    while p.eat(Kind::Semicolon) {}
                    // Recheck the list guard after skipping empty elements so a
                    // lexer error stays in the lexer diagnostic stream.
                    if p.at(Kind::RCurly) || p.has_fatal_error() {
                        return false;
                    }
                }
                p.parse_class_element();
                true
            });
        });
        self.flat.close(mark, Tag::ClassBody, self.end_span(start), ZERO).expect("flat buffer")
    }

    fn parse_class_element(&mut self) -> Node {
        fn verify_class_element_modifiers<C: Config>(
            parser: &mut ParserImpl<'_, C>,
            modifiers: &Modifiers,
        ) {
            parser.verify_modifiers(
                modifiers,
                ModifierKinds::all_except([ModifierKind::Export, ModifierKind::Default]),
                false,
                diagnostics::cannot_appear_on_class_elements,
            );
            if !parser.is_ts {
                parser.verify_modifiers(
                    modifiers,
                    ModifierKinds::new([
                        ModifierKind::Export,
                        ModifierKind::Default,
                        ModifierKind::Static,
                        ModifierKind::Async,
                        ModifierKind::Accessor,
                    ]),
                    false,
                    |modifier, _| diagnostics::modifier_in_ts(modifier.kind, modifier.span()),
                );
            }
        }

        let elem_mark = self.flat.mark();
        let decorators_flat_cp = self.flat.checkpoint(0);
        let start = self.cur_start();

        let _decorator_count = self.parse_decorators();
        let dec_list = self
            .flat
            .close_list(elem_mark, Tag::DecoratorList, ZERO)
            .expect("flat buffer");
        let modifiers = self.parse_modifiers(
            /* permit_const_as_modifier */ true,
            /* stop_on_start_of_class_static_block */ true,
        );

        // static { block }
        if self.at(Kind::Static) && self.lexer.peek_token().kind() == Kind::LCurly {
            if let Some(list) = dec_list {
                self.report_decorator_list(list, diagnostics::decorators_are_not_valid_here);
                self.flat.rewind(decorators_flat_cp);
            }
            self.verify_modifiers(
                &modifiers,
                ModifierKinds::none(),
                false,
                diagnostics::modifiers_cannot_appear_here,
            );
            return self.parse_class_static_block(start);
        }

        let r#abstract = modifiers.contains(ModifierKind::Abstract);

        let r#type = if r#abstract {
            MethodDefinitionType::TSAbstractMethodDefinition
        } else {
            MethodDefinitionType::MethodDefinition
        };

        // In JavaScript, a `get` or `set` after `accessor` is the field name, and ASI can end the
        // field at a following line break. A name on the same line makes the element invalid, so
        // keep the getter or setter there for its clearer error. tsc keeps it across a line break.
        let get_or_set_is_accessor_name = modifiers.contains(ModifierKind::Accessor)
            && !self.is_ts
            && matches!(self.cur_kind(), Kind::Get | Kind::Set)
            && self.lexer.peek_token().is_on_new_line();

        let elem = if !get_or_set_is_accessor_name && self.parse_contextual_modifier(Kind::Get) {
            verify_class_element_modifiers(self, &modifiers);
            self.parse_accessor_declaration(
                elem_mark,
                start,
                r#type,
                MethodDefinitionKind::Get,
                &modifiers,
            )
        } else if !get_or_set_is_accessor_name && self.parse_contextual_modifier(Kind::Set) {
            verify_class_element_modifiers(self, &modifiers);
            self.parse_accessor_declaration(
                elem_mark,
                start,
                r#type,
                MethodDefinitionKind::Set,
                &modifiers,
            )
        } else if matches!(self.cur_kind(), Kind::Constructor | Kind::Str)
            && !modifiers.contains(ModifierKind::Static)
            && let Some(name) = self.parse_constructor_name()
        {
            verify_class_element_modifiers(self, &modifiers);
            self.parse_constructor_declaration(elem_mark, start, r#type, name, &modifiers)
        } else if self.is_ts && self.is_index_signature() {
            // Index signatures exist only in TypeScript. As in tsc, `[async x` starts one there,
            // so an `async x => x` computed key is an error in TypeScript.
            if let Some(list) = dec_list {
                self.report_decorator_list(list, diagnostics::decorators_are_not_valid_here);
                self.flat.rewind(decorators_flat_cp);
            }

            // No modifiers except `static` and `readonly` are valid here
            self.verify_modifiers(
                &modifiers,
                ModifierKinds::new([ModifierKind::Readonly, ModifierKind::Static]),
                true,
                diagnostics::cannot_appear_on_an_index_signature,
            );

            return self.parse_index_signature_declaration(start, &modifiers);
        } else {
            verify_class_element_modifiers(self, &modifiers);
            let kind = self.cur_kind();
            if kind.is_identifier_or_keyword() || kind == Kind::Star || kind == Kind::LBrack {
                let is_ambient = modifiers.contains(ModifierKind::Declare);
                if is_ambient {
                    self.context_add(Context::Ambient, |p| {
                        p.parse_property_or_method_declaration(elem_mark, start, r#type, &modifiers)
                    })
                } else {
                    self.parse_property_or_method_declaration(elem_mark, start, r#type, &modifiers)
                }
            } else {
                return self.unexpected_node();
            }
        };

        if let Some(list) = dec_list {
            match self.flat.tag(elem) {
                Tag::MethodDefinition => {
                    let mut data = self.flat.data(elem);
                    // SAFETY: `elem` has tag `Tag::MethodDefinition`.
                    unsafe { data.method_definition.flags.set_has_decorators(true) };
                    self.flat.patch_data(elem, data);
                    let method_kind = unsafe { data.method_definition.kind };
                    let value = Node(elem.0 - 1);
                    if method_kind == crate::types::MethodDefinitionKind::Constructor {
                        self.report_decorator_list(
                            list,
                            diagnostics::decorators_are_not_valid_here,
                        );
                    } else if self.flat.tag(value) == Tag::Function
                        && self.function_parts(value).body.is_none()
                    {
                        self.report_decorator_list(list, diagnostics::decorator_on_overload);
                    }
                }
                Tag::PropertyDefinition => {
                    let mut data = self.flat.data(elem);
                    // SAFETY: `elem` has tag `Tag::PropertyDefinition`.
                    unsafe { data.property_definition.flags.set_has_decorators(true) };
                    self.flat.patch_data(elem, data);
                }
                Tag::AccessorProperty => {
                    let mut data = self.flat.data(elem);
                    // SAFETY: `elem` has tag `Tag::AccessorProperty`.
                    unsafe { data.accessor_property.flags.set_has_decorators(true) };
                    self.flat.patch_data(elem, data);
                }
                _ => {}
            }
        }

        elem
    }

    fn parse_class_element_name(&mut self, modifiers: &Modifiers) -> ClassElementKey<'a> {
        self.verify_modifiers(
            modifiers,
            ModifierKinds::all_except([ModifierKind::Const, ModifierKind::In, ModifierKind::Out]),
            false,
            |modifier, _| {
                match modifier.kind {
                    ModifierKind::Const => diagnostics::const_class_member(modifier.span()),
                    ModifierKind::In | ModifierKind::Out => {
                        diagnostics::can_only_appear_on_a_type_parameter_of_a_class_interface_or_type_alias(modifier.kind, modifier.span())
                    }
                    _ => unreachable!(),
                }
            },
        );

        match self.cur_kind() {
            Kind::PrivateIdentifier => {
                let is_constructor = self.cur_string() == "constructor";
                let private_ident = self.parse_private_identifier();
                // `private #foo`, etc. is illegal
                if self.is_ts {
                    self.verify_modifiers(
                        modifiers,
                        ModifierKinds::all_except([
                            ModifierKind::Public,
                            ModifierKind::Private,
                            ModifierKind::Protected,
                        ]),
                        false,
                        diagnostics::accessibility_modifier_on_private_property,
                    );
                }
                if is_constructor {
                    self.error(diagnostics::private_name_constructor(
                        self.flat.span(private_ident),
                    ));
                }
                ClassElementKey { node: private_ident, computed: false, static_name: None }
            }
            kind => {
                let static_name = if kind == Kind::Str {
                    let span = self.cur_token().span();
                    self.cur_js_string().as_str().map(|s| (s, span))
                } else if kind.is_identifier_name() {
                    let span = self.cur_token().span();
                    Some((self.cur_string(), span))
                } else {
                    None
                };
                let (node, computed) = self.parse_property_name();
                ClassElementKey {
                    node,
                    computed,
                    static_name: if computed { None } else { static_name },
                }
            }
        }
    }

    /// `ClassStaticBlockStatementList` :
    ///    `StatementList`[~Yield, +Await, ~Return]
    fn parse_class_static_block(&mut self, start: u32) -> Node {
        let mark = self.flat.mark();
        self.bump_any(); // bump `static`
        self.context(
            Context::In | Context::Await | Context::NewTarget,
            Context::Yield | Context::Return,
            |p| {
                p.parse_normal_list(Kind::LCurly, Kind::RCurly, |p| {
                    p.parse_statement_list_item(StatementContext::StatementList);
                });
            },
        );
        self.flat.close(mark, Tag::StaticBlock, self.end_span(start), ZERO).expect("flat buffer")
    }

    /// <https://github.com/tc39/proposal-decorators>
    fn parse_class_accessor_property(
        &mut self,
        elem_mark: Mark,
        start: u32,
        key: ClassElementKey<'a>,
        definite: Option<u32>,
        modifiers: &Modifiers,
    ) -> Node {
        let type_annotation = if self.is_ts { self.parse_ts_type_annotation() } else { None };
        let value = self.eat(Kind::Eq).then(|| {
            self.context(
                Context::In | Context::NewTarget,
                Context::Yield | Context::Await | Context::TopLevel,
                Self::parse_assignment_expression_or_higher,
            )
        });
        self.asi();
        let r#type = if modifiers.contains(ModifierKind::Abstract) {
            AccessorPropertyType::TSAbstractAccessorProperty
        } else {
            AccessorPropertyType::AccessorProperty
        };
        self.verify_modifiers(
            modifiers,
            ModifierKinds::new([
                ModifierKind::Public,
                ModifierKind::Private,
                ModifierKind::Protected,
                ModifierKind::Accessor,
                ModifierKind::Static,
                ModifierKind::Abstract,
                ModifierKind::Override,
                // `default` is already rejected on every class element.
                ModifierKind::Default,
            ]),
            true,
            |modifier, allowed| {
                diagnostics::accessor_modifier(
                    modifier,
                    allowed.map(|allowed| allowed.without(ModifierKind::Default)),
                )
            },
        );
        self.check_property_modifiers(key, modifiers, value, type_annotation.is_some());
        if let Some(definite_token_start) = definite
            && !modifiers.contains(ModifierKind::Declare)
        {
            let definite_span = Span::sized(definite_token_start, 1);
            if value.is_some() {
                self.error(diagnostics::variable_declarator_definite(definite_span));
            } else if type_annotation.is_none() {
                self.error(diagnostics::variable_declarator_definite_type_assertion(definite_span));
            } else if self.ctx.has_ambient()
                || modifiers.contains(ModifierKind::Static)
                || r#type.is_abstract()
            {
                self.error(diagnostics::definite_assignment_assertion_not_permitted(definite_span));
            }
        }

        let mut data = ZERO;
        data.accessor_property.kind = crate::convert::accessor_property_type(r#type);
        data.accessor_property.accessibility =
            flat_builder::encode_accessibility(modifiers.accessibility());
        data.accessor_property.flags = AccessorFlags::new()
            .with_is_static(modifiers.contains(ModifierKind::Static))
            .with_is_override(modifiers.contains(ModifierKind::Override))
            .with_definite(definite.is_some())
            .with_has_value(value.is_some());
        self.flat
            .close(elem_mark, Tag::AccessorProperty, self.end_span(start), data)
            .expect("flat buffer")
    }

    fn parse_accessor_declaration(
        &mut self,
        elem_mark: Mark,
        start: u32,
        r#type: MethodDefinitionType,
        kind: MethodDefinitionKind,
        modifiers: &Modifiers,
    ) -> Node {
        let name = self.parse_class_element_name(modifiers);
        let value = self.parse_method(
            modifiers.contains(ModifierKind::Async),
            None,
            FunctionKind::ClassMethod,
        );
        let is_static = modifiers.contains(ModifierKind::Static);
        let mut data = ZERO;
        data.method_definition.kind = crate::convert::method_definition_kind(kind);
        data.method_definition.method_type = crate::convert::method_definition_type(r#type);
        data.method_definition.accessibility =
            flat_builder::encode_accessibility(modifiers.accessibility());
        data.method_definition.flags = MethodFlags::new()
            .with_is_static(is_static)
            .with_is_override(modifiers.contains(ModifierKind::Override))
            .with_optional(false);
        let method_definition = self
            .flat
            .close(elem_mark, Tag::MethodDefinition, self.end_span(start), data)
            .expect("flat buffer");
        self.check_method_definition_accessor(r#type, kind, is_static, name, value);
        self.verify_modifiers(
            modifiers,
            ModifierKinds::all_except([
                ModifierKind::Async,
                ModifierKind::Declare,
                ModifierKind::Readonly,
                ModifierKind::Accessor,
            ]),
            false,
            |modifier, allowed| match modifier.kind {
                ModifierKind::Readonly => {
                    diagnostics::modifier_only_on_property_declaration_or_index_signature(
                        modifier, allowed,
                    )
                }
                ModifierKind::Accessor => {
                    diagnostics::accessor_only_on_property_declaration(modifier, allowed)
                }
                _ => diagnostics::modifier_cannot_be_used_here(modifier, allowed),
            },
        );
        method_definition
    }

    fn parse_constructor_declaration(
        &mut self,
        elem_mark: Mark,
        start: u32,
        r#type: MethodDefinitionType,
        name: ClassElementKey<'a>,
        modifiers: &Modifiers,
    ) -> Node {
        self.verify_modifiers(
            modifiers,
            ModifierKinds::all_except([
                ModifierKind::Declare,
                ModifierKind::Readonly,
                ModifierKind::Accessor,
            ]),
            false,
            |modifier, _| match modifier.kind {
                ModifierKind::Declare => diagnostics::declare_constructor(modifier.span()),
                ModifierKind::Readonly => {
                    diagnostics::modifier_only_on_property_declaration_or_index_signature(
                        modifier, None,
                    )
                }
                ModifierKind::Accessor => {
                    diagnostics::accessor_only_on_property_declaration(modifier, None)
                }
                _ => unreachable!(),
            },
        );

        let value = self.parse_method(
            modifiers.contains(ModifierKind::Async),
            None,
            FunctionKind::Constructor,
        );
        let is_static = modifiers.contains(ModifierKind::Static);
        let mut data = ZERO;
        data.method_definition.kind = crate::types::MethodDefinitionKind::Constructor;
        data.method_definition.method_type = crate::convert::method_definition_type(r#type);
        data.method_definition.accessibility =
            flat_builder::encode_accessibility(modifiers.accessibility());
        data.method_definition.flags = MethodFlags::new()
            .with_is_static(is_static)
            .with_is_override(modifiers.contains(ModifierKind::Override))
            .with_optional(false);
        let method_definition = self
            .flat
            .close(elem_mark, Tag::MethodDefinition, self.end_span(start), data)
            .expect("flat buffer");
        self.check_method_definition_constructor(r#type, is_static, name, value);
        method_definition
    }

    fn parse_constructor_name(&mut self) -> Option<ClassElementKey<'a>> {
        if self.at(Kind::Constructor) {
            let span = self.cur_token().span();
            let node = self.parse_known_identifier_name();
            return Some(ClassElementKey {
                node,
                computed: false,
                static_name: Some(("constructor", span)),
            });
        }
        if self.at(Kind::Str)
            && self.cur_js_string() == "constructor"
            && self.lexer.peek_token().kind() == Kind::LParen
        {
            let span = self.cur_token().span();
            let node = self.parse_known_literal_string();
            return Some(ClassElementKey {
                node,
                computed: false,
                static_name: Some(("constructor", span)),
            });
        }
        None
    }

    fn parse_property_or_method_declaration(
        &mut self,
        elem_mark: Mark,
        start: u32,
        r#type: MethodDefinitionType,
        modifiers: &Modifiers,
    ) -> Node {
        let generator = self.eat(Kind::Star).then_some(self.prev_token_end - 1);
        let name = self.parse_class_element_name(modifiers);

        let cur_token = self.cur_token();
        let optional_span = (cur_token.kind() == Kind::Question).then(|| {
            let span = cur_token.span();
            self.bump_any();
            if !self.is_ts {
                self.error(diagnostics::optional_class_member_in_ts(span));
            }
            span
        });

        let optional = optional_span.is_some();

        if generator.is_some() || matches!(self.cur_kind(), Kind::LParen | Kind::LAngle) {
            self.verify_modifiers(
                modifiers,
                ModifierKinds::all_except([
                    ModifierKind::Declare,
                    ModifierKind::Readonly,
                    ModifierKind::Accessor,
                ]),
                false,
                |modifier, _| {
                    const ALLOWED: ModifierKinds = ModifierKinds::new([
                        ModifierKind::Public,
                        ModifierKind::Private,
                        ModifierKind::Protected,
                        ModifierKind::Static,
                        ModifierKind::Abstract,
                        ModifierKind::Override,
                        ModifierKind::Async,
                    ]);

                    match modifier.kind {
                        ModifierKind::Declare => {
                            diagnostics::cannot_appear_on_class_elements(modifier, Some(ALLOWED))
                        }
                        ModifierKind::Readonly => {
                            diagnostics::modifier_only_on_property_declaration_or_index_signature(
                                modifier,
                                Some(ALLOWED),
                            )
                        }
                        ModifierKind::Accessor => {
                            diagnostics::accessor_only_on_property_declaration(
                                modifier,
                                Some(ALLOWED),
                            )
                        }
                        _ => unreachable!(),
                    }
                },
            );
            return self.parse_method_declaration(
                elem_mark, start, r#type, generator, name, optional, modifiers,
            );
        }

        let is_definite = !self.cur_token().is_on_new_line() && self.eat(Kind::Bang);
        let definite = is_definite.then_some(self.prev_token_end - 1);

        if let (Some(optional_span), Some(definite_start)) = (optional_span, definite) {
            self.error(diagnostics::optional_definite_property(
                optional_span,
                Span::sized(definite_start, 1),
            ));
        }

        if modifiers.contains(ModifierKind::Accessor) {
            if let Some(optional_span) = optional_span {
                self.error(diagnostics::optional_accessor_property(optional_span));
            }
            if !name.computed
                && let Some((prop_name, span)) = name.static_name
            {
                if prop_name == "constructor" {
                    self.error(diagnostics::constructor_accessor(span));
                }
                if prop_name == "prototype" && modifiers.contains(ModifierKind::Static) {
                    self.error(diagnostics::static_prototype(span));
                }
            }
            return self.parse_class_accessor_property(elem_mark, start, name, definite, modifiers);
        }

        self.parse_property_declaration(elem_mark, start, name, optional_span, definite, modifiers)
    }

    fn parse_method_declaration(
        &mut self,
        elem_mark: Mark,
        start: u32,
        r#type: MethodDefinitionType,
        generator: Option<u32>,
        name: ClassElementKey<'a>,
        optional: bool,
        modifiers: &Modifiers,
    ) -> Node {
        let value = self.parse_method(
            modifiers.contains(ModifierKind::Async),
            generator,
            FunctionKind::ClassMethod,
        );
        let is_static = modifiers.contains(ModifierKind::Static);
        let mut data = ZERO;
        data.method_definition.kind = crate::types::MethodDefinitionKind::Method;
        data.method_definition.method_type = crate::convert::method_definition_type(r#type);
        data.method_definition.accessibility =
            flat_builder::encode_accessibility(modifiers.accessibility());
        data.method_definition.flags = MethodFlags::new()
            .with_is_static(is_static)
            .with_is_override(modifiers.contains(ModifierKind::Override))
            .with_optional(optional);
        let method_definition = self
            .flat
            .close(elem_mark, Tag::MethodDefinition, self.end_span(start), data)
            .expect("flat buffer");
        self.check_method_definition_method(r#type, is_static, name, value);
        method_definition
    }

    fn parse_property_declaration(
        &mut self,
        elem_mark: Mark,
        start: u32,
        name: ClassElementKey<'a>,
        optional_span: Option<Span>,
        definite: Option<u32>,
        modifiers: &Modifiers,
    ) -> Node {
        let type_annotation = if self.is_ts { self.parse_ts_type_annotation() } else { None };
        // Initializer[+In, ?Yield, ?Await]opt
        // `new.target` is allowed in a class field initializer, and `await` in it is not
        // top-level `await`.
        let initializer = self.eat(Kind::Eq).then(|| {
            self.context(
                Context::In | Context::NewTarget,
                Context::Yield | Context::Await | Context::TopLevel,
                Self::parse_assignment_expression_or_higher,
            )
        });

        // Handle trailing `;` or newline
        let cur_token = self.cur_token();
        if cur_token.kind() == Kind::Semicolon {
            self.bump_any();
        } else if !self.can_insert_semicolon() {
            let error = diagnostics::expect_token(Kind::Semicolon, cur_token.kind(), cur_token.span());
            return self.fatal_node(error);
        }

        // `async` is valid on methods, but not fields.
        self.verify_modifiers(
            modifiers,
            ModifierKinds::all_except([ModifierKind::Async]),
            false,
            diagnostics::modifier_cannot_be_used_here,
        );

        let r#abstract = modifiers.contains(ModifierKind::Abstract);
        let r#type = if r#abstract {
            PropertyDefinitionType::TSAbstractPropertyDefinition
        } else {
            PropertyDefinitionType::PropertyDefinition
        };
        let r#static = modifiers.contains(ModifierKind::Static);
        if !name.computed
            && let Some((prop_name, span)) = name.static_name
        {
            if prop_name == "constructor" {
                self.error(diagnostics::field_constructor(span));
            }
            if r#static && prop_name == "prototype" && !self.ctx.has_ambient() {
                self.error(diagnostics::static_prototype(span));
            }
        }
        self.check_property_modifiers(name, modifiers, initializer, type_annotation.is_some());
        if let Some(definite_token_start) = definite {
            let definite_span = Span::sized(definite_token_start, 1);
            if initializer.is_some() {
                self.error(diagnostics::variable_declarator_definite(definite_span));
            } else if type_annotation.is_none() {
                self.error(diagnostics::variable_declarator_definite_type_assertion(definite_span));
            } else if self.ctx.has_ambient() || r#static || r#abstract {
                self.error(diagnostics::definite_assignment_assertion_not_permitted(definite_span));
            }
        }

        let mut data = ZERO;
        data.property_definition.kind = crate::convert::property_definition_type(r#type);
        data.property_definition.accessibility =
            flat_builder::encode_accessibility(modifiers.accessibility());
        data.property_definition.flags = PropertyFlags::new()
            .with_is_static(r#static)
            .with_is_override(modifiers.contains(ModifierKind::Override))
            .with_optional(optional_span.is_some())
            .with_declare(modifiers.contains(ModifierKind::Declare))
            .with_readonly(modifiers.contains(ModifierKind::Readonly))
            .with_definite(definite.is_some())
            .with_has_value(initializer.is_some());
        self.flat
            .close(elem_mark, Tag::PropertyDefinition, self.end_span(start), data)
            .expect("flat buffer")
    }

    fn check_property_modifiers(
        &mut self,
        key: ClassElementKey<'a>,
        modifiers: &Modifiers,
        initializer: Option<Node>,
        has_type_annotation: bool,
    ) {
        if self.flat.tag(key.node) == Tag::PrivateIdentifier
            && let Some(modifier) = modifiers
                .get(ModifierKind::Abstract)
                .or_else(|| modifiers.get(ModifierKind::Declare))
        {
            self.error(diagnostics::modifier_with_private_identifier(
                modifier.kind,
                modifier.span(),
            ));
        }
        let Some(initializer) = initializer else { return };
        if modifiers.contains(ModifierKind::Abstract) {
            let (prop_name, span) = self.abstract_member_name(key);
            self.error(diagnostics::abstract_property_cannot_have_initializer(prop_name, span));
        }
        if self.ctx.has_ambient()
            && (has_type_annotation || !modifiers.contains(ModifierKind::Readonly))
        {
            self.error(diagnostics::initializers_not_allowed_in_ambient_contexts(
                self.flat.span(initializer),
            ));
        }
    }

    #[cold]
    pub(crate) fn check_getter(&mut self, function: Node) {
        let parts = self.function_parts(function);
        if let Some(type_parameters) = parts.type_parameters {
            self.error(diagnostics::accessor_cannot_have_type_parameters(
                self.flat.span(type_parameters),
            ));
        } else {
            let (count, _rest, _first) = self.formal_parameters_summary(parts.params);
            if count != 0 {
                self.error(diagnostics::getter_parameters(self.flat.span(parts.params)));
            }
        }
    }

    #[cold]
    pub(crate) fn check_setter(&mut self, function: Node) {
        let parts = self.function_parts(function);
        if let Some(type_parameters) = parts.type_parameters {
            self.error(diagnostics::accessor_cannot_have_type_parameters(
                self.flat.span(type_parameters),
            ));
            return;
        }
        let (count, rest, first_param) = self.formal_parameters_summary(parts.params);
        if count != 1 {
            self.error(diagnostics::setter_with_parameters(self.flat.span(parts.params), count));
        } else if let Some(rest) = rest {
            self.error(diagnostics::setter_with_rest_parameter(self.flat.span(rest)));
        } else if self.is_ts {
            let param = first_param.unwrap();
            let optional = unsafe { self.flat.data(param).formal_parameter.flags.optional() };
            if let Some(return_type) = parts.return_type {
                self.error(diagnostics::a_set_accessor_cannot_have_a_return_type_annotation(
                    self.flat.span(return_type),
                ));
            } else if optional {
                self.error(diagnostics::setter_with_optional_parameter(self.flat.span(param)));
            } else if self.formal_parameter_has_initializer(param) {
                self.error(diagnostics::setter_with_initializer(self.flat.span(parts.params)));
            }
        }
    }

    /// Return `(total_parameters_count, rest_node, first_param_node)` for a `Tag::FormalParameters`.
    fn formal_parameters_summary(&self, params: Node) -> (usize, Option<Node>, Option<Node>) {
        debug_assert_eq!(self.flat.tag(params), Tag::FormalParameters);
        let first = self.flat.subtree_start(params);
        let mut cur = params.0;
        let mut count = 0usize;
        let mut rest = None;
        let mut first_param = None;
        while cur > first {
            let child = Node(cur - 1);
            if self.flat.tag(child) == Tag::FormalParameterRest {
                rest = Some(child);
            } else {
                first_param = Some(child);
            }
            count += 1;
            cur -= self.flat.subtree_size(child);
        }
        (count, rest, first_param)
    }

    /// Whether a `Tag::FormalParameter` has an initializer child.
    fn formal_parameter_has_initializer(&self, param: Node) -> bool {
        debug_assert_eq!(self.flat.tag(param), Tag::FormalParameter);
        unsafe { self.flat.data(param).formal_parameter.flags.has_initializer() }
    }

    /// Resolve a class member's name (falling back to the source text of its key) to an arena
    /// `&'a str` for use in a diagnostic.
    fn abstract_member_name(&self, key: ClassElementKey<'a>) -> (&'a str, Span) {
        let (name, span) = key.static_name.unwrap_or_else(|| {
            let span = self.flat.span(key.node);
            (&self.source_text[span], span)
        });
        (self.allocator().alloc_str(name), span)
    }

    fn check_method_definition(
        &mut self,
        method_type: MethodDefinitionType,
        kind: MethodDefinitionKind,
        is_static: bool,
        key: ClassElementKey<'a>,
        value: Node,
    ) {
        if method_type.is_abstract() && self.flat.tag(key.node) == Tag::PrivateIdentifier {
            self.error(diagnostics::modifier_with_private_identifier(
                ModifierKind::Abstract,
                self.flat.span(key.node),
            ));
        }

        let parts = self.function_parts(value);
        let flags = unsafe { self.flat.data(value).function.flags };

        if !key.computed
            && let Some((name, span)) = key.static_name
        {
            if is_static {
                if name == "prototype" && !self.ctx.has_ambient() {
                    self.error(diagnostics::static_prototype(span));
                }
            } else if name == "constructor" {
                let is_accessor =
                    matches!(kind, MethodDefinitionKind::Get | MethodDefinitionKind::Set);
                if is_accessor {
                    self.error(diagnostics::constructor_getter_setter(span));
                }
                if flags.is_async() {
                    self.error(diagnostics::constructor_async(span));
                }
                if flags.generator() {
                    self.error(diagnostics::constructor_generator(span));
                }
                if method_type.is_abstract() {
                    self.error(diagnostics::illegal_abstract_modifier(span));
                }
                if !is_accessor
                    && let Some(type_parameters) = parts.type_parameters
                {
                    self.error(diagnostics::ts_constructor_type_parameter(
                        self.flat.span(type_parameters),
                    ));
                }
            }
        }

        if self.ctx.has_ambient()
            && let Some(body) = parts.body
        {
            self.error(diagnostics::implementation_in_ambient(Span::empty(self.flat.start(body))));
        }
    }

    fn check_method_definition_accessor(
        &mut self,
        method_type: MethodDefinitionType,
        kind: MethodDefinitionKind,
        is_static: bool,
        key: ClassElementKey<'a>,
        value: Node,
    ) {
        self.check_method_definition(method_type, kind, is_static, key, value);

        match kind {
            MethodDefinitionKind::Get => self.check_getter(value),
            MethodDefinitionKind::Set => self.check_setter(value),
            _ => {}
        }
        if method_type.is_abstract() && self.function_parts(value).body.is_some() {
            let (name, span) = self.abstract_member_name(key);
            self.error(diagnostics::abstract_accessor_cannot_have_implementation(name, span));
        }
    }

    fn check_method_definition_method(
        &mut self,
        method_type: MethodDefinitionType,
        is_static: bool,
        key: ClassElementKey<'a>,
        value: Node,
    ) {
        self.check_method_definition(
            method_type,
            MethodDefinitionKind::Method,
            is_static,
            key,
            value,
        );

        if method_type.is_abstract() && self.function_parts(value).body.is_some() {
            let (name, span) = self.abstract_member_name(key);
            self.error(diagnostics::abstract_method_cannot_have_implementation(name, span));
        }
    }

    fn check_method_definition_constructor(
        &mut self,
        method_type: MethodDefinitionType,
        is_static: bool,
        key: ClassElementKey<'a>,
        value: Node,
    ) {
        self.check_method_definition(
            method_type,
            MethodDefinitionKind::Constructor,
            is_static,
            key,
            value,
        );

        let parts = self.function_parts(value);
        if let Some(this_param) = parts.this_param {
            // class Foo { constructor(this: number) {} }
            self.error(diagnostics::ts_constructor_this_parameter(self.flat.span(this_param)));
        }
        if let Some(return_type) = parts.return_type {
            // `return_type` is `Tag::TsTypeAnnotation`; its sole child is `type_annotation`.
            let type_node = Node(return_type.0 - 1);
            self.error(diagnostics::constructor_return_type(self.flat.span(type_node)));
        }
    }
}
