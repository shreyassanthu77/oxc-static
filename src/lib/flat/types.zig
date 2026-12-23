//! Flat syntax tree ABI. Node indices are positions in a postorder array,
//! independent of Oxc's parser and semantic node IDs.

const std = @import("std");

/// Byte span `[start, end)` into the original UTF-8 source.
pub const Span = extern struct {
    start: u32,
    end: u32,

    pub fn text(self: Span, source: []const u8) []const u8 {
        return source[self.start..self.end];
    }
};

/// Postorder index of a node in a flat syntax tree buffer.
pub const Node = enum(u32) {
    _,

    pub inline fn index(self: Node) usize {
        return @backingInt(self);
    }

    pub inline fn from(i: usize) Node {
        return @fromBackingInt(@as(u32, @intCast(i)));
    }

    pub inline fn opt(self: Node) OptNode {
        return OptNode.from(self);
    }
};

/// Optional postorder node index, using `0xffff_ffff` as the absent sentinel.
pub const OptNode = enum(u32) {
    none = 0xffff_ffff,
    _,

    pub inline fn from(n: ?Node) OptNode {
        return if (n) |v| @fromBackingInt(@backingInt(v)) else .none;
    }

    pub inline fn unwrap(self: OptNode) ?Node {
        return if (self == .none) null else @fromBackingInt(@backingInt(self));
    }

    pub inline fn isNone(self: OptNode) bool {
        return self == .none;
    }

    const ffizz = .{ .c_macro = "OXC_FLAT_TAG", .c_case = .upper, .rust_case = .upper };
};

/// Postorder index of a node in a flat regex buffer.
pub const RegexNode = enum(u32) {
    _,

    pub inline fn index(self: RegexNode) usize {
        return @backingInt(self);
    }

    pub inline fn from(i: usize) RegexNode {
        return @fromBackingInt(@as(u32, @intCast(i)));
    }

    pub inline fn opt(self: RegexNode) OptRegexNode {
        return OptRegexNode.from(self);
    }
};

/// Optional postorder regex node index, using `0xffff_ffff` as the absent sentinel.
pub const OptRegexNode = enum(u32) {
    none = 0xffff_ffff,
    _,

    pub inline fn from(n: ?RegexNode) OptRegexNode {
        return if (n) |v| @fromBackingInt(@backingInt(v)) else .none;
    }

    pub inline fn unwrap(self: OptRegexNode) ?RegexNode {
        return if (self == .none) null else @fromBackingInt(@backingInt(self));
    }

    pub inline fn isNone(self: OptRegexNode) bool {
        return self == .none;
    }

    const ffizz = .{ .c_macro = "OXC_FLAT_REGEX_NODE", .c_case = .upper, .rust_case = .upper };
};

/// Interned identifier handle. Values `< predefined_count` refer to fixed
/// compiler-significant names; higher values index `Buffer.atoms[id - predefined_count]`.
pub const AtomId = enum(u32) {
    empty = 0,
    arguments = 1,
    eval = 2,
    default = 3,
    prototype = 4,
    constructor = 5,
    then = 6,
    length = 7,
    undefined = 8,
    nan = 9,
    infinity = 10,
    global_this = 11,
    symbol = 12,
    object = 13,
    function = 14,
    array = 15,
    promise = 16,
    this = 17,
    get = 18,
    set = 19,
    await = 20,
    // Strict-mode reserved words occupy the contiguous range [21..=29].
    let = 21,
    static = 22,
    yield = 23,
    implements = 24,
    interface = 25,
    package = 26,
    private = 27,
    protected = 28,
    public = 29,
    value_of = 30,
    to_string = 31,
    _,

    pub const predefined_count: u32 = 32;

    pub const predefined_texts: [predefined_count][]const u8 = .{
        "",
        "arguments",
        "eval",
        "default",
        "prototype",
        "constructor",
        "then",
        "length",
        "undefined",
        "NaN",
        "Infinity",
        "globalThis",
        "Symbol",
        "Object",
        "Function",
        "Array",
        "Promise",
        "this",
        "get",
        "set",
        "await",
        "let",
        "static",
        "yield",
        "implements",
        "interface",
        "package",
        "private",
        "protected",
        "public",
        "valueOf",
        "toString",
    };

    pub const predefined_hashes: [predefined_count]u64 = blk: {
        @setEvalBranchQuota(10_000);
        var hashes: [predefined_count]u64 = undefined;
        for (predefined_texts, 0..) |s, i| {
            hashes[i] = std.hash.Wyhash.hash(0, s);
        }
        break :blk hashes;
    };

    pub inline fn raw(self: AtomId) u32 {
        return @backingInt(self);
    }

    pub inline fn fromRaw(v: u32) AtomId {
        return @fromBackingInt(v);
    }

    pub inline fn fromDynamicIndex(i: usize) AtomId {
        return @fromBackingInt(@as(u32, @intCast(i)) + predefined_count);
    }

    pub inline fn isPredefined(self: AtomId) bool {
        return @backingInt(self) < predefined_count;
    }

    pub inline fn dynamicIndex(self: AtomId) usize {
        std.debug.assert(!self.isPredefined());
        return @backingInt(self) - predefined_count;
    }

    pub inline fn predefinedText(self: AtomId) ?[]const u8 {
        const idx = @backingInt(self);
        return if (idx < predefined_count) predefined_texts[idx] else null;
    }

    pub inline fn predefinedHash(self: AtomId) ?u64 {
        const idx = @backingInt(self);
        return if (idx < predefined_count) predefined_hashes[idx] else null;
    }

    pub inline fn isStrictModeReserved(self: AtomId) bool {
        const idx = @backingInt(self);
        return idx >= @backingInt(AtomId.let) and idx <= @backingInt(AtomId.public);
    }

    pub fn lookupPredefined(bytes: []const u8) ?AtomId {
        for (predefined_texts, 0..) |s, i| {
            if (std.mem.eql(u8, bytes, s)) return @fromBackingInt(@as(u32, @intCast(i)));
        }
        return null;
    }

    const ffizz = .{ .c_macro = "OXC_FLAT_ATOM", .c_case = .upper, .rust_case = .upper };
};

/// Dynamic interned identifier entry in `Buffer.atoms`.
/// UTF-8 bytes live at `Buffer.bytes[offset..offset + len]`.
/// `hash` is `Wyhash(0, bytes)`.
pub const Atom = extern struct {
    hash: u64,
    offset: u32,
    len: u32,
};

/// File-level feature flags collected during parsing.
pub const ParseFlags = packed struct(u32) {
    has_eval: bool = false,
    has_with: bool = false,
    has_decorators: bool = false,
    has_jsx: bool = false,
    has_ts_syntax: bool = false,
    has_ambient: bool = false,
    has_use_strict: bool = false,
    _: u25 = 0,
};

/// Counts and fast-path flags collected during parsing for one-shot pre-allocation.
pub const ParseStats = extern struct {
    scopes: u32 = 0,
    bindings: u32 = 0,
    references: u32 = 0,
    flags: ParseFlags = .{},
};

/// Parallel arrays owned by the parse result.
/// Node i is (tags[i], data[i], starts[i]); the root is at len - 1.
/// A subtree of size n ends at its root i and occupies [i + 1 - n, i + 1).
/// Direct children are visited backwards from i - 1 by subtracting each
/// child's size. The order is Oxc visitor order, with structural wrappers
/// and holes, and the index-signature name and its annotation as siblings.
pub const Buffer = extern struct {
    tags: [*]Tag,
    data: [*]Data,
    /// Inclusive byte offsets into the original UTF-8 source.
    starts: [*]u32,
    len: usize,
    /// Exclusive ends for nodes without inline token lengths.
    /// Adjacent duplicates in this stream share one entry. For i = 64*q + r,
    /// use ends[end_bases[q] + popcount(low r+1 bits of end_bits[q]) - 1].
    ends: [*]u32,
    ends_len: usize,
    /// One entry per 64 nodes, rounded up, including all-inline chunks.
    end_bases: [*]u32,
    end_bits: [*]u64,
    bytes: [*]u8,
    bytes_len: usize,
    /// Dynamic interned identifiers (`AtomId` values >= `AtomId.predefined_count`).
    atoms: [*]Atom,
    atoms_len: usize,
    /// Source order. Owner IDs refer to flat indices, not parser IDs.
    comments: [*]Comment,
    comments_len: usize,
};

/// Parallel postorder arrays for parsed regular expression ASTs.
/// Multiple regexes in one JS/TS file share one RegexBuffer; each RegExpLiteral
/// stores the postorder root of its own Pattern subtree.
pub const RegexBuffer = extern struct {
    tags: [*]RegexTag,
    data: [*]RegexData,
    /// Byte spans into the original source (or pattern buffer for standalone parseRegex).
    spans: [*]Span,
    len: usize,
    /// Pool for group names, unicode property names/values, and quantifier bounds.
    bytes: [*]u8,
    bytes_len: usize,
};

/// Options for parsing a program or expression.
pub const Options = extern struct {
    source_type: SourceType = .mjs,
    /// Parse and validate regex patterns into `ParseResult.regex`.
    parse_regular_expression: bool = false,
    allow_return_outside_function: bool = false,
    preserve_parens: bool = true,
    allow_v8_intrinsics: bool = false,
    /// Collect static import/export module records (keep the source alive until deinit).
    /// Ignored when parsing an expression.
    module_record: bool = true,
};

/// Release once with `oxc_flat_free`, including on error.
pub const ParseResult = extern struct {
    buffer: Buffer,
    regex: RegexBuffer,
    stats: ParseStats,
    allocator: ?*anyopaque,
    diagnostics_ptr: ?[*]const Diagnostic,
    diagnostics_len: usize,
    module_record: ?*const ModuleRecord,
    panicked: bool,
    is_flow_language: bool,
};

/// Release once with `oxc_flat_regex_free`, including on error.
pub const RegexParseResult = extern struct {
    buffer: RegexBuffer,
    allocator: ?*anyopaque,
    diagnostics_ptr: ?[*]const Diagnostic,
    diagnostics_len: usize,
};

pub const Diagnostic = extern struct {
    message: Str,
    help: Str,
    labels_ptr: ?[*]const LabeledSpan,
    labels_len: usize,
    severity: Severity,

    pub fn labels(self: Diagnostic) []const LabeledSpan {
        return sliceOf(LabeledSpan, self.labels_ptr, self.labels_len);
    }
};

pub const Severity = enum(u8) {
    warning,
    @"error",
    advice,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_SEVERITY", .c_case = .upper, .rust_case = .pascal };
};

pub const LabeledSpan = extern struct {
    span: Span,
    label: Str,
    primary: bool,
};

pub const ModuleRecord = extern struct {
    has_module_syntax: bool,
    import_entries_ptr: ?[*]const ImportEntry,
    import_entries_len: usize,
    local_export_entries_ptr: ?[*]const ExportEntry,
    local_export_entries_len: usize,
    indirect_export_entries_ptr: ?[*]const ExportEntry,
    indirect_export_entries_len: usize,
    star_export_entries_ptr: ?[*]const ExportEntry,
    star_export_entries_len: usize,
    dynamic_imports_ptr: ?[*]const DynamicImport,
    dynamic_imports_len: usize,
    import_metas_ptr: ?[*]const Span,
    import_metas_len: usize,

    pub fn importEntries(self: *const ModuleRecord) []const ImportEntry {
        return sliceOf(ImportEntry, self.import_entries_ptr, self.import_entries_len);
    }

    pub fn localExportEntries(self: *const ModuleRecord) []const ExportEntry {
        return sliceOf(ExportEntry, self.local_export_entries_ptr, self.local_export_entries_len);
    }

    pub fn indirectExportEntries(self: *const ModuleRecord) []const ExportEntry {
        return sliceOf(ExportEntry, self.indirect_export_entries_ptr, self.indirect_export_entries_len);
    }

    pub fn starExportEntries(self: *const ModuleRecord) []const ExportEntry {
        return sliceOf(ExportEntry, self.star_export_entries_ptr, self.star_export_entries_len);
    }

    pub fn dynamicImports(self: *const ModuleRecord) []const DynamicImport {
        return sliceOf(DynamicImport, self.dynamic_imports_ptr, self.dynamic_imports_len);
    }

    pub fn importMetas(self: *const ModuleRecord) []const Span {
        return sliceOf(Span, self.import_metas_ptr, self.import_metas_len);
    }
};

pub const DynamicImport = extern struct {
    span: Span,
    module_request: Span,
};

pub const ImportEntry = extern struct {
    statement_span: Span,
    module_request: NameSpan,
    import_name_tag: ImportNameTag,
    import_name: NamePayload,
    local_name: NameSpan,
    is_type: bool,
};

pub const ExportEntry = extern struct {
    span: Span,
    statement_span: Span,
    /// Absent when name.ptr is null.
    module_request: NameSpan,
    import_name_tag: ExportImportNameTag,
    import_name: NamePayload,
    export_name_tag: ExportNameTag,
    export_name: NamePayload,
    local_name_tag: ExportNameTag,
    local_name: NamePayload,
    is_type: bool,
};

pub const ImportNameTag = enum(u8) {
    name,
    namespace_object,
    default,
    source,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_IMPORT_NAME", .c_case = .upper, .rust_case = .pascal };
};

pub const ExportImportNameTag = enum(u8) {
    name,
    all,
    all_but_default,
    null,
    source,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_EXPORT_IMPORT_NAME", .c_case = .upper, .rust_case = .pascal };
};

pub const ExportNameTag = enum(u8) {
    name,
    default,
    null,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_EXPORT_NAME", .c_case = .upper, .rust_case = .pascal };
};

/// `name` for named bindings and default local names, `span` for source
/// and other default names. Remaining tags have no payload.
pub const NamePayload = extern union {
    name: NameSpan,
    span: Span,
};

pub const NameSpan = extern struct {
    span: Span,
    name: Str,

    pub fn get(self: *const NameSpan) ?*const NameSpan {
        return if (self.name.ptr == null) null else self;
    }
};

pub const Str = extern struct {
    ptr: ?[*]const u8,
    len: usize,

    pub fn slice(self: Str) []const u8 {
        return sliceOf(u8, self.ptr, self.len);
    }
};

fn sliceOf(comptime T: type, ptr: ?[*]const T, len: usize) []const T {
    if (len == 0) return &.{};
    return ptr.?[0..len];
}

pub const Comment = extern struct {
    span: Span,
    /// Flat node index of the owning node (not an Oxc parser/semantic ID).
    node: Node,
    attached_to: u32,
    placement: CommentPlacement,
    kind: CommentKind,
    position: CommentPosition,
    newlines: CommentNewlines,
    content: CommentContent,
};

pub const CommentPlacement = enum(u8) {
    leading = 0,
    trailing = 1,
    dangling = 2,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_COMMENT_PLACEMENT", .c_case = .upper, .rust_case = .pascal };
};

pub const CommentKind = enum(u8) {
    line = 0,
    single_line_block = 1,
    multi_line_block = 2,
    html_open = 4,
    html_close = 3,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_COMMENT_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const CommentPosition = enum(u8) {
    leading = 0,
    trailing = 1,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_COMMENT_POSITION", .c_case = .upper, .rust_case = .pascal };
};

pub const CommentNewlines = packed struct(u8) {
    leading: bool = false,
    trailing: bool = false,
    _: u6 = 0,
};

pub const CommentContent = enum(u8) {
    none = 0,
    legal = 1,
    jsdoc = 2,
    jsdoc_legal = 3,
    pure = 4,
    pure_not_applied = 5,
    no_side_effects = 6,
    no_side_effects_not_applied = 7,
    webpack = 8,
    vite = 9,
    coverage_ignore = 10,
    turbopack = 11,
    coverage_ignore_file = 12,
    property_key = 13,
    no_inline = 14,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_COMMENT_CONTENT", .c_case = .upper, .rust_case = .pascal };
};

/// Always-leaf tags precede `program`. An interior tag can have zero children.
/// These discriminants are independent of Oxc's AstType.
///
/// To recover an exclusive end, add the following width to starts[i]:
/// - Before `hashbang` (token leaves and `Ident` leaves): `data[i].token_len`,
///   including recovery spans and escaped identifiers.
/// - From `hashbang` up to but excluding `template_element` (`Text` leaves):
///   `data[i].text.offset` only if `data[i].text.len.in_bytes` is false.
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
    /// First Ident leaf (stores `Ident { token_len, atom }`).
    identifier_name,
    identifier_reference,
    binding_identifier,
    label_identifier,
    private_identifier,
    jsx_identifier,
    /// Original span is just the identifier; its annotation follows as a sibling.
    ts_index_signature_name,
    /// First Text leaf (stores `Text { offset, len }`).
    hashbang,
    string_literal,
    big_int_literal,
    jsx_text,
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
    /// Wraps non-empty arguments of `call_expression`, `new_expression`, or `v8_intrinsic_expression`.
    argument_list,
    /// Wraps non-empty decorators of a class, class element, or formal parameter.
    decorator_list,
    /// Wraps non-empty `ts_class_implements` clauses of a class.
    implements_list,
    /// Wraps non-empty `ts_interface_heritage` clauses of an interface.
    extends_list,
    /// Wraps non-empty import/export specifiers.
    specifier_list,
    /// Wraps non-empty leading directives of `program`, `function_body`, or `ts_module_block`.
    directive_list,

    pub inline fn isLeaf(self: Tag) bool {
        return @backingInt(self) < @backingInt(Tag.program);
    }

    pub inline fn hasTokenLen(self: Tag) bool {
        return @backingInt(self) < @backingInt(Tag.hashbang);
    }

    pub inline fn isIdent(self: Tag) bool {
        return @backingInt(self) >= @backingInt(Tag.identifier_name) and @backingInt(self) < @backingInt(Tag.hashbang);
    }

    pub inline fn isText(self: Tag) bool {
        return @backingInt(self) >= @backingInt(Tag.hashbang) and @backingInt(self) < @backingInt(Tag.template_element);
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
    /// Common prefix of Leaf, BooleanLiteral, and Ident.
    token_len: u32,
    /// Common view of all Ident variants.
    ident: Ident,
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
    identifier_name: Ident,
    identifier_reference: Ident,
    binding_identifier: Ident,
    label_identifier: Ident,
    private_identifier: Ident,
    jsx_identifier: Ident,
    ts_index_signature_name: Ident,
    hashbang: Text,
    string_literal: Text,
    big_int_literal: Text,
    jsx_text: Text,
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
    formal_parameter_rest: FormalParameterRest,
    function_body: Body,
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
    export_named_declaration: ExportSpecifiers,
    export_from_declaration: ExportSpecifiers,
    export_default_declaration: Interior,
    export_all_declaration: ModuleSpecifier,
    export_specifier: ModuleSpecifier,
    v8_intrinsic_expression: V8IntrinsicExpression,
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
    ts_interface_declaration: TsInterfaceDeclaration,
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
    ts_module_block: Body,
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
    argument_list: Interior,
    decorator_list: Interior,
    implements_list: Interior,
    extends_list: Interior,
    specifier_list: Interior,
    directive_list: DirectiveList,
};

/// Original span width in bytes, zero for synthetic recovery nodes.
pub const Leaf = extern struct {
    len: u32,
};

pub const BooleanLiteral = extern struct {
    len: u32,
    value: bool,
};

/// Interned identifier leaf (`identifier_name`..`ts_index_signature_name`).
/// `token_len` is at offset 0 so `hasTokenLen()` covers both token leaves and identifiers.
pub const Ident = extern struct {
    token_len: u32,
    atom: AtomId,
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

pub const RegExpFlags = packed struct(u8) {
    g: bool = false,
    i: bool = false,
    m: bool = false,
    s: bool = false,
    u: bool = false,
    y: bool = false,
    d: bool = false,
    v: bool = false,
};

/// When `in_bytes` is false: pattern text is sliced from source using span and
/// flags, and `pattern` is the postorder root of the regex AST in
/// `ParseResult.regex` when `parse_regular_expression` is enabled and valid.
/// When `in_bytes` is true: `pattern` stores a byte-pool offset in `Buffer.bytes`
/// pointing to `[OptRegexNode][len: u32][pattern UTF-8 bytes]`.
pub const RegExpLiteral = extern struct {
    pattern: OptRegexNode,
    flags: RegExpFlags,
    in_bytes: bool = false,
};

/// At offset: raw, then cooked if present. Each is prefixed by its byte
/// length as an unaligned native-endian u32. Invalid escapes have no cooked value.
pub const TemplateElement = extern struct {
    offset: u32,
    tail: bool,
    has_cooked: bool,
};

pub const Language = enum(u8) {
    java_script = 0,
    type_script = 1,
    type_script_definition = 2,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_LANGUAGE", .c_case = .upper, .rust_case = .pascal };
};

pub const ModuleKind = enum(u8) {
    script = 0,
    module = 1,
    unambiguous = 2,
    common_js = 3,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_MODULE_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const LanguageVariant = enum(u8) {
    standard = 0,
    jsx = 1,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_LANGUAGE_VARIANT", .c_case = .upper, .rust_case = .pascal };
};

/// Explicit FFI encoding rather than Rust's `Option<FileExtension>` niche.
pub const SourceType = extern struct {
    language: Language = .java_script,
    module_kind: ModuleKind = .module,
    variant: LanguageVariant = .standard,
    /// FileExtension discriminant or 255 when no path was supplied.
    extension: u8 = 255,

    pub const mjs: SourceType = .{ .language = .java_script, .module_kind = .module, .variant = .standard, .extension = 255 };
    pub const cjs: SourceType = .{ .language = .java_script, .module_kind = .common_js, .variant = .standard, .extension = 255 };
    pub const js: SourceType = .{ .language = .java_script, .module_kind = .script, .variant = .standard, .extension = 255 };
    pub const jsx: SourceType = .{ .language = .java_script, .module_kind = .module, .variant = .jsx, .extension = 255 };
    pub const ts: SourceType = .{ .language = .type_script, .module_kind = .module, .variant = .standard, .extension = 255 };
    pub const tsx: SourceType = .{ .language = .type_script, .module_kind = .module, .variant = .jsx, .extension = 255 };
    pub const d_ts: SourceType = .{ .language = .type_script_definition, .module_kind = .module, .variant = .standard, .extension = 255 };
    pub const unambiguous: SourceType = .{ .language = .java_script, .module_kind = .unambiguous, .variant = .standard, .extension = 255 };

    pub fn fromPath(path: []const u8) SourceType {
        if (std.mem.endsWith(u8, path, ".d.ts") or std.mem.endsWith(u8, path, ".d.mts") or std.mem.endsWith(u8, path, ".d.cts")) {
            return d_ts;
        }
        const ext = std.fs.path.extension(path);
        if (std.mem.eql(u8, ext, ".tsx")) return tsx;
        if (std.mem.eql(u8, ext, ".ts") or std.mem.eql(u8, ext, ".mts") or std.mem.eql(u8, ext, ".cts")) return ts;
        if (std.mem.eql(u8, ext, ".jsx")) return jsx;
        if (std.mem.eql(u8, ext, ".cjs")) return cjs;
        if (std.mem.eql(u8, ext, ".mjs")) return mjs;
        return unambiguous;
    }
};

pub const ObjectMethodKind = enum(u8) {
    method = 0,
    get = 1,
    set = 2,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_OBJECT_METHOD_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const UpdateOperator = enum(u8) {
    increment = 0,
    decrement = 1,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_UPDATE_OP", .c_case = .upper, .rust_case = .pascal };
};

pub const UnaryOperator = enum(u8) {
    unary_plus = 0,
    unary_negation = 1,
    logical_not = 2,
    bitwise_not = 3,
    typeof = 4,
    void = 5,
    delete = 6,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_UNARY_OP", .c_case = .upper, .rust_case = .pascal };
};

pub const LogicalOperator = enum(u8) {
    @"or" = 0,
    @"and" = 1,
    coalesce = 2,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_LOGICAL_OP", .c_case = .upper, .rust_case = .pascal };
};

pub const BinaryOperator = enum(u8) {
    equality = 0,
    inequality = 1,
    strict_equality = 2,
    strict_inequality = 3,
    less_than = 4,
    less_equal_than = 5,
    greater_than = 6,
    greater_equal_than = 7,
    addition = 8,
    subtraction = 9,
    multiplication = 10,
    division = 11,
    remainder = 12,
    exponential = 13,
    shift_left = 14,
    shift_right = 15,
    shift_right_zero_fill = 16,
    bitwise_or = 17,
    bitwise_xor = 18,
    bitwise_and = 19,
    in = 20,
    instanceof = 21,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_BINARY_OP", .c_case = .upper, .rust_case = .pascal };
};

pub const AssignmentOperator = enum(u8) {
    assign = 0,
    addition = 1,
    subtraction = 2,
    multiplication = 3,
    division = 4,
    remainder = 5,
    exponential = 6,
    shift_left = 7,
    shift_right = 8,
    shift_right_zero_fill = 9,
    bitwise_or = 10,
    bitwise_xor = 11,
    bitwise_and = 12,
    logical_or = 13,
    logical_and = 14,
    logical_nullish = 15,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_ASSIGN_OP", .c_case = .upper, .rust_case = .pascal };
};

pub const VariableDeclarationKind = enum(u8) {
    @"var" = 0,
    let = 1,
    @"const" = 2,
    using = 3,
    await_using = 4,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_VAR_DECL_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const FunctionType = enum(u8) {
    function_declaration = 0,
    function_expression = 1,
    ts_declare_function = 2,
    ts_empty_body_function_expression = 3,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_FUNCTION_TYPE", .c_case = .upper, .rust_case = .pascal };
};

pub const FormalParameterKind = enum(u8) {
    formal_parameter = 0,
    unique_formal_parameters = 1,
    arrow_formal_parameters = 2,
    signature = 3,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_FORMAL_PARAM_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const ClassType = enum(u8) {
    class_declaration = 0,
    class_expression = 1,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_CLASS_TYPE", .c_case = .upper, .rust_case = .pascal };
};

pub const MethodDefinitionKind = enum(u8) {
    constructor = 0,
    method = 1,
    get = 2,
    set = 3,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_METHOD_DEF_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const MethodDefinitionType = enum(u8) {
    method_definition = 0,
    ts_abstract_method_definition = 1,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_METHOD_DEF_TYPE", .c_case = .upper, .rust_case = .pascal };
};

pub const PropertyDefinitionType = enum(u8) {
    property_definition = 0,
    ts_abstract_property_definition = 1,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_PROP_DEF_TYPE", .c_case = .upper, .rust_case = .pascal };
};

pub const AccessorPropertyType = enum(u8) {
    accessor_property = 0,
    ts_abstract_accessor_property = 1,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_ACCESSOR_PROP_TYPE", .c_case = .upper, .rust_case = .pascal };
};

pub const ImportOrExportKind = enum(u8) {
    value = 0,
    type = 1,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_IMPORT_EXPORT_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const WithClauseKeyword = enum(u8) {
    with = 0,
    assert = 1,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_WITH_CLAUSE_KEYWORD", .c_case = .upper, .rust_case = .pascal };
};

pub const TSTypeOperatorOperator = enum(u8) {
    keyof = 0,
    unique = 1,
    readonly = 2,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_TS_TYPE_OP", .c_case = .upper, .rust_case = .pascal };
};

pub const TSMethodSignatureKind = enum(u8) {
    method = 0,
    get = 1,
    set = 2,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_TS_METHOD_SIG_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const TSNamespaceDeclarationKind = enum(u8) {
    module = 0,
    namespace = 1,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_TS_NAMESPACE_KIND", .c_case = .upper, .rust_case = .pascal };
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
    is_async: bool = false,
    generator: bool = false,
    declare: bool = false,
    pure: bool = false,
    pife: bool = false,
    has_body: bool = false,
    has_return: bool = false,
    _: u1 = 0,
};

pub const ArrowFunctionFlags = packed struct(u8) {
    is_async: bool = false,
    expression: bool = false,
    pure: bool = false,
    pife: bool = false,
    has_return: bool = false,
    _: u3 = 0,
};

pub const ClassFlags = packed struct(u8) {
    declare: bool = false,
    is_abstract: bool = false,
    has_decorators: bool = false,
    has_id: bool = false,
    has_type_parameters: bool = false,
    has_super: bool = false,
    has_implements: bool = false,
    _: u1 = 0,
};

pub const FormalParameterFlags = packed struct(u8) {
    readonly: bool = false,
    optional: bool = false,
    is_override: bool = false,
    has_decorators: bool = false,
    has_type_annotation: bool = false,
    has_initializer: bool = false,
    _: u2 = 0,
};

pub const MethodFlags = packed struct(u8) {
    is_static: bool = false,
    is_override: bool = false,
    optional: bool = false,
    has_decorators: bool = false,
    _: u4 = 0,
};

pub const PropertyFlags = packed struct(u8) {
    is_static: bool = false,
    is_override: bool = false,
    optional: bool = false,
    declare: bool = false,
    readonly: bool = false,
    definite: bool = false,
    has_decorators: bool = false,
    has_value: bool = false,
};

pub const AccessorFlags = packed struct(u8) {
    is_static: bool = false,
    is_override: bool = false,
    definite: bool = false,
    has_decorators: bool = false,
    has_value: bool = false,
    _: u3 = 0,
};

pub const ImportFlags = packed struct(u8) {
    /// Distinguishes `import {} from "x"` from `import "x"`.
    empty_specifiers: bool = false,
    has_specifiers: bool = false,
    has_with_clause: bool = false,
    _: u5 = 0,
};

pub const TypeParameterFlags = packed struct(u8) {
    is_const: bool = false,
    is_in: bool = false,
    is_out: bool = false,
    has_constraint: bool = false,
    has_default: bool = false,
    _: u3 = 0,
};

pub const Interior = extern struct {
    subtree_size: u32,
};

pub const Body = extern struct {
    subtree_size: u32,
    has_directives: bool,
    has_use_strict: bool,
};

pub const DirectiveList = extern struct {
    subtree_size: u32,
    has_use_strict: bool,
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
    kind: ObjectMethodKind,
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
    has_type_arguments: bool,
    has_arguments: bool,
};

pub const NewExpression = extern struct {
    subtree_size: u32,
    pure: bool,
    has_type_arguments: bool,
    has_arguments: bool,
};

pub const V8IntrinsicExpression = extern struct {
    subtree_size: u32,
    has_arguments: bool,
};

pub const UpdateExpression = extern struct {
    subtree_size: u32,
    operator: UpdateOperator,
    prefix: bool,
};

pub const UnaryExpression = extern struct {
    subtree_size: u32,
    operator: UnaryOperator,
};

pub const LogicalExpression = extern struct {
    subtree_size: u32,
    operator: LogicalOperator,
};

pub const BinaryExpression = extern struct {
    subtree_size: u32,
    operator: BinaryOperator,
};

pub const AssignmentExpression = extern struct {
    subtree_size: u32,
    operator: AssignmentOperator,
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
    kind: VariableDeclarationKind,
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
    kind: FunctionType,
    flags: FunctionFlags,
};

pub const FormalParameters = extern struct {
    subtree_size: u32,
    kind: FormalParameterKind,
    has_rest: bool,
    is_simple: bool,
};

pub const FormalParameter = extern struct {
    subtree_size: u32,
    accessibility: Accessibility,
    flags: FormalParameterFlags,
};

pub const FormalParameterRest = extern struct {
    subtree_size: u32,
    has_type_annotation: bool,
    has_decorators: bool,
};

pub const ArrowFunctionExpression = extern struct {
    subtree_size: u32,
    flags: ArrowFunctionFlags,
};

pub const YieldExpression = extern struct {
    subtree_size: u32,
    delegate: bool,
};

pub const Class = extern struct {
    subtree_size: u32,
    kind: ClassType,
    flags: ClassFlags,
};

pub const MethodDefinition = extern struct {
    subtree_size: u32,
    kind: MethodDefinitionKind,
    method_type: MethodDefinitionType,
    accessibility: Accessibility,
    flags: MethodFlags,
};

pub const PropertyDefinition = extern struct {
    subtree_size: u32,
    kind: PropertyDefinitionType,
    accessibility: Accessibility,
    flags: PropertyFlags,
};

pub const AccessorProperty = extern struct {
    subtree_size: u32,
    kind: AccessorPropertyType,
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
    kind: ImportOrExportKind,
    phase: ImportPhase,
    flags: ImportFlags,
};

pub const ExportSpecifiers = extern struct {
    subtree_size: u32,
    kind: ImportOrExportKind,
    has_specifiers: bool,
    has_with_clause: bool,
};

pub const ModuleSpecifier = extern struct {
    subtree_size: u32,
    kind: ImportOrExportKind,
};

pub const WithClause = extern struct {
    subtree_size: u32,
    keyword: WithClauseKeyword,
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
    operator: TSTypeOperatorOperator,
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

pub const TsInterfaceDeclaration = extern struct {
    subtree_size: u32,
    has_type_parameters: bool,
    has_extends: bool,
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
    kind: TSMethodSignatureKind,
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
    kind: TSNamespaceDeclarationKind,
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

/// Always-leaf regex tags precede `pattern`. An interior tag can have zero children.
pub const RegexTag = enum(u8) {
    dot,
    boundary_assertion,
    character,
    character_class_escape,
    unicode_property_escape,
    indexed_reference,
    named_reference,
    modifiers,
    /// First interior regex tag.
    pattern,
    disjunction,
    alternative,
    quantifier,
    look_around_assertion,
    character_class,
    character_class_range,
    class_string_disjunction,
    class_string,
    capturing_group,
    ignore_group,

    pub inline fn isLeaf(self: RegexTag) bool {
        return @backingInt(self) < @backingInt(RegexTag.pattern);
    }

    const ffizz = .{
        .c_macro = "OXC_FLAT_REGEX_TAG",
        .c_case = .upper,
        .rust_case = .pascal,
        .rust_try_from = true,
    };
};

/// Eight bytes per regex node. The tag selects the identically named member.
/// Leaves have implicit subtree size 1. For all interior tags the first four
/// bytes are `subtree_size`, including the node itself. Unused bytes are zero.
pub const RegexData = extern union {
    /// Common prefix of every interior regex variant. Never read for a leaf.
    subtree_size: u32,
    dot: u8,
    boundary_assertion: RegexBoundaryAssertion,
    character: RegexCharacter,
    character_class_escape: RegexCharacterClassEscape,
    unicode_property_escape: RegexUnicodePropertyEscape,
    indexed_reference: RegexIndexedReference,
    named_reference: RegexText,
    modifiers: RegexModifiers,
    pattern: Interior,
    disjunction: Interior,
    alternative: Interior,
    quantifier: RegexQuantifier,
    look_around_assertion: RegexLookAroundAssertion,
    character_class: RegexCharacterClass,
    character_class_range: Interior,
    class_string_disjunction: RegexClassString,
    class_string: RegexClassString,
    capturing_group: RegexCapturingGroup,
    ignore_group: RegexIgnoreGroup,
};

pub const BoundaryAssertionKind = enum(u8) {
    start = 0,
    end = 1,
    boundary = 2,
    negative_boundary = 3,
    start_buffer = 4,
    end_buffer = 5,
    end_buffer_optional_newline = 6,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_BOUNDARY_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const LookAroundAssertionKind = enum(u8) {
    lookahead = 0,
    negative_lookahead = 1,
    lookbehind = 2,
    negative_lookbehind = 3,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_LOOKAROUND_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const CharacterKind = enum(u8) {
    control_letter = 0,
    hexadecimal_escape = 1,
    identifier = 2,
    null = 3,
    octal1 = 4,
    octal2 = 5,
    octal3 = 6,
    single_escape = 7,
    symbol = 8,
    unicode_escape = 9,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_CHAR_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const CharacterClassEscapeKind = enum(u8) {
    d = 0,
    negative_d = 1,
    s = 2,
    negative_s = 3,
    w = 4,
    negative_w = 5,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_CHAR_CLASS_ESCAPE_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const CharacterClassContentsKind = enum(u8) {
    @"union" = 0,
    intersection = 1,
    subtraction = 2,

    const ffizz = .{ .c_macro = "OXC_FLAT_ENUM_CHAR_CLASS_CONTENTS_KIND", .c_case = .upper, .rust_case = .pascal };
};

pub const RegexModifier = packed struct(u8) {
    i: bool = false,
    m: bool = false,
    s: bool = false,
    _: u5 = 0,
};

pub const RegexBoundaryAssertion = extern struct {
    kind: BoundaryAssertionKind,
};

pub const RegexCharacter = extern struct {
    value: u32,
    kind: CharacterKind,
};

pub const RegexCharacterClassEscape = extern struct {
    kind: CharacterClassEscapeKind,
};

/// At `bytes[offset]`: length-prefixed `name` (native u32 + bytes), followed by
/// length-prefixed `value` when `has_value` is true.
pub const RegexUnicodePropertyEscape = extern struct {
    offset: u32,
    negative: bool,
    strings: bool,
    has_value: bool,
};

pub const RegexIndexedReference = extern struct {
    index: u32,
};

/// Slice `bytes[offset..offset + len]` in `RegexBuffer.bytes`.
pub const RegexText = extern struct {
    offset: u32,
    len: u32,
};

pub const RegexModifiers = extern struct {
    enabling: RegexModifier,
    disabling: RegexModifier,
};

/// At `bytes[offset]`: 1-byte flags (bit 0 = greedy, bit 1 = has_max),
/// followed by native-endian `min: u64`, and native-endian `max: u64` if has_max.
pub const RegexQuantifier = extern struct {
    subtree_size: u32,
    offset: u32,
};

pub const RegexLookAroundAssertion = extern struct {
    subtree_size: u32,
    kind: LookAroundAssertionKind,
};

pub const RegexCharacterClass = extern struct {
    subtree_size: u32,
    kind: CharacterClassContentsKind,
    negative: bool,
    strings: bool,
};

pub const RegexClassString = extern struct {
    subtree_size: u32,
    strings: bool,
};

/// `name_offset == 0xffff_ffff` when unnamed; otherwise length-prefixed UTF-8
/// at `RegexBuffer.bytes[name_offset]`.
pub const RegexCapturingGroup = extern struct {
    subtree_size: u32,
    name_offset: u32,
};

/// When `has_modifiers` is true, first child is `.modifiers` and second is `.disjunction`.
pub const RegexIgnoreGroup = extern struct {
    subtree_size: u32,
    has_modifiers: bool,
};

comptime {
    @setEvalBranchQuota(20_000);
    const tags = std.meta.fieldNames(Tag);
    const members = std.meta.fieldNames(Data)[4..];
    if (tags.len != 202 or members.len != tags.len) @compileError("expected one Data member per Tag");
    if (@sizeOf(Data) != 8 or @sizeOf(SourceType) != 4 or @sizeOf(Span) != 8 or @sizeOf(Node) != 4 or @sizeOf(OptNode) != 4 or
        @sizeOf(AtomId) != 4 or @sizeOf(Atom) != 16 or @sizeOf(Ident) != 8 or @offsetOf(Ident, "token_len") != 0 or
        @sizeOf(ParseFlags) != 4 or @sizeOf(ParseStats) != 16)
        @compileError("unexpected flat ABI");
    for (tags, members) |tag, member| {
        if (!std.mem.eql(u8, tag, member)) @compileError("expected Data member " ++ tag);
        const kind = @field(Tag, tag);
        const T = @FieldType(Data, tag);
        if (kind.isIdent() != (T == Ident) or kind.isText() != (T == Text) or
            (kind.hasTokenLen() and !kind.isIdent()) != (T == Leaf or T == BooleanLiteral))
            @compileError("incorrect leaf storage group for " ++ tag);
        if (kind.isLeaf()) continue;
        if (@offsetOf(T, "subtree_size") != 0 or @FieldType(T, "subtree_size") != u32) {
            @compileError("invalid subtree size for " ++ tag);
        }
    }

    const rtags = std.meta.fieldNames(RegexTag);
    const rmembers = std.meta.fieldNames(RegexData)[1..];
    if (rtags.len != 19 or rmembers.len != rtags.len) @compileError("expected one RegexData member per RegexTag");
    if (@sizeOf(RegexData) != 8 or @sizeOf(RegexNode) != 4 or @sizeOf(OptRegexNode) != 4)
        @compileError("unexpected flat regex ABI");
    for (rtags, rmembers) |tag, member| {
        if (!std.mem.eql(u8, tag, member)) @compileError("expected RegexData member " ++ tag);
        const kind = @field(RegexTag, tag);
        const T = @FieldType(RegexData, tag);
        if (kind.isLeaf()) continue;
        if (@offsetOf(T, "subtree_size") != 0 or @FieldType(T, "subtree_size") != u32) {
            @compileError("invalid regex subtree size for " ++ tag);
        }
    }
}

const ffizz = .{
    .c_type_macro = "OXC_FLAT_TYPE",
    .c_macro_defaults = false,
    // Bump OXC_FLAT_ABI_VERSION for incompatible changes to the flat ABI.
    .c_preamble =
    \\#define OXC_FLAT_ABI_VERSION 2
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
    \\#define OXC_FLAT_ATOM(name) OXC_FLAT_TAG(ATOM_##name)
    \\#define OXC_FLAT_ATOM_PREDEFINED_COUNT 32u
    \\#define OXC_FLAT_ENUM_SEVERITY(name) OXC_FLAT_TAG(SEVERITY_##name)
    \\#define OXC_FLAT_ENUM_IMPORT_NAME(name) OXC_FLAT_TAG(IMPORT_NAME_##name)
    \\#define OXC_FLAT_ENUM_EXPORT_IMPORT_NAME(name) OXC_FLAT_TAG(EXPORT_IMPORT_NAME_##name)
    \\#define OXC_FLAT_ENUM_EXPORT_NAME(name) OXC_FLAT_TAG(EXPORT_NAME_##name)
    \\#define OXC_FLAT_ENUM_COMMENT_PLACEMENT(name) OXC_FLAT_TAG(COMMENT_PLACEMENT_##name)
    \\#define OXC_FLAT_ENUM_COMMENT_KIND(name) OXC_FLAT_TAG(COMMENT_KIND_##name)
    \\#define OXC_FLAT_ENUM_COMMENT_POSITION(name) OXC_FLAT_TAG(COMMENT_POSITION_##name)
    \\#define OXC_FLAT_ENUM_COMMENT_CONTENT(name) OXC_FLAT_TAG(COMMENT_CONTENT_##name)
    \\#define OXC_FLAT_ENUM_LANGUAGE(name) OXC_FLAT_TAG(LANGUAGE_##name)
    \\#define OXC_FLAT_ENUM_MODULE_KIND(name) OXC_FLAT_TAG(MODULE_KIND_##name)
    \\#define OXC_FLAT_ENUM_LANGUAGE_VARIANT(name) OXC_FLAT_TAG(LANGUAGE_VARIANT_##name)
    \\#define OXC_FLAT_ENUM_OBJECT_METHOD_KIND(name) OXC_FLAT_TAG(OBJECT_METHOD_KIND_##name)
    \\#define OXC_FLAT_ENUM_UPDATE_OP(name) OXC_FLAT_TAG(UPDATE_OP_##name)
    \\#define OXC_FLAT_ENUM_UNARY_OP(name) OXC_FLAT_TAG(UNARY_OP_##name)
    \\#define OXC_FLAT_ENUM_LOGICAL_OP(name) OXC_FLAT_TAG(LOGICAL_OP_##name)
    \\#define OXC_FLAT_ENUM_BINARY_OP(name) OXC_FLAT_TAG(BINARY_OP_##name)
    \\#define OXC_FLAT_ENUM_ASSIGN_OP(name) OXC_FLAT_TAG(ASSIGN_OP_##name)
    \\#define OXC_FLAT_ENUM_VAR_DECL_KIND(name) OXC_FLAT_TAG(VAR_DECL_KIND_##name)
    \\#define OXC_FLAT_ENUM_FUNCTION_TYPE(name) OXC_FLAT_TAG(FUNCTION_TYPE_##name)
    \\#define OXC_FLAT_ENUM_FORMAL_PARAM_KIND(name) OXC_FLAT_TAG(FORMAL_PARAM_KIND_##name)
    \\#define OXC_FLAT_ENUM_CLASS_TYPE(name) OXC_FLAT_TAG(CLASS_TYPE_##name)
    \\#define OXC_FLAT_ENUM_METHOD_DEF_KIND(name) OXC_FLAT_TAG(METHOD_DEF_KIND_##name)
    \\#define OXC_FLAT_ENUM_METHOD_DEF_TYPE(name) OXC_FLAT_TAG(METHOD_DEF_TYPE_##name)
    \\#define OXC_FLAT_ENUM_PROP_DEF_TYPE(name) OXC_FLAT_TAG(PROP_DEF_TYPE_##name)
    \\#define OXC_FLAT_ENUM_ACCESSOR_PROP_TYPE(name) OXC_FLAT_TAG(ACCESSOR_PROP_TYPE_##name)
    \\#define OXC_FLAT_ENUM_IMPORT_EXPORT_KIND(name) OXC_FLAT_TAG(IMPORT_EXPORT_KIND_##name)
    \\#define OXC_FLAT_ENUM_WITH_CLAUSE_KEYWORD(name) OXC_FLAT_TAG(WITH_CLAUSE_KEYWORD_##name)
    \\#define OXC_FLAT_ENUM_TS_TYPE_OP(name) OXC_FLAT_TAG(TS_TYPE_OP_##name)
    \\#define OXC_FLAT_ENUM_TS_METHOD_SIG_KIND(name) OXC_FLAT_TAG(TS_METHOD_SIG_KIND_##name)
    \\#define OXC_FLAT_ENUM_TS_NAMESPACE_KIND(name) OXC_FLAT_TAG(TS_NAMESPACE_KIND_##name)
    \\#define OXC_FLAT_REGEX_NODE(name) OXC_FLAT_TAG(REGEX_NODE_##name)
    \\#define OXC_FLAT_REGEX_TAG(name) OXC_FLAT_TAG(REGEX_##name)
    \\#define OXC_FLAT_ENUM_BOUNDARY_KIND(name) OXC_FLAT_TAG(BOUNDARY_KIND_##name)
    \\#define OXC_FLAT_ENUM_LOOKAROUND_KIND(name) OXC_FLAT_TAG(LOOKAROUND_KIND_##name)
    \\#define OXC_FLAT_ENUM_CHAR_KIND(name) OXC_FLAT_TAG(CHAR_KIND_##name)
    \\#define OXC_FLAT_ENUM_CHAR_CLASS_ESCAPE_KIND(name) OXC_FLAT_TAG(CHAR_CLASS_ESCAPE_KIND_##name)
    \\#define OXC_FLAT_ENUM_CHAR_CLASS_CONTENTS_KIND(name) OXC_FLAT_TAG(CHAR_CLASS_CONTENTS_KIND_##name)
    ,
    .c_epilogue =
    \\#undef OXC_FLAT_ATOM
    \\#undef OXC_FLAT_ENUM_SEVERITY
    \\#undef OXC_FLAT_ENUM_IMPORT_NAME
    \\#undef OXC_FLAT_ENUM_EXPORT_IMPORT_NAME
    \\#undef OXC_FLAT_ENUM_EXPORT_NAME
    \\#undef OXC_FLAT_ENUM_COMMENT_PLACEMENT
    \\#undef OXC_FLAT_ENUM_COMMENT_KIND
    \\#undef OXC_FLAT_ENUM_COMMENT_POSITION
    \\#undef OXC_FLAT_ENUM_COMMENT_CONTENT
    \\#undef OXC_FLAT_ENUM_LANGUAGE
    \\#undef OXC_FLAT_ENUM_MODULE_KIND
    \\#undef OXC_FLAT_ENUM_LANGUAGE_VARIANT
    \\#undef OXC_FLAT_ENUM_OBJECT_METHOD_KIND
    \\#undef OXC_FLAT_ENUM_UPDATE_OP
    \\#undef OXC_FLAT_ENUM_UNARY_OP
    \\#undef OXC_FLAT_ENUM_LOGICAL_OP
    \\#undef OXC_FLAT_ENUM_BINARY_OP
    \\#undef OXC_FLAT_ENUM_ASSIGN_OP
    \\#undef OXC_FLAT_ENUM_VAR_DECL_KIND
    \\#undef OXC_FLAT_ENUM_FUNCTION_TYPE
    \\#undef OXC_FLAT_ENUM_FORMAL_PARAM_KIND
    \\#undef OXC_FLAT_ENUM_CLASS_TYPE
    \\#undef OXC_FLAT_ENUM_METHOD_DEF_KIND
    \\#undef OXC_FLAT_ENUM_METHOD_DEF_TYPE
    \\#undef OXC_FLAT_ENUM_PROP_DEF_TYPE
    \\#undef OXC_FLAT_ENUM_ACCESSOR_PROP_TYPE
    \\#undef OXC_FLAT_ENUM_IMPORT_EXPORT_KIND
    \\#undef OXC_FLAT_ENUM_WITH_CLAUSE_KEYWORD
    \\#undef OXC_FLAT_ENUM_TS_TYPE_OP
    \\#undef OXC_FLAT_ENUM_TS_METHOD_SIG_KIND
    \\#undef OXC_FLAT_ENUM_TS_NAMESPACE_KIND
    \\#undef OXC_FLAT_REGEX_NODE
    \\#undef OXC_FLAT_REGEX_TAG
    \\#undef OXC_FLAT_ENUM_BOUNDARY_KIND
    \\#undef OXC_FLAT_ENUM_LOOKAROUND_KIND
    \\#undef OXC_FLAT_ENUM_CHAR_KIND
    \\#undef OXC_FLAT_ENUM_CHAR_CLASS_ESCAPE_KIND
    \\#undef OXC_FLAT_ENUM_CHAR_CLASS_CONTENTS_KIND
    \\
    \\#ifdef __cplusplus
    \\extern "C" {
    \\#endif
    \\
    \\/* Allocator hooks that the host program must provide (or define OXC_FLAT_DEFAULT_ALLOCATOR in one .c/.cpp file). */
    \\extern void *oxc_alloc(size_t size, size_t align);
    \\extern void  oxc_dealloc(void *ptr, size_t size, size_t align);
    \\extern void *oxc_realloc(void *ptr, size_t old_size, size_t align, size_t new_size);
    \\
    \\OXC_FLAT_TYPE(ParseResult) oxc_flat_parse(const uint8_t *source_ptr, size_t source_len, const OXC_FLAT_TYPE(Options) *options);
    \\OXC_FLAT_TYPE(ParseResult) oxc_flat_parse_expression(const uint8_t *source_ptr, size_t source_len, const OXC_FLAT_TYPE(Options) *options);
    \\void oxc_flat_free(OXC_FLAT_TYPE(ParseResult) result);
    \\OXC_FLAT_TYPE(Str) oxc_flat_predefined_atom(OXC_FLAT_TYPE(AtomId) atom);
    \\OXC_FLAT_TYPE(RegexParseResult) oxc_flat_parse_regex(const uint8_t *pattern_ptr, size_t pattern_len, const uint8_t *flags_ptr, size_t flags_len);
    \\void oxc_flat_regex_free(OXC_FLAT_TYPE(RegexParseResult) result);
    \\
    \\#ifdef __cplusplus
    \\}
    \\#endif
    \\
    \\#ifdef OXC_FLAT_DEFAULT_ALLOCATOR
    \\#include <stdlib.h>
    \\#include <string.h>
    \\
    \\#ifdef __cplusplus
    \\extern "C" {
    \\#endif
    \\
    \\void *oxc_alloc(size_t size, size_t align) {
    \\    if (size == 0) return NULL;
    \\    if (align < sizeof(void *)) align = sizeof(void *);
    \\#ifdef _WIN32
    \\    return _aligned_malloc(size, align);
    \\#else
    \\    size_t padded = (size + align - 1) & ~(align - 1);
    \\    if (padded < size) return NULL;
    \\    return aligned_alloc(align, padded);
    \\#endif
    \\}
    \\
    \\void oxc_dealloc(void *ptr, size_t size, size_t align) {
    \\    (void)size;
    \\    (void)align;
    \\#ifdef _WIN32
    \\    _aligned_free(ptr);
    \\#else
    \\    free(ptr);
    \\#endif
    \\}
    \\
    \\void *oxc_realloc(void *ptr, size_t old_size, size_t align, size_t new_size) {
    \\    void *p = oxc_alloc(new_size, align);
    \\    if (p && ptr) {
    \\        size_t n = old_size < new_size ? old_size : new_size;
    \\        memcpy(p, ptr, n);
    \\    }
    \\    oxc_dealloc(ptr, old_size, align);
    \\    return p;
    \\}
    \\
    \\#ifdef __cplusplus
    \\}
    \\#endif
    \\#endif /* OXC_FLAT_DEFAULT_ALLOCATOR */
    \\
    \\/* Zig flat parser defaults: JavaScript module, parentheses preserved. */
    \\static inline OXC_FLAT_TYPE(Options) oxc_flat_options_default(void) {
    \\    OXC_FLAT_TYPE(Options) options;
    \\    options.source_type.language = OXC_FLAT_TAG(LANGUAGE_JAVA_SCRIPT);
    \\    options.source_type.module_kind = OXC_FLAT_TAG(MODULE_KIND_MODULE);
    \\    options.source_type.variant = OXC_FLAT_TAG(LANGUAGE_VARIANT_STANDARD);
    \\    options.source_type.extension = 255; /* no file extension supplied */
    \\    options.parse_regular_expression = false;
    \\    options.allow_return_outside_function = false;
    \\    options.preserve_parens = true;
    \\    options.allow_v8_intrinsics = false;
    \\    options.module_record = true;
    \\    return options;
    \\}
    \\
    \\static inline bool oxc_flat_is_leaf(OXC_FLAT_TYPE(Tag) tag) {
    \\    return (uint8_t)tag < (uint8_t)OXC_FLAT_TAG(PROGRAM);
    \\}
    \\
    \\static inline uint32_t oxc_flat_subtree_size(const OXC_FLAT_TYPE(Buffer) *buf, OXC_FLAT_TYPE(Node) node) {
    \\    return oxc_flat_is_leaf(buf->tags[node]) ? 1u : buf->data[node].subtree_size;
    \\}
    \\
    \\static inline uint32_t oxc_flat_popcount64(uint64_t x) {
    \\#if defined(__GNUC__) || defined(__clang__)
    \\    return (uint32_t)__builtin_popcountll(x);
    \\#else
    \\    x -= (x >> 1) & UINT64_C(0x5555555555555555);
    \\    x = (x & UINT64_C(0x3333333333333333)) + ((x >> 2) & UINT64_C(0x3333333333333333));
    \\    x = (x + (x >> 4)) & UINT64_C(0x0f0f0f0f0f0f0f0f);
    \\    return (uint32_t)((x * UINT64_C(0x0101010101010101)) >> 56);
    \\#endif
    \\}
    \\
    \\static inline bool oxc_flat_is_ident(OXC_FLAT_TYPE(Tag) tag) {
    \\    return (uint8_t)tag >= (uint8_t)OXC_FLAT_TAG(IDENTIFIER_NAME) &&
    \\           (uint8_t)tag < (uint8_t)OXC_FLAT_TAG(HASHBANG);
    \\}
    \\
    \\static inline bool oxc_flat_is_text(OXC_FLAT_TYPE(Tag) tag) {
    \\    return (uint8_t)tag >= (uint8_t)OXC_FLAT_TAG(HASHBANG) &&
    \\           (uint8_t)tag < (uint8_t)OXC_FLAT_TAG(TEMPLATE_ELEMENT);
    \\}
    \\
    \\static inline uint32_t oxc_flat_end(const OXC_FLAT_TYPE(Buffer) *buf, OXC_FLAT_TYPE(Node) node) {
    \\    uint8_t tag = (uint8_t)buf->tags[node];
    \\    if (tag < (uint8_t)OXC_FLAT_TAG(HASHBANG)) {
    \\        return buf->starts[node] + buf->data[node].token_len;
    \\    }
    \\    if (tag < (uint8_t)OXC_FLAT_TAG(TEMPLATE_ELEMENT) && !buf->data[node].text.len.in_bytes) {
    \\        return buf->starts[node] + buf->data[node].text.offset;
    \\    }
    \\    uint32_t chunk = node >> 6;
    \\    uint64_t mask = (~UINT64_C(0)) >> (63u - (node & 63u));
    \\    uint32_t rank = buf->end_bases[chunk] + oxc_flat_popcount64(buf->end_bits[chunk] & mask);
    \\    return buf->ends[rank - 1u];
    \\}
    \\
    \\static inline OXC_FLAT_TYPE(Node) oxc_flat_subtree_start(const OXC_FLAT_TYPE(Buffer) *buf, OXC_FLAT_TYPE(Node) node) {
    \\    return node + 1u - oxc_flat_subtree_size(buf, node);
    \\}
    \\
    \\static inline OXC_FLAT_TYPE(Str) oxc_flat_atom_text(const OXC_FLAT_TYPE(Buffer) *buf, OXC_FLAT_TYPE(AtomId) atom) {
    \\    uint32_t id = (uint32_t)atom;
    \\    if (id < OXC_FLAT_ATOM_PREDEFINED_COUNT) {
    \\        return oxc_flat_predefined_atom(atom);
    \\    }
    \\    const OXC_FLAT_TYPE(Atom) *entry = &buf->atoms[id - OXC_FLAT_ATOM_PREDEFINED_COUNT];
    \\    OXC_FLAT_TYPE(Str) str = { buf->bytes + entry->offset, entry->len };
    \\    return str;
    \\}
    ,
};
