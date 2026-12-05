#ifndef OXC_SEMANTIC_H
#define OXC_SEMANTIC_H

#include "oxc_parser.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct OxcSemanticOptions {
    bool check_syntax_error;
} OxcSemanticOptions;

typedef struct OxcScope {
    uint32_t parent_id; /* UINT32_MAX if root scope */
    uint32_t node_id;
    OxcScopeFlags flags;
} OxcScope;

typedef struct OxcSymbol {
    OxcSpan span;
    OxcStr name;
    uint32_t scope_id;
    uint32_t declaration_node_id;
    OxcSymbolFlags flags;
} OxcSymbol;

typedef struct OxcReference {
    uint32_t symbol_id; /* UINT32_MAX if unresolved (e.g. global) */
    uint32_t node_id;
    uint32_t scope_id;
    OxcReferenceFlags flags;
} OxcReference;

typedef struct OxcSemanticResult {
    const OxcScope *scopes_ptr;
    size_t scopes_len;
    const OxcSymbol *symbols_ptr;
    size_t symbols_len;
    const OxcReference *references_ptr;
    size_t references_len;
    const OxcDiagnostic *diagnostics_ptr;
    size_t diagnostics_len;
} OxcSemanticResult;

/*
 * Run semantic analysis on a parsed Program in-place.
 * Populates scope_id, symbol_id, reference_id, label_id, and node_id on AST nodes
 * and allocates the returned tables + diagnostics into `parsed->allocator`.
 * Everything is freed when `oxc_free(parsed->allocator)` is called.
 *
 * Note: `parsed` should be parsed with `enable_ident_hashes = true`.
 */
extern OxcSemanticResult oxc_semantic_analyze(
    const OxcParseResult *parsed,
    const OxcSemanticOptions *options
);

#ifdef __cplusplus
}
#endif

#endif /* OXC_SEMANTIC_H */
