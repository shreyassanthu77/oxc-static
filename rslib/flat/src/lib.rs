//! Flatten an Oxc program or expression into an owned postorder array.

mod types;

use std::ptr::NonNull;

use oxc_ast::{
    AstKind,
    ast::{Expression, Program},
    ast_kind::AST_TYPE_MAX,
};
use oxc_ast_visit::Visit;
use oxc_span::GetSpan;

use oxc_zig_common::ZigGlobalAlloc;
pub use types::{Buffer, Data, Flags, NoData, Node, Tag};

#[global_allocator]
static ALLOC: ZigGlobalAlloc = ZigGlobalAlloc;

const _: () = assert!(size_of::<Node>() == 16);
const _: () = assert!(size_of::<Data>() == 1);
const _: () = assert!(AST_TYPE_MAX as u16 == Tag::JsDocUnknownType as u16);

/// The caller must keep the parsed program and its source alive during this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_from_program(program: *const Program<'_>) -> Buffer {
    let mut builder = Builder::default();
    builder.visit_program(unsafe { &*program });
    builder.finish()
}

/// The caller must keep the expression and its source alive during this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_from_expression(expr: *const Expression<'_>) -> Buffer {
    let mut builder = Builder::default();
    builder.visit_expression(unsafe { &*expr });
    builder.finish()
}

/// Takes ownership of an unmodified buffer returned by one of the converters.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_free(buffer: Buffer) {
    let nodes = std::ptr::slice_from_raw_parts_mut(buffer.ptr.as_ptr(), buffer.len);
    unsafe { drop(Box::from_raw(nodes)) };
}

#[derive(Default)]
struct Builder {
    nodes: Vec<Node>,
    starts: Vec<usize>,
}

impl Builder {
    fn finish(self) -> Buffer {
        debug_assert!(self.starts.is_empty());
        let nodes = Box::leak(self.nodes.into_boxed_slice());
        Buffer {
            len: nodes.len(),
            ptr: NonNull::from(nodes).cast(),
        }
    }
}

// Only visit the committed tree. Parser node IDs can have gaps or change
// during semantic analysis, so the output position is the sole flat node ID.
impl<'a> Visit<'a> for Builder {
    fn enter_node(&mut self, _: AstKind<'a>) {
        self.starts.push(self.nodes.len());
    }

    fn leave_node(&mut self, kind: AstKind<'a>) {
        let first = self.starts.pop().unwrap();
        let span = kind.span();
        let (data, flags) = node_data(kind);
        self.nodes.push(Node {
            tag: Tag::try_from(kind.ty() as u16).expect("unknown Oxc AST tag"),
            data,
            flags,
            subtree_size: (self.nodes.len() + 1 - first).try_into().unwrap(),
            start: span.start,
            end: span.end,
        });
    }
}

fn node_data(kind: AstKind<'_>) -> (Data, Flags) {
    use AstKind::*;

    let flags = Flags::new();
    // Keep the match exhaustive. A missing value is only valid for a NoData field.
    macro_rules! data {
        ($field:ident) => { data!($field: NoData::None) };
        ($field:ident: $value:expr) => { data!($field: $value, flags) };
        ($field:ident: $value:expr, $flags:expr $(,)?) => {
            (Data { $field: $value }, $flags)
        };
    }

    match kind {
        Program(n) => data!(program: n.source_type.module_kind()),
        IdentifierName(_) => data!(identifier_name),
        IdentifierReference(_) => data!(identifier_reference),
        BindingIdentifier(_) => data!(binding_identifier),
        LabelIdentifier(_) => data!(label_identifier),
        ThisExpression(_) => data!(this_expression),
        ArrayExpression(_) => data!(array_expression),
        Elision(_) => data!(elision),
        ObjectExpression(_) => data!(object_expression),
        ObjectProperty(n) => data!(object_property: n.shorthand),
        ObjectMethodProperty(n) => data!(object_method_property: n.kind),
        TemplateLiteral(_) => data!(template_literal),
        TaggedTemplateExpression(n) => {
            data!(tagged_template_expression: n.type_arguments.is_some())
        }
        TemplateElement(n) => data!(template_element: n.tail),
        ComputedMemberExpression(n) => {
            data!(computed_member_expression: NoData::None, flags.with_optional(n.optional))
        }
        StaticMemberExpression(n) => {
            data!(static_member_expression: NoData::None, flags.with_optional(n.optional))
        }
        PrivateFieldExpression(n) => {
            data!(private_field_expression: NoData::None, flags.with_optional(n.optional))
        }
        CallExpression(n) => data!(call_expression: n.pure, flags.with_optional(n.optional)),
        NewExpression(n) => data!(new_expression: n.pure),
        ImportMeta(_) => data!(import_meta),
        NewTarget(_) => data!(new_target),
        SpreadElement(_) => data!(spread_element),
        UpdateExpression(n) => data!(update_expression: n.operator, flags.with_prefix(n.prefix)),
        UnaryExpression(n) => data!(unary_expression: n.operator),
        BinaryExpression(n) => data!(binary_expression: n.operator),
        PrivateInExpression(_) => data!(private_in_expression),
        LogicalExpression(n) => data!(logical_expression: n.operator),
        ConditionalExpression(_) => data!(conditional_expression),
        AssignmentExpression(n) => data!(assignment_expression: n.operator),
        ArrayAssignmentTarget(n) => data!(array_assignment_target: n.rest.is_some()),
        ObjectAssignmentTarget(n) => data!(object_assignment_target: n.rest.is_some()),
        AssignmentTargetRest(_) => data!(assignment_target_rest),
        AssignmentTargetWithDefault(_) => data!(assignment_target_with_default),
        AssignmentTargetPropertyIdentifier(n) => {
            data!(assignment_target_property_identifier: n.init.is_some())
        }
        AssignmentTargetPropertyProperty(_) => data!(assignment_target_property_property),
        SequenceExpression(_) => data!(sequence_expression),
        Super(_) => data!(super_),
        AwaitExpression(_) => data!(await_expression),
        ChainExpression(_) => data!(chain_expression),
        ParenthesizedExpression(_) => data!(parenthesized_expression),
        Directive(_) => data!(directive),
        Hashbang(_) => data!(hashbang),
        BlockStatement(_) => data!(block_statement),
        VariableDeclaration(n) => {
            data!(variable_declaration: n.kind, flags.with_declare(n.declare))
        }
        VariableDeclarator(n) => {
            data!(variable_declarator: n.definite, flags.with_has_init(n.init.is_some()))
        }
        EmptyStatement(_) => data!(empty_statement),
        ExpressionStatement(_) => data!(expression_statement),
        IfStatement(n) => data!(if_statement: n.alternate.is_some()),
        DoWhileStatement(_) => data!(do_while_statement),
        WhileStatement(_) => data!(while_statement),
        ForStatement(n) => data!(
            for_statement: NoData::None,
            flags
                .with_has_init(n.init.is_some())
                .with_has_test(n.test.is_some())
                .with_has_update(n.update.is_some()),
        ),
        ForInStatement(_) => data!(for_in_statement),
        ForOfStatement(n) => data!(for_of_statement: n.r#await),
        ContinueStatement(n) => data!(continue_statement: n.label.is_some()),
        BreakStatement(n) => data!(break_statement: n.label.is_some()),
        ReturnStatement(n) => data!(return_statement: n.argument.is_some()),
        WithStatement(_) => data!(with_statement),
        SwitchStatement(_) => data!(switch_statement),
        SwitchCase(n) => data!(switch_case: n.test.is_some()),
        LabeledStatement(_) => data!(labeled_statement),
        ThrowStatement(_) => data!(throw_statement),
        TryStatement(n) => data!(try_statement: n.finalizer.is_some()),
        CatchClause(n) => data!(catch_clause: n.param.is_some()),
        CatchParameter(n) => data!(catch_parameter: n.type_annotation.is_some()),
        DebuggerStatement(_) => data!(debugger_statement),
        AssignmentPattern(_) => data!(assignment_pattern),
        ObjectPattern(n) => data!(object_pattern: n.rest.is_some()),
        BindingProperty(n) => data!(binding_property: n.shorthand),
        ArrayPattern(n) => data!(array_pattern: n.rest.is_some()),
        BindingRestElement(_) => data!(binding_rest_element),
        Function(n) => data!(
            function: n.r#type,
            flags
                .with_is_async(n.r#async)
                .with_generator(n.generator)
                .with_declare(n.declare),
        ),
        FormalParameters(n) => data!(formal_parameters: n.kind),
        FormalParameter(n) => data!(formal_parameter: n.readonly, flags.with_optional(n.optional)),
        FormalParameterRest(n) => data!(formal_parameter_rest: n.type_annotation.is_some()),
        FunctionBody(_) => data!(function_body),
        ArrowFunctionExpression(n) => {
            data!(arrow_function_expression: n.pure, flags.with_is_async(n.r#async))
        }
        YieldExpression(n) => data!(yield_expression: n.delegate),
        Class(n) => data!(class: n.r#type, flags.with_declare(n.declare)),
        ClassBody(_) => data!(class_body),
        MethodDefinition(n) => data!(method_definition: n.kind, flags.with_optional(n.optional)),
        PropertyDefinition(n) => {
            data!(property_definition: n.r#type, flags.with_optional(n.optional).with_declare(n.declare))
        }
        PrivateIdentifier(_) => data!(private_identifier),
        StaticBlock(_) => data!(static_block),
        AccessorProperty(n) => data!(accessor_property: n.r#type),
        ImportExpression(n) => data!(import_expression: n.options.is_some()),
        ImportDeclaration(n) => data!(import_declaration: n.import_kind),
        ImportSpecifier(n) => data!(import_specifier: n.import_kind),
        ImportDefaultSpecifier(_) => data!(import_default_specifier),
        ImportNamespaceSpecifier(_) => data!(import_namespace_specifier),
        WithClause(n) => data!(with_clause: n.keyword),
        ImportAttribute(_) => data!(import_attribute),
        ExportDeclaration(_) => data!(export_declaration),
        ExportNamedDeclaration(n) => data!(export_named_declaration: n.export_kind),
        ExportFromDeclaration(n) => data!(export_from_declaration: n.export_kind),
        ExportDefaultDeclaration(_) => data!(export_default_declaration),
        ExportAllDeclaration(n) => data!(export_all_declaration: n.export_kind),
        ExportSpecifier(n) => data!(export_specifier: n.export_kind),
        V8IntrinsicExpression(_) => data!(v8_intrinsic_expression),
        BooleanLiteral(n) => data!(boolean_literal: n.value),
        NullLiteral(_) => data!(null_literal),
        NumericLiteral(_) => data!(numeric_literal),
        StringLiteral(_) => data!(string_literal),
        BigIntLiteral(_) => data!(big_int_literal),
        RegExpLiteral(n) => data!(reg_exp_literal: n.regex.flags),
        JSXElement(n) => data!(jsx_element: n.closing_element.is_none()),
        JSXOpeningElement(n) => data!(jsx_opening_element: n.type_arguments.is_some()),
        JSXClosingElement(_) => data!(jsx_closing_element),
        JSXFragment(_) => data!(jsx_fragment),
        JSXOpeningFragment(_) => data!(jsx_opening_fragment),
        JSXClosingFragment(_) => data!(jsx_closing_fragment),
        JSXNamespacedName(_) => data!(jsx_namespaced_name),
        JSXMemberExpression(_) => data!(jsx_member_expression),
        JSXExpressionContainer(_) => data!(jsx_expression_container),
        JSXEmptyExpression(_) => data!(jsx_empty_expression),
        JSXAttribute(n) => data!(jsx_attribute: n.value.is_some()),
        JSXSpreadAttribute(_) => data!(jsx_spread_attribute),
        JSXIdentifier(_) => data!(jsx_identifier),
        JSXSpreadChild(_) => data!(jsx_spread_child),
        JSXText(_) => data!(jsx_text),
        TSThisParameter(n) => data!(ts_this_parameter: n.type_annotation.is_some()),
        TSEnumDeclaration(n) => {
            data!(ts_enum_declaration: n.r#const, flags.with_declare(n.declare))
        }
        TSEnumBody(_) => data!(ts_enum_body),
        TSEnumMember(n) => data!(ts_enum_member: n.initializer.is_some()),
        TSTypeAnnotation(_) => data!(ts_type_annotation),
        TSLiteralType(_) => data!(ts_literal_type),
        TSConditionalType(_) => data!(ts_conditional_type),
        TSUnionType(_) => data!(ts_union_type),
        TSIntersectionType(_) => data!(ts_intersection_type),
        TSParenthesizedType(_) => data!(ts_parenthesized_type),
        TSTypeOperator(n) => data!(ts_type_operator: n.operator),
        TSArrayType(_) => data!(ts_array_type),
        TSIndexedAccessType(_) => data!(ts_indexed_access_type),
        TSTupleType(_) => data!(ts_tuple_type),
        TSNamedTupleMember(n) => data!(ts_named_tuple_member: n.optional),
        TSOptionalType(_) => data!(ts_optional_type),
        TSRestType(_) => data!(ts_rest_type),
        TSAnyKeyword(_) => data!(ts_any_keyword),
        TSStringKeyword(_) => data!(ts_string_keyword),
        TSBooleanKeyword(_) => data!(ts_boolean_keyword),
        TSNumberKeyword(_) => data!(ts_number_keyword),
        TSNeverKeyword(_) => data!(ts_never_keyword),
        TSIntrinsicKeyword(_) => data!(ts_intrinsic_keyword),
        TSUnknownKeyword(_) => data!(ts_unknown_keyword),
        TSNullKeyword(_) => data!(ts_null_keyword),
        TSUndefinedKeyword(_) => data!(ts_undefined_keyword),
        TSVoidKeyword(_) => data!(ts_void_keyword),
        TSSymbolKeyword(_) => data!(ts_symbol_keyword),
        TSThisType(_) => data!(ts_this_type),
        TSObjectKeyword(_) => data!(ts_object_keyword),
        TSBigIntKeyword(_) => data!(ts_big_int_keyword),
        TSTypeReference(n) => data!(ts_type_reference: n.type_arguments.is_some()),
        TSQualifiedName(_) => data!(ts_qualified_name),
        TSTypeParameterInstantiation(_) => data!(ts_type_parameter_instantiation),
        TSTypeParameter(n) => data!(ts_type_parameter: n.r#const),
        TSTypeParameterDeclaration(_) => data!(ts_type_parameter_declaration),
        TSTypeAliasDeclaration(n) => {
            data!(ts_type_alias_declaration: n.type_parameters.is_some(), flags.with_declare(n.declare))
        }
        TSClassImplements(n) => data!(ts_class_implements: n.type_arguments.is_some()),
        TSInterfaceDeclaration(n) => {
            data!(ts_interface_declaration: n.type_parameters.is_some(), flags.with_declare(n.declare))
        }
        TSInterfaceBody(_) => data!(ts_interface_body),
        TSPropertySignature(n) => {
            data!(ts_property_signature: n.readonly, flags.with_optional(n.optional))
        }
        TSIndexSignature(n) => data!(ts_index_signature: n.readonly),
        TSCallSignatureDeclaration(n) => {
            data!(ts_call_signature_declaration: n.return_type.is_some())
        }
        TSMethodSignature(n) => data!(ts_method_signature: n.kind, flags.with_optional(n.optional)),
        TSConstructSignatureDeclaration(n) => {
            data!(ts_construct_signature_declaration: n.return_type.is_some())
        }
        TSIndexSignatureName(_) => data!(ts_index_signature_name),
        TSInterfaceHeritage(n) => data!(ts_interface_heritage: n.type_arguments.is_some()),
        TSTypePredicate(n) => data!(ts_type_predicate: n.asserts),
        TSExternalModuleDeclaration(n) => {
            data!(ts_external_module_declaration: n.body.is_some(), flags.with_declare(n.declare))
        }
        TSNamespaceDeclaration(n) => {
            data!(ts_namespace_declaration: n.kind, flags.with_declare(n.declare))
        }
        TSGlobalDeclaration(n) => {
            data!(ts_global_declaration: NoData::None, flags.with_declare(n.declare))
        }
        TSModuleBlock(_) => data!(ts_module_block),
        TSTypeLiteral(_) => data!(ts_type_literal),
        TSInferType(_) => data!(ts_infer_type),
        TSTypeQuery(n) => data!(ts_type_query: n.type_arguments.is_some()),
        TSImportType(n) => data!(ts_import_type: n.options.is_some()),
        TSImportTypeQualifiedName(_) => data!(ts_import_type_qualified_name),
        TSFunctionType(n) => data!(ts_function_type: n.type_parameters.is_some()),
        TSConstructorType(n) => data!(ts_constructor_type: n.r#abstract),
        TSMappedType(n) => data!(ts_mapped_type: n.name_type.is_some()),
        TSTemplateLiteralType(_) => data!(ts_template_literal_type),
        TSAsExpression(_) => data!(ts_as_expression),
        TSSatisfiesExpression(_) => data!(ts_satisfies_expression),
        TSTypeAssertion(_) => data!(ts_type_assertion),
        TSImportEqualsDeclaration(n) => data!(ts_import_equals_declaration: n.import_kind),
        TSExternalModuleReference(_) => data!(ts_external_module_reference),
        TSNonNullExpression(_) => data!(ts_non_null_expression),
        Decorator(_) => data!(decorator),
        TSExportAssignment(_) => data!(ts_export_assignment),
        TSNamespaceExportDeclaration(_) => data!(ts_namespace_export_declaration),
        TSInstantiationExpression(_) => data!(ts_instantiation_expression),
        JSDocNullableType(n) => data!(js_doc_nullable_type: n.postfix),
        JSDocNonNullableType(n) => data!(js_doc_non_nullable_type: n.postfix),
        JSDocUnknownType(_) => data!(js_doc_unknown_type),
    }
}
