//! Flat syntax tree ABI. Node indices are positions in a postorder array,
//! independent of Oxc's parser and semantic node IDs.

const std = @import("std");
const ast = @import("oxc").ast;

const ffizz = .{
    .c_type_macro = "OXC_FLAT_TYPE",
    .c_macro_defaults = false,
    .c_preamble =
    \\#include "oxc_parser.h"
    \\
    \\/* Override either macro before including this header to choose your own
    \\ * type and enumerator names. The exported function symbols stay the same. */
    \\#ifndef OXC_FLAT_TYPE
    \\#define OXC_FLAT_TYPE(name) OxcFlat##name
    \\#endif
    \\#ifndef OXC_FLAT_TAG
    \\#define OXC_FLAT_TAG(name) OXC_FLAT_##name
    \\#endif
    \\
    \\/* The data union reuses the operator and declaration enums in oxc_parser.h. */
    \\#define OXC_FLAT_AST_TYPE(name) Oxc##name
    ,
    .c_epilogue =
    \\#undef OXC_FLAT_AST_TYPE
    \\
    \\#ifdef __cplusplus
    \\extern "C" {
    \\#endif
    \\
    \\/* Pass a live, non-null root. The returned postorder buffer owns its nodes
    \\ * independently of the parser arena. Keep the original source for byte spans.
    \\ * Subtree i occupies [i + 1 - ptr[i].subtree_size, i + 1). */
    \\OXC_FLAT_TYPE(Buffer) oxc_flat_from_program(const OxcProgram *program);
    \\OXC_FLAT_TYPE(Buffer) oxc_flat_from_expression(const OxcExpression *expression);
    \\void oxc_flat_free(OXC_FLAT_TYPE(Buffer) buffer);
    \\
    \\#ifdef __cplusplus
    \\}
    \\#endif
    ,
    .imports = .{.{
        .zig = "ast",
        .c_macro = "OXC_FLAT_AST_TYPE",
        .rust_path = "oxc_ast::ast",
    }},
};

/// One 16-byte node, aligned to 4 bytes. All integers use native byte order.
///
/// ```text
/// byte   0     2     3      4              8       12      16
///        | tag | data| flags| subtree_size | start | end   |
/// ```
///
/// Children precede their parent in Oxc visitor order. A node at index `i`
/// ends the contiguous range `[i + 1 - subtree_size, i + 1)`. Its last child
/// is at `i - 1` if it has children. Subtract that child's subtree size to
/// reach the preceding sibling, stopping at the start of the parent range.
pub const Node = extern struct {
    /// Selects the active member of `data`.
    tag: Tag,
    /// One byte at offset 2. No separate union discriminant.
    data: Data,
    /// One byte at offset 3. Bits inapplicable to this tag are zero.
    flags: Flags,
    /// Number of nodes in this subtree, including this node. A leaf has size 1.
    subtree_size: u32,
    /// Inclusive byte offset in the original UTF-8 source.
    start: u32,
    /// Exclusive byte offset. Source text is `source[start..end]`.
    end: u32,

    pub fn text(self: Node, source: []const u8) []const u8 {
        return source[self.start..self.end];
    }
};

/// Read only the member named by `node.tag`. For example, `binary_expression`
/// selects `data.binary_expression`. All members overlap at byte 2 of `Node`.
/// `NoData` leaves the byte zero; flags, children and spans still apply.
pub const Data = extern union {
    program: ast.ModuleKind,
    identifier_name: NoData,
    identifier_reference: NoData,
    binding_identifier: NoData,
    label_identifier: NoData,
    this_expression: NoData,
    array_expression: NoData,
    elision: NoData,
    object_expression: NoData,
    /// Shorthand property (`{x}`).
    object_property: bool,
    object_method_property: ast.ObjectMethodKind,
    template_literal: NoData,
    /// Has type arguments.
    tagged_template_expression: bool,
    /// Last element of the template.
    template_element: bool,
    computed_member_expression: NoData,
    static_member_expression: NoData,
    private_field_expression: NoData,
    /// Marked pure. Optional chaining is in `flags.optional`.
    call_expression: bool,
    /// Marked pure.
    new_expression: bool,
    import_meta: NoData,
    new_target: NoData,
    spread_element: NoData,
    /// See `flags.prefix` for operand position.
    update_expression: ast.UpdateOperator,
    unary_expression: ast.UnaryOperator,
    binary_expression: ast.BinaryOperator,
    private_in_expression: NoData,
    logical_expression: ast.LogicalOperator,
    conditional_expression: NoData,
    assignment_expression: ast.AssignmentOperator,
    /// Has a rest target.
    array_assignment_target: bool,
    /// Has a rest target.
    object_assignment_target: bool,
    assignment_target_rest: NoData,
    assignment_target_with_default: NoData,
    /// Has a default initializer.
    assignment_target_property_identifier: bool,
    assignment_target_property_property: NoData,
    sequence_expression: NoData,
    /// Spelled `super_` in Rust.
    super: NoData,
    await_expression: NoData,
    chain_expression: NoData,
    parenthesized_expression: NoData,
    directive: NoData,
    hashbang: NoData,
    block_statement: NoData,
    variable_declaration: ast.VariableDeclarationKind,
    /// Definite assignment assertion (`!`).
    variable_declarator: bool,
    empty_statement: NoData,
    expression_statement: NoData,
    /// Has an `else` branch.
    if_statement: bool,
    do_while_statement: NoData,
    while_statement: NoData,
    /// See `flags.has_init`, `flags.has_test` and `flags.has_update`.
    for_statement: NoData,
    for_in_statement: NoData,
    /// `for await ... of`.
    for_of_statement: bool,
    /// Has a label.
    continue_statement: bool,
    /// Has a label.
    break_statement: bool,
    /// Has a return value.
    return_statement: bool,
    with_statement: NoData,
    switch_statement: NoData,
    /// Has a test (`case` rather than `default`).
    switch_case: bool,
    labeled_statement: NoData,
    throw_statement: NoData,
    /// Has a `finally` block.
    try_statement: bool,
    /// Has a catch binding.
    catch_clause: bool,
    /// Has a type annotation.
    catch_parameter: bool,
    debugger_statement: NoData,
    assignment_pattern: NoData,
    /// Has a rest binding.
    object_pattern: bool,
    /// Shorthand binding.
    binding_property: bool,
    /// Has a rest binding.
    array_pattern: bool,
    binding_rest_element: NoData,
    function: ast.FunctionType,
    formal_parameters: ast.FormalParameterKind,
    /// Readonly parameter property.
    formal_parameter: bool,
    /// Has a type annotation.
    formal_parameter_rest: bool,
    function_body: NoData,
    /// Marked pure.
    arrow_function_expression: bool,
    /// Delegating `yield*`.
    yield_expression: bool,
    /// Spelled `class_` in C++.
    class: ast.ClassType,
    class_body: NoData,
    method_definition: ast.MethodDefinitionKind,
    property_definition: ast.PropertyDefinitionType,
    private_identifier: NoData,
    static_block: NoData,
    accessor_property: ast.AccessorPropertyType,
    /// Has an options argument.
    import_expression: bool,
    import_declaration: ast.ImportOrExportKind,
    import_specifier: ast.ImportOrExportKind,
    import_default_specifier: NoData,
    import_namespace_specifier: NoData,
    with_clause: ast.WithClauseKeyword,
    import_attribute: NoData,
    export_declaration: NoData,
    export_named_declaration: ast.ImportOrExportKind,
    export_from_declaration: ast.ImportOrExportKind,
    export_default_declaration: NoData,
    export_all_declaration: ast.ImportOrExportKind,
    export_specifier: ast.ImportOrExportKind,
    v8_intrinsic_expression: NoData,
    /// Literal value.
    boolean_literal: bool,
    null_literal: NoData,
    numeric_literal: NoData,
    string_literal: NoData,
    big_int_literal: NoData,
    reg_exp_literal: ast.RegExpFlags,
    /// Self-closing element.
    jsx_element: bool,
    /// Has type arguments.
    jsx_opening_element: bool,
    jsx_closing_element: NoData,
    jsx_fragment: NoData,
    jsx_opening_fragment: NoData,
    jsx_closing_fragment: NoData,
    jsx_namespaced_name: NoData,
    jsx_member_expression: NoData,
    jsx_expression_container: NoData,
    jsx_empty_expression: NoData,
    /// Has an explicit value.
    jsx_attribute: bool,
    jsx_spread_attribute: NoData,
    jsx_identifier: NoData,
    jsx_spread_child: NoData,
    jsx_text: NoData,
    /// Has a type annotation.
    ts_this_parameter: bool,
    /// `const enum`.
    ts_enum_declaration: bool,
    ts_enum_body: NoData,
    /// Has an initializer.
    ts_enum_member: bool,
    ts_type_annotation: NoData,
    ts_literal_type: NoData,
    ts_conditional_type: NoData,
    ts_union_type: NoData,
    ts_intersection_type: NoData,
    ts_parenthesized_type: NoData,
    ts_type_operator: ast.TSTypeOperatorOperator,
    ts_array_type: NoData,
    ts_indexed_access_type: NoData,
    ts_tuple_type: NoData,
    /// Optional tuple element.
    ts_named_tuple_member: bool,
    ts_optional_type: NoData,
    ts_rest_type: NoData,
    ts_any_keyword: NoData,
    ts_string_keyword: NoData,
    ts_boolean_keyword: NoData,
    ts_number_keyword: NoData,
    ts_never_keyword: NoData,
    ts_intrinsic_keyword: NoData,
    ts_unknown_keyword: NoData,
    ts_null_keyword: NoData,
    ts_undefined_keyword: NoData,
    ts_void_keyword: NoData,
    ts_symbol_keyword: NoData,
    ts_this_type: NoData,
    ts_object_keyword: NoData,
    ts_big_int_keyword: NoData,
    /// Has type arguments.
    ts_type_reference: bool,
    ts_qualified_name: NoData,
    ts_type_parameter_instantiation: NoData,
    /// `const` type parameter.
    ts_type_parameter: bool,
    ts_type_parameter_declaration: NoData,
    /// Has type parameters.
    ts_type_alias_declaration: bool,
    /// Has type arguments.
    ts_class_implements: bool,
    /// Has type parameters.
    ts_interface_declaration: bool,
    ts_interface_body: NoData,
    /// Readonly property.
    ts_property_signature: bool,
    /// Readonly index signature.
    ts_index_signature: bool,
    /// Has a return type.
    ts_call_signature_declaration: bool,
    ts_method_signature: ast.TSMethodSignatureKind,
    /// Has a return type.
    ts_construct_signature_declaration: bool,
    ts_index_signature_name: NoData,
    /// Has type arguments.
    ts_interface_heritage: bool,
    /// `asserts` predicate.
    ts_type_predicate: bool,
    /// Has a module body.
    ts_external_module_declaration: bool,
    ts_namespace_declaration: ast.TSNamespaceDeclarationKind,
    ts_global_declaration: NoData,
    ts_module_block: NoData,
    ts_type_literal: NoData,
    ts_infer_type: NoData,
    /// Has type arguments.
    ts_type_query: bool,
    /// Has an options argument.
    ts_import_type: bool,
    ts_import_type_qualified_name: NoData,
    /// Has type parameters.
    ts_function_type: bool,
    /// Abstract constructor.
    ts_constructor_type: bool,
    /// Remaps keys with an `as` clause.
    ts_mapped_type: bool,
    ts_template_literal_type: NoData,
    ts_as_expression: NoData,
    ts_satisfies_expression: NoData,
    ts_type_assertion: NoData,
    ts_import_equals_declaration: ast.ImportOrExportKind,
    ts_external_module_reference: NoData,
    ts_non_null_expression: NoData,
    decorator: NoData,
    ts_export_assignment: NoData,
    ts_namespace_export_declaration: NoData,
    ts_instantiation_expression: NoData,
    /// Postfix `?`.
    js_doc_nullable_type: bool,
    /// Postfix `!`.
    js_doc_non_nullable_type: bool,
    js_doc_unknown_type: NoData,
};

/// One initialized zero byte for a tag without an inline payload.
pub const NoData = enum(u8) {
    none = 0,

    const ffizz = .{
        .c_macro = "OXC_FLAT_TAG",
        .c_case = .upper,
        .rust_case = .pascal,
    };
};

comptime {
    const tags = std.meta.fieldNames(Tag);
    const fields = std.meta.fieldNames(Data);
    if (tags.len != fields.len) @compileError("expected one Data member per Tag");
    for (tags, fields) |tag, field| {
        if (!std.mem.eql(u8, tag, field)) @compileError("expected Data member " ++ tag);
    }
}

/// Bit positions run from least significant (0) to most significant (7).
pub const Flags = packed struct(u8) {
    /// Bit 0: prefix update (`++x` rather than `x++`).
    prefix: bool,
    /// Bit 1: optional call, member, parameter or signature.
    optional: bool,
    /// Bit 2: ambient declaration.
    declare: bool,
    /// Bit 3: async function or arrow function.
    is_async: bool,
    /// Bit 4: generator function.
    generator: bool,
    /// Bit 5: variable declarator or `for` loop has an initializer.
    has_init: bool,
    /// Bit 6: `for` loop has a test expression.
    has_test: bool,
    /// Bit 7: `for` loop has an update expression.
    has_update: bool,
};

/// An owned array independent of the parse arena. Keep the original source
/// separately to resolve spans. Release the buffer once with `oxc_flat_free`.
pub const Buffer = extern struct {
    /// Contiguous nodes. The root is the last entry.
    ptr: [*]const Node,
    /// Node count, not a byte length.
    len: usize,
};

/// Discriminants match oxc_ast::AstType in 0.161.
pub const Tag = enum(u16) {
    program = 0,
    identifier_name,
    identifier_reference,
    binding_identifier,
    label_identifier,
    this_expression,
    array_expression,
    elision,
    object_expression,
    object_property,
    object_method_property,
    template_literal,
    tagged_template_expression,
    template_element,
    computed_member_expression,
    static_member_expression,
    private_field_expression,
    call_expression,
    new_expression,
    import_meta,
    new_target,
    spread_element,
    update_expression,
    unary_expression,
    binary_expression,
    private_in_expression,
    logical_expression,
    conditional_expression,
    assignment_expression,
    array_assignment_target,
    object_assignment_target,
    assignment_target_rest,
    assignment_target_with_default,
    assignment_target_property_identifier,
    assignment_target_property_property,
    sequence_expression,
    super,
    await_expression,
    chain_expression,
    parenthesized_expression,
    directive,
    hashbang,
    block_statement,
    variable_declaration,
    variable_declarator,
    empty_statement,
    expression_statement,
    if_statement,
    do_while_statement,
    while_statement,
    for_statement,
    for_in_statement,
    for_of_statement,
    continue_statement,
    break_statement,
    return_statement,
    with_statement,
    switch_statement,
    switch_case,
    labeled_statement,
    throw_statement,
    try_statement,
    catch_clause,
    catch_parameter,
    debugger_statement,
    assignment_pattern,
    object_pattern,
    binding_property,
    array_pattern,
    binding_rest_element,
    function,
    formal_parameters,
    formal_parameter,
    formal_parameter_rest,
    function_body,
    arrow_function_expression,
    yield_expression,
    class,
    class_body,
    method_definition,
    property_definition,
    private_identifier,
    static_block,
    accessor_property,
    import_expression,
    import_declaration,
    import_specifier,
    import_default_specifier,
    import_namespace_specifier,
    with_clause,
    import_attribute,
    export_declaration,
    export_named_declaration,
    export_from_declaration,
    export_default_declaration,
    export_all_declaration,
    export_specifier,
    v8_intrinsic_expression,
    boolean_literal,
    null_literal,
    numeric_literal,
    string_literal,
    big_int_literal,
    reg_exp_literal,
    jsx_element,
    jsx_opening_element,
    jsx_closing_element,
    jsx_fragment,
    jsx_opening_fragment,
    jsx_closing_fragment,
    jsx_namespaced_name,
    jsx_member_expression,
    jsx_expression_container,
    jsx_empty_expression,
    jsx_attribute,
    jsx_spread_attribute,
    jsx_identifier,
    jsx_spread_child,
    jsx_text,
    ts_this_parameter,
    ts_enum_declaration,
    ts_enum_body,
    ts_enum_member,
    ts_type_annotation,
    ts_literal_type,
    ts_conditional_type,
    ts_union_type,
    ts_intersection_type,
    ts_parenthesized_type,
    ts_type_operator,
    ts_array_type,
    ts_indexed_access_type,
    ts_tuple_type,
    ts_named_tuple_member,
    ts_optional_type,
    ts_rest_type,
    ts_any_keyword,
    ts_string_keyword,
    ts_boolean_keyword,
    ts_number_keyword,
    ts_never_keyword,
    ts_intrinsic_keyword,
    ts_unknown_keyword,
    ts_null_keyword,
    ts_undefined_keyword,
    ts_void_keyword,
    ts_symbol_keyword,
    ts_this_type,
    ts_object_keyword,
    ts_big_int_keyword,
    ts_type_reference,
    ts_qualified_name,
    ts_type_parameter_instantiation,
    ts_type_parameter,
    ts_type_parameter_declaration,
    ts_type_alias_declaration,
    ts_class_implements,
    ts_interface_declaration,
    ts_interface_body,
    ts_property_signature,
    ts_index_signature,
    ts_call_signature_declaration,
    ts_method_signature,
    ts_construct_signature_declaration,
    ts_index_signature_name,
    ts_interface_heritage,
    ts_type_predicate,
    ts_external_module_declaration,
    ts_namespace_declaration,
    ts_global_declaration,
    ts_module_block,
    ts_type_literal,
    ts_infer_type,
    ts_type_query,
    ts_import_type,
    ts_import_type_qualified_name,
    ts_function_type,
    ts_constructor_type,
    ts_mapped_type,
    ts_template_literal_type,
    ts_as_expression,
    ts_satisfies_expression,
    ts_type_assertion,
    ts_import_equals_declaration,
    ts_external_module_reference,
    ts_non_null_expression,
    decorator,
    ts_export_assignment,
    ts_namespace_export_declaration,
    ts_instantiation_expression,
    js_doc_nullable_type,
    js_doc_non_nullable_type,
    js_doc_unknown_type,

    const ffizz = .{
        .c_macro = "OXC_FLAT_TAG",
        .c_case = .upper,
        .rust_case = .pascal,
        .rust_try_from = true,
    };
};
