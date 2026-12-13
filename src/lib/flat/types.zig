//! Flat syntax tree ABI. Node indices are positions in a postorder array,
//! independent of Oxc's parser and semantic node IDs.

const std = @import("std");
const ast = @import("oxc").ast;
/// Owned parallel arrays. Release this buffer once with `oxc_flat_free`.
/// Node i is (tags[i], data[i], starts[i]); the root is at len - 1.
/// A subtree of size n ends at its root i and occupies [i + 1 - n, i + 1).
/// Direct children are visited backwards from i - 1 by subtracting each
/// child's size. The order is Oxc visitor order, with structural wrappers
/// and holes, and the index-signature name and its annotation as siblings.
pub const Buffer = extern struct {
    tags: [*]const Tag,
    data: [*]const Data,
    /// Inclusive byte offsets into the original UTF-8 source.
    starts: [*]const u32,
    len: usize,
    /// Exclusive ends for nodes without inline token lengths.
    /// Adjacent duplicates in this stream share one entry. For i = 64*q + r,
    /// use ends[end_bases[q] + popcount(low r+1 bits of end_bits[q]) - 1].
    ends: [*]const u32,
    ends_len: usize,
    /// One entry per 64 nodes, rounded up, including all-inline chunks.
    end_bases: [*]const u32,
    end_bits: [*]const u64,
    bytes: [*]const u8,
    bytes_len: usize,
    /// Source order. Owner IDs refer to flat indices, not parser IDs.
    comments: [*]const ast.Comment,
    comments_len: usize,
};

/// Always-leaf tags precede `program`. An interior tag can have zero children.
/// These discriminants are independent of Oxc's AstType.
///
/// To recover an exclusive end, add the following width to starts[i]:
/// - Before `identifier_name`: data[i].token_len, including recovery spans.
/// - From `identifier_name` up to but excluding `template_element`: use
///   data[i].text.offset only if data[i].text.len.in_bytes is false.
/// For every other node use the compressed end stream described on Buffer.
pub const Tag = enum(u8) {
    this_expression,
    /// The comma token for a hole in an array expression.
    elision,
    import_meta,
    new_target,
    super,
    empty_statement,
    debugger_statement,
    boolean_literal,
    null_literal,
    jsx_opening_fragment,
    jsx_closing_fragment,
    jsx_empty_expression,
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
    js_doc_unknown_type,
    /// Zero-width absent destructuring slot.
    missing_element,
    /// First Text leaf.
    identifier_name,
    identifier_reference,
    binding_identifier,
    label_identifier,
    hashbang,
    private_identifier,
    string_literal,
    big_int_literal,
    jsx_identifier,
    jsx_text,
    /// Original span includes its annotation, which precedes it as a sibling.
    ts_index_signature_name,
    /// First leaf that always uses the compressed end stream.
    template_element,
    numeric_literal,
    reg_exp_literal,
    /// First interior tag.
    program,
    array_expression,
    object_expression,
    object_property,
    object_method_property,
    template_literal,
    tagged_template_expression,
    computed_member_expression,
    static_member_expression,
    private_field_expression,
    call_expression,
    new_expression,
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
    await_expression,
    chain_expression,
    parenthesized_expression,
    /// The last child is a string literal. Its raw inner source is the directive.
    directive,
    block_statement,
    variable_declaration,
    variable_declarator,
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
    jsx_element,
    jsx_opening_element,
    jsx_closing_element,
    jsx_fragment,
    jsx_namespaced_name,
    jsx_member_expression,
    jsx_expression_container,
    jsx_attribute,
    jsx_spread_attribute,
    jsx_spread_child,
    /// The `this` keyword starts at the node start and is four bytes long.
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
    /// Wraps the expression of a computed property or enum key.
    computed_key,
    /// Wraps a base expression and optional type arguments.
    class_heritage,

    pub inline fn isLeaf(self: Tag) bool {
        return @backingInt(self) < @backingInt(Tag.program);
    }

    pub inline fn hasTokenLen(self: Tag) bool {
        return @backingInt(self) < @backingInt(Tag.identifier_name);
    }

    pub inline fn isText(self: Tag) bool {
        return !self.hasTokenLen() and @backingInt(self) < @backingInt(Tag.template_element);
    }

    const ffizz = .{
        .c_macro = "OXC_FLAT_TAG",
        .c_case = .upper,
        .rust_case = .pascal,
        .rust_try_from = true,
    };
};

/// Eight bytes per node. The tag selects the identically named member.
/// Leaves have implicit subtree size 1. For all other tags the first four
/// bytes are the subtree size, including the node itself. Unused bytes are zero.
pub const Data = extern union {
    /// Common prefix of every interior variant. Never read for a leaf.
    subtree_size: u32,
    /// Common prefix of Leaf and BooleanLiteral.
    token_len: u32,
    /// Common view of all Text variants.
    text: Text,
    this_expression: Leaf,
    elision: Leaf,
    import_meta: Leaf,
    new_target: Leaf,
    super: Leaf,
    empty_statement: Leaf,
    debugger_statement: Leaf,
    boolean_literal: BooleanLiteral,
    null_literal: Leaf,
    jsx_opening_fragment: Leaf,
    jsx_closing_fragment: Leaf,
    jsx_empty_expression: Leaf,
    ts_any_keyword: Leaf,
    ts_string_keyword: Leaf,
    ts_boolean_keyword: Leaf,
    ts_number_keyword: Leaf,
    ts_never_keyword: Leaf,
    ts_intrinsic_keyword: Leaf,
    ts_unknown_keyword: Leaf,
    ts_null_keyword: Leaf,
    ts_undefined_keyword: Leaf,
    ts_void_keyword: Leaf,
    ts_symbol_keyword: Leaf,
    ts_this_type: Leaf,
    ts_object_keyword: Leaf,
    ts_big_int_keyword: Leaf,
    js_doc_unknown_type: Leaf,
    missing_element: Leaf,
    identifier_name: Text,
    identifier_reference: Text,
    binding_identifier: Text,
    label_identifier: Text,
    hashbang: Text,
    private_identifier: Text,
    string_literal: Text,
    big_int_literal: Text,
    jsx_identifier: Text,
    jsx_text: Text,
    ts_index_signature_name: Text,
    template_element: TemplateElement,
    numeric_literal: f64,
    reg_exp_literal: RegExpLiteral,
    program: Program,
    array_expression: Interior,
    object_expression: Interior,
    object_property: Shorthand,
    object_method_property: ObjectMethodProperty,
    template_literal: Interior,
    tagged_template_expression: TypeArguments,
    computed_member_expression: MemberExpression,
    static_member_expression: MemberExpression,
    private_field_expression: MemberExpression,
    call_expression: CallExpression,
    new_expression: NewExpression,
    spread_element: Interior,
    update_expression: UpdateExpression,
    unary_expression: UnaryExpression,
    binary_expression: BinaryExpression,
    private_in_expression: Interior,
    logical_expression: LogicalExpression,
    conditional_expression: Interior,
    assignment_expression: AssignmentExpression,
    array_assignment_target: Rest,
    object_assignment_target: Rest,
    assignment_target_rest: Interior,
    assignment_target_with_default: Interior,
    assignment_target_property_identifier: AssignmentTargetPropertyIdentifier,
    assignment_target_property_property: Interior,
    sequence_expression: Interior,
    await_expression: Interior,
    chain_expression: Interior,
    parenthesized_expression: Interior,
    directive: Interior,
    block_statement: Interior,
    variable_declaration: VariableDeclaration,
    variable_declarator: VariableDeclarator,
    expression_statement: Interior,
    if_statement: IfStatement,
    do_while_statement: Interior,
    while_statement: Interior,
    for_statement: ForStatement,
    for_in_statement: Interior,
    for_of_statement: ForOfStatement,
    continue_statement: Jump,
    break_statement: Jump,
    return_statement: ReturnStatement,
    with_statement: Interior,
    switch_statement: Interior,
    switch_case: SwitchCase,
    labeled_statement: Interior,
    throw_statement: Interior,
    try_statement: TryStatement,
    catch_clause: CatchClause,
    catch_parameter: TypeAnnotation,
    assignment_pattern: Interior,
    object_pattern: Rest,
    binding_property: Shorthand,
    array_pattern: Rest,
    binding_rest_element: Interior,
    function: Function,
    formal_parameters: FormalParameters,
    formal_parameter: FormalParameter,
    formal_parameter_rest: TypeAnnotation,
    function_body: Interior,
    arrow_function_expression: ArrowFunctionExpression,
    yield_expression: YieldExpression,
    class: Class,
    class_body: Interior,
    method_definition: MethodDefinition,
    property_definition: PropertyDefinition,
    static_block: Interior,
    accessor_property: AccessorProperty,
    import_expression: ImportExpression,
    import_declaration: ImportDeclaration,
    import_specifier: ModuleSpecifier,
    import_default_specifier: Interior,
    import_namespace_specifier: Interior,
    with_clause: WithClause,
    import_attribute: Interior,
    export_declaration: Interior,
    export_named_declaration: ModuleSpecifier,
    export_from_declaration: ModuleSpecifier,
    export_default_declaration: Interior,
    export_all_declaration: ModuleSpecifier,
    export_specifier: ModuleSpecifier,
    v8_intrinsic_expression: Interior,
    jsx_element: JsxElement,
    jsx_opening_element: TypeArguments,
    jsx_closing_element: Interior,
    jsx_fragment: Interior,
    jsx_namespaced_name: Interior,
    jsx_member_expression: Interior,
    jsx_expression_container: Interior,
    jsx_attribute: JsxAttribute,
    jsx_spread_attribute: Interior,
    jsx_spread_child: Interior,
    ts_this_parameter: TypeAnnotation,
    ts_enum_declaration: TsEnumDeclaration,
    ts_enum_body: Interior,
    ts_enum_member: TsEnumMember,
    ts_type_annotation: Interior,
    ts_literal_type: Interior,
    ts_conditional_type: Interior,
    ts_union_type: Interior,
    ts_intersection_type: Interior,
    ts_parenthesized_type: Interior,
    ts_type_operator: TsTypeOperator,
    ts_array_type: Interior,
    ts_indexed_access_type: Interior,
    ts_tuple_type: Interior,
    ts_named_tuple_member: TsNamedTupleMember,
    ts_optional_type: Interior,
    ts_rest_type: Interior,
    ts_type_reference: TypeArguments,
    ts_qualified_name: Interior,
    ts_type_parameter_instantiation: Interior,
    ts_type_parameter: TsTypeParameter,
    ts_type_parameter_declaration: Interior,
    ts_type_alias_declaration: TypeDeclaration,
    ts_class_implements: TypeArguments,
    ts_interface_declaration: TypeDeclaration,
    ts_interface_body: Interior,
    ts_property_signature: TsPropertySignature,
    ts_index_signature: TsIndexSignature,
    ts_call_signature_declaration: Signature,
    ts_method_signature: TsMethodSignature,
    ts_construct_signature_declaration: Signature,
    ts_interface_heritage: TypeArguments,
    ts_type_predicate: TsTypePredicate,
    ts_external_module_declaration: TsExternalModuleDeclaration,
    ts_namespace_declaration: TsNamespaceDeclaration,
    ts_global_declaration: TsGlobalDeclaration,
    ts_module_block: Interior,
    ts_type_literal: Interior,
    ts_infer_type: Interior,
    ts_type_query: TypeArguments,
    ts_import_type: TsImportType,
    ts_import_type_qualified_name: Interior,
    ts_function_type: TsFunctionType,
    ts_constructor_type: TsConstructorType,
    ts_mapped_type: TsMappedType,
    ts_template_literal_type: Interior,
    ts_as_expression: Interior,
    ts_satisfies_expression: Interior,
    ts_type_assertion: Interior,
    ts_import_equals_declaration: ModuleSpecifier,
    ts_external_module_reference: Interior,
    ts_non_null_expression: Interior,
    decorator: Interior,
    ts_export_assignment: Interior,
    ts_namespace_export_declaration: Interior,
    ts_instantiation_expression: Interior,
    js_doc_nullable_type: JsDocType,
    js_doc_non_nullable_type: JsDocType,
    computed_key: Interior,
    class_heritage: Interior,
};

/// Original span width in bytes, zero for synthetic recovery nodes.
pub const Leaf = extern struct {
    len: u32,
};

pub const BooleanLiteral = extern struct {
    len: u32,
    value: bool,
};

/// When len.in_bytes, read bytes[offset..offset+len.len].
/// Otherwise offset holds the original token
/// width and the value starts at starts[i], plus one for quotes or `#`.
pub const Text = extern struct {
    offset: u32,
    len: TextLen,
};

/// Decoded byte length (WTF-8 for JS strings) and storage selector.
pub const TextLen = packed struct(u32) {
    len: u31,
    in_bytes: bool,
};

/// Pattern bytes begin at offset. Length is little-endian u24. For lengths
/// >= 0xffffff, len is all ones and a native u32 precedes the pattern.
pub const RegExpLiteral = extern struct {
    offset: u32,
    len: [3]u8,
    flags: ast.RegExpFlags,
};

/// At offset: raw, then cooked if present. Each is prefixed by its byte
/// length as an unaligned native-endian u32. Invalid escapes have no cooked value.
pub const TemplateElement = extern struct {
    offset: u32,
    tail: bool,
    has_cooked: bool,
};

/// Explicit FFI encoding rather than Rust's `Option<FileExtension>` niche.
pub const SourceType = extern struct {
    language: ast.Language,
    module_kind: ast.ModuleKind,
    variant: ast.LanguageVariant,
    /// FileExtension discriminant or 255 when no path was supplied.
    extension: u8,
};

pub const Accessibility = enum(u8) {
    no_access,
    private,
    protected,
    public,

    const ffizz = .{ .c_macro = "OXC_FLAT_TAG", .c_case = .upper, .rust_case = .pascal };
};

pub const ImportPhase = enum(u8) {
    no_phase,
    source,
    @"defer",

    const ffizz = .{ .c_macro = "OXC_FLAT_TAG", .c_case = .upper, .rust_case = .pascal };
};

pub const MappedModifier = enum(u8) {
    unmodified,
    plain,
    plus,
    minus,

    const ffizz = .{ .c_macro = "OXC_FLAT_TAG", .c_case = .upper, .rust_case = .pascal };
};

/// The six bytes of `global` start at starts[i] + global_offset.
pub const GlobalKeyword = packed struct(u32) {
    global_offset: u31,
    declare: bool,
};

pub const FunctionFlags = packed struct(u8) {
    is_async: bool,
    generator: bool,
    declare: bool,
    pure: bool,
    pife: bool,
    _: u3,
};

pub const MethodFlags = packed struct(u8) {
    is_static: bool,
    is_override: bool,
    optional: bool,
    _: u5,
};

pub const PropertyFlags = packed struct(u8) {
    is_static: bool,
    is_override: bool,
    optional: bool,
    declare: bool,
    readonly: bool,
    definite: bool,
    _: u2,
};

pub const AccessorFlags = packed struct(u8) {
    is_static: bool,
    is_override: bool,
    definite: bool,
    _: u5,
};

pub const TypeParameterFlags = packed struct(u8) {
    is_const: bool,
    is_in: bool,
    is_out: bool,
    has_constraint: bool,
    has_default: bool,
    _: u3,
};

pub const Interior = extern struct {
    subtree_size: u32,
};

pub const Program = extern struct {
    subtree_size: u32,
    source_type: SourceType,
};

pub const Shorthand = extern struct {
    subtree_size: u32,
    shorthand: bool,
};

pub const ObjectMethodProperty = extern struct {
    subtree_size: u32,
    kind: ast.ObjectMethodKind,
};

pub const TypeArguments = extern struct {
    subtree_size: u32,
    has_type_arguments: bool,
};

pub const MemberExpression = extern struct {
    subtree_size: u32,
    optional: bool,
};

pub const CallExpression = extern struct {
    subtree_size: u32,
    pure: bool,
    optional: bool,
};

pub const NewExpression = extern struct {
    subtree_size: u32,
    pure: bool,
};

pub const UpdateExpression = extern struct {
    subtree_size: u32,
    operator: ast.UpdateOperator,
    prefix: bool,
};

pub const UnaryExpression = extern struct {
    subtree_size: u32,
    operator: ast.UnaryOperator,
};

pub const LogicalExpression = extern struct {
    subtree_size: u32,
    operator: ast.LogicalOperator,
};

pub const BinaryExpression = extern struct {
    subtree_size: u32,
    operator: ast.BinaryOperator,
};

pub const AssignmentExpression = extern struct {
    subtree_size: u32,
    operator: ast.AssignmentOperator,
};

pub const Rest = extern struct {
    subtree_size: u32,
    has_rest: bool,
};

pub const AssignmentTargetPropertyIdentifier = extern struct {
    subtree_size: u32,
    has_init: bool,
};

pub const VariableDeclaration = extern struct {
    subtree_size: u32,
    kind: ast.VariableDeclarationKind,
    declare: bool,
};

pub const VariableDeclarator = extern struct {
    subtree_size: u32,
    definite: bool,
    has_init: bool,
};

pub const IfStatement = extern struct {
    subtree_size: u32,
    has_alternate: bool,
};

pub const ForStatement = extern struct {
    subtree_size: u32,
    has_init: bool,
    has_test: bool,
    has_update: bool,
};

pub const ForOfStatement = extern struct {
    subtree_size: u32,
    is_await: bool,
};

pub const Jump = extern struct {
    subtree_size: u32,
    has_label: bool,
};

pub const ReturnStatement = extern struct {
    subtree_size: u32,
    has_argument: bool,
};

pub const SwitchCase = extern struct {
    subtree_size: u32,
    has_test: bool,
};

pub const TryStatement = extern struct {
    subtree_size: u32,
    has_finalizer: bool,
};

pub const CatchClause = extern struct {
    subtree_size: u32,
    has_param: bool,
};

pub const TypeAnnotation = extern struct {
    subtree_size: u32,
    has_type_annotation: bool,
};

pub const Function = extern struct {
    subtree_size: u32,
    kind: ast.FunctionType,
    flags: FunctionFlags,
};

pub const FormalParameters = extern struct {
    subtree_size: u32,
    kind: ast.FormalParameterKind,
};

pub const FormalParameter = extern struct {
    subtree_size: u32,
    accessibility: Accessibility,
    readonly: bool,
    optional: bool,
    is_override: bool,
};

pub const ArrowFunctionExpression = extern struct {
    subtree_size: u32,
    pure: bool,
    pife: bool,
    is_async: bool,
};

pub const YieldExpression = extern struct {
    subtree_size: u32,
    delegate: bool,
};

pub const Class = extern struct {
    subtree_size: u32,
    kind: ast.ClassType,
    declare: bool,
    is_abstract: bool,
};

pub const MethodDefinition = extern struct {
    subtree_size: u32,
    kind: ast.MethodDefinitionKind,
    method_type: ast.MethodDefinitionType,
    accessibility: Accessibility,
    flags: MethodFlags,
};

pub const PropertyDefinition = extern struct {
    subtree_size: u32,
    kind: ast.PropertyDefinitionType,
    accessibility: Accessibility,
    flags: PropertyFlags,
};

pub const AccessorProperty = extern struct {
    subtree_size: u32,
    kind: ast.AccessorPropertyType,
    accessibility: Accessibility,
    flags: AccessorFlags,
};

pub const ImportExpression = extern struct {
    subtree_size: u32,
    phase: ImportPhase,
    has_options: bool,
};

pub const ImportDeclaration = extern struct {
    subtree_size: u32,
    kind: ast.ImportOrExportKind,
    phase: ImportPhase,
    /// Distinguishes `import {} from "x"` from `import "x"`.
    empty_specifiers: bool,
};

pub const ModuleSpecifier = extern struct {
    subtree_size: u32,
    kind: ast.ImportOrExportKind,
};

pub const WithClause = extern struct {
    subtree_size: u32,
    keyword: ast.WithClauseKeyword,
};

pub const JsxElement = extern struct {
    subtree_size: u32,
    self_closing: bool,
};

pub const JsxAttribute = extern struct {
    subtree_size: u32,
    has_value: bool,
};

pub const TsEnumDeclaration = extern struct {
    subtree_size: u32,
    is_const: bool,
    declare: bool,
};

pub const TsEnumMember = extern struct {
    subtree_size: u32,
    has_initializer: bool,
};

pub const TsTypeOperator = extern struct {
    subtree_size: u32,
    operator: ast.TSTypeOperatorOperator,
};

pub const TsNamedTupleMember = extern struct {
    subtree_size: u32,
    optional: bool,
};

pub const TsTypeParameter = extern struct {
    subtree_size: u32,
    flags: TypeParameterFlags,
};

pub const TypeDeclaration = extern struct {
    subtree_size: u32,
    has_type_parameters: bool,
    declare: bool,
};

pub const TsPropertySignature = extern struct {
    subtree_size: u32,
    readonly: bool,
    optional: bool,
};

pub const TsIndexSignature = extern struct {
    subtree_size: u32,
    readonly: bool,
    is_static: bool,
};

pub const Signature = extern struct {
    subtree_size: u32,
    has_return_type: bool,
};

pub const TsMethodSignature = extern struct {
    subtree_size: u32,
    kind: ast.TSMethodSignatureKind,
    optional: bool,
};

pub const TsTypePredicate = extern struct {
    subtree_size: u32,
    asserts: bool,
};

pub const TsExternalModuleDeclaration = extern struct {
    subtree_size: u32,
    has_body: bool,
    declare: bool,
};

pub const TsNamespaceDeclaration = extern struct {
    subtree_size: u32,
    kind: ast.TSNamespaceDeclarationKind,
    declare: bool,
};

pub const TsGlobalDeclaration = extern struct {
    subtree_size: u32,
    keyword: GlobalKeyword,
};

pub const TsImportType = extern struct {
    subtree_size: u32,
    has_options: bool,
};

pub const TsFunctionType = extern struct {
    subtree_size: u32,
    has_type_parameters: bool,
};

pub const TsConstructorType = extern struct {
    subtree_size: u32,
    is_abstract: bool,
};

pub const TsMappedType = extern struct {
    subtree_size: u32,
    readonly: MappedModifier,
    optional: MappedModifier,
    has_name_type: bool,
    has_type_annotation: bool,
};

pub const JsDocType = extern struct {
    subtree_size: u32,
    postfix: bool,
};

comptime {
    @setEvalBranchQuota(20_000);
    const tags = std.meta.fieldNames(Tag);
    const members = std.meta.fieldNames(Data)[3..];
    if (tags.len != 196 or members.len != tags.len) @compileError("expected one Data member per Tag");
    if (@sizeOf(Data) != 8 or @sizeOf(SourceType) != 4) @compileError("unexpected flat ABI");
    for (tags, members) |tag, member| {
        if (!std.mem.eql(u8, tag, member)) @compileError("expected Data member " ++ tag);
        const kind = @field(Tag, tag);
        const T = @FieldType(Data, tag);
        if (kind.hasTokenLen() != (T == Leaf or T == BooleanLiteral) or kind.isText() != (T == Text))
            @compileError("incorrect leaf storage group for " ++ tag);
        if (kind.isLeaf()) continue;
        if (@offsetOf(T, "subtree_size") != 0 or @FieldType(T, "subtree_size") != u32)
            @compileError("invalid subtree size for " ++ tag);
    }
}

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
    \\/* Pass a live, non-null root. The returned buffer owns all arrays
    \\ * independently of the parser arena. Keep the source for spans and plain text.
    \\ * See Buffer, Tag and Data for indexing and compressed end offsets. */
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
