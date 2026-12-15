//! Differential oracle tests: compare `oxc_flat_parser` against upstream
//! `oxc_parser` + `oracle::{oxc_flat_from_program, oxc_flat_from_expression}`.

use oxc_allocator::Allocator;
use oxc_span::SourceType;

use crate::{
    oxc_flat_free, oxc_flat_from_expression, oxc_flat_from_program,
    types::{Buffer, Comment, Data, Tag},
};

struct OwnedBuffer(Buffer);

impl Drop for OwnedBuffer {
    fn drop(&mut self) {
        unsafe { oxc_flat_free(self.0) };
    }
}

impl OwnedBuffer {
    fn len(&self) -> usize {
        self.0.len
    }

    fn tags(&self) -> &[Tag] {
        if self.0.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.0.tags.as_ptr(), self.0.len) }
        }
    }

    fn data(&self) -> &[Data] {
        if self.0.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.0.data.as_ptr(), self.0.len) }
        }
    }

    fn starts(&self) -> &[u32] {
        if self.0.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.0.starts.as_ptr(), self.0.len) }
        }
    }

    fn ends(&self) -> &[u32] {
        if self.0.ends_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.0.ends.as_ptr(), self.0.ends_len) }
        }
    }

    fn end_bases(&self) -> &[u32] {
        let chunks = self.0.len.div_ceil(64);
        if chunks == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.0.end_bases.as_ptr(), chunks) }
        }
    }

    fn end_bits(&self) -> &[u64] {
        let chunks = self.0.len.div_ceil(64);
        if chunks == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.0.end_bits.as_ptr(), chunks) }
        }
    }

    fn bytes(&self) -> &[u8] {
        if self.0.bytes_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.0.bytes.as_ptr(), self.0.bytes_len) }
        }
    }

    fn comments(&self) -> &[Comment] {
        if self.0.comments_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.0.comments.as_ptr(), self.0.comments_len) }
        }
    }

    fn end(&self, i: usize) -> u32 {
        let tag = self.tags()[i];
        let kind = tag as u8;
        if kind < Tag::IdentifierName as u8 {
            return self.starts()[i] + unsafe { self.data()[i].token_len };
        }
        if kind < Tag::TemplateElement as u8 {
            let text = unsafe { self.data()[i].text };
            if !text.len.in_bytes() {
                return self.starts()[i] + text.offset;
            }
        }
        let chunk = i >> 6;
        let mask = u64::MAX >> (63 - (i & 63));
        let rank = self.end_bases()[chunk] as usize + (self.end_bits()[chunk] & mask).count_ones() as usize;
        self.ends()[rank - 1]
    }

    fn prefixed(&self, offset: usize) -> &[u8] {
        let bytes = self.bytes();
        let len = u32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        &bytes[offset + 4..offset + 4 + len]
    }

    fn text_bytes<'a>(&'a self, i: usize, source: &'a [u8]) -> &'a [u8] {
        let tag = self.tags()[i];
        let text = unsafe { self.data()[i].text };
        let len = text.len.len() as usize;
        if text.len.in_bytes() {
            let start = text.offset as usize;
            &self.bytes()[start..start + len]
        } else {
            let prefix = usize::from(matches!(tag, Tag::PrivateIdentifier | Tag::StringLiteral));
            let start = self.starts()[i] as usize + prefix;
            &source[start..start + len]
        }
    }

    fn regexp_pattern(&self, i: usize) -> &[u8] {
        let regex = unsafe { self.data()[i].reg_exp_literal };
        let len = u32::from_le_bytes([regex.len[0], regex.len[1], regex.len[2], 0]) as usize;
        let offset = regex.offset as usize;
        if len == 0xff_ffff {
            self.prefixed(offset - 4)
        } else {
            &self.bytes()[offset..offset + len]
        }
    }

    fn template_raw_cooked(&self, i: usize) -> (&[u8], Option<&[u8]>) {
        let el = unsafe { self.data()[i].template_element };
        let offset = el.offset as usize;
        let raw = self.prefixed(offset);
        let cooked = el.has_cooked.then(|| self.prefixed(offset + 4 + raw.len()));
        (raw, cooked)
    }
}

fn data_raw_bytes(d: Data) -> [u8; 8] {
    unsafe { std::mem::transmute::<Data, [u8; 8]>(d) }
}

fn assert_buffers_equal(label: &str, source: &str, flat: &OwnedBuffer, oracle: &OwnedBuffer) {
    assert_eq!(
        flat.len(),
        oracle.len(),
        "[{label}] node count mismatch for source:\n{source}"
    );
    let src = source.as_bytes();
    for i in 0..flat.len() {
        let f_tag = flat.tags()[i];
        let o_tag = oracle.tags()[i];
        assert_eq!(
            f_tag, o_tag,
            "[{label}] tag mismatch at node {i} for source:\n{source}"
        );
        assert_eq!(
            flat.starts()[i],
            oracle.starts()[i],
            "[{label}] start mismatch at node {i} ({f_tag:?}) for source:\n{source}"
        );
        assert_eq!(
            flat.end(i),
            oracle.end(i),
            "[{label}] end mismatch at node {i} ({f_tag:?}) for source:\n{source}"
        );

        let kind = f_tag as u8;
        if kind >= Tag::IdentifierName as u8 && kind < Tag::TemplateElement as u8 {
            let f_text = flat.text_bytes(i, src);
            let o_text = oracle.text_bytes(i, src);
            assert_eq!(
                f_text, o_text,
                "[{label}] text mismatch at node {i} ({f_tag:?}) for source:\n{source}"
            );
        } else if f_tag == Tag::TemplateElement {
            let f_el = unsafe { flat.data()[i].template_element };
            let o_el = unsafe { oracle.data()[i].template_element };
            assert_eq!(
                (f_el.tail, f_el.has_cooked),
                (o_el.tail, o_el.has_cooked),
                "[{label}] template_element flags mismatch at node {i} for source:\n{source}"
            );
            assert_eq!(
                flat.template_raw_cooked(i),
                oracle.template_raw_cooked(i),
                "[{label}] template_element text mismatch at node {i} for source:\n{source}"
            );
        } else if f_tag == Tag::RegExpLiteral {
            let f_re = unsafe { flat.data()[i].reg_exp_literal };
            let o_re = unsafe { oracle.data()[i].reg_exp_literal };
            assert_eq!(
                f_re.flags.into_bits(),
                o_re.flags.into_bits(),
                "[{label}] regexp flags mismatch at node {i} for source:\n{source}"
            );
            assert_eq!(
                flat.regexp_pattern(i),
                oracle.regexp_pattern(i),
                "[{label}] regexp pattern mismatch at node {i} for source:\n{source}"
            );
        } else if f_tag == Tag::NumericLiteral {
            let f_num = unsafe { flat.data()[i].numeric_literal }.to_bits();
            let o_num = unsafe { oracle.data()[i].numeric_literal }.to_bits();
            assert_eq!(
                f_num, o_num,
                "[{label}] numeric_literal mismatch at node {i} for source:\n{source}"
            );
        } else {
            assert_eq!(
                data_raw_bytes(flat.data()[i]),
                data_raw_bytes(oracle.data()[i]),
                "[{label}] data payload mismatch at node {i} ({f_tag:?}) for source:\n{source}"
            );
        }
    }

    let f_comments = flat.comments();
    let o_comments = oracle.comments();
    assert_eq!(
        f_comments.len(),
        o_comments.len(),
        "[{label}] comment count mismatch for source:\n{source}"
    );
    for (idx, (fc, oc)) in f_comments.iter().zip(o_comments.iter()).enumerate() {
        assert_eq!(
            (
                fc.span.start,
                fc.span.end,
                fc.node,
                fc.attached_to,
                fc.placement,
                fc.kind,
                fc.position,
                fc.newlines.into_bits(),
                fc.content,
            ),
            (
                oc.span.start,
                oc.span.end,
                oc.node,
                oc.attached_to,
                oc.placement,
                oc.kind,
                oc.position,
                oc.newlines.into_bits(),
                oc.content,
            ),
            "[{label}] comment {idx} mismatch for source:\n{source}"
        );
    }
}

fn check_program(label: &str, source: &str, source_type: SourceType) {
    let flat_alloc = Allocator::new();
    let flat_ret = oxc_flat_parser::Parser::new(&flat_alloc, source, source_type).parse();
    let flat_buf = OwnedBuffer(flat_ret.buffer);

    let oxc_alloc = Allocator::new();
    let oxc_ret = oxc_parser::Parser::new(&oxc_alloc, source, source_type).parse();
    let oracle_buf = OwnedBuffer(unsafe { oxc_flat_from_program(&oxc_ret.program) });

    assert_eq!(
        flat_ret.panicked, oxc_ret.fatal_error,
        "[{label}] panicked/fatal_error mismatch for source:\n{source}"
    );
    assert_eq!(
        flat_ret.errors.len(),
        oxc_ret.diagnostics.len(),
        "[{label}] error_count mismatch for source:\n{source}"
    );
    assert_buffers_equal(label, source, &flat_buf, &oracle_buf);
}

fn check_program_preserve_parens_false(label: &str, source: &str, source_type: SourceType) {
    let flat_alloc = Allocator::new();
    let flat_ret = oxc_flat_parser::Parser::new(&flat_alloc, source, source_type)
        .with_options(oxc_flat_parser::ParseOptions {
            preserve_parens: false,
            ..oxc_flat_parser::ParseOptions::default()
        })
        .parse();
    let flat_buf = OwnedBuffer(flat_ret.buffer);

    let oxc_alloc = Allocator::new();
    let oxc_ret = oxc_parser::Parser::new(&oxc_alloc, source, source_type)
        .with_options(oxc_parser::ParseOptions {
            preserve_parens: false,
            ..oxc_parser::ParseOptions::default()
        })
        .parse();
    let oracle_buf = OwnedBuffer(unsafe { oxc_flat_from_program(&oxc_ret.program) });

    assert_eq!(
        flat_ret.panicked, oxc_ret.fatal_error,
        "[{label}] panicked/fatal_error mismatch for source:\n{source}"
    );
    assert_eq!(
        flat_ret.errors.len(),
        oxc_ret.diagnostics.len(),
        "[{label}] error_count mismatch for source:\n{source}"
    );
    assert_buffers_equal(label, source, &flat_buf, &oracle_buf);
}

fn check_expression(label: &str, source: &str, source_type: SourceType) {
    let flat_alloc = Allocator::new();
    let flat_res = oxc_flat_parser::Parser::new(&flat_alloc, source, source_type).parse_expression();

    let oxc_alloc = Allocator::new();
    let oxc_res = oxc_parser::Parser::new(&oxc_alloc, source, source_type).parse_expression();

    match (flat_res, oxc_res) {
        (Ok(buf), Ok(expr)) => {
            let flat_buf = OwnedBuffer(buf);
            let oracle_buf = OwnedBuffer(unsafe { oxc_flat_from_expression(&expr) });
            assert_buffers_equal(label, source, &flat_buf, &oracle_buf);
        }
        (Err(f_errs), Err(o_errs)) => {
            assert_eq!(
                f_errs.len(),
                o_errs.len(),
                "[{label}] expr error_count mismatch for source:\n{source}"
            );
        }
        (f, o) => {
            panic!(
                "[{label}] parse_expression ok/err mismatch: flat={} oracle={} for:\n{source}",
                f.is_ok(),
                o.is_ok()
            );
        }
    }
}

#[test]
fn oracle_parity_programs() {
    let js = SourceType::cjs();
    let script = SourceType::script();
    let mjs = SourceType::mjs();
    let jsx = SourceType::jsx();
    let ts = SourceType::ts();
    let tsx = SourceType::tsx();
    let dts = SourceType::d_ts();
    let unambiguous = SourceType::unambiguous();

    let cases: &[(&str, SourceType, &str)] = &[
        // Empty, hashbang, directives, basic statements
        ("empty", mjs, ""),
        ("hashbang_and_directive", mjs, "#!/usr/bin/env node\n'use strict';\nconst x = 1;"),
        ("empty_and_debugger", script, "; ; debugger;"),
        ("labels_and_with", script, "outer: with (obj) { if (a) break outer; else continue; }"),
        ("loops", mjs, "for (let i = 0; i < 10; i++) {} for (;;) break; for (var k in o) {} for await (const v of xs) {}"),
        ("switch_statement", mjs, "switch (x) { case 1: a(); break; case 2: default: b(); }"),
        ("try_catch_finally", mjs, "try { a(); } catch ({ message }) { b(message); } finally { c(); }"),
        ("try_optional_catch", mjs, "try { a(); } catch {}"),
        ("throw_return_yield", mjs, "function* gen(x) { yield; yield x; yield* other(); if (!x) throw new Error(); return 42; }"),
        ("var_let_const_using", mjs, "var a = 1; let b; const c = 3; { using d = get(); await using e = getAsync(); }"),
        ("top_level_await", mjs, "const mod = await import('./x.js', { with: { type: 'json' } });"),
        // Functions & arrows & cover grammar
        ("functions", mjs, "function f(a, b = 1, ...rest) { return a + b + rest.length; } async function* ag() {}"),
        ("arrows", mjs, "const a = x => x; const b = async (x = 1, ...r) => ({ x, r }); const c = () => { return; };"),
        ("cover_grammar_destructuring", mjs, "([a, , b = 1, ...c] = [1, , 2, 3]); ({ x, y: z = 2, [k]: v, ...rest } = obj);"),
        ("binding_patterns", mjs, "const [a, , [b = 1], ...c] = arr; const { d, e: f = 2, ['g']: h, ...r } = obj;"),
        ("sequence_and_parens", mjs, "const x = (1, 2, (3 + 4) * 5);"),
        // Literals, escapes, templates, regex, bigint
        ("numbers_and_bigint", mjs, "const xs = [0, -0, 1_000, 0xff, 0b1010, 0o77, 1.5e-3, 12345678901234567890n];"),
        ("strings_and_escapes", mjs, r#"const s = "a\nb\u{1F600}\uD800\x41"; const r = 'plain';"#),
        ("unicode_identifiers", mjs, r#"const \u0061b = 1; const café = \u{61}b;"#),
        ("template_literals", mjs, r#"const a = `hello ${name}!`; const b = tag`raw\n${1}\uinvalid`;"#),
        ("regex_literals", mjs, r#"const r1 = /abc\/def/gimsuyd; const r2 = /[a-z&&[^d]]/v;"#),
        // Operators, chains, objects, arrays
        ("operators", mjs, "let x = a ?? b || c && d | e ^ f & g == h !== i < j <= k > l >= m << n >> o >>> p + q - r * s / t % u ** v;"),
        ("unary_and_update", mjs, "let x = ++a + b-- + ~c + !d + +e + -f + typeof g + void h + delete o.k;"),
        ("optional_chaining", mjs, "const v = a?.b?.[c]?.(1, 2)?.#priv;"),
        ("object_methods", mjs, "const o = { a, b: 1, [c]: 2, get x() { return 1; }, set x(v) {}, async *m() {}, ...spread };"),
        ("new_target_and_import_meta", mjs, "function F() { return new.target; } const u = import.meta.url;"),
        // Classes, private fields, decorators, accessors
        ("class_full", mjs, "@dec class C extends Base { #p = 1; static { this.#m(); } static #m() { return #p in this; } accessor x = 2; get y() { return super.y; } }"),
        ("class_expression", mjs, "const K = class Named { constructor(a) { this.a = a; } };"),
        // Modules & import attributes
        ("imports", mjs, "import 'side'; import {} from 'empty'; import def, * as ns from 'a'; import { x, y as z } from 'b' with { type: 'json' };"),
        ("import_phases", mjs, "import source s from 'mod'; import defer * as d from 'mod'; const p = import.source('x'); const q = import.defer('y');"),
        ("exports", mjs, "export const a = 1; export { a as b }; export { c } from 'm' with { type: 'js' }; export * as ns from 'm'; export default function() {}"),
        ("commonjs_script", js, "const x = require('fs'); module.exports = { x };"),
        ("unambiguous_for_await", unambiguous, "for await (const x of xs) {}"),
        ("unambiguous_await_reparse", unambiguous, "/before/.test(await /x/u); /after/.test('after'); export {};"),
        ("unambiguous_script", unambiguous, "await /x/; for await (const x of xs) {}"),
        ("unambiguous_await_identifier", unambiguous, "await foo();"),
        // JSX
        ("jsx_elements", jsx, "const el = <div id='a' disabled {...props}><Foo.Bar ns:attr={1}>{/* c */}Hello &amp; world<></>{...kids}</Foo.Bar></div>;"),
        ("jsx_fragment_and_empty", jsx, "const f = <><A /><B>{}</B></>;"),
        // TypeScript types & declarations
        ("ts_interface_and_index", ts, "export interface I<T extends U = string> extends Base<T> { readonly a?: number; [key: string]: unknown; (x: T): void; new (x: number): I<T>; get g(): number; m?(a: T): T; }"),
        ("ts_type_aliases_and_ops", ts, "type A = keyof typeof obj; type B = readonly [a: number, b?: string, ...boolean[]]; type C = unique symbol;"),
        ("ts_conditional_mapped_template", ts, "type M<T> = { +readonly [K in keyof T as `get_${K & string}`]-?: T[K] extends infer U ? U : never };"),
        ("ts_generics_variance", ts, "type Box<const in out T extends object = {}> = { value: T };"),
        ("ts_enums", ts, "const enum E { A, B = 2, ['C'] = 3, [`D`] = 4 } declare enum F { X }"),
        ("ts_namespaces_and_modules", ts, "namespace A.B { export const x = 1; } declare module 'pkg' { export function f(): void; } declare global { interface Window { x: number; } }"),
        ("ts_classes_and_modifiers", ts, "abstract class Base { abstract m(): void; constructor(public readonly x: number, protected override y?: string) {} declare z: number; static [k: string]: any; }"),
        ("ts_expressions", ts, "const a = x as const; const b = y satisfies Record<string, number>; const c = <string>z!; const d = fn<number>;"),
        ("ts_import_export_equals", ts, "import type { T } from 'm'; import x = require('r'); export = x; export as namespace GlobalLib;"),
        ("ts_import_type_and_predicate", ts, "type P = import('mod', { with: { type: 'json' } }).Foo<number>; function assertStr(this: unknown, x: unknown): asserts x is string {}"),
        ("ts_function_and_ctor_types", ts, "type F = <T>(a: T) => T; type C = abstract new <T>(a: T) => T;"),
        ("ts_jsdoc_types", ts, "type N = ?number; type NN = !string; type Q = [?, number];"),
        ("ts_catch_annotation", ts, "try {} catch (e: unknown) {}"),
        // `export type` forms and declaration keyword lookahead
        ("ts_export_type_forms", ts, "export type { T } from 'm'; export type * as ns from 'm'; export type T = string; type T2 = number; type\nT3 = 1; export default interface I {}"),
        ("ts_enum_const_declaration", ts, "const enum E { A } declare const enum F { B } export const enum G { C }"),
        ("ts_declaration_single_statement", ts, "if (x) interface I {} if (y) type T = 1; if (z) enum E { A }"),
        // Type predicates with keyword-like names and escaped keywords
        ("ts_type_predicates_keywords", ts, "function f(x: unknown): x is string {} function g(): this is { a: 1 } {} function h(): void is never {} type T = (x: unknown) => x is true;"),
        ("ts_escaped_keyword_type", ts, r"type A = \u006beyof.x; type B = \u0069nfer T; type C = \u0072eadonly.y;"),
        ("ts_mapped_type_starts", ts, "type A = { readonly [K in keyof T]: T[K] }; type B = { +readonly [K in keyof T]: T[K] }; type C = { [K in keyof T]: T[K] };"),
        ("ts_tuple_named_members", ts, "type T = [a: number, b?: string, ...c: boolean[]]; type U = [a: number, ...rest: string[]];"),
        ("ts_class_implements_newline", ts, "class C implements A\n<T> {} interface I extends A\n<T> {}"),
        ("ts_parenthesized_instantiation", ts, "const a = (foo<number>)?.<string>(); const b = foo<number>?.<string>(); const c = a?.b<c>\n[d];"),
        ("ts_external_module_attributes", ts, "declare module 'pkg' with { type: 'json' } { export function f(): void; }"),
        ("ts_external_module_attribute_errors", ts, "declare module 'pkg' with { readonly type: `json`; 'resolution-mode': 'require'; }"),
        ("ts_getter_setter_signature_modifiers", ts, "interface I { readonly get x(): number; public set x(v: number); }"),
        ("ts_keyword_type_qualified_escaped", ts, r"type A = \u006beyof.T; type B = \u0072eadonly.T; type C = \u0069nfer.T;"),
        // JSX escaped identifier
        ("jsx_escaped_identifier", jsx, r"const x = <\u0061 />;"),
        // 0.173? parenthesized assignment targets (preserve_parens false tested separately below)
        ("paren_assignment_targets", script, "([a, , b = 1, ...c] = x); ({ a, b: c = 2 } = y); for ([x] of xs) {}"),
        ("tsx_generic_arrow_and_jsx", tsx, "const f = <T,>(x: T) => <Comp<T> prop={x} />;"),
        ("dts_ambient", dts, "export declare function f(x: number): string; export declare class C { m(): void; } export declare const v: 1;"),
        // Comments & pure annotations
        ("comments_all_kinds", mjs, "// line\n/* single */\n/*\n * multi\n */\n/** jsdoc */\n/*! legal */\nconst a = /*#__PURE__*/ foo(); const b = /*#__NO_SIDE_EFFECTS__*/ () => 1;"),
        // Syntax error recovery & regression cases
        ("error_recovery_missing_expr", mjs, "const x = ; function f(a,) { return a + ; }"),
        ("error_recovery_unclosed", mjs, "if (a) { const b = [1, 2"),
        ("error_recovery_ts", ts, "const x: number = ; interface Bad { a: string; }"),
        ("reg_object_rest_array_target", mjs, "({...[]}=x)"),
        ("reg_object_rest_object_target", mjs, "({...{}}=x)"),
        ("reg_for_of_paren_target", mjs, "for((a)of b);"),
        ("reg_for_in_paren_target", mjs, "for((a)in b);"),
        ("reg_decorator_optional_chain_instantiation", ts, "@a?.b<T>.c class C {}"),
        ("reg_interface_missing_type_annotation", ts, "interface Bad { x: ; }"),
    ];

    for &(label, source_type, source) in cases {
        check_program(label, source, source_type);
    }
}

#[test]
fn oracle_parity_preserve_parens_false() {
    let script = SourceType::script();
    let ts = SourceType::ts();

    let cases: &[(&str, SourceType, &str)] = &[
        ("paren_assignment_empty_object", script, "({}) = x;"),
        ("paren_assignment_empty_array", script, "([]) = x;"),
        ("paren_assignment_nested_array", script, "[([])] = x;"),
        ("paren_assignment_nested_object", script, "({ a: ([]) } = x);"),
        ("paren_assignment_nested_default", script, "({ a: ([] = y) } = x);"),
        ("paren_assignment_identifier", script, "(a) = 1;"),
        ("paren_assignment_member", script, "(a.b) = 1;"),
        ("paren_assignment_property", script, "({ a: (b) } = x);"),
        ("paren_assignment_rest", script, "[...([])] = x;"),
        ("paren_ts_assignment", ts, "([a, (b)] = x);"),
    ];

    for &(label, source_type, source) in cases {
        check_program_preserve_parens_false(label, source, source_type);
    }
}

#[test]
fn oracle_parity_expressions() {
    let mjs = SourceType::mjs();
    let jsx = SourceType::jsx();
    let ts = SourceType::ts();
    let tsx = SourceType::tsx();

    let cases: &[(&str, SourceType, &str)] = &[
        ("expr_lit_num", mjs, "42.5"),
        ("expr_lit_neg_zero", mjs, "-0"),
        ("expr_lit_str_escaped", mjs, r#""hello\n\u{1F600}""#),
        ("expr_lit_bigint", mjs, "9007199254740993n"),
        ("expr_lit_regex", mjs, "/foo\\d+/gi"),
        ("expr_template", mjs, "`a${1 + 2}b`"),
        ("expr_tagged_invalid_escape", mjs, r#"tag`\unicode${1}`"#),
        ("expr_array_holes", mjs, "[1, , , ...xs]"),
        ("expr_object_shorthand", mjs, "({ a, b: 2, [k]: 3, get g() { return 1; }, ...r })"),
        ("expr_arrow", mjs, "async (a, [b, , ...c] = []) => a + b"),
        ("expr_optional_chain", mjs, "a?.b?.[0]?.(x, ...y)"),
        ("expr_conditional", mjs, "a ? b : c ? d : e"),
        ("expr_assignment_destructure", mjs, "([a, , b = 1, ...c] = x)"),
        ("expr_class", mjs, "class extends Base { #x = 1; m() { return #x in this; } }"),
        ("expr_new_pure", mjs, "/*#__PURE__*/ new Foo(1, 2)"),
        ("expr_import_call", mjs, "import('./a.js', { with: { type: 'json' } })"),
        ("expr_jsx", jsx, "<Box a={1} {...p}>hi &lt; there</Box>"),
        ("expr_ts_as_satisfies", ts, "(x as number | null)! satisfies number"),
        ("expr_ts_instantiation", ts, "map<string, number>"),
        ("expr_tsx_generic", tsx, "<Comp<number> v={1} />"),
        // Error cases
        ("expr_err_empty", mjs, ""),
        ("expr_err_incomplete", mjs, "1 + * 2"),
        ("expr_err_trailing", mjs, "1 + 2; 3"),
    ];

    for &(label, source_type, source) in cases {
        check_expression(label, source, source_type);
    }
}
