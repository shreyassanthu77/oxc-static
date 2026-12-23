//! Explicit, exhaustive conversions between `oxc_ast` / `oxc_span` types and
//! the standalone flat syntax tree ABI types in `crate::types`.

use oxc_ast::ast;
use oxc_span::{Language, LanguageVariant, ModuleKind};

use crate::types;

/// Encode `oxc_span::SourceType` into the flat FFI [`types::SourceType`].
pub fn source_type(source_type: oxc_span::SourceType) -> types::SourceType {
    types::SourceType {
        language: if source_type.is_typescript_definition() {
            types::Language::TypeScriptDefinition
        } else if source_type.is_typescript() {
            types::Language::TypeScript
        } else {
            types::Language::JavaScript
        },
        module_kind: module_kind(source_type.module_kind()),
        variant: if source_type.is_jsx() {
            types::LanguageVariant::Jsx
        } else {
            types::LanguageVariant::Standard
        },
        extension: source_type.extension().map_or(u8::MAX, |ext| ext as u8),
    }
}

/// Decode the flat FFI [`types::SourceType`] into `oxc_span::SourceType`.
pub fn decode_source_type(st: types::SourceType) -> oxc_span::SourceType {
    let mut out = match st.language {
        types::Language::TypeScript => oxc_span::SourceType::ts(),
        types::Language::TypeScriptDefinition => oxc_span::SourceType::d_ts(),
        types::Language::JavaScript => oxc_span::SourceType::mjs(),
    };
    out = match st.module_kind {
        types::ModuleKind::Script => out.with_script(true),
        types::ModuleKind::Module => out.with_module(true),
        types::ModuleKind::Unambiguous => out.with_unambiguous(true),
        types::ModuleKind::CommonJs => out.with_commonjs(true),
    };
    out.with_jsx(st.variant == types::LanguageVariant::Jsx)
}

pub const fn language(value: Language) -> types::Language {
    match value {
        Language::JavaScript => types::Language::JavaScript,
        Language::TypeScript => types::Language::TypeScript,
        Language::TypeScriptDefinition => types::Language::TypeScriptDefinition,
    }
}

pub const fn module_kind(value: ModuleKind) -> types::ModuleKind {
    match value {
        ModuleKind::Script => types::ModuleKind::Script,
        ModuleKind::Module => types::ModuleKind::Module,
        ModuleKind::Unambiguous => types::ModuleKind::Unambiguous,
        ModuleKind::CommonJS => types::ModuleKind::CommonJs,
    }
}

pub const fn language_variant(value: LanguageVariant) -> types::LanguageVariant {
    match value {
        LanguageVariant::Standard => types::LanguageVariant::Standard,
        LanguageVariant::Jsx => types::LanguageVariant::Jsx,
    }
}

pub fn comment(value: &ast::Comment, owner: types::Node) -> types::Comment {
    types::Comment {
        span: types::Span { start: value.span.start, end: value.span.end },
        node: owner,
        attached_to: value.attached_to,
        placement: comment_placement(value.placement),
        kind: comment_kind(value.kind),
        position: comment_position(value.position),
        newlines: comment_newlines(value.newlines),
        content: comment_content(value.content),
    }
}

pub const fn comment_placement(value: ast::CommentPlacement) -> types::CommentPlacement {
    match value {
        ast::CommentPlacement::Leading => types::CommentPlacement::Leading,
        ast::CommentPlacement::Trailing => types::CommentPlacement::Trailing,
        ast::CommentPlacement::Dangling => types::CommentPlacement::Dangling,
    }
}

pub const fn comment_kind(value: ast::CommentKind) -> types::CommentKind {
    match value {
        ast::CommentKind::Line => types::CommentKind::Line,
        ast::CommentKind::SingleLineBlock => types::CommentKind::SingleLineBlock,
        ast::CommentKind::MultiLineBlock => types::CommentKind::MultiLineBlock,
        ast::CommentKind::HtmlOpen => types::CommentKind::HtmlOpen,
        ast::CommentKind::HtmlClose => types::CommentKind::HtmlClose,
    }
}

pub const fn comment_position(value: ast::CommentPosition) -> types::CommentPosition {
    match value {
        ast::CommentPosition::Leading => types::CommentPosition::Leading,
        ast::CommentPosition::Trailing => types::CommentPosition::Trailing,
    }
}

pub const fn comment_newlines(value: ast::CommentNewlines) -> types::CommentNewlines {
    types::CommentNewlines::new()
        .with_leading(value.contains(ast::CommentNewlines::Leading))
        .with_trailing(value.contains(ast::CommentNewlines::Trailing))
}

pub const fn comment_content(value: ast::CommentContent) -> types::CommentContent {
    match value {
        ast::CommentContent::None => types::CommentContent::None,
        ast::CommentContent::Legal => types::CommentContent::Legal,
        ast::CommentContent::Jsdoc => types::CommentContent::Jsdoc,
        ast::CommentContent::JsdocLegal => types::CommentContent::JsdocLegal,
        ast::CommentContent::Pure => types::CommentContent::Pure,
        ast::CommentContent::PureNotApplied => types::CommentContent::PureNotApplied,
        ast::CommentContent::NoSideEffects => types::CommentContent::NoSideEffects,
        ast::CommentContent::NoSideEffectsNotApplied => {
            types::CommentContent::NoSideEffectsNotApplied
        }
        ast::CommentContent::Webpack => types::CommentContent::Webpack,
        ast::CommentContent::Vite => types::CommentContent::Vite,
        ast::CommentContent::CoverageIgnore => types::CommentContent::CoverageIgnore,
        ast::CommentContent::Turbopack => types::CommentContent::Turbopack,
        ast::CommentContent::CoverageIgnoreFile => types::CommentContent::CoverageIgnoreFile,
        ast::CommentContent::PropertyKey => types::CommentContent::PropertyKey,
        ast::CommentContent::NoInline => types::CommentContent::NoInline,
    }
}

pub const fn regexp_flags(value: ast::RegExpFlags) -> types::RegExpFlags {
    types::RegExpFlags::new()
        .with_g(value.contains(ast::RegExpFlags::G))
        .with_i(value.contains(ast::RegExpFlags::I))
        .with_m(value.contains(ast::RegExpFlags::M))
        .with_s(value.contains(ast::RegExpFlags::S))
        .with_u(value.contains(ast::RegExpFlags::U))
        .with_y(value.contains(ast::RegExpFlags::Y))
        .with_d(value.contains(ast::RegExpFlags::D))
        .with_v(value.contains(ast::RegExpFlags::V))
}

pub const fn accessibility(value: Option<ast::TSAccessibility>) -> types::Accessibility {
    match value {
        None => types::Accessibility::NoAccess,
        Some(ast::TSAccessibility::Private) => types::Accessibility::Private,
        Some(ast::TSAccessibility::Protected) => types::Accessibility::Protected,
        Some(ast::TSAccessibility::Public) => types::Accessibility::Public,
    }
}

pub const fn import_phase(value: Option<ast::ImportPhase>) -> types::ImportPhase {
    match value {
        None => types::ImportPhase::NoPhase,
        Some(ast::ImportPhase::Source) => types::ImportPhase::Source,
        Some(ast::ImportPhase::Defer) => types::ImportPhase::Defer,
    }
}

pub const fn mapped_modifier(
    value: Option<ast::TSMappedTypeModifierOperator>,
) -> types::MappedModifier {
    match value {
        None => types::MappedModifier::Unmodified,
        Some(ast::TSMappedTypeModifierOperator::True) => types::MappedModifier::Plain,
        Some(ast::TSMappedTypeModifierOperator::Plus) => types::MappedModifier::Plus,
        Some(ast::TSMappedTypeModifierOperator::Minus) => types::MappedModifier::Minus,
    }
}

pub const fn binary_operator(value: ast::BinaryOperator) -> types::BinaryOperator {
    match value {
        ast::BinaryOperator::Equality => types::BinaryOperator::Equality,
        ast::BinaryOperator::Inequality => types::BinaryOperator::Inequality,
        ast::BinaryOperator::StrictEquality => types::BinaryOperator::StrictEquality,
        ast::BinaryOperator::StrictInequality => types::BinaryOperator::StrictInequality,
        ast::BinaryOperator::LessThan => types::BinaryOperator::LessThan,
        ast::BinaryOperator::LessEqualThan => types::BinaryOperator::LessEqualThan,
        ast::BinaryOperator::GreaterThan => types::BinaryOperator::GreaterThan,
        ast::BinaryOperator::GreaterEqualThan => types::BinaryOperator::GreaterEqualThan,
        ast::BinaryOperator::Addition => types::BinaryOperator::Addition,
        ast::BinaryOperator::Subtraction => types::BinaryOperator::Subtraction,
        ast::BinaryOperator::Multiplication => types::BinaryOperator::Multiplication,
        ast::BinaryOperator::Division => types::BinaryOperator::Division,
        ast::BinaryOperator::Remainder => types::BinaryOperator::Remainder,
        ast::BinaryOperator::Exponential => types::BinaryOperator::Exponential,
        ast::BinaryOperator::ShiftLeft => types::BinaryOperator::ShiftLeft,
        ast::BinaryOperator::ShiftRight => types::BinaryOperator::ShiftRight,
        ast::BinaryOperator::ShiftRightZeroFill => types::BinaryOperator::ShiftRightZeroFill,
        ast::BinaryOperator::BitwiseOR => types::BinaryOperator::BitwiseOr,
        ast::BinaryOperator::BitwiseXOR => types::BinaryOperator::BitwiseXor,
        ast::BinaryOperator::BitwiseAnd => types::BinaryOperator::BitwiseAnd,
        ast::BinaryOperator::In => types::BinaryOperator::In,
        ast::BinaryOperator::Instanceof => types::BinaryOperator::Instanceof,
    }
}

pub const fn unary_operator(value: ast::UnaryOperator) -> types::UnaryOperator {
    match value {
        ast::UnaryOperator::UnaryPlus => types::UnaryOperator::UnaryPlus,
        ast::UnaryOperator::UnaryNegation => types::UnaryOperator::UnaryNegation,
        ast::UnaryOperator::LogicalNot => types::UnaryOperator::LogicalNot,
        ast::UnaryOperator::BitwiseNot => types::UnaryOperator::BitwiseNot,
        ast::UnaryOperator::Typeof => types::UnaryOperator::Typeof,
        ast::UnaryOperator::Void => types::UnaryOperator::Void,
        ast::UnaryOperator::Delete => types::UnaryOperator::Delete,
    }
}

pub const fn unary_operator_as_str(value: types::UnaryOperator) -> &'static str {
    match value {
        types::UnaryOperator::UnaryPlus => "+",
        types::UnaryOperator::UnaryNegation => "-",
        types::UnaryOperator::LogicalNot => "!",
        types::UnaryOperator::BitwiseNot => "~",
        types::UnaryOperator::Typeof => "typeof",
        types::UnaryOperator::Void => "void",
        types::UnaryOperator::Delete => "delete",
    }
}

pub const fn logical_operator(value: ast::LogicalOperator) -> types::LogicalOperator {
    match value {
        ast::LogicalOperator::Or => types::LogicalOperator::Or,
        ast::LogicalOperator::And => types::LogicalOperator::And,
        ast::LogicalOperator::Coalesce => types::LogicalOperator::Coalesce,
    }
}

pub const fn assignment_operator(value: ast::AssignmentOperator) -> types::AssignmentOperator {
    match value {
        ast::AssignmentOperator::Assign => types::AssignmentOperator::Assign,
        ast::AssignmentOperator::Addition => types::AssignmentOperator::Addition,
        ast::AssignmentOperator::Subtraction => types::AssignmentOperator::Subtraction,
        ast::AssignmentOperator::Multiplication => types::AssignmentOperator::Multiplication,
        ast::AssignmentOperator::Division => types::AssignmentOperator::Division,
        ast::AssignmentOperator::Remainder => types::AssignmentOperator::Remainder,
        ast::AssignmentOperator::Exponential => types::AssignmentOperator::Exponential,
        ast::AssignmentOperator::ShiftLeft => types::AssignmentOperator::ShiftLeft,
        ast::AssignmentOperator::ShiftRight => types::AssignmentOperator::ShiftRight,
        ast::AssignmentOperator::ShiftRightZeroFill => {
            types::AssignmentOperator::ShiftRightZeroFill
        }
        ast::AssignmentOperator::BitwiseOR => types::AssignmentOperator::BitwiseOr,
        ast::AssignmentOperator::BitwiseXOR => types::AssignmentOperator::BitwiseXor,
        ast::AssignmentOperator::BitwiseAnd => types::AssignmentOperator::BitwiseAnd,
        ast::AssignmentOperator::LogicalOr => types::AssignmentOperator::LogicalOr,
        ast::AssignmentOperator::LogicalAnd => types::AssignmentOperator::LogicalAnd,
        ast::AssignmentOperator::LogicalNullish => types::AssignmentOperator::LogicalNullish,
    }
}

pub const fn update_operator(value: ast::UpdateOperator) -> types::UpdateOperator {
    match value {
        ast::UpdateOperator::Increment => types::UpdateOperator::Increment,
        ast::UpdateOperator::Decrement => types::UpdateOperator::Decrement,
    }
}

pub const fn variable_declaration_kind(
    value: ast::VariableDeclarationKind,
) -> types::VariableDeclarationKind {
    match value {
        ast::VariableDeclarationKind::Var => types::VariableDeclarationKind::Var,
        ast::VariableDeclarationKind::Let => types::VariableDeclarationKind::Let,
        ast::VariableDeclarationKind::Const => types::VariableDeclarationKind::Const,
        ast::VariableDeclarationKind::Using => types::VariableDeclarationKind::Using,
        ast::VariableDeclarationKind::AwaitUsing => types::VariableDeclarationKind::AwaitUsing,
    }
}

pub const fn variable_declaration_kind_to_ast(
    value: types::VariableDeclarationKind,
) -> ast::VariableDeclarationKind {
    match value {
        types::VariableDeclarationKind::Var => ast::VariableDeclarationKind::Var,
        types::VariableDeclarationKind::Let => ast::VariableDeclarationKind::Let,
        types::VariableDeclarationKind::Const => ast::VariableDeclarationKind::Const,
        types::VariableDeclarationKind::Using => ast::VariableDeclarationKind::Using,
        types::VariableDeclarationKind::AwaitUsing => ast::VariableDeclarationKind::AwaitUsing,
    }
}

pub const fn object_method_kind(value: ast::ObjectMethodKind) -> types::ObjectMethodKind {
    match value {
        ast::ObjectMethodKind::Method => types::ObjectMethodKind::Method,
        ast::ObjectMethodKind::Get => types::ObjectMethodKind::Get,
        ast::ObjectMethodKind::Set => types::ObjectMethodKind::Set,
    }
}

pub const fn function_type(value: ast::FunctionType) -> types::FunctionType {
    match value {
        ast::FunctionType::FunctionDeclaration => types::FunctionType::FunctionDeclaration,
        ast::FunctionType::FunctionExpression => types::FunctionType::FunctionExpression,
        ast::FunctionType::TSDeclareFunction => types::FunctionType::TsDeclareFunction,
        ast::FunctionType::TSEmptyBodyFunctionExpression => {
            types::FunctionType::TsEmptyBodyFunctionExpression
        }
    }
}

pub const fn formal_parameter_kind(value: ast::FormalParameterKind) -> types::FormalParameterKind {
    match value {
        ast::FormalParameterKind::FormalParameter => types::FormalParameterKind::FormalParameter,
        ast::FormalParameterKind::UniqueFormalParameters => {
            types::FormalParameterKind::UniqueFormalParameters
        }
        ast::FormalParameterKind::ArrowFormalParameters => {
            types::FormalParameterKind::ArrowFormalParameters
        }
        ast::FormalParameterKind::Signature => types::FormalParameterKind::Signature,
    }
}

pub const fn class_type(value: ast::ClassType) -> types::ClassType {
    match value {
        ast::ClassType::ClassDeclaration => types::ClassType::ClassDeclaration,
        ast::ClassType::ClassExpression => types::ClassType::ClassExpression,
    }
}

pub const fn method_definition_kind(
    value: ast::MethodDefinitionKind,
) -> types::MethodDefinitionKind {
    match value {
        ast::MethodDefinitionKind::Constructor => types::MethodDefinitionKind::Constructor,
        ast::MethodDefinitionKind::Method => types::MethodDefinitionKind::Method,
        ast::MethodDefinitionKind::Get => types::MethodDefinitionKind::Get,
        ast::MethodDefinitionKind::Set => types::MethodDefinitionKind::Set,
    }
}

pub const fn method_definition_type(
    value: ast::MethodDefinitionType,
) -> types::MethodDefinitionType {
    match value {
        ast::MethodDefinitionType::MethodDefinition => {
            types::MethodDefinitionType::MethodDefinition
        }
        ast::MethodDefinitionType::TSAbstractMethodDefinition => {
            types::MethodDefinitionType::TsAbstractMethodDefinition
        }
    }
}

pub const fn property_definition_type(
    value: ast::PropertyDefinitionType,
) -> types::PropertyDefinitionType {
    match value {
        ast::PropertyDefinitionType::PropertyDefinition => {
            types::PropertyDefinitionType::PropertyDefinition
        }
        ast::PropertyDefinitionType::TSAbstractPropertyDefinition => {
            types::PropertyDefinitionType::TsAbstractPropertyDefinition
        }
    }
}

pub const fn accessor_property_type(
    value: ast::AccessorPropertyType,
) -> types::AccessorPropertyType {
    match value {
        ast::AccessorPropertyType::AccessorProperty => {
            types::AccessorPropertyType::AccessorProperty
        }
        ast::AccessorPropertyType::TSAbstractAccessorProperty => {
            types::AccessorPropertyType::TsAbstractAccessorProperty
        }
    }
}

pub const fn import_or_export_kind(value: ast::ImportOrExportKind) -> types::ImportOrExportKind {
    match value {
        ast::ImportOrExportKind::Value => types::ImportOrExportKind::Value,
        ast::ImportOrExportKind::Type => types::ImportOrExportKind::Type,
    }
}

pub const fn with_clause_keyword(value: ast::WithClauseKeyword) -> types::WithClauseKeyword {
    match value {
        ast::WithClauseKeyword::With => types::WithClauseKeyword::With,
        ast::WithClauseKeyword::Assert => types::WithClauseKeyword::Assert,
    }
}

pub const fn ts_type_operator_operator(
    value: ast::TSTypeOperatorOperator,
) -> types::TSTypeOperatorOperator {
    match value {
        ast::TSTypeOperatorOperator::Keyof => types::TSTypeOperatorOperator::Keyof,
        ast::TSTypeOperatorOperator::Unique => types::TSTypeOperatorOperator::Unique,
        ast::TSTypeOperatorOperator::Readonly => types::TSTypeOperatorOperator::Readonly,
    }
}

pub const fn ts_method_signature_kind(
    value: ast::TSMethodSignatureKind,
) -> types::TSMethodSignatureKind {
    match value {
        ast::TSMethodSignatureKind::Method => types::TSMethodSignatureKind::Method,
        ast::TSMethodSignatureKind::Get => types::TSMethodSignatureKind::Get,
        ast::TSMethodSignatureKind::Set => types::TSMethodSignatureKind::Set,
    }
}

pub const fn ts_namespace_declaration_kind(
    value: ast::TSNamespaceDeclarationKind,
) -> types::TSNamespaceDeclarationKind {
    match value {
        ast::TSNamespaceDeclarationKind::Module => types::TSNamespaceDeclarationKind::Module,
        ast::TSNamespaceDeclarationKind::Namespace => types::TSNamespaceDeclarationKind::Namespace,
    }
}
