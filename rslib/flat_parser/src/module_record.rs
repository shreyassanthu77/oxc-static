use oxc_allocator::{Allocator, ArenaVec};
use oxc_ast::ast::*;
use oxc_data_structures::buffered_vec::BufferedVec;
use oxc_diagnostics::OxcDiagnostic;
use oxc_ecmascript::BoundNames;
use oxc_span::{GetSpan, Span};
use oxc_syntax::module_record::*;

use crate::diagnostics;

pub struct ModuleRecordBuilder<'a> {
    allocator: &'a Allocator,
    source_type: SourceType,
    module_record: ModuleRecord<'a>,
    import_entries: BufferedVec<ArenaVec<'a, ImportEntry<'a>>, 4>,
    dynamic_imports: BufferedVec<ArenaVec<'a, DynamicImport>, 4>,
    import_metas: BufferedVec<ArenaVec<'a, Span>, 4>,
    export_entries: BufferedVec<ArenaVec<'a, ExportEntry<'a>>, 4>,
    exported_bindings_duplicated: ArenaVec<'a, NameSpan<'a>>,
    /// `default` exports of declarations skipped because their module request is not UTF-8.
    /// They still count towards the duplicate default export check.
    skipped_default_exports: ArenaVec<'a, Span>,
}

impl<'a> ModuleRecordBuilder<'a> {
    pub fn new(allocator: &'a Allocator, source_type: SourceType) -> Self {
        Self {
            allocator,
            source_type,
            module_record: ModuleRecord::new(allocator),
            import_entries: BufferedVec::new(ArenaVec::new_in(&allocator)),
            dynamic_imports: BufferedVec::new(ArenaVec::new_in(&allocator)),
            import_metas: BufferedVec::new(ArenaVec::new_in(&allocator)),
            export_entries: BufferedVec::new(ArenaVec::new_in(&allocator)),
            exported_bindings_duplicated: ArenaVec::new_in(&allocator),
            skipped_default_exports: ArenaVec::new_in(&allocator),
        }
    }

    pub fn build(self) -> (ModuleRecord<'a>, Vec<OxcDiagnostic>) {
        let Self {
            allocator,
            source_type,
            mut module_record,
            import_entries,
            dynamic_imports,
            import_metas,
            export_entries,
            exported_bindings_duplicated,
            skipped_default_exports,
        } = self;

        // The `ParseModule` algorithm requires `importedBoundNames` (import entries) to be
        // resolved before resolving export entries.
        module_record.import_entries = import_entries.into_vec();
        Self::resolve_export_entries(allocator, &mut module_record, export_entries.into_vec());
        let errors = Self::errors(
            source_type,
            &module_record,
            &exported_bindings_duplicated,
            &skipped_default_exports,
        );
        module_record.dynamic_imports = dynamic_imports.into_vec();
        module_record.import_metas = import_metas.into_vec();
        (module_record, errors)
    }

    /// Returns true if the file contains module syntax (import/export declarations or import.meta).
    pub fn has_module_syntax(&self) -> bool {
        self.module_record.has_module_syntax
    }

    /// Number of dynamic imports recorded.
    pub fn dynamic_imports_len(&self) -> usize {
        self.dynamic_imports.len()
    }

    /// Number of `import.meta`s recorded.
    pub fn import_metas_len(&self) -> usize {
        self.import_metas.len()
    }

    /// Keep the first `dynamic_imports_len` dynamic imports and `import_metas_len` `import.meta`s.
    #[inline]
    pub fn truncate_expression_records(
        &mut self,
        dynamic_imports_len: usize,
        import_metas_len: usize,
    ) {
        self.dynamic_imports.truncate(dynamic_imports_len);
        self.import_metas.truncate(import_metas_len);
    }

    /// Remove the dynamic imports and `import.meta`s, and return them.
    pub fn take_expression_records(&mut self) -> (ArenaVec<'a, DynamicImport>, ArenaVec<'a, Span>) {
        let dynamic_imports = std::mem::replace(
            &mut self.dynamic_imports,
            BufferedVec::new(ArenaVec::new_in(&self.allocator)),
        );
        let import_metas = std::mem::replace(
            &mut self.import_metas,
            BufferedVec::new(ArenaVec::new_in(&self.allocator)),
        );
        (dynamic_imports.into_vec(), import_metas.into_vec())
    }

    pub fn add_dynamic_import(&mut self, dynamic_import: DynamicImport) {
        self.dynamic_imports.push(dynamic_import);
    }

    pub fn add_import_meta(&mut self, span: Span) {
        self.import_metas.push(span);
    }

    /// Add the records of `other`, which are of source after the source recorded in `self`.
    pub fn append(&mut self, other: Self) {
        let Self {
            module_record,
            import_entries,
            dynamic_imports,
            import_metas,
            export_entries,
            exported_bindings_duplicated,
            skipped_default_exports,
            ..
        } = other;
        self.module_record.has_module_syntax |= module_record.has_module_syntax;
        for (name, requested_modules) in module_record.requested_modules {
            self.module_record
                .requested_modules
                .entry(name)
                .or_insert_with(|| ArenaVec::new_in(&self.allocator))
                .extend(requested_modules);
        }
        for entry in import_entries {
            self.import_entries.push(entry);
        }
        for dynamic_import in dynamic_imports {
            self.dynamic_imports.push(dynamic_import);
        }
        for import_meta in import_metas {
            self.import_metas.push(import_meta);
        }
        for entry in export_entries {
            self.export_entries.push(entry);
        }
        // Add the bindings again in source order, the order they were first added in.
        let mut bindings = module_record
            .exported_bindings
            .into_iter()
            .chain(
                exported_bindings_duplicated
                    .into_iter()
                    .map(|binding| (binding.name, binding.span)),
            )
            .collect::<Vec<_>>();
        bindings.sort_unstable_by_key(|(_, span)| span.start);
        for (name, span) in bindings {
            self.add_export_binding(name, span);
        }
        self.skipped_default_exports.extend(skipped_default_exports);
    }

    fn errors(
        source_type: SourceType,
        module_record: &ModuleRecord<'a>,
        exported_bindings_duplicated: &[NameSpan<'a>],
        skipped_default_exports: &[Span],
    ) -> Vec<OxcDiagnostic> {
        let mut errors = vec![];

        // Skip checking for exports in TypeScript
        if !source_type.is_typescript() {
            // It is a Syntax Error if the ExportedNames of ModuleItemList contains any duplicate entries.
            for name_span in exported_bindings_duplicated {
                let old_span = module_record.exported_bindings[&name_span.name];
                errors.push(diagnostics::duplicate_export(
                    &name_span.name,
                    name_span.span,
                    old_span,
                ));
            }

            // Multiple default exports
            // `export default foo`
            // `export { default }`
            let default_exports = module_record
                .local_export_entries
                .iter()
                .filter_map(|export_entry| export_entry.export_name.default_export_span())
                .chain(
                    module_record
                        .indirect_export_entries
                        .iter()
                        .filter_map(|export_entry| export_entry.export_name.default_export_span()),
                )
                .chain(skipped_default_exports.iter().copied());
            if default_exports.clone().count() > 1 {
                errors.push(diagnostics::duplicate_default_export(default_exports.collect()));
            }
        }

        errors
    }

    fn add_module_request(&mut self, name: Str<'a>, requested_module: RequestedModule) {
        self.module_record
            .requested_modules
            .entry(name)
            .or_insert_with(|| ArenaVec::new_in(&self.allocator))
            .push(requested_module);
    }

    fn add_import_entry(&mut self, entry: ImportEntry<'a>) {
        self.import_entries.push(entry);
    }

    fn add_export_entry(&mut self, entry: ExportEntry<'a>) {
        self.export_entries.push(entry);
    }

    fn add_export_binding(&mut self, name: Str<'a>, span: Span) {
        if let Some(old_node) = self.module_record.exported_bindings.insert(name, span) {
            self.exported_bindings_duplicated.push(NameSpan::new(name, old_node));
        }
    }

    pub fn record_export_binding(&mut self, name: Str<'a>, span: Span) {
        self.add_export_binding(name, span);
        if name == "default" {
            self.skipped_default_exports.push(span);
        }
        self.module_record.has_module_syntax = true;
    }

    pub fn record_default_export(&mut self, default_keyword_span: Span) {
        self.skipped_default_exports.push(default_keyword_span);
        self.module_record.has_module_syntax = true;
    }

    pub fn clear_exports(&mut self) {
        self.module_record.exported_bindings.clear();
        self.exported_bindings_duplicated.clear();
        self.skipped_default_exports.clear();
    }

    /// [ParseModule](https://tc39.es/ecma262/#sec-parsemodule)
    /// Step 10.
    fn resolve_export_entries(
        allocator: &'a Allocator,
        module_record: &mut ModuleRecord<'a>,
        mut export_entries: ArenaVec<'a, ExportEntry<'a>>,
    ) {
        if let Some(first) = export_entries.first() {
            let is_star = first.import_name.is_all_but_default();
            if export_entries.iter().all(|entry| {
                entry.module_request.is_some() && entry.import_name.is_all_but_default() == is_star
            }) {
                // Reuse the original buffer when every export has the same non-local destination.
                if is_star {
                    debug_assert!(export_entries.iter().all(|entry| entry.export_name.is_null()));
                    module_record.star_export_entries = export_entries;
                } else {
                    module_record.indirect_export_entries = export_entries;
                }
                return;
            }
        }

        // Retain local exports in their original buffer, avoiding a second arena allocation.
        // 10. For each ExportEntry Record ee of exportEntries, do
        export_entries.retain_mut(|entry| {
            // a. If ee.[[ModuleRequest]] is null, then
            if entry.module_request.is_none() {
                let ExportLocalName::Name(local_name) = &entry.local_name else {
                    // i. If ee.[[LocalName]] is not an element of importedBoundNames, then
                    // 1. Append ee to localExportEntries.
                    return true;
                };
                let Some(import) = module_record
                    .import_entries
                    .iter()
                    .find(|import| import.local_name.name == local_name.name)
                else {
                    // i. If ee.[[LocalName]] is not an element of importedBoundNames, then
                    // 1. Append ee to localExportEntries.
                    return true;
                };
                // ii. Else,
                // 1. Let ie be the element of importEntries whose [[LocalName]] is the same as ee.[[LocalName]].
                let import_name = match &import.import_name {
                    ImportImportName::Name(name) => ExportImportName::Name(name.clone()),
                    ImportImportName::Default(span) => ExportImportName::Name(NameSpan::new(
                        allocator.alloc_str("default").into(),
                        *span,
                    )),
                    ImportImportName::Source(span) => ExportImportName::Source(*span),
                    // ParseModule 10.a.ii.3: normalize to `export * as name from 'mod'`.
                    ImportImportName::NamespaceObject => ExportImportName::All,
                };
                // Append the ExportEntry Record { [[ModuleRequest]]: ie.[[ModuleRequest]], [[ImportName]]: ie.[[ImportName]], [[LocalName]]: null, [[ExportName]]: ee.[[ExportName]] }
                // to indirectExportEntries.
                entry.statement_span = import.statement_span;
                entry.module_request = Some(import.module_request.clone());
                entry.import_name = import_name;
                entry.local_name = ExportLocalName::default();
                entry.is_type |= import.is_type;
            }

            // b. Else if ee.[[ImportName]] is all-but-default, then
            if entry.import_name.is_all_but_default() {
                // i. Assert: ee.[[ExportName]] is null.
                debug_assert!(entry.export_name.is_null());
                module_record.star_export_entries.push(std::mem::take(entry));
            } else {
                // c. Else,
                // i. Append ee to indirectExportEntries.
                module_record.indirect_export_entries.push(std::mem::take(entry));
            }
            false
        });
        module_record.local_export_entries = export_entries;
    }

    pub fn visit_import_expression(&mut self, e: &ImportExpression<'a>) {
        self.dynamic_imports.push(DynamicImport { span: e.span, module_request: e.source.span() });
    }

    pub fn visit_import_meta(&mut self, span: Span) {
        self.module_record.has_module_syntax = true;
        self.import_metas.push(span);
    }

    pub fn visit_import_declaration(&mut self, decl: &ImportDeclaration<'a>) {
        self.module_record.has_module_syntax = true;
        // Module records still require UTF-8 module specifiers. Keep other values in the AST only.
        let Some(source) = decl.source.value.as_str() else { return };
        let module_request = NameSpan::new(source.into(), decl.source.span);

        if let Some(specifiers) = &decl.specifiers {
            self.import_entries.reserve(specifiers.len());
            for specifier in specifiers {
                let local = specifier.local();
                let local_name = NameSpan::new(local.name.into(), local.span);
                let (import_name, is_type) = match specifier {
                    ImportDeclarationSpecifier::ImportSpecifier(specifier) => (
                        ImportImportName::Name(NameSpan::new(
                            specifier.imported.name(),
                            specifier.imported.span(),
                        )),
                        decl.import_kind.is_type() || specifier.import_kind.is_type(),
                    ),
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => {
                        (ImportImportName::NamespaceObject, decl.import_kind.is_type())
                    }
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(specifier) => {
                        let import_name = if decl.phase == Some(ImportPhase::Source) {
                            ImportImportName::Source(specifier.span)
                        } else {
                            ImportImportName::Default(specifier.span)
                        };
                        (import_name, decl.import_kind.is_type())
                    }
                };
                self.add_import_entry(ImportEntry {
                    statement_span: decl.span,
                    module_request: module_request.clone(),
                    import_name,
                    local_name,
                    is_type,
                });
            }
        }
        self.add_module_request(
            module_request.name,
            RequestedModule {
                statement_span: decl.span,
                span: module_request.span,
                is_type: decl.import_kind.is_type(),
                is_import: true,
            },
        );
    }

    pub fn visit_export_all_declaration(&mut self, decl: &ExportAllDeclaration<'a>) {
        self.module_record.has_module_syntax = true;
        let exported = decl.exported.as_ref().map(|name| NameSpan::new(name.name(), name.span()));
        // The duplicate-export check does not depend on the module request,
        // so the exported name is registered before the request is examined.
        if let Some(exported) = &exported {
            self.add_export_binding(exported.name, exported.span);
        }
        // Module records still require UTF-8 module specifiers. Keep other values in the AST only.
        let Some(source) = decl.source.value.as_str() else {
            if let Some(exported) = exported.filter(|exported| exported.name == "default") {
                self.skipped_default_exports.push(exported.span);
            }
            return;
        };
        let module_request = NameSpan::new(source.into(), decl.source.span);
        self.add_export_entry(ExportEntry {
            statement_span: decl.span,
            span: decl.span,
            module_request: Some(module_request.clone()),
            import_name: if exported.is_some() {
                ExportImportName::All
            } else {
                ExportImportName::AllButDefault
            },
            export_name: exported.map_or(ExportExportName::Null, ExportExportName::Name),
            local_name: ExportLocalName::default(),
            is_type: decl.export_kind.is_type(),
        });
        self.add_module_request(
            module_request.name,
            RequestedModule {
                statement_span: decl.span,
                span: module_request.span,
                is_type: decl.export_kind.is_type(),
                is_import: false,
            },
        );
    }

    pub fn visit_export_default_declaration(
        &mut self,
        decl: &ExportDefaultDeclaration<'a>,
        default_keyword_span: Span,
    ) {
        let local_name = match &decl.declaration {
            ExportDefaultDeclarationKind::Identifier(ident) => {
                ExportLocalName::Default(NameSpan::new(ident.name.into(), ident.span))
            }
            ExportDefaultDeclarationKind::FunctionDeclaration(func) => {
                func.id.as_ref().map_or_else(
                    || ExportLocalName::Null,
                    |id| ExportLocalName::Name(NameSpan::new(id.name.into(), id.span)),
                )
            }
            ExportDefaultDeclarationKind::ClassDeclaration(class) => class.id.as_ref().map_or_else(
                || ExportLocalName::Null,
                |id| ExportLocalName::Name(NameSpan::new(id.name.into(), id.span)),
            ),
            ExportDefaultDeclarationKind::TSInterfaceDeclaration(t) => {
                ExportLocalName::Name(NameSpan::new(t.id.name.into(), t.id.span))
            }
            _ => ExportLocalName::Null,
        };
        let export_entry = ExportEntry {
            statement_span: decl.span,
            span: decl.declaration.span(),
            module_request: None,
            import_name: ExportImportName::default(),
            export_name: ExportExportName::Default(default_keyword_span),
            local_name,
            is_type: match &decl.declaration {
                ExportDefaultDeclarationKind::ClassDeclaration(class) => class.declare,
                _ => decl.is_typescript_syntax(),
            },
        };
        self.add_export_entry(export_entry);
        self.module_record.has_module_syntax = true;
    }

    pub fn visit_export_declaration(&mut self, decl: &ExportDeclaration<'a>) {
        let export_kind = decl.export_kind();
        let declaration = &decl.declaration;
        iter_binding_identifiers_of_declaration(declaration, &mut |ident| {
            let export_name = ExportExportName::Name(NameSpan::new(ident.name.into(), ident.span));
            let local_name = ExportLocalName::Name(NameSpan::new(ident.name.into(), ident.span));
            let export_entry = ExportEntry {
                statement_span: decl.span,
                span: declaration.span(),
                module_request: None,
                import_name: ExportImportName::Null,
                export_name,
                local_name,
                is_type: export_kind.is_type(),
            };
            self.add_export_entry(export_entry);
            self.add_export_binding(ident.name.into(), ident.span);
        });
        self.module_record.has_module_syntax = true;
    }

    pub fn visit_export_named_declaration(&mut self, decl: &ExportNamedDeclaration<'a>) {
        self.export_entries.reserve(decl.specifiers.len());
        for specifier in &decl.specifiers {
            let export_name = ExportExportName::Name(NameSpan::new(
                specifier.exported.name(),
                specifier.exported.span(),
            ));
            let export_entry = ExportEntry {
                statement_span: decl.span,
                span: specifier.span,
                module_request: None,
                import_name: ExportImportName::Null,
                export_name,
                local_name: ExportLocalName::Name(NameSpan::new(
                    specifier.local.name(),
                    specifier.local.span(),
                )),
                is_type: specifier.export_kind.is_type() || decl.export_kind.is_type(),
            };
            self.add_export_entry(export_entry);
            self.add_export_binding(specifier.exported.name(), specifier.exported.span());
        }
        self.module_record.has_module_syntax = true;
    }

    pub fn visit_export_from_declaration(&mut self, decl: &ExportFromDeclaration<'a>) {
        self.module_record.has_module_syntax = true;
        // The duplicate-export check does not depend on the module request,
        // so exported names are registered before the request is examined.
        for specifier in &decl.specifiers {
            self.add_export_binding(specifier.exported.name(), specifier.exported.span());
        }
        // Module records still require UTF-8 module specifiers. Keep other values in the AST only.
        let Some(source) = decl.source.value.as_str() else {
            self.skipped_default_exports.extend(
                decl.specifiers
                    .iter()
                    .filter(|specifier| specifier.exported.name() == "default")
                    .map(|specifier| specifier.exported.span()),
            );
            return;
        };
        let module_request = NameSpan::new(source.into(), decl.source.span);
        self.add_module_request(
            module_request.name,
            RequestedModule {
                statement_span: decl.span,
                span: module_request.span,
                is_type: decl.export_kind.is_type(),
                is_import: false,
            },
        );

        self.export_entries.reserve(decl.specifiers.len());
        for specifier in &decl.specifiers {
            let export_name = ExportExportName::Name(NameSpan::new(
                specifier.exported.name(),
                specifier.exported.span(),
            ));
            let import_name = ExportImportName::Name(NameSpan::new(
                specifier.local.name(),
                specifier.local.span(),
            ));
            let export_entry = ExportEntry {
                statement_span: decl.span,
                span: specifier.span,
                module_request: Some(module_request.clone()),
                import_name,
                export_name,
                local_name: ExportLocalName::Null,
                is_type: specifier.export_kind.is_type() || decl.export_kind.is_type(),
            };
            self.add_export_entry(export_entry);
        }
    }

    pub fn set_module_syntax(&mut self) {
        self.module_record.has_module_syntax = true;
    }

    /// Forget module syntax that only a discarded parse has seen.
    pub fn unset_module_syntax(&mut self) {
        self.module_record.has_module_syntax = false;
    }
}

fn iter_binding_identifiers_of_declaration<'a, F>(decl: &Declaration<'a>, f: &mut F)
where
    F: FnMut(&BindingIdentifier<'a>),
{
    if let Declaration::VariableDeclaration(decl) = decl {
        decl.bound_names(f);
    } else if let Some(ident) = decl.id() {
        f(ident);
    }
}

