//! Legacy AST-visitor oracle: flatten a committed Oxc AST into `types::Buffer`.

use std::collections::BTreeMap;

use oxc_allocator::Vec as ArenaVec;
use oxc_ast::{
    AstKind, AstType,
    ast::{
        Argument, ArrayAssignmentTarget, ArrayPattern, ArrowFunctionBody, ClassHeritage, Comment,
        Decorator, Directive, ExportSpecifier, Expression, FunctionBody, ImportDeclarationSpecifier,
        Program, PropertyKey, ReturnStatement, TSClassImplements, TSEnumMemberName,
        TSIndexSignatureName, TSInterfaceHeritage, TSTemplateLiteralType, TemplateLiteral,
    },
    ast_kind::AST_TYPE_MAX,
};
use oxc_ast_visit::{Visit, walk};
use oxc_flat_parser::{atom_table::AtomInterner, convert};
use oxc_span::{GetSpan, Span};
use oxc_syntax::node::NodeId;

use crate::{
    freeze,
    types::{self, Buffer, Data, Ident, Tag, Text, TextLen},
};

/// The caller must keep the parsed program and its source alive during this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_from_program(program: *const Program<'_>) -> Buffer {
    let program = unsafe { &*program };
    let mut builder = Builder {
        source: Some(program.source_text),
        owners: program
            .comments
            .iter()
            .filter_map(|c| c.node_id.get())
            .map(|id| (id, None))
            .collect(),
        ..Builder::default()
    };
    builder.visit_program(program);
    builder.finish(&program.comments)
}

/// The caller must keep the expression and its source alive during this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_from_expression(expr: *const Expression<'_>) -> Buffer {
    let mut builder = Builder::default();
    builder.visit_expression(unsafe { &*expr });
    builder.finish(&[])
}

#[derive(Default)]
struct Builder<'a> {
    tags: Vec<Tag>,
    data: Vec<Data>,
    starts: Vec<u32>,
    ends: Vec<u32>,
    end_bases: Vec<u32>,
    end_bits: Vec<u64>,
    bytes: Vec<u8>,
    atoms: AtomInterner,
    source: Option<&'a str>,
    // First child index of each open subtree. Never patch an emitted node.
    stack: Vec<usize>,
    has_return_stack: Vec<bool>,
    last_body_has_return: bool,
    // Only keep actual IDs referenced by comments.
    owners: BTreeMap<NodeId, Option<types::Node>>,
}

impl Builder<'_> {
    fn finish(self, comments: &[Comment]) -> Buffer {
        debug_assert!(self.stack.is_empty());
        let root = if self.tags.is_empty() {
            types::Node(0)
        } else {
            types::Node((self.tags.len() - 1) as u32)
        };
        let comments: Vec<types::Comment> = comments
            .iter()
            .map(|comment| {
                let owner = comment
                    .node_id
                    .get()
                    .and_then(|id| self.owners.get(&id).copied().flatten())
                    .unwrap_or(root);
                convert::comment(comment, owner)
            })
            .collect();
        let (tags, len) = freeze(self.tags);
        let (ends, ends_len) = freeze(self.ends);
        let (bytes, bytes_len) = freeze(self.bytes);
        let (atoms, atoms_len) = freeze(self.atoms.into_atoms());
        let (comments, comments_len) = freeze(comments);
        Buffer {
            tags,
            len,
            data: freeze(self.data).0,
            starts: freeze(self.starts).0,
            ends,
            ends_len,
            end_bases: freeze(self.end_bases).0,
            end_bits: freeze(self.end_bits).0,
            bytes,
            bytes_len,
            atoms,
            atoms_len,
            comments,
            comments_len,
        }
    }

    fn push(&mut self, first: usize, span: Span, tag: Tag, mut data: Data) {
        let i = self.tags.len();
        let kind = tag as u8;
        if kind >= Tag::Program as u8 {
            data.subtree_size = (i + 1 - first).try_into().unwrap();
        } else {
            debug_assert_eq!(first, i);
        }
        // Tag ranges are checked against the union members in src/lib/flat/types.zig.
        // Use the actual width even for keywords: recovery nodes can be 0..0.
        let inline_end = if kind < Tag::Hashbang as u8 {
            data.token_len = span.size();
            true
        } else if kind < Tag::TemplateElement as u8 {
            // SAFETY: every member in this range is a Text.
            !unsafe { data.text }.len.in_bytes()
        } else {
            false
        };
        if i % 64 == 0 {
            self.end_bases.push(self.ends.len().try_into().unwrap());
            self.end_bits.push(0);
        }
        if !inline_end && self.ends.last() != Some(&span.end) {
            self.ends.push(span.end);
            *self.end_bits.last_mut().unwrap() |= 1 << (i % 64);
        }
        self.starts.push(span.start);
        self.data.push(data);
        self.tags.push(tag);
    }

    fn end_of(&self, i: usize) -> u32 {
        let kind = self.tags[i] as u8;
        if kind < Tag::Hashbang as u8 {
            return self.starts[i] + unsafe { self.data[i].token_len };
        }
        if kind < Tag::TemplateElement as u8 {
            let text = unsafe { self.data[i].text };
            if !text.len.in_bytes() {
                return self.starts[i] + text.offset;
            }
        }
        let q = i / 64;
        let r = i % 64;
        let mask = u64::MAX >> (63 - r);
        let rank = (self.end_bits[q] & mask).count_ones();
        self.ends[self.end_bases[q] as usize + rank as usize - 1]
    }

    fn close_list(&mut self, first: usize, tag: Tag, data: Data) {
        let len = self.tags.len();
        if len == first {
            return;
        }
        let mut cur = len;
        let mut first_child = len - 1;
        while cur > first {
            let child = cur - 1;
            first_child = child;
            let size = if (self.tags[child] as u8) >= Tag::Program as u8 {
                unsafe { self.data[child].subtree_size as usize }
            } else {
                1
            };
            cur -= size;
        }
        let span = Span::new(self.starts[first_child], self.end_of(len - 1));
        self.push(first, span, tag, data);
    }

    fn ident(&mut self, span: Span, value: &[u8]) -> Ident {
        let atom = self.atoms.intern(&mut self.bytes, value).unwrap();
        Ident { token_len: span.size(), atom }
    }

    fn hole(&mut self, offset: u32) {
        self.push(
            self.tags.len(),
            Span::new(offset, offset),
            Tag::MissingElement,
            ZERO,
        );
    }
}

// A full-width zero before any smaller field writes. In particular, assigning
// individual struct fields below leaves even implicit tail padding initialized.
const ZERO: Data = Data {
    numeric_literal: 0.0,
};

impl<'a> Visit<'a> for Builder<'a> {
    fn enter_node(&mut self, _: AstKind<'a>) {
        self.stack.push(self.tags.len());
    }

    fn leave_node(&mut self, kind: AstKind<'a>) {
        let first = self.stack.pop().unwrap();
        if !self.owners.is_empty() {
            if let Some(owner) = self.owners.get_mut(&kind.node_id()) {
                *owner = Some(types::Node(self.tags.len() as u32));
            }
        }
        let tag = TAGS[kind.ty() as usize];
        let data = self.node_data(kind, tag);
        self.push(first, kind.span(), tag, data);
    }

    // Match `oxc_flat_parser`: emit `TsIndexSignatureName` (with just the identifier's span)
    // followed by its `TsTypeAnnotation` sibling.
    fn visit_ts_index_signature_name(&mut self, it: &TSIndexSignatureName<'a>) {
        // Use the source spelling (including Unicode escapes). The AST's
        // name span also covers trivia, an optional `?` and the annotation.
        let start = it.span.start;
        let end = it.type_annotation.span.start.max(start);
        let name_end = self
            .source
            .and_then(|src| src.get(start as usize..end as usize))
            .and_then(|prefix| {
                prefix.find(|c: char| matches!(c, '/' | '?' | '\u{feff}') || c.is_whitespace())
            })
            .map_or(end, |offset| start + offset as u32);
        let name_span = Span::new(start, name_end);
        let kind = AstKind::TSIndexSignatureName(self.alloc(it));
        self.enter_node(kind);
        let first = self.stack.pop().unwrap();
        if !self.owners.is_empty() {
            if let Some(owner) = self.owners.get_mut(&kind.node_id()) {
                *owner = Some(types::Node(self.tags.len() as u32));
            }
        }
        let mut data = ZERO;
        data.ts_index_signature_name = self.ident(name_span, it.name.as_str().as_bytes());
        self.push(first, name_span, Tag::TsIndexSignatureName, data);
        self.visit_ts_type_annotation(&it.type_annotation);
    }

    fn visit_arguments(&mut self, it: &ArenaVec<'a, Argument<'a>>) {
        let first = self.tags.len();
        walk::walk_arguments(self, it);
        self.close_list(first, Tag::ArgumentList, ZERO);
    }

    fn visit_decorators(&mut self, it: &ArenaVec<'a, Decorator<'a>>) {
        let first = self.tags.len();
        walk::walk_decorators(self, it);
        self.close_list(first, Tag::DecoratorList, ZERO);
    }

    fn visit_ts_class_implements_list(&mut self, it: &ArenaVec<'a, TSClassImplements<'a>>) {
        let first = self.tags.len();
        walk::walk_ts_class_implements_list(self, it);
        self.close_list(first, Tag::ImplementsList, ZERO);
    }

    fn visit_ts_interface_heritages(&mut self, it: &ArenaVec<'a, TSInterfaceHeritage<'a>>) {
        let first = self.tags.len();
        walk::walk_ts_interface_heritages(self, it);
        self.close_list(first, Tag::ExtendsList, ZERO);
    }

    fn visit_import_declaration_specifiers(
        &mut self,
        it: &ArenaVec<'a, ImportDeclarationSpecifier<'a>>,
    ) {
        let first = self.tags.len();
        walk::walk_import_declaration_specifiers(self, it);
        self.close_list(first, Tag::SpecifierList, ZERO);
    }

    fn visit_export_specifiers(&mut self, it: &ArenaVec<'a, ExportSpecifier<'a>>) {
        let first = self.tags.len();
        walk::walk_export_specifiers(self, it);
        self.close_list(first, Tag::SpecifierList, ZERO);
    }

    fn visit_directives(&mut self, it: &ArenaVec<'a, Directive<'a>>) {
        let first = self.tags.len();
        walk::walk_directives(self, it);
        let mut data = ZERO;
        data.directive_list.has_use_strict = it.iter().any(Directive::is_use_strict);
        self.close_list(first, Tag::DirectiveList, data);
    }

    fn visit_function_body(&mut self, it: &FunctionBody<'a>) {
        self.has_return_stack.push(false);
        walk::walk_function_body(self, it);
        self.last_body_has_return = self.has_return_stack.pop().unwrap_or(false);
    }

    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        if let Some(top) = self.has_return_stack.last_mut() {
            *top = true;
        }
        walk::walk_return_statement(self, it);
    }

    // The generated visitors flatten Option elements, losing the number and
    // positions of holes. Oxc gives them no span; anchor after the last item.
    fn visit_array_pattern(&mut self, it: &ArrayPattern<'a>) {
        let kind = AstKind::ArrayPattern(self.alloc(it));
        self.enter_node(kind);
        let mut offset = it.span.start;
        for item in &it.elements {
            if let Some(item) = item.as_binding_pattern() {
                self.visit_binding_pattern(item);
                offset = item.span().end;
            } else {
                self.hole(offset);
            }
        }
        if let Some(rest) = &it.rest {
            self.visit_binding_rest_element(rest);
        }
        self.leave_node(kind);
    }

    fn visit_array_assignment_target(&mut self, it: &ArrayAssignmentTarget<'a>) {
        let kind = AstKind::ArrayAssignmentTarget(self.alloc(it));
        self.enter_node(kind);
        let mut offset = it.span.start;
        for item in &it.elements {
            if let Some(item) = item.as_assignment_target_maybe_default() {
                self.visit_assignment_target_maybe_default(item);
                offset = item.span().end;
            } else {
                self.hole(offset);
            }
        }
        if let Some(rest) = &it.rest {
            self.visit_assignment_target_rest(rest);
        }
        self.leave_node(kind);
    }

    fn visit_class_heritage(&mut self, it: &ClassHeritage<'a>) {
        let first = self.tags.len();
        walk::walk_class_heritage(self, it);
        self.push(first, it.span(), Tag::ClassHeritage, ZERO);
    }

    fn visit_property_key(&mut self, it: &PropertyKey<'a>) {
        let first = self.tags.len();
        walk::walk_property_key(self, it);
        if it.is_computed() {
            self.push(first, it.span(), Tag::ComputedKey, ZERO);
        }
    }

    fn visit_ts_enum_member_name(&mut self, it: &TSEnumMemberName<'a>) {
        let first = self.tags.len();
        walk::walk_ts_enum_member_name(self, it);
        if matches!(
            it,
            TSEnumMemberName::ComputedString(_) | TSEnumMemberName::ComputedTemplateString(_)
        ) {
            self.push(first, it.span(), Tag::ComputedKey, ZERO);
        }
    }

    // `oxc_flat_parser` emits quasis and expressions/types interleaved in parse order.
    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        let kind = AstKind::TemplateLiteral(self.alloc(it));
        self.enter_node(kind);
        for (i, quasi) in it.quasis.iter().enumerate() {
            self.visit_template_element(quasi);
            if let Some(expr) = it.expressions.get(i) {
                self.visit_expression(expr);
            }
        }
        self.leave_node(kind);
    }

    fn visit_ts_template_literal_type(&mut self, it: &TSTemplateLiteralType<'a>) {
        let kind = AstKind::TSTemplateLiteralType(self.alloc(it));
        self.enter_node(kind);
        // Recovery can emit multiple types in a single substitution. Merge by
        // source position so no type is dropped or moved past the next quasi.
        let mut types = it.types.iter().peekable();
        for quasi in &it.quasis {
            while let Some(ty) = types.next_if(|ty| ty.span().start < quasi.span.start) {
                self.visit_ts_type(ty);
            }
            self.visit_template_element(quasi);
        }
        for ty in types {
            self.visit_ts_type(ty);
        }
        self.leave_node(kind);
    }
}

impl Builder<'_> {
    fn node_data(&mut self, kind: AstKind<'_>, tag: Tag) -> Data {
        use AstKind::*;
        let mut data = ZERO;
        match kind {
            IdentifierName(n) => {
                data.identifier_name = self.ident(n.span, n.name.as_str().as_bytes())
            }
            IdentifierReference(n) => {
                data.identifier_reference = self.ident(n.span, n.name.as_str().as_bytes())
            }
            BindingIdentifier(n) => {
                data.binding_identifier = self.ident(n.span, n.name.as_str().as_bytes())
            }
            LabelIdentifier(n) => {
                data.label_identifier = self.ident(n.span, n.name.as_str().as_bytes())
            }
            TemplateElement(n) => {
                data.template_element.offset = self.bytes.len().try_into().unwrap();
                data.template_element.tail = n.tail;
                data.template_element.has_cooked = n.value.cooked.is_some();
                self.prefixed(n.value.raw.as_str().as_bytes());
                if let Some(cooked) = n.value.cooked {
                    self.prefixed(cooked.as_bytes());
                }
            }
            Hashbang(n) => data.hashbang = self.store_text(n.value.as_str().as_bytes()),
            PrivateIdentifier(n) => {
                data.private_identifier = self.ident(n.span, n.name.as_str().as_bytes())
            }
            BooleanLiteral(n) => data.boolean_literal.value = n.value,
            NumericLiteral(n) => data.numeric_literal = n.value,
            StringLiteral(n) => data.string_literal = self.text(tag, n.span, n.value.as_bytes()),
            BigIntLiteral(n) => data.big_int_literal = self.store_text(n.value.as_str().as_bytes()),
            RegExpLiteral(n) => {
                data.reg_exp_literal.pattern = types::OptRegexNode::NONE;
                data.reg_exp_literal.flags = convert::regexp_flags(n.regex.flags);
            }
            JSXIdentifier(n) => {
                data.jsx_identifier = self.ident(n.span, n.name.as_str().as_bytes())
            }
            JSXText(n) => data.jsx_text = self.text(tag, n.span, n.value.as_str().as_bytes()),
            TSIndexSignatureName(n) => {
                data.ts_index_signature_name = self.ident(n.span, n.name.as_str().as_bytes())
            }
            Program(n) => data.program.source_type = convert::source_type(n.source_type),
            ObjectProperty(n) => data.object_property.shorthand = n.shorthand,
            ObjectMethodProperty(n) => {
                data.object_method_property.kind = convert::object_method_kind(n.kind)
            }
            TaggedTemplateExpression(n) => {
                data.tagged_template_expression.has_type_arguments = n.type_arguments.is_some()
            }
            ComputedMemberExpression(n) => data.computed_member_expression.optional = n.optional,
            StaticMemberExpression(n) => data.static_member_expression.optional = n.optional,
            PrivateFieldExpression(n) => data.private_field_expression.optional = n.optional,
            CallExpression(n) => {
                data.call_expression.pure = n.pure;
                data.call_expression.optional = n.optional;
                data.call_expression.has_type_arguments = n.type_arguments.is_some();
                data.call_expression.has_arguments = !n.arguments.is_empty();
            }
            NewExpression(n) => {
                data.new_expression.pure = n.pure;
                data.new_expression.has_type_arguments = n.type_arguments.is_some();
                data.new_expression.has_arguments = !n.arguments.is_empty();
            }
            V8IntrinsicExpression(n) => {
                data.v8_intrinsic_expression.has_arguments = !n.arguments.is_empty();
            }
            UpdateExpression(n) => {
                data.update_expression.operator = convert::update_operator(n.operator);
                data.update_expression.prefix = n.prefix;
            }
            UnaryExpression(n) => {
                data.unary_expression.operator = convert::unary_operator(n.operator)
            }
            BinaryExpression(n) => {
                data.binary_expression.operator = convert::binary_operator(n.operator)
            }
            LogicalExpression(n) => {
                data.logical_expression.operator = convert::logical_operator(n.operator)
            }
            AssignmentExpression(n) => {
                data.assignment_expression.operator = convert::assignment_operator(n.operator)
            }
            ArrayAssignmentTarget(n) => data.array_assignment_target.has_rest = n.rest.is_some(),
            ObjectAssignmentTarget(n) => data.object_assignment_target.has_rest = n.rest.is_some(),
            AssignmentTargetPropertyIdentifier(n) => {
                data.assignment_target_property_identifier.has_init = n.init.is_some()
            }
            VariableDeclaration(n) => {
                data.variable_declaration.kind = convert::variable_declaration_kind(n.kind);
                data.variable_declaration.declare = n.declare;
            }
            VariableDeclarator(n) => {
                data.variable_declarator.definite = n.definite;
                data.variable_declarator.has_init = n.init.is_some();
            }
            IfStatement(n) => data.if_statement.has_alternate = n.alternate.is_some(),
            ForStatement(n) => {
                data.for_statement.has_init = n.init.is_some();
                data.for_statement.has_test = n.test.is_some();
                data.for_statement.has_update = n.update.is_some();
            }
            ForOfStatement(n) => data.for_of_statement.is_await = n.r#await,
            ContinueStatement(n) => data.continue_statement.has_label = n.label.is_some(),
            BreakStatement(n) => data.break_statement.has_label = n.label.is_some(),
            ReturnStatement(n) => data.return_statement.has_argument = n.argument.is_some(),
            SwitchCase(n) => data.switch_case.has_test = n.test.is_some(),
            TryStatement(n) => data.try_statement.has_finalizer = n.finalizer.is_some(),
            CatchClause(n) => data.catch_clause.has_param = n.param.is_some(),
            CatchParameter(n) => {
                data.catch_parameter.has_type_annotation = n.type_annotation.is_some()
            }
            ObjectPattern(n) => data.object_pattern.has_rest = n.rest.is_some(),
            BindingProperty(n) => data.binding_property.shorthand = n.shorthand,
            ArrayPattern(n) => data.array_pattern.has_rest = n.rest.is_some(),
            Function(n) => {
                data.function.kind = convert::function_type(n.r#type);
                data.function.flags = types::FunctionFlags::new()
                    .with_is_async(n.r#async)
                    .with_generator(n.generator)
                    .with_declare(n.declare)
                    .with_pure(n.pure)
                    .with_pife(n.pife)
                    .with_has_body(n.body.is_some())
                    .with_has_return(n.body.is_some() && self.last_body_has_return);
            }
            FunctionBody(n) => {
                data.function_body.has_directives = !n.directives.is_empty();
                data.function_body.has_use_strict = n.has_use_strict_directive();
            }
            FormalParameters(n) => {
                data.formal_parameters.kind = convert::formal_parameter_kind(n.kind);
                data.formal_parameters.has_rest = n.rest.is_some();
                data.formal_parameters.is_simple = n.rest.is_none()
                    && n.items
                        .iter()
                        .all(|p| p.pattern.is_binding_identifier() && p.initializer.is_none());
            }
            FormalParameter(n) => {
                data.formal_parameter.accessibility = convert::accessibility(n.accessibility);
                data.formal_parameter.flags = types::FormalParameterFlags::new()
                    .with_readonly(n.readonly)
                    .with_optional(n.optional)
                    .with_is_override(n.r#override)
                    .with_has_decorators(!n.decorators.is_empty())
                    .with_has_type_annotation(n.type_annotation.is_some())
                    .with_has_initializer(n.initializer.is_some());
            }
            FormalParameterRest(n) => {
                data.formal_parameter_rest.has_type_annotation = n.type_annotation.is_some();
                data.formal_parameter_rest.has_decorators = !n.decorators.is_empty();
            }
            ArrowFunctionExpression(n) => {
                let is_expression = !matches!(n.body, ArrowFunctionBody::FunctionBody(_));
                data.arrow_function_expression.flags = types::ArrowFunctionFlags::new()
                    .with_is_async(n.r#async)
                    .with_expression(is_expression)
                    .with_pure(n.pure)
                    .with_pife(n.pife)
                    .with_has_return(!is_expression && self.last_body_has_return);
            }
            YieldExpression(n) => data.yield_expression.delegate = n.delegate,
            Class(n) => {
                data.class.kind = convert::class_type(n.r#type);
                data.class.flags = types::ClassFlags::new()
                    .with_declare(n.declare)
                    .with_is_abstract(n.r#abstract)
                    .with_has_decorators(!n.decorators.is_empty())
                    .with_has_id(n.id.is_some())
                    .with_has_type_parameters(n.type_parameters.is_some())
                    .with_has_super(n.heritage.is_some())
                    .with_has_implements(!n.implements.is_empty());
            }
            MethodDefinition(n) => {
                data.method_definition.kind = convert::method_definition_kind(n.kind);
                data.method_definition.method_type = convert::method_definition_type(n.r#type);
                data.method_definition.accessibility = convert::accessibility(n.accessibility);
                data.method_definition.flags = types::MethodFlags::new()
                    .with_is_static(n.r#static)
                    .with_is_override(n.r#override)
                    .with_optional(n.optional)
                    .with_has_decorators(!n.decorators.is_empty());
            }
            PropertyDefinition(n) => {
                data.property_definition.kind = convert::property_definition_type(n.r#type);
                data.property_definition.accessibility = convert::accessibility(n.accessibility);
                data.property_definition.flags = types::PropertyFlags::new()
                    .with_is_static(n.r#static)
                    .with_is_override(n.r#override)
                    .with_optional(n.optional)
                    .with_declare(n.declare)
                    .with_readonly(n.readonly)
                    .with_definite(n.definite)
                    .with_has_decorators(!n.decorators.is_empty())
                    .with_has_value(n.value.is_some());
            }
            AccessorProperty(n) => {
                data.accessor_property.kind = convert::accessor_property_type(n.r#type);
                data.accessor_property.accessibility = convert::accessibility(n.accessibility);
                data.accessor_property.flags = types::AccessorFlags::new()
                    .with_is_static(n.r#static)
                    .with_is_override(n.r#override)
                    .with_definite(n.definite)
                    .with_has_decorators(!n.decorators.is_empty())
                    .with_has_value(n.value.is_some());
            }
            ImportExpression(n) => {
                data.import_expression.phase = convert::import_phase(n.phase);
                data.import_expression.has_options = n.options.is_some();
            }
            ImportDeclaration(n) => {
                data.import_declaration.kind = convert::import_or_export_kind(n.import_kind);
                data.import_declaration.phase = convert::import_phase(n.phase);
                data.import_declaration.flags = types::ImportFlags::new()
                    .with_empty_specifiers(n.specifiers.as_ref().is_some_and(|s| s.is_empty()))
                    .with_has_specifiers(n.specifiers.as_ref().is_some_and(|s| !s.is_empty()))
                    .with_has_with_clause(n.with_clause.is_some());
            }
            ImportSpecifier(n) => {
                data.import_specifier.kind = convert::import_or_export_kind(n.import_kind)
            }
            WithClause(n) => data.with_clause.keyword = convert::with_clause_keyword(n.keyword),
            ExportNamedDeclaration(n) => {
                data.export_named_declaration.kind = convert::import_or_export_kind(n.export_kind);
                data.export_named_declaration.has_specifiers = !n.specifiers.is_empty();
                data.export_named_declaration.has_with_clause = false;
            }
            ExportFromDeclaration(n) => {
                data.export_from_declaration.kind = convert::import_or_export_kind(n.export_kind);
                data.export_from_declaration.has_specifiers = !n.specifiers.is_empty();
                data.export_from_declaration.has_with_clause = n.with_clause.is_some();
            }
            ExportAllDeclaration(n) => {
                data.export_all_declaration.kind = convert::import_or_export_kind(n.export_kind)
            }
            ExportSpecifier(n) => {
                data.export_specifier.kind = convert::import_or_export_kind(n.export_kind)
            }
            JSXElement(n) => data.jsx_element.self_closing = n.closing_element.is_none(),
            JSXOpeningElement(n) => {
                data.jsx_opening_element.has_type_arguments = n.type_arguments.is_some()
            }
            JSXAttribute(n) => data.jsx_attribute.has_value = n.value.is_some(),
            TSThisParameter(n) => {
                data.ts_this_parameter.has_type_annotation = n.type_annotation.is_some()
            }
            TSEnumDeclaration(n) => {
                data.ts_enum_declaration.is_const = n.r#const;
                data.ts_enum_declaration.declare = n.declare;
            }
            TSEnumMember(n) => data.ts_enum_member.has_initializer = n.initializer.is_some(),
            TSTypeOperator(n) => {
                data.ts_type_operator.operator = convert::ts_type_operator_operator(n.operator)
            }
            TSNamedTupleMember(n) => data.ts_named_tuple_member.optional = n.optional,
            TSTypeReference(n) => {
                data.ts_type_reference.has_type_arguments = n.type_arguments.is_some()
            }
            TSTypeParameter(n) => {
                data.ts_type_parameter.flags = types::TypeParameterFlags::new()
                    .with_is_const(n.r#const)
                    .with_is_in(n.r#in)
                    .with_is_out(n.out)
                    .with_has_constraint(n.constraint.is_some())
                    .with_has_default(n.default.is_some())
            }
            TSTypeAliasDeclaration(n) => {
                data.ts_type_alias_declaration.has_type_parameters = n.type_parameters.is_some();
                data.ts_type_alias_declaration.declare = n.declare;
            }
            TSClassImplements(n) => {
                data.ts_class_implements.has_type_arguments = n.type_arguments.is_some()
            }
            TSInterfaceDeclaration(n) => {
                data.ts_interface_declaration.has_type_parameters = n.type_parameters.is_some();
                data.ts_interface_declaration.has_extends = !n.extends.is_empty();
                data.ts_interface_declaration.declare = n.declare;
            }
            TSPropertySignature(n) => {
                data.ts_property_signature.readonly = n.readonly;
                data.ts_property_signature.optional = n.optional;
            }
            TSIndexSignature(n) => {
                data.ts_index_signature.readonly = n.readonly;
                data.ts_index_signature.is_static = n.r#static;
            }
            TSCallSignatureDeclaration(n) => {
                data.ts_call_signature_declaration.has_return_type = n.return_type.is_some()
            }
            TSMethodSignature(n) => {
                data.ts_method_signature.kind = convert::ts_method_signature_kind(n.kind);
                data.ts_method_signature.optional = n.optional;
            }
            TSConstructSignatureDeclaration(n) => {
                data.ts_construct_signature_declaration.has_return_type = n.return_type.is_some()
            }
            TSInterfaceHeritage(n) => {
                data.ts_interface_heritage.has_type_arguments = n.type_arguments.is_some()
            }
            TSTypePredicate(n) => data.ts_type_predicate.asserts = n.asserts,
            TSExternalModuleDeclaration(n) => {
                data.ts_external_module_declaration.has_body = n.body.is_some();
                data.ts_external_module_declaration.declare = n.declare;
            }
            TSNamespaceDeclaration(n) => {
                data.ts_namespace_declaration.kind = convert::ts_namespace_declaration_kind(n.kind);
                data.ts_namespace_declaration.declare = n.declare;
            }
            TSGlobalDeclaration(n) => {
                data.ts_global_declaration.keyword = types::GlobalKeyword::new()
                    .with_declare(n.declare)
                    .with_global_offset(n.global_span.start - n.span.start)
            }
            TSModuleBlock(n) => {
                data.ts_module_block.has_directives = !n.directives.is_empty();
                data.ts_module_block.has_use_strict =
                    n.directives.iter().any(oxc_ast::ast::Directive::is_use_strict);
            }
            TSTypeQuery(n) => data.ts_type_query.has_type_arguments = n.type_arguments.is_some(),
            TSImportType(n) => data.ts_import_type.has_options = n.options.is_some(),
            TSFunctionType(n) => {
                data.ts_function_type.has_type_parameters = n.type_parameters.is_some()
            }
            TSConstructorType(n) => data.ts_constructor_type.is_abstract = n.r#abstract,
            TSMappedType(n) => {
                data.ts_mapped_type.readonly = convert::mapped_modifier(n.readonly);
                data.ts_mapped_type.optional = convert::mapped_modifier(n.optional);
                data.ts_mapped_type.has_name_type = n.name_type.is_some();
                data.ts_mapped_type.has_type_annotation = n.type_annotation.is_some();
            }
            TSImportEqualsDeclaration(n) => {
                data.ts_import_equals_declaration.kind =
                    convert::import_or_export_kind(n.import_kind)
            }
            JSDocNullableType(n) => data.js_doc_nullable_type.postfix = n.postfix,
            JSDocNonNullableType(n) => data.js_doc_non_nullable_type.postfix = n.postfix,

            // push writes token lengths and interior sizes.
            _ => {}
        }
        data
    }

    // Expression roots have no source_text. Only trust matching widths for
    // ASCII: a decoded JSX entity can have the same UTF-8 width as its spelling.
    // An index name also spans its type and requires a source comparison.
    fn text(&mut self, tag: Tag, span: Span, value: &[u8]) -> Text {
        let prefix = usize::from(tag == Tag::StringLiteral);
        let suffix = usize::from(tag == Tag::StringLiteral);
        let width_matches = span.size() as usize == prefix + value.len() + suffix;
        let plain = match self.source {
            Some(source) if width_matches => {
                let start = span.start as usize + prefix;
                source.as_bytes().get(start..start + value.len()) == Some(value)
            }
            Some(_) => false,
            None => width_matches && value.is_ascii(),
        };
        if plain {
            return Text {
                offset: span.size(),
                len: TextLen::new().with_len(value.len().try_into().unwrap()),
            };
        }
        self.store_text(value)
    }

    fn store_text(&mut self, value: &[u8]) -> Text {
        Text {
            offset: self.append_bytes(value),
            len: TextLen::new()
                .with_len(value.len().try_into().unwrap())
                .with_in_bytes(true),
        }
    }

    fn append_bytes(&mut self, value: &[u8]) -> u32 {
        let offset = self.bytes.len().try_into().unwrap();
        self.bytes.extend_from_slice(value);
        offset
    }

    fn prefixed(&mut self, value: &[u8]) {
        let len = u32::try_from(value.len()).unwrap();
        self.bytes.extend_from_slice(&len.to_ne_bytes());
        self.bytes.extend_from_slice(value);
    }
}

// Use named discriminants rather than relying on the order in either enum.
// The exhaustive match is checked at compile time, never run per node.
macro_rules! tag_table {
    ($($kind:ident $(=> $tag:ident)?),+ $(,)?) => {{
        let mut table = [Tag::Program; AST_TYPE_MAX as usize + 1];
        $(table[AstType::$kind as usize] = tag_table!(@tag $kind $($tag)?);)+
        match AstType::Program { $(AstType::$kind => (),)+ }
        table
    }};
    (@tag $kind:ident) => { Tag::$kind };
    (@tag $kind:ident $tag:ident) => { Tag::$tag };
}

const TAGS: [Tag; AST_TYPE_MAX as usize + 1] = tag_table! {
    Program,
    IdentifierName,
    IdentifierReference,
    BindingIdentifier,
    LabelIdentifier,
    ThisExpression,
    ArrayExpression,
    Elision,
    ObjectExpression,
    ObjectProperty,
    ObjectMethodProperty,
    TemplateLiteral,
    TaggedTemplateExpression,
    TemplateElement,
    ComputedMemberExpression,
    StaticMemberExpression,
    PrivateFieldExpression,
    CallExpression,
    NewExpression,
    ImportMeta,
    NewTarget,
    SpreadElement,
    UpdateExpression,
    UnaryExpression,
    BinaryExpression,
    PrivateInExpression,
    LogicalExpression,
    ConditionalExpression,
    AssignmentExpression,
    ArrayAssignmentTarget,
    ObjectAssignmentTarget,
    AssignmentTargetRest,
    AssignmentTargetWithDefault,
    AssignmentTargetPropertyIdentifier,
    AssignmentTargetPropertyProperty,
    SequenceExpression,
    Super,
    AwaitExpression,
    ChainExpression,
    ParenthesizedExpression,
    Directive,
    Hashbang,
    BlockStatement,
    VariableDeclaration,
    VariableDeclarator,
    EmptyStatement,
    ExpressionStatement,
    IfStatement,
    DoWhileStatement,
    WhileStatement,
    ForStatement,
    ForInStatement,
    ForOfStatement,
    ContinueStatement,
    BreakStatement,
    ReturnStatement,
    WithStatement,
    SwitchStatement,
    SwitchCase,
    LabeledStatement,
    ThrowStatement,
    TryStatement,
    CatchClause,
    CatchParameter,
    DebuggerStatement,
    AssignmentPattern,
    ObjectPattern,
    BindingProperty,
    ArrayPattern,
    BindingRestElement,
    Function,
    FormalParameters,
    FormalParameter,
    FormalParameterRest,
    FunctionBody,
    ArrowFunctionExpression,
    YieldExpression,
    Class,
    ClassBody,
    MethodDefinition,
    PropertyDefinition,
    PrivateIdentifier,
    StaticBlock,
    AccessorProperty,
    ImportExpression,
    ImportDeclaration,
    ImportSpecifier,
    ImportDefaultSpecifier,
    ImportNamespaceSpecifier,
    WithClause,
    ImportAttribute,
    ExportDeclaration,
    ExportNamedDeclaration,
    ExportFromDeclaration,
    ExportDefaultDeclaration,
    ExportAllDeclaration,
    ExportSpecifier,
    V8IntrinsicExpression,
    BooleanLiteral,
    NullLiteral,
    NumericLiteral,
    StringLiteral,
    BigIntLiteral,
    RegExpLiteral,
    JSXElement => JsxElement,
    JSXOpeningElement => JsxOpeningElement,
    JSXClosingElement => JsxClosingElement,
    JSXFragment => JsxFragment,
    JSXOpeningFragment => JsxOpeningFragment,
    JSXClosingFragment => JsxClosingFragment,
    JSXNamespacedName => JsxNamespacedName,
    JSXMemberExpression => JsxMemberExpression,
    JSXExpressionContainer => JsxExpressionContainer,
    JSXEmptyExpression => JsxEmptyExpression,
    JSXAttribute => JsxAttribute,
    JSXSpreadAttribute => JsxSpreadAttribute,
    JSXIdentifier => JsxIdentifier,
    JSXSpreadChild => JsxSpreadChild,
    JSXText => JsxText,
    TSThisParameter => TsThisParameter,
    TSEnumDeclaration => TsEnumDeclaration,
    TSEnumBody => TsEnumBody,
    TSEnumMember => TsEnumMember,
    TSTypeAnnotation => TsTypeAnnotation,
    TSLiteralType => TsLiteralType,
    TSConditionalType => TsConditionalType,
    TSUnionType => TsUnionType,
    TSIntersectionType => TsIntersectionType,
    TSParenthesizedType => TsParenthesizedType,
    TSTypeOperator => TsTypeOperator,
    TSArrayType => TsArrayType,
    TSIndexedAccessType => TsIndexedAccessType,
    TSTupleType => TsTupleType,
    TSNamedTupleMember => TsNamedTupleMember,
    TSOptionalType => TsOptionalType,
    TSRestType => TsRestType,
    TSAnyKeyword => TsAnyKeyword,
    TSStringKeyword => TsStringKeyword,
    TSBooleanKeyword => TsBooleanKeyword,
    TSNumberKeyword => TsNumberKeyword,
    TSNeverKeyword => TsNeverKeyword,
    TSIntrinsicKeyword => TsIntrinsicKeyword,
    TSUnknownKeyword => TsUnknownKeyword,
    TSNullKeyword => TsNullKeyword,
    TSUndefinedKeyword => TsUndefinedKeyword,
    TSVoidKeyword => TsVoidKeyword,
    TSSymbolKeyword => TsSymbolKeyword,
    TSThisType => TsThisType,
    TSObjectKeyword => TsObjectKeyword,
    TSBigIntKeyword => TsBigIntKeyword,
    TSTypeReference => TsTypeReference,
    TSQualifiedName => TsQualifiedName,
    TSTypeParameterInstantiation => TsTypeParameterInstantiation,
    TSTypeParameter => TsTypeParameter,
    TSTypeParameterDeclaration => TsTypeParameterDeclaration,
    TSTypeAliasDeclaration => TsTypeAliasDeclaration,
    TSClassImplements => TsClassImplements,
    TSInterfaceDeclaration => TsInterfaceDeclaration,
    TSInterfaceBody => TsInterfaceBody,
    TSPropertySignature => TsPropertySignature,
    TSIndexSignature => TsIndexSignature,
    TSCallSignatureDeclaration => TsCallSignatureDeclaration,
    TSMethodSignature => TsMethodSignature,
    TSConstructSignatureDeclaration => TsConstructSignatureDeclaration,
    TSIndexSignatureName => TsIndexSignatureName,
    TSInterfaceHeritage => TsInterfaceHeritage,
    TSTypePredicate => TsTypePredicate,
    TSExternalModuleDeclaration => TsExternalModuleDeclaration,
    TSNamespaceDeclaration => TsNamespaceDeclaration,
    TSGlobalDeclaration => TsGlobalDeclaration,
    TSModuleBlock => TsModuleBlock,
    TSTypeLiteral => TsTypeLiteral,
    TSInferType => TsInferType,
    TSTypeQuery => TsTypeQuery,
    TSImportType => TsImportType,
    TSImportTypeQualifiedName => TsImportTypeQualifiedName,
    TSFunctionType => TsFunctionType,
    TSConstructorType => TsConstructorType,
    TSMappedType => TsMappedType,
    TSTemplateLiteralType => TsTemplateLiteralType,
    TSAsExpression => TsAsExpression,
    TSSatisfiesExpression => TsSatisfiesExpression,
    TSTypeAssertion => TsTypeAssertion,
    TSImportEqualsDeclaration => TsImportEqualsDeclaration,
    TSExternalModuleReference => TsExternalModuleReference,
    TSNonNullExpression => TsNonNullExpression,
    Decorator,
    TSExportAssignment => TsExportAssignment,
    TSNamespaceExportDeclaration => TsNamespaceExportDeclaration,
    TSInstantiationExpression => TsInstantiationExpression,
    JSDocNullableType => JsDocNullableType,
    JSDocNonNullableType => JsDocNonNullableType,
    JSDocUnknownType => JsDocUnknownType,
};
