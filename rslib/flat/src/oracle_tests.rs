//! Differential oracle tests: compare `oxc_flat_parser` against upstream
//! `oxc_parser` + `oracle::{oxc_flat_from_program, oxc_flat_from_expression}`.

use oxc_allocator::Allocator;
use oxc_diagnostics::Diagnostics;
use oxc_span::SourceType;

use crate::{
    free_buffer, oxc_flat_from_expression, oxc_flat_from_program,
    types::{Buffer, Comment, Data, Tag},
};

struct OwnedBuffer(Buffer);

impl Drop for OwnedBuffer {
    fn drop(&mut self) {
        unsafe { free_buffer(self.0) };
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

    fn atoms(&self) -> &[crate::types::Atom] {
        if self.0.atoms_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.0.atoms.as_ptr(), self.0.atoms_len) }
        }
    }

    fn atom_bytes(&self, id: crate::types::AtomId) -> &[u8] {
        if let Some(text) = oxc_flat_parser::atom_table::predefined_text(id) {
            return text.as_bytes();
        }
        let entry = self.atoms()[(id.0 - oxc_flat_parser::atom_table::PREDEFINED_COUNT) as usize];
        &self.bytes()[entry.offset as usize..entry.offset as usize + entry.len as usize]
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
        if kind < Tag::Hashbang as u8 {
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
        if (tag as u8) >= Tag::IdentifierName as u8 && (tag as u8) < Tag::Hashbang as u8 {
            let atom = unsafe { self.data()[i].ident.atom };
            return self.atom_bytes(atom);
        }
        let text = unsafe { self.data()[i].text };
        let len = text.len.len() as usize;
        if text.len.in_bytes() {
            let start = text.offset as usize;
            &self.bytes()[start..start + len]
        } else {
            let prefix = usize::from(tag == Tag::StringLiteral);
            let start = self.starts()[i] as usize + prefix;
            &source[start..start + len]
        }
    }

    fn regexp_pattern<'a>(&self, i: usize, source: &'a [u8]) -> &'a [u8] {
        let regex = unsafe { self.data()[i].reg_exp_literal };
        let flags_len = regex.flags.into_bits().count_ones() as usize;
        let start = self.starts()[i] as usize;
        let end = self.end(i) as usize;
        &source[start + 1..end - 1 - flags_len]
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
        if kind >= Tag::IdentifierName as u8 && kind < Tag::Hashbang as u8 {
            let f_ident = unsafe { flat.data()[i].ident };
            let o_ident = unsafe { oracle.data()[i].ident };
            assert_eq!(
                f_ident.token_len, o_ident.token_len,
                "[{label}] ident token_len mismatch at node {i} ({f_tag:?}) for source:\n{source}"
            );
            let f_text = flat.text_bytes(i, src);
            let o_text = oracle.text_bytes(i, src);
            assert_eq!(
                f_text, o_text,
                "[{label}] ident text mismatch at node {i} ({f_tag:?}) for source:\n{source}"
            );
            assert_eq!(
                f_ident.atom, o_ident.atom,
                "[{label}] ident atom id mismatch at node {i} ({f_tag:?}) for source:\n{source}"
            );
        } else if kind >= Tag::Hashbang as u8 && kind < Tag::TemplateElement as u8 {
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
                flat.regexp_pattern(i, src),
                oracle.regexp_pattern(i, src),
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
        if fc.node != oc.node {
            let d = |b: &OwnedBuffer, n: crate::types::Node| {
                let i = n.0 as usize;
                (n, b.tags()[i], b.starts()[i], b.end(i))
            };
            panic!(
                "[{label}] comment {idx} owner mismatch for source:\n{source}\nflat: {:?}\noracle: {:?}",
                d(flat, fc.node), d(oracle, oc.node)
            );
        }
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

#[derive(Clone, Copy)]
enum DiagnosticCheck {
    Exact,
    // Arbitrary mutations can hit different recovery paths in the two parsers.
    Count,
}

impl DiagnosticCheck {
    fn compare(self, label: &str, source: &str, flat: &Diagnostics, upstream: &Diagnostics) {
        match self {
            Self::Exact => assert_eq!(flat, upstream, "[{label}] diagnostics: {source:?}"),
            Self::Count => assert_eq!(
                flat.len(), upstream.len(),
                "[{label}] diagnostic count: {source:?}\nflat: {flat:?}\nupstream: {upstream:?}"
            ),
        }
    }
}

fn check_program(label: &str, source: &str, source_type: SourceType) {
    check_program_with_options(label, source, source_type, true, DiagnosticCheck::Exact);
}

fn check_program_with_options(
    label: &str,
    source: &str,
    source_type: SourceType,
    preserve_parens: bool,
    diagnostics: DiagnosticCheck,
) {
    let flat_alloc = Allocator::new();
    let flat_ret = oxc_flat_parser::Parser::new(&flat_alloc, source, source_type)
        .with_options(oxc_flat_parser::ParseOptions {
            preserve_parens,
            module_record: true,
            ..Default::default()
        })
        .parse();
    let flat_buf = OwnedBuffer(flat_ret.buffer);
    unsafe { crate::free_regex_buffer(flat_ret.regex) };

    let oxc_alloc = Allocator::new();
    let oxc_ret = oxc_parser::Parser::new(&oxc_alloc, source, source_type)
        .with_options(oxc_parser::ParseOptions {
            preserve_parens,
            build_module_record: true,
            ..Default::default()
        })
        .parse();
    let oracle_buf = OwnedBuffer(unsafe { oxc_flat_from_program(&oxc_ret.program) });

    assert_eq!(
        flat_ret.panicked, oxc_ret.fatal_error,
        "[{label}] panicked/fatal_error mismatch for source:\n{source:?}"
    );
    diagnostics.compare(label, source, &flat_ret.errors, &oxc_ret.diagnostics);
    assert_eq!(flat_ret.is_flow_language, oxc_ret.is_flow_language, "{label}: {source}");
    assert_buffers_equal(label, source, &flat_buf, &oracle_buf);
    // A fatal parse discards the program. The two parsers use different
    // placeholder nodes and spans while unwinding incomplete declarations.
    if flat_ret.panicked {
        return;
    }
    let flat = &flat_ret.module_record;
    let upstream = oxc_ret.module_record.as_ref().expect("module record built");
    assert_eq!(flat.has_module_syntax, upstream.has_module_syntax, "{label}: {source}");
    assert_eq!(flat.import_entries, upstream.import_entries, "{label}: {source}");
    assert_eq!(flat.local_export_entries, upstream.local_export_entries, "{label}: {source}");
    assert_eq!(flat.indirect_export_entries, upstream.indirect_export_entries, "{label}: {source}");
    assert_eq!(flat.star_export_entries, upstream.star_export_entries, "{label}: {source}");
    assert_eq!(flat.dynamic_imports, upstream.dynamic_imports, "{label}: {source}");
    assert_eq!(flat.import_metas, upstream.import_metas, "{label}: {source}");
}

#[test]
fn oracle_module_records() {
    for source in [
        r#"import def, {a as b, "a-b" as ab} from "m"; export {b, def as d, ab};"#,
        r#"import * as ns from "./f"; export { ns }; export * as y from "m"; export * from "z";"#,
        r#"import source wasm from "w"; export { wasm }; import.defer("x"); import.meta.url;"#,
        r#"import "\uD800"; export * from "\uD800"; export {a as default} from "\uD800";"#,
        r#"export const {a: [x,, ...y], ...z} = obj, b = 1; export default function f() {}"#,
        r#"export default class {}; export { name as "alias" } from "p";"#,
        r#"export default x; export { x as default }; export { q as default } from "p";"#,
        r#"await x; import { foo } from "x"; export { foo }; import.meta; import("name");"#,
        r#"// @flow
            const x: number = 3;"#,
    ] {
        check_program("module records", source, SourceType::unambiguous());
    }
    for source in [
        r#"import { type T, value } from "m"; export { T, type value }; export type * from "t";"#,
        "export interface I {} export type T = I; export enum E { A } export namespace N {}",
        "export declare const x: number; export declare class C {} export default interface X {}",
        "export import Foo = Bar; export default function f(): void;",
    ] {
        check_program("TS module records", source, SourceType::ts());
    }
}

fn check_expression(label: &str, source: &str, source_type: SourceType) {
    check_expression_with_options(label, source, source_type, true, DiagnosticCheck::Exact);
}

fn check_expression_with_options(
    label: &str,
    source: &str,
    source_type: SourceType,
    preserve_parens: bool,
    diagnostics: DiagnosticCheck,
) {
    let flat_alloc = Allocator::new();
    let flat_res = oxc_flat_parser::Parser::new(&flat_alloc, source, source_type)
        .with_options(oxc_flat_parser::ParseOptions {
            preserve_parens,
            ..Default::default()
        })
        .parse_expression();

    let oxc_alloc = Allocator::new();
    let oxc_res = oxc_parser::Parser::new(&oxc_alloc, source, source_type)
        .with_options(oxc_parser::ParseOptions {
            preserve_parens,
            ..Default::default()
        })
        .parse_expression();

    match (flat_res, oxc_res) {
        (Ok((buf, regex, _stats)), Ok(expr)) => {
            let flat_buf = OwnedBuffer(buf);
            unsafe { crate::free_regex_buffer(regex) };
            let oracle_buf = OwnedBuffer(unsafe { oxc_flat_from_expression(&expr) });
            assert_buffers_equal(label, source, &flat_buf, &oracle_buf);
        }
        (Err(f_errs), Err(o_errs)) => {
            diagnostics.compare(label, source, &f_errs, &o_errs);
        }
        (f, o) => {
            panic!(
                "[{label}] parse_expression ok/err mismatch: flat={} oracle={} for:\n{source:?}",
                f.is_ok(),
                o.is_ok()
            );
        }
    }
}

#[test]
fn oracle_arrow_parameter_diagnostics() {
    for source in [
        "({ f() {} }) => 1",
        "({ f() {} } = obj) => 1",
        "async (a, { x: f() } = obj, b) => 1",
        "({ x: f() } = obj)",
        "async({ x: f() } = obj)",
        "([obj.x] = xs)",
        "async({ a: obj.x } = xs)",
        "async ({ get x() {} }) => 1",
        "(a + b) => 1",
        "(a, b.c, d()) => 1",
        "(x += 1) => 1",
        "((x)) => 1",
        "((x) = y) => 1",
        "({ a: [x, { set y(v) {} }] }) => 1",
        "([, x.y = z, ...rest]) => 1",
        "({ x: a.b = 1 } = obj) => 1",
        "([, a.b] = arr) => 1",
        "({...a.b}) => 1",
        "([a, ...b, c]) => 1",
        "async (...a.b) => 1",
        "(a + b, ...rest) => 1",
        "({ [f()]: a = { m() {} } }, [, b, ...rest]) => a",
        "async ({ x = () => 1 } = {}, ...[a]) => x",
        "({ f() {} })",
        "async({ f() {} })",
    ] {
        for ty in [SourceType::mjs(), SourceType::ts()] {
            for parens in [true, false] {
                let label = "arrow parameters";
                check_program_with_options(label, source, ty, parens, DiagnosticCheck::Exact);
                check_expression_with_options(label, source, ty, parens, DiagnosticCheck::Exact);
            }
        }
    }
    for source in [
        "({ f() {} }: T) => 1",
        "async ({ f() {} }?: T) => 1",
        "({ x }?: T) => x",
        "({ x } ? a : b)",
        "(this: T, x: number) => x",
        "(this: T, x? = 1) => x",
        "(this, a + b) => 1",
        "async (readonly a = x =>",
        "(public a = x =>",
        "async (a, private b = x =>",
        "async (readonly as T, publicValue satisfies U)",
        "(readonly satisfies T)",
        "async (async x => x)",
    ] {
        check_program("typed arrow parameters", source, SourceType::ts());
        check_expression("typed arrow parameters", source, SourceType::ts());
    }
}

fn hand_written_program_cases() -> Vec<(&'static str, SourceType, &'static str)> {
    let js = SourceType::cjs();
    let script = SourceType::script();
    let mjs = SourceType::mjs();
    let jsx = SourceType::jsx();
    let ts = SourceType::ts();
    let tsx = SourceType::tsx();
    let dts = SourceType::d_ts();
    let unambiguous = SourceType::unambiguous();

    vec![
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
        ("unambiguous_await_arrow", unambiguous, "await (() => { if (x) {} })(); export {};"),
        ("escaped_identifiers_and_label", mjs, r"const π = \u0061 => \u0061.\u0062; outer: for (;;) break outer;"),
        // JSX
        ("jsx_elements", jsx, "const el = <div id='a' disabled {...props}><Foo.Bar ns:attr={1}>{/* c */}Hello &amp; world<></>{...kids}</Foo.Bar></div>;"),
        ("jsx_fragment_and_empty", jsx, "const f = <><A /><B>{}</B></>;"),
        // TypeScript types & declarations
        ("ts_nested_decorators", ts, "@dec(() => class { static {} }) @other(x => x) class C {}"),
        ("ts_nested_arrows", ts, "const x = async (a = () => {}) => (b: number) => a(b);"),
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
        ("reg_arrow_this_param", tsx, "const f = <T,>(this: this, x?: number) => {};"),
        ("reg_ctor_type_this_param", ts, "type C = new (this: number) => any; interface I { new (this: number): I; }"),
        ("reg_duplicate_exports", mjs, "export const a = 1; export { a }; export default 1; export default 2;"),
        ("reg_export_as_fatal", mjs, "export const a = 1; export { a as/ b };"),
        ("reg_unambiguous_export_reparse", unambiguous, "/before/.test(await /x/u); export { /after/.test('after'); export {};"),
        ("reg_object_assign_target_modifier", script, "({ export a, b: c = 2 } = y);"),
        ("reg_cover_destructure_fatal_rhs", mjs, "({...[]}= export x)"),
        ("reg_cover_destructure_eof", ts, "({...{}}="),
        ("reg_cover_nested_destructure_fatal", mjs, "(b = {...[]}=t c)"),
        ("reg_paren_unterminated_str_escape", mjs, "if ((/a/, \"\\x4\n"),
        ("reg_ts_paren_fn_colon_comments", ts, "(function f() { /*c*/ }:);"),
        ("reg_paren_unterminated_regexp", mjs, "const x = (/1, "),
        ("reg_nested_cover_inner_committed_outer_eof", mjs, "({...({...[]}=x)"),
    ]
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
        ("default_class_expression", ts, "export default (class C {});"),
        ("default_function_expression", ts, "export default (function f() {});"),
    ];

    for &(label, source_type, source) in cases {
        check_program_with_options(label, source, source_type, false, DiagnosticCheck::Exact);
    }
}

fn hand_written_expression_cases() -> Vec<(&'static str, SourceType, &'static str)> {
    let mjs = SourceType::mjs();
    let jsx = SourceType::jsx();
    let ts = SourceType::ts();
    let tsx = SourceType::tsx();

    vec![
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
    ]
}

#[test]
fn oracle_parity_programs() {
    for (label, source_type, source) in hand_written_program_cases() {
        check_program(label, source, source_type);
    }
}

#[test]
fn oracle_parity_expressions() {
    for (label, source_type, source) in hand_written_expression_cases() {
        check_expression(label, source, source_type);
    }
}

// ============================================================================
// Seeded deterministic grammar + mutation fuzzer (zero external dependencies)
// ============================================================================

const DEFAULT_FUZZ_SEED: u64 = 0x5EED_CAFE_F00D_D15E;
const DEFAULT_GRAMMAR_CASES: usize = 800;
const DEFAULT_MUTATION_CASES: usize = 1000;

fn fuzz_seed(salt: u64) -> u64 {
    let base = std::env::var("OXC_FLAT_FUZZ_SEED")
        .ok()
        .and_then(|s| {
            let s = s.trim();
            if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).ok()
            } else {
                s.parse::<u64>().ok()
            }
        })
        .unwrap_or(DEFAULT_FUZZ_SEED);
    let mixed = base ^ salt;
    if mixed == 0 { 1 } else { mixed }
}

fn fuzz_cases(default_cases: usize) -> usize {
    std::env::var("OXC_FLAT_FUZZ_CASES")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default_cases)
}

/// Deterministic `xorshift64*` PRNG.
struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % bound
    }

    fn range(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        if hi_inclusive <= lo {
            return lo;
        }
        lo + self.usize(hi_inclusive - lo + 1)
    }

    fn chance(&mut self, num: usize, den: usize) -> bool {
        self.usize(den) < num
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.usize(items.len())]
    }
}

#[derive(Clone, Copy)]
struct LangProfile {
    name: &'static str,
    source_type: SourceType,
}

fn all_lang_profiles() -> [LangProfile; 8] {
    [
        LangProfile { name: "mjs", source_type: SourceType::mjs() },
        LangProfile { name: "script", source_type: SourceType::script() },
        LangProfile { name: "cjs", source_type: SourceType::cjs() },
        LangProfile { name: "jsx", source_type: SourceType::jsx() },
        LangProfile { name: "ts", source_type: SourceType::ts() },
        LangProfile { name: "tsx", source_type: SourceType::tsx() },
        LangProfile { name: "d_ts", source_type: SourceType::d_ts() },
        LangProfile { name: "unambiguous", source_type: SourceType::unambiguous() },
    ]
}

struct GrammarGen<'a> {
    rng: &'a mut Rng,
    st: SourceType,
    out: String,
    in_async: bool,
    in_generator: bool,
    in_loop: bool,
    in_function: bool,
    in_class: bool,
}

const IDENTS: &[&str] = &[
    "a", "b", "c", "x", "y", "z", "foo", "bar", "obj", "arr", "fn", "res", "T", "K", "U", "V",
    "type", "from", "as", "of", "get", "set", "async", "using", "accessor", "satisfies", "infer",
    r"\u0061b", "café",
];

const SAFE_IDENTS: &[&str] = &["a", "b", "c", "x", "y", "z", "foo", "bar", "obj", "arr", "fn1", "res"];
const TYPE_IDENTS: &[&str] = &["T", "U", "V", "K", "Foo", "Bar", "Record", "Partial", "Box", "MyType"];
const LABELS: &[&str] = &["L1", "L2", "outer"];
const COMMENTS: &[&str] = &[
    "/*c*/",
    "/*@__PURE__*/",
    "/*#__PURE__*/",
    "/*@__NO_SIDE_EFFECTS__*/",
    "/** doc */",
    "// line\n",
];

impl<'a> GrammarGen<'a> {
    fn new(rng: &'a mut Rng, st: SourceType) -> Self {
        Self {
            rng,
            st,
            out: String::with_capacity(512),
            in_async: st.is_module(),
            in_generator: false,
            in_loop: false,
            in_function: false,
            in_class: false,
        }
    }

    fn is_ts(&self) -> bool {
        self.st.is_typescript()
    }

    fn is_jsx(&self) -> bool {
        self.st.is_jsx()
    }

    fn is_dts(&self) -> bool {
        self.st.is_typescript_definition()
    }

    fn is_module(&self) -> bool {
        self.st.is_module()
    }

    fn maybe_comment(&mut self) {
        if self.rng.chance(1, 14) {
            let c = *self.rng.pick(COMMENTS);
            self.out.push(' ');
            self.out.push_str(c);
            self.out.push(' ');
        }
    }

    fn ident(&mut self) {
        self.maybe_comment();
        let id = if self.rng.chance(1, 5) {
            *self.rng.pick(IDENTS)
        } else {
            *self.rng.pick(SAFE_IDENTS)
        };
        self.out.push_str(id);
    }

    fn safe_ident(&mut self) {
        self.maybe_comment();
        let id = *self.rng.pick(SAFE_IDENTS);
        self.out.push_str(id);
    }

    fn type_ident(&mut self) {
        self.maybe_comment();
        let id = *self.rng.pick(TYPE_IDENTS);
        self.out.push_str(id);
    }

    fn gen_program(&mut self) -> String {
        if self.rng.chance(1, 12) {
            self.out.push_str("#!/usr/bin/env node\n");
        }
        if self.rng.chance(1, 8) {
            self.out.push_str("'use strict';\n");
        }
        let count = self.rng.range(1, 5);
        for _ in 0..count {
            self.maybe_comment();
            if self.is_dts() {
                self.gen_dts_item(2);
            } else if self.is_module() && self.rng.chance(1, 4) {
                self.gen_module_item(2);
            } else {
                self.gen_stmt(2);
            }
            self.out.push('\n');
        }
        std::mem::take(&mut self.out)
    }

    fn gen_standalone_expr(&mut self) -> String {
        self.maybe_comment();
        self.gen_expr(3);
        self.maybe_comment();
        std::mem::take(&mut self.out)
    }

    fn gen_dts_item(&mut self, depth: usize) {
        let exported = self.rng.chance(1, 2);
        if exported {
            self.out.push_str("export ");
        }
        match self.rng.usize(9) {
            0 => {
                self.out.push_str("declare function ");
                self.safe_ident();
                self.maybe_type_params(depth);
                self.out.push('(');
                self.gen_param_list(depth.saturating_sub(1), true);
                self.out.push_str("): ");
                self.gen_ts_return_type(depth.saturating_sub(1));
                self.out.push(';');
            }
            1 => {
                self.out.push_str("declare ");
                self.out.push_str(*self.rng.pick(&["const ", "let ", "var "]));
                self.safe_ident();
                self.out.push_str(": ");
                self.gen_ts_type(depth.saturating_sub(1));
                self.out.push(';');
            }
            2 => self.gen_ts_interface(depth),
            3 => self.gen_ts_type_alias(depth),
            4 => self.gen_ts_enum(true),
            5 => {
                self.out.push_str("declare ");
                if self.rng.chance(1, 3) {
                    self.out.push_str("abstract ");
                }
                self.out.push_str("class ");
                self.type_ident();
                self.maybe_type_params(depth);
                self.out.push_str(" { ");
                self.gen_ts_class_members(depth.saturating_sub(1), true);
                self.out.push_str(" }");
            }
            6 => {
                self.out.push_str("declare namespace ");
                self.type_ident();
                if self.rng.chance(1, 2) {
                    self.out.push('.');
                    self.type_ident();
                }
                self.out.push_str(" { export type X = ");
                self.gen_ts_type(depth.saturating_sub(1));
                self.out.push_str("; }");
            }
            7 => {
                self.out.push_str("declare module 'pkg' { export const v: ");
                self.gen_ts_type(depth.saturating_sub(1));
                self.out.push_str("; }");
            }
            _ => {
                if !exported {
                    self.out.push_str("declare global { interface Window { x: ");
                    self.gen_ts_type(depth.saturating_sub(1));
                    self.out.push_str("; } }");
                } else {
                    self.out.push_str("as namespace GlobalLib;");
                }
            }
        }
    }

    fn gen_module_item(&mut self, depth: usize) {
        match self.rng.usize(9) {
            0 => {
                self.out.push_str("import ");
                if self.is_ts() && self.rng.chance(1, 3) {
                    self.out.push_str("type ");
                } else if self.rng.chance(1, 5) {
                    self.out.push_str(*self.rng.pick(&["source ", "defer * as "]));
                    self.safe_ident();
                    self.out.push_str(" from 'mod';");
                    return;
                }
                match self.rng.usize(4) {
                    0 => {
                        self.safe_ident();
                        self.out.push_str(" from 'mod'");
                    }
                    1 => {
                        self.out.push_str("* as ");
                        self.safe_ident();
                        self.out.push_str(" from 'mod'");
                    }
                    2 => {
                        self.out.push_str("{ a, b as c } from 'mod'");
                    }
                    _ => {
                        self.safe_ident();
                        self.out.push_str(", { a as b } from 'mod'");
                    }
                }
                if self.rng.chance(1, 3) {
                    self.out.push_str(" with { type: 'json' }");
                }
                self.out.push(';');
            }
            1 => {
                self.out.push_str("export ");
                if self.is_ts() && self.rng.chance(1, 3) {
                    self.out.push_str("type ");
                }
                match self.rng.usize(3) {
                    0 => self.out.push_str("{ a, b as c }"),
                    1 => self.out.push_str("{ a } from 'mod'"),
                    _ => self.out.push_str("* as ns from 'mod'"),
                }
                if self.rng.chance(1, 3) {
                    self.out.push_str(" with { type: 'js' }");
                }
                self.out.push(';');
            }
            2 => {
                self.out.push_str("export default ");
                match self.rng.usize(3) {
                    0 => {
                        self.gen_expr(depth);
                        self.out.push(';');
                    }
                    1 => self.gen_function_decl(depth, true),
                    _ => {
                        if self.is_ts() && self.rng.chance(1, 2) {
                            self.gen_ts_interface(depth);
                        } else {
                            self.gen_class(depth, true);
                        }
                    }
                }
            }
            3 => {
                self.out.push_str("export ");
                self.gen_var_decl(depth, false);
                self.out.push(';');
            }
            4 if self.is_ts() => {
                self.out.push_str("import ");
                self.safe_ident();
                self.out.push_str(" = require('r');");
            }
            5 if self.is_ts() => {
                self.out.push_str("export = ");
                self.safe_ident();
                self.out.push(';');
            }
            _ => self.gen_stmt(depth),
        }
    }

    fn gen_stmt(&mut self, depth: usize) {
        self.maybe_comment();
        if depth == 0 {
            match self.rng.usize(5) {
                0 => {
                    self.gen_expr(1);
                    self.out.push(';');
                }
                1 => {
                    self.gen_var_decl(1, false);
                    self.out.push(';');
                }
                2 => self.out.push_str("debugger;"),
                3 => self.out.push(';'),
                _ => {
                    if self.in_function {
                        self.out.push_str("return ");
                        self.gen_expr(1);
                        self.out.push(';');
                    } else if self.in_loop {
                        self.out.push_str(*self.rng.pick(&["break;", "continue;"]));
                    } else {
                        self.gen_expr(1);
                        self.out.push(';');
                    }
                }
            }
            return;
        }

        let max_choice = if self.is_ts() { 18 } else { 14 };
        match self.rng.usize(max_choice) {
            0 => {
                self.gen_var_decl(depth - 1, false);
                self.out.push(';');
            }
            1 => {
                self.out.push_str("if (");
                self.gen_expr(depth - 1);
                self.out.push_str(") ");
                self.gen_block_or_stmt(depth - 1);
                if self.rng.chance(1, 2) {
                    self.out.push_str(" else ");
                    self.gen_block_or_stmt(depth - 1);
                }
            }
            2 => {
                let prev_loop = self.in_loop;
                self.in_loop = true;
                match self.rng.usize(4) {
                    0 => {
                        self.out.push_str("for (");
                        if self.rng.chance(2, 3) {
                            self.gen_var_decl(depth - 1, true);
                        }
                        self.out.push_str("; ");
                        if self.rng.chance(2, 3) {
                            self.gen_expr(depth - 1);
                        }
                        self.out.push_str("; ");
                        if self.rng.chance(2, 3) {
                            self.gen_expr(depth - 1);
                        }
                        self.out.push_str(") ");
                        self.gen_block_or_stmt(depth - 1);
                    }
                    1 => {
                        self.out.push_str("for (");
                        self.gen_for_target(depth - 1);
                        self.out.push_str(" in ");
                        self.gen_expr(depth - 1);
                        self.out.push_str(") ");
                        self.gen_block_or_stmt(depth - 1);
                    }
                    2 => {
                        if self.in_async && self.rng.chance(1, 2) {
                            self.out.push_str("for await (");
                        } else {
                            self.out.push_str("for (");
                        }
                        self.gen_for_target(depth - 1);
                        self.out.push_str(" of ");
                        self.gen_expr(depth - 1);
                        self.out.push_str(") ");
                        self.gen_block_or_stmt(depth - 1);
                    }
                    _ => {
                        self.out.push_str("while (");
                        self.gen_expr(depth - 1);
                        self.out.push_str(") ");
                        self.gen_block_or_stmt(depth - 1);
                    }
                }
                self.in_loop = prev_loop;
            }
            3 => {
                let prev_loop = self.in_loop;
                self.in_loop = true;
                self.out.push_str("do ");
                self.gen_block(depth - 1);
                self.out.push_str(" while (");
                self.gen_expr(depth - 1);
                self.out.push_str(");");
                self.in_loop = prev_loop;
            }
            4 => {
                self.out.push_str("switch (");
                self.gen_expr(depth - 1);
                self.out.push_str(") { case ");
                self.gen_expr(depth - 1);
                self.out.push_str(": ");
                self.gen_stmt(depth - 1);
                if self.rng.chance(1, 2) {
                    self.out.push_str(" break;");
                }
                if self.rng.chance(1, 2) {
                    self.out.push_str(" default: ");
                    self.gen_stmt(depth - 1);
                }
                self.out.push_str(" }");
            }
            5 => {
                self.out.push_str("try ");
                self.gen_block(depth - 1);
                let has_catch = self.rng.chance(3, 4);
                if has_catch {
                    self.out.push_str(" catch");
                    if self.rng.chance(2, 3) {
                        self.out.push_str(" (");
                        self.gen_binding_pattern(depth - 1);
                        if self.is_ts() && self.rng.chance(1, 2) {
                            self.out.push_str(*self.rng.pick(&[": unknown", ": any"]));
                        }
                        self.out.push(')');
                    }
                    self.out.push(' ');
                    self.gen_block(depth - 1);
                }
                if !has_catch || self.rng.chance(1, 2) {
                    self.out.push_str(" finally ");
                    self.gen_block(depth - 1);
                }
            }
            6 => {
                let lbl = *self.rng.pick(LABELS);
                self.out.push_str(lbl);
                self.out.push_str(": ");
                self.gen_block(depth - 1);
            }
            7 => self.gen_function_decl(depth - 1, false),
            8 => self.gen_class(depth - 1, false),
            9 => self.gen_block(depth - 1),
            10 => {
                self.out.push_str("throw ");
                self.gen_expr(depth - 1);
                self.out.push(';');
            }
            11 => {
                if !self.is_module() && !self.is_ts() && self.rng.chance(1, 2) {
                    self.out.push_str("with (");
                    self.gen_expr(depth - 1);
                    self.out.push_str(") ");
                    self.gen_block_or_stmt(depth - 1);
                } else {
                    self.gen_expr(depth);
                    self.out.push(';');
                }
            }
            12 => {
                // Destructuring assignment / cover grammar statement
                if self.rng.chance(1, 2) {
                    self.out.push('(');
                    self.gen_assign_pattern(depth - 1);
                    self.out.push_str(" = ");
                    self.gen_expr(depth - 1);
                    self.out.push_str(");");
                } else {
                    self.gen_expr(depth);
                    self.out.push(';');
                }
            }
            13 => {
                // `using` / `await using` inside block
                self.out.push_str("{ ");
                if self.in_async && self.rng.chance(1, 2) {
                    self.out.push_str("await using ");
                } else {
                    self.out.push_str("using ");
                }
                self.safe_ident();
                if self.is_ts() && self.rng.chance(1, 3) {
                    self.out.push_str(": ");
                    self.gen_ts_type(depth - 1);
                }
                self.out.push_str(" = ");
                self.gen_expr(depth - 1);
                self.out.push_str("; }");
            }
            14 => self.gen_ts_interface(depth - 1),
            15 => self.gen_ts_type_alias(depth - 1),
            16 => self.gen_ts_enum(false),
            _ => {
                self.out.push_str("namespace ");
                self.type_ident();
                if self.rng.chance(1, 2) {
                    self.out.push('.');
                    self.type_ident();
                }
                self.out.push_str(" { export const x = ");
                self.gen_expr(depth - 1);
                self.out.push_str("; }");
            }
        }
    }

    fn gen_block(&mut self, depth: usize) {
        self.out.push_str("{ ");
        let n = self.rng.range(0, 2);
        for _ in 0..n {
            self.gen_stmt(depth);
            self.out.push(' ');
        }
        self.out.push('}');
    }

    fn gen_block_or_stmt(&mut self, depth: usize) {
        if self.rng.chance(2, 3) {
            self.gen_block(depth);
        } else {
            self.gen_stmt(depth);
        }
    }

    fn gen_for_target(&mut self, depth: usize) {
        match self.rng.usize(5) {
            0 => {
                self.out.push_str(*self.rng.pick(&["let ", "const ", "var "]));
                self.gen_binding_pattern(depth);
            }
            1 => {
                self.out.push('(');
                self.safe_ident();
                self.out.push(')');
            }
            2 => self.gen_assign_pattern(depth),
            3 => {
                self.out.push_str("using ");
                self.safe_ident();
            }
            _ => self.safe_ident(),
        }
    }

    fn gen_var_decl(&mut self, depth: usize, in_for: bool) {
        let kw = *self.rng.pick(&["const ", "let ", "var "]);
        self.out.push_str(kw);
        self.gen_binding_pattern(depth);
        if self.is_ts() && self.rng.chance(1, 3) {
            if kw != "const " && !in_for && self.rng.chance(1, 4) {
                self.out.push('!');
            }
            self.out.push_str(": ");
            self.gen_ts_type(depth);
        }
        if kw == "const " || self.rng.chance(3, 4) {
            self.out.push_str(" = ");
            self.gen_expr(depth);
        }
    }

    fn gen_binding_pattern(&mut self, depth: usize) {
        if depth == 0 || self.rng.chance(3, 5) {
            self.safe_ident();
            return;
        }
        match self.rng.usize(2) {
            0 => {
                self.out.push('[');
                let n = self.rng.range(1, 3);
                for i in 0..n {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    if self.rng.chance(1, 4) {
                        // elision
                        continue;
                    }
                    self.gen_binding_pattern(depth - 1);
                    if self.rng.chance(1, 3) {
                        self.out.push_str(" = ");
                        self.gen_expr(depth - 1);
                    }
                }
                if self.rng.chance(1, 3) {
                    self.out.push_str(", ...");
                    self.safe_ident();
                }
                self.out.push(']');
            }
            _ => {
                self.out.push_str("{ ");
                let n = self.rng.range(1, 2);
                for i in 0..n {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    match self.rng.usize(3) {
                        0 => {
                            self.safe_ident();
                            if self.rng.chance(1, 3) {
                                self.out.push_str(" = ");
                                self.gen_expr(depth - 1);
                            }
                        }
                        1 => {
                            self.safe_ident();
                            self.out.push_str(": ");
                            self.gen_binding_pattern(depth - 1);
                            if self.rng.chance(1, 3) {
                                self.out.push_str(" = ");
                                self.gen_expr(depth - 1);
                            }
                        }
                        _ => {
                            self.out.push('[');
                            self.gen_expr(depth - 1);
                            self.out.push_str("]: ");
                            self.safe_ident();
                        }
                    }
                }
                if self.rng.chance(1, 3) {
                    self.out.push_str(", ...");
                    self.safe_ident();
                }
                self.out.push_str(" }");
            }
        }
    }

    fn gen_assign_pattern(&mut self, depth: usize) {
        if depth == 0 {
            self.safe_ident();
            return;
        }
        match self.rng.usize(2) {
            0 => {
                self.out.push('[');
                self.safe_ident();
                self.out.push_str(", , ");
                self.safe_ident();
                if self.rng.chance(1, 2) {
                    self.out.push_str(" = ");
                    self.gen_expr(depth - 1);
                }
                if self.rng.chance(1, 2) {
                    self.out.push_str(", ...");
                    self.safe_ident();
                }
                self.out.push(']');
            }
            _ => {
                self.out.push_str("{ ");
                self.safe_ident();
                self.out.push_str(", ");
                self.safe_ident();
                self.out.push_str(": ");
                self.safe_ident();
                if self.rng.chance(1, 2) {
                    self.out.push_str(" = ");
                    self.gen_expr(depth - 1);
                }
                if self.rng.chance(1, 2) {
                    self.out.push_str(", ...");
                    self.safe_ident();
                }
                self.out.push_str(" }");
            }
        }
    }

    fn gen_function_decl(&mut self, depth: usize, allow_anon: bool) {
        let is_async = self.rng.chance(1, 3);
        let is_gen = self.rng.chance(1, 4);
        if is_async {
            self.out.push_str("async ");
        }
        self.out.push_str("function");
        if is_gen {
            self.out.push('*');
        }
        if !allow_anon || self.rng.chance(2, 3) {
            self.out.push(' ');
            self.safe_ident();
        }
        self.maybe_type_params(depth);
        self.out.push('(');
        self.gen_param_list(depth, false);
        self.out.push(')');
        if self.is_ts() && self.rng.chance(1, 2) {
            self.out.push_str(": ");
            self.gen_ts_return_type(depth);
        }
        self.out.push(' ');
        let prev = (self.in_async, self.in_generator, self.in_function, self.in_loop);
        self.in_async = is_async;
        self.in_generator = is_gen;
        self.in_function = true;
        self.in_loop = false;
        self.gen_block(depth);
        (self.in_async, self.in_generator, self.in_function, self.in_loop) = prev;
    }

    fn gen_param_list(&mut self, depth: usize, ambient: bool) {
        let n = self.rng.range(0, 3);
        for i in 0..n {
            if i > 0 {
                self.out.push_str(", ");
            }
            if i == 0 && self.is_ts() && self.rng.chance(1, 6) {
                self.out.push_str("this: ");
                self.gen_ts_type(depth);
                continue;
            }
            let is_rest = i + 1 == n && self.rng.chance(1, 3);
            if is_rest {
                self.out.push_str("...");
                self.safe_ident();
            } else {
                self.gen_binding_pattern(depth);
            }
            if !is_rest && self.is_ts() && self.rng.chance(1, 4) {
                self.out.push('?');
            }
            if self.is_ts() && self.rng.chance(1, 2) {
                self.out.push_str(": ");
                self.gen_ts_type(depth);
            }
            if !is_rest && !ambient && self.rng.chance(1, 3) {
                self.out.push_str(" = ");
                self.gen_expr(depth);
            }
        }
    }

    fn gen_class(&mut self, depth: usize, is_expr: bool) {
        if self.rng.chance(1, 3) {
            self.out.push('@');
            self.safe_ident();
            if self.rng.chance(1, 2) {
                self.out.push('(');
                self.gen_expr(depth.saturating_sub(1));
                self.out.push(')');
            }
            self.out.push(' ');
        }
        if !is_expr && self.is_ts() && self.rng.chance(1, 4) {
            self.out.push_str("abstract ");
        }
        self.out.push_str("class");
        if !is_expr || self.rng.chance(1, 2) {
            self.out.push(' ');
            self.type_ident();
        }
        self.maybe_type_params(depth);
        if self.rng.chance(1, 2) {
            self.out.push_str(" extends ");
            self.type_ident();
            self.maybe_type_args(depth);
        }
        if self.is_ts() && self.rng.chance(1, 3) {
            self.out.push_str(" implements ");
            self.type_ident();
            self.maybe_type_args(depth);
        }
        self.out.push_str(" { ");
        let prev_class = self.in_class;
        self.in_class = true;
        self.gen_ts_class_members(depth, false);
        self.in_class = prev_class;
        self.out.push_str(" }");
    }

    fn gen_ts_class_members(&mut self, depth: usize, ambient: bool) {
        let n = self.rng.range(1, 3);
        for _ in 0..n {
            if self.rng.chance(1, 4) {
                self.out.push('@');
                self.safe_ident();
                self.out.push(' ');
            }
            match self.rng.usize(7) {
                0 => {
                    // property / private field / accessor
                    if self.rng.chance(1, 3) {
                        self.out.push_str("static ");
                    }
                    if self.is_ts() && self.rng.chance(1, 3) {
                        self.out.push_str(*self.rng.pick(&["public ", "protected ", "private ", "readonly ", "declare ", "override "]));
                    }
                    if self.rng.chance(1, 4) {
                        self.out.push_str("accessor ");
                    }
                    if self.rng.chance(1, 3) {
                        self.out.push('#');
                    }
                    self.safe_ident();
                    if self.is_ts() && self.rng.chance(1, 3) {
                        self.out.push_str(*self.rng.pick(&["?", "!"]));
                    }
                    if self.is_ts() && self.rng.chance(1, 2) {
                        self.out.push_str(": ");
                        self.gen_ts_type(depth);
                    }
                    if !ambient && self.rng.chance(2, 3) {
                        self.out.push_str(" = ");
                        self.gen_expr(depth);
                    }
                    self.out.push_str("; ");
                }
                1 => {
                    // method
                    if self.rng.chance(1, 3) {
                        self.out.push_str("static ");
                    }
                    if !ambient && self.rng.chance(1, 4) {
                        self.out.push_str("async ");
                    }
                    if !ambient && self.rng.chance(1, 5) {
                        self.out.push('*');
                    }
                    if self.rng.chance(1, 4) {
                        self.out.push('#');
                        self.safe_ident();
                    } else if self.rng.chance(1, 4) {
                        self.out.push('[');
                        self.gen_expr(depth);
                        self.out.push(']');
                    } else {
                        self.safe_ident();
                    }
                    self.maybe_type_params(depth);
                    self.out.push('(');
                    self.gen_param_list(depth, ambient);
                    self.out.push(')');
                    if self.is_ts() && self.rng.chance(1, 2) {
                        self.out.push_str(": ");
                        self.gen_ts_return_type(depth);
                    }
                    if ambient {
                        self.out.push_str("; ");
                    } else {
                        self.out.push(' ');
                        self.gen_block(depth.saturating_sub(1));
                        self.out.push(' ');
                    }
                }
                2 => {
                    // getter/setter
                    if self.rng.chance(1, 2) {
                        self.out.push_str("get ");
                        self.safe_ident();
                        self.out.push_str("()");
                        if self.is_ts() {
                            self.out.push_str(": ");
                            self.gen_ts_type(depth);
                        }
                    } else {
                        self.out.push_str("set ");
                        self.safe_ident();
                        self.out.push_str("(v");
                        if self.is_ts() {
                            self.out.push_str(": ");
                            self.gen_ts_type(depth);
                        }
                        self.out.push(')');
                    }
                    if ambient {
                        self.out.push_str("; ");
                    } else {
                        self.out.push_str(" { return 1; } ");
                    }
                }
                3 if !ambient => {
                    self.out.push_str("static { ");
                    self.gen_expr(depth);
                    self.out.push_str("; } ");
                }
                4 => {
                    self.out.push_str("constructor(");
                    if self.is_ts() && self.rng.chance(1, 2) {
                        self.out.push_str("public readonly ");
                        self.safe_ident();
                        self.out.push_str(": ");
                        self.gen_ts_type(depth);
                    } else {
                        self.gen_param_list(depth, ambient);
                    }
                    self.out.push(')');
                    if ambient {
                        self.out.push_str("; ");
                    } else {
                        self.out.push_str(" {} ");
                    }
                }
                5 if self.is_ts() => {
                    self.out.push_str("[k: string]: ");
                    self.gen_ts_type(depth);
                    self.out.push_str("; ");
                }
                _ => {
                    self.out.push_str("; ");
                }
            }
        }
    }

    fn gen_expr(&mut self, depth: usize) {
        self.maybe_comment();
        if depth == 0 {
            self.gen_atom();
            return;
        }
        let max_choice = if self.is_ts() && self.is_jsx() {
            24
        } else if self.is_ts() {
            23
        } else if self.is_jsx() {
            21
        } else {
            19
        };

        match self.rng.usize(max_choice) {
            0 => self.gen_atom(),
            1 => {
                // binary / logical
                self.gen_expr(depth - 1);
                let op = *self.rng.pick(&[
                    " + ", " - ", " * ", " / ", " % ", " ** ", " && ", " || ", " ?? ", " == ",
                    " !== ", " < ", " <= ", " > ", " >= ", " << ", " >> ", " >>> ", " & ", " | ",
                    " ^ ", " in ", " instanceof ",
                ]);
                self.out.push_str(op);
                self.gen_expr(depth - 1);
            }
            2 => {
                // assignment
                self.safe_ident();
                let op = *self.rng.pick(&[" = ", " += ", " ??= ", " &&= ", " ||= ", " **= "]);
                self.out.push_str(op);
                self.gen_expr(depth - 1);
            }
            3 => {
                // conditional
                self.gen_expr(depth - 1);
                self.out.push_str(" ? ");
                self.gen_expr(depth - 1);
                self.out.push_str(" : ");
                self.gen_expr(depth - 1);
            }
            4 => {
                // unary / update / await / yield
                if self.in_async && self.rng.chance(1, 3) {
                    self.out.push_str("await ");
                    self.gen_expr(depth - 1);
                } else if self.in_generator && self.rng.chance(1, 3) {
                    if self.rng.chance(1, 2) {
                        self.out.push_str("yield* ");
                    } else {
                        self.out.push_str("yield ");
                    }
                    self.gen_expr(depth - 1);
                } else if self.rng.chance(1, 3) {
                    self.out.push_str(*self.rng.pick(&["++", "--"]));
                    self.safe_ident();
                } else if self.rng.chance(1, 3) {
                    self.safe_ident();
                    self.out.push_str(*self.rng.pick(&["++", "--"]));
                } else {
                    self.out.push_str(*self.rng.pick(&["!", "~", "+", "-", "typeof ", "void ", "delete "]));
                    self.gen_expr(depth - 1);
                }
            }
            5 => {
                // optional chaining / member / call
                self.safe_ident();
                let hops = self.rng.range(1, 3);
                for _ in 0..hops {
                    match self.rng.usize(5) {
                        0 => {
                            self.out.push_str(*self.rng.pick(&[".", "?."]));
                            self.safe_ident();
                        }
                        1 => {
                            self.out.push_str(*self.rng.pick(&["[", "?.["]));
                            self.gen_expr(depth - 1);
                            self.out.push(']');
                        }
                        2 => {
                            if self.rng.chance(1, 2) {
                                self.out.push_str("?.");
                            }
                            if self.is_ts() && self.rng.chance(1, 3) {
                                self.maybe_type_args(depth - 1);
                            }
                            self.out.push('(');
                            self.gen_arg_list(depth - 1);
                            self.out.push(')');
                        }
                        3 if self.in_class => {
                            self.out.push_str(*self.rng.pick(&[".#", "?.#"]));
                            self.safe_ident();
                        }
                        _ => {
                            self.out.push('.');
                            self.ident();
                        }
                    }
                }
            }
            6 => {
                // new expression (with optional pure comment)
                if self.rng.chance(1, 3) {
                    self.out.push_str("/*#__PURE__*/ ");
                }
                self.out.push_str("new ");
                self.safe_ident();
                if self.is_ts() && self.rng.chance(1, 3) {
                    self.maybe_type_args(depth - 1);
                }
                self.out.push('(');
                self.gen_arg_list(depth - 1);
                self.out.push(')');
            }
            7 => {
                // parenthesized / sequence
                self.out.push('(');
                self.gen_expr(depth - 1);
                if self.rng.chance(1, 2) {
                    self.out.push_str(", ");
                    self.gen_expr(depth - 1);
                }
                self.out.push(')');
            }
            8 => {
                // array literal with elisions & spread
                self.out.push('[');
                let n = self.rng.range(0, 4);
                for i in 0..n {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    match self.rng.usize(4) {
                        0 => {} // elision
                        1 => {
                            self.out.push_str("...");
                            self.gen_expr(depth - 1);
                        }
                        _ => self.gen_expr(depth - 1),
                    }
                }
                self.out.push(']');
            }
            9 => {
                // object literal
                self.out.push_str("({ ");
                let n = self.rng.range(0, 3);
                for i in 0..n {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    match self.rng.usize(6) {
                        0 => self.safe_ident(),
                        1 => {
                            self.safe_ident();
                            self.out.push_str(": ");
                            self.gen_expr(depth - 1);
                        }
                        2 => {
                            self.out.push('[');
                            self.gen_expr(depth - 1);
                            self.out.push_str("]: ");
                            self.gen_expr(depth - 1);
                        }
                        3 => {
                            self.out.push_str("...");
                            self.gen_expr(depth - 1);
                        }
                        4 => {
                            self.out.push_str(*self.rng.pick(&["get ", "async ", "async *"]));
                            self.safe_ident();
                            self.out.push_str("() { return 1; }");
                        }
                        _ => {
                            self.out.push_str("set ");
                            self.safe_ident();
                            self.out.push_str("(v) {}");
                        }
                    }
                }
                self.out.push_str(" })");
            }
            10 => {
                // arrow function (async, generic, typed, cover grammar)
                if self.rng.chance(1, 3) {
                    self.out.push_str("/*@__NO_SIDE_EFFECTS__*/ ");
                }
                let is_async = self.rng.chance(1, 3);
                if is_async {
                    self.out.push_str("async ");
                }
                if self.is_ts() && self.rng.chance(1, 3) {
                    if self.is_jsx() {
                        self.out.push_str("<T,>");
                    } else {
                        self.out.push_str("<T>");
                    }
                }
                if !is_async && self.rng.chance(1, 4) && !self.is_ts() {
                    self.safe_ident();
                } else {
                    self.out.push('(');
                    self.gen_param_list(depth - 1, false);
                    self.out.push(')');
                    if self.is_ts() && self.rng.chance(1, 3) {
                        self.out.push_str(": ");
                        self.gen_ts_return_type(depth - 1);
                    }
                }
                self.out.push_str(" => ");
                let prev = (self.in_async, self.in_generator, self.in_function);
                self.in_async = is_async;
                self.in_generator = false;
                self.in_function = true;
                if self.rng.chance(1, 2) {
                    self.gen_block(depth - 1);
                } else {
                    self.out.push('(');
                    self.gen_expr(depth - 1);
                    self.out.push(')');
                }
                (self.in_async, self.in_generator, self.in_function) = prev;
            }
            11 => {
                // function expression
                self.out.push('(');
                self.gen_function_decl(depth - 1, true);
                self.out.push(')');
            }
            12 => {
                // class expression
                self.out.push('(');
                self.gen_class(depth - 1, true);
                self.out.push(')');
            }
            13 => {
                // template / tagged template
                let tagged = self.rng.chance(1, 2);
                if tagged {
                    self.safe_ident();
                }
                self.out.push('`');
                self.out.push_str(if tagged && self.rng.chance(1, 3) {
                    r"\unicode"
                } else {
                    "hi\\n"
                });
                self.out.push_str("${");
                self.gen_expr(depth - 1);
                self.out.push_str("}end`");
            }
            14 => {
                // dynamic import / import.meta / new.target
                match self.rng.usize(4) {
                    0 => {
                        self.out.push_str("import(");
                        self.gen_expr(depth - 1);
                        if self.rng.chance(1, 2) {
                            self.out.push_str(", { with: { type: 'json' } }");
                        }
                        self.out.push(')');
                    }
                    1 => {
                        self.out.push_str(*self.rng.pick(&["import.source(", "import.defer("]));
                        self.gen_expr(depth - 1);
                        self.out.push(')');
                    }
                    2 => self.out.push_str("import.meta.url"),
                    _ => {
                        if self.in_function {
                            self.out.push_str("new.target");
                        } else {
                            self.out.push_str("import.meta");
                        }
                    }
                }
            }
            15 => {
                // cover grammar destructuring assignment expression
                self.out.push('(');
                self.gen_assign_pattern(depth - 1);
                self.out.push_str(" = ");
                self.gen_expr(depth - 1);
                self.out.push(')');
            }
            16 => {
                // pure call
                self.out.push_str("/*@__PURE__*/ ");
                self.safe_ident();
                self.out.push('(');
                self.gen_arg_list(depth - 1);
                self.out.push(')');
            }
            17 => {
                // private field in check
                if self.in_class {
                    self.out.push_str("#p in this");
                } else {
                    self.gen_atom();
                }
            }
            18 => self.gen_atom(),
            19 | 20 if self.is_jsx() => self.gen_jsx_elem(depth - 1),
            19 | 20 | 21 | 22 if self.is_ts() => self.gen_ts_expr(depth - 1),
            23 if self.is_jsx() => self.gen_jsx_elem(depth - 1),
            _ => self.gen_atom(),
        }
    }

    fn gen_ts_expr(&mut self, depth: usize) {
        match self.rng.usize(5) {
            0 => {
                self.out.push('(');
                self.gen_expr(depth);
                self.out.push_str(" as ");
                if self.rng.chance(1, 3) {
                    self.out.push_str("const");
                } else {
                    self.gen_ts_type(depth);
                }
                self.out.push(')');
            }
            1 => {
                self.out.push('(');
                self.gen_expr(depth);
                self.out.push_str(" satisfies ");
                self.gen_ts_type(depth);
                self.out.push(')');
            }
            2 => {
                self.out.push('(');
                self.gen_expr(depth);
                self.out.push_str(")!");
            }
            3 if !self.is_jsx() => {
                self.out.push('<');
                self.gen_ts_type(depth);
                self.out.push('>');
                self.safe_ident();
            }
            _ => {
                // generic instantiation expression
                self.safe_ident();
                self.out.push('<');
                self.gen_ts_type(depth);
                if self.rng.chance(1, 2) {
                    self.out.push_str(", ");
                    self.gen_ts_type(depth);
                }
                self.out.push('>');
            }
        }
    }

    fn gen_jsx_elem(&mut self, depth: usize) {
        if self.rng.chance(1, 4) {
            // fragment
            self.out.push_str("<>");
            if depth > 0 {
                self.gen_jsx_child(depth - 1);
            }
            self.out.push_str("</>");
            return;
        }
        let tag = match self.rng.usize(4) {
            0 => "div",
            1 => "Comp",
            2 => "Foo.Bar",
            _ => "ns:Tag",
        };
        self.out.push('<');
        self.out.push_str(tag);
        if self.is_ts() && tag == "Comp" && self.rng.chance(1, 2) {
            self.out.push('<');
            self.gen_ts_type(depth);
            self.out.push('>');
        }
        let attrs = self.rng.range(0, 3);
        for _ in 0..attrs {
            self.out.push(' ');
            match self.rng.usize(4) {
                0 => self.out.push_str("disabled"),
                1 => self.out.push_str("id='a'"),
                2 => {
                    self.out.push_str(*self.rng.pick(&["prop={", "ns:attr={"]));
                    self.gen_expr(depth);
                    self.out.push('}');
                }
                _ => {
                    self.out.push_str("{...");
                    self.safe_ident();
                    self.out.push('}');
                }
            }
        }
        if self.rng.chance(1, 2) {
            self.out.push_str(" />");
        } else {
            self.out.push('>');
            let children = self.rng.range(0, 2);
            for _ in 0..children {
                self.gen_jsx_child(depth);
            }
            self.out.push_str("</");
            self.out.push_str(tag);
            self.out.push('>');
        }
    }

    fn gen_jsx_child(&mut self, depth: usize) {
        match self.rng.usize(5) {
            0 => self.out.push_str("hello &amp; world"),
            1 => {
                self.out.push('{');
                self.gen_expr(depth);
                self.out.push('}');
            }
            2 => self.out.push_str("{/* jsx comment */}"),
            3 => self.out.push_str("{...kids}"),
            _ => {
                if depth > 0 {
                    self.gen_jsx_elem(depth - 1);
                } else {
                    self.out.push_str("text");
                }
            }
        }
    }

    fn gen_arg_list(&mut self, depth: usize) {
        let n = self.rng.range(0, 3);
        for i in 0..n {
            if i > 0 {
                self.out.push_str(", ");
            }
            if self.rng.chance(1, 4) {
                self.out.push_str("...");
            }
            self.gen_expr(depth);
        }
    }

    fn gen_atom(&mut self) {
        match self.rng.usize(14) {
            0..=3 => self.safe_ident(),
            4 => self.out.push_str(*self.rng.pick(&["0", "1", "42.5", "1_000", "0xff", "0b1010", "0o77", "1.5e-3"])),
            5 => self.out.push_str(*self.rng.pick(&["0n", "12345678901234567890n"])),
            6 => self.out.push_str(*self.rng.pick(&[r#""plain""#, r#""a\nb\x41\u{1F600}""#, "'str'"])),
            7 => self.out.push_str(*self.rng.pick(&["/abc\\/d/gimsuy", "/[a-z&&[^d]]/v", "/foo\\d+/i"])),
            8 => self.out.push_str(*self.rng.pick(&["true", "false", "null", "this"])),
            9 => self.out.push_str("`plain`"),
            10 => self.out.push_str(r"\u0061b"),
            11 => self.out.push_str("café"),
            12 => self.out.push_str("[]"),
            _ => self.out.push_str("({})"),
        }
    }

    fn maybe_type_params(&mut self, depth: usize) {
        if !self.is_ts() || self.rng.chance(1, 2) {
            return;
        }
        self.out.push('<');
        if self.rng.chance(1, 4) {
            self.out.push_str(*self.rng.pick(&["const ", "in ", "out ", "in out "]));
        }
        self.type_ident();
        if self.rng.chance(1, 2) {
            self.out.push_str(" extends ");
            self.gen_ts_type(depth.saturating_sub(1));
        }
        if self.rng.chance(1, 3) {
            self.out.push_str(" = ");
            self.gen_ts_type(depth.saturating_sub(1));
        }
        self.out.push('>');
    }

    fn maybe_type_args(&mut self, depth: usize) {
        if !self.is_ts() || self.rng.chance(1, 2) {
            return;
        }
        self.out.push('<');
        self.gen_ts_type(depth.saturating_sub(1));
        if self.rng.chance(1, 3) {
            self.out.push_str(", ");
            self.gen_ts_type(depth.saturating_sub(1));
        }
        self.out.push('>');
    }

    fn gen_ts_return_type(&mut self, depth: usize) {
        match self.rng.usize(6) {
            0 => {
                self.out.push_str("x is ");
                self.gen_ts_type(depth);
            }
            1 => {
                self.out.push_str("asserts x is ");
                self.gen_ts_type(depth);
            }
            2 => self.out.push_str("asserts x"),
            3 => {
                self.out.push_str("this is ");
                self.gen_ts_type(depth);
            }
            _ => self.gen_ts_type(depth),
        }
    }

    fn gen_ts_interface(&mut self, depth: usize) {
        self.out.push_str("interface ");
        self.type_ident();
        self.maybe_type_params(depth);
        if self.rng.chance(1, 2) {
            self.out.push_str(" extends ");
            self.type_ident();
            self.maybe_type_args(depth);
        }
        self.out.push_str(" { ");
        self.gen_ts_type_members(depth);
        self.out.push_str(" }");
    }

    fn gen_ts_type_alias(&mut self, depth: usize) {
        self.out.push_str("type ");
        self.type_ident();
        self.maybe_type_params(depth);
        self.out.push_str(" = ");
        self.gen_ts_type(depth);
        self.out.push(';');
    }

    fn gen_ts_enum(&mut self, ambient: bool) {
        if ambient {
            self.out.push_str("declare ");
        }
        if self.rng.chance(1, 2) {
            self.out.push_str("const ");
        }
        self.out.push_str("enum ");
        self.type_ident();
        self.out.push_str(" { A, B = 2, 'C' = 3 }");
    }

    fn gen_ts_type_members(&mut self, depth: usize) {
        let n = self.rng.range(1, 3);
        for _ in 0..n {
            match self.rng.usize(6) {
                0 => {
                    if self.rng.chance(1, 2) {
                        self.out.push_str("readonly ");
                    }
                    self.safe_ident();
                    if self.rng.chance(1, 2) {
                        self.out.push('?');
                    }
                    self.out.push_str(": ");
                    self.gen_ts_type(depth);
                    self.out.push_str("; ");
                }
                1 => {
                    self.out.push_str("[k: string]: ");
                    self.gen_ts_type(depth);
                    self.out.push_str("; ");
                }
                2 => {
                    self.out.push_str("(x: ");
                    self.gen_ts_type(depth);
                    self.out.push_str("): ");
                    self.gen_ts_type(depth);
                    self.out.push_str("; ");
                }
                3 => {
                    self.out.push_str("new (x: ");
                    self.gen_ts_type(depth);
                    self.out.push_str("): ");
                    self.gen_ts_type(depth);
                    self.out.push_str("; ");
                }
                4 => {
                    self.safe_ident();
                    if self.rng.chance(1, 2) {
                        self.out.push('?');
                    }
                    self.out.push_str("(a: ");
                    self.gen_ts_type(depth);
                    self.out.push_str("): ");
                    self.gen_ts_type(depth);
                    self.out.push_str("; ");
                }
                _ => {
                    self.out.push_str("get ");
                    self.safe_ident();
                    self.out.push_str("(): ");
                    self.gen_ts_type(depth);
                    self.out.push_str("; ");
                }
            }
        }
    }

    fn gen_ts_type(&mut self, depth: usize) {
        self.maybe_comment();
        if depth == 0 {
            self.out.push_str(*self.rng.pick(&[
                "number", "string", "boolean", "any", "unknown", "never", "void", "null",
                "undefined", "symbol", "bigint", "object", "unique symbol", "this", "1", "-1",
                "'lit'", "true", "1n", "T",
            ]));
            return;
        }
        match self.rng.usize(16) {
            0 => self.gen_ts_type(0),
            1 => {
                // union / intersection
                self.gen_ts_type(depth - 1);
                self.out.push_str(*self.rng.pick(&[" | ", " & "]));
                self.gen_ts_type(depth - 1);
            }
            2 => {
                // conditional with infer
                self.gen_ts_type(depth - 1);
                self.out.push_str(" extends ");
                if self.rng.chance(1, 2) {
                    self.out.push_str("infer R");
                    if self.rng.chance(1, 2) {
                        self.out.push_str(" extends string");
                    }
                } else {
                    self.gen_ts_type(depth - 1);
                }
                self.out.push_str(" ? ");
                self.gen_ts_type(depth - 1);
                self.out.push_str(" : ");
                self.gen_ts_type(depth - 1);
            }
            3 => {
                // mapped type
                self.out.push_str("{ ");
                self.out.push_str(*self.rng.pick(&["", "readonly ", "+readonly ", "-readonly "]));
                self.out.push_str("[K in keyof ");
                self.type_ident();
                if self.rng.chance(1, 2) {
                    self.out.push_str(" as `get_${K & string}`");
                }
                self.out.push(']');
                self.out.push_str(*self.rng.pick(&["", "?", "+?", "-?"]));
                self.out.push_str(": ");
                self.gen_ts_type(depth - 1);
                self.out.push_str(" }");
            }
            4 => {
                // indexed access / array
                self.type_ident();
                if self.rng.chance(1, 2) {
                    self.out.push('[');
                    self.gen_ts_type(depth - 1);
                    self.out.push(']');
                } else {
                    self.out.push_str("[]");
                }
            }
            5 => {
                // tuple with named / optional / rest members
                if self.rng.chance(1, 2) {
                    self.out.push_str("readonly ");
                }
                self.out.push('[');
                if self.rng.chance(1, 2) {
                    self.out.push_str("a: ");
                    self.gen_ts_type(depth - 1);
                    self.out.push_str(", b?: ");
                    self.gen_ts_type(depth - 1);
                    self.out.push_str(", ...c: ");
                    self.gen_ts_type(0);
                    self.out.push_str("[]");
                } else {
                    self.gen_ts_type(depth - 1);
                    self.out.push_str(", ");
                    self.gen_ts_type(0);
                    self.out.push_str("?, ...");
                    self.gen_ts_type(0);
                    self.out.push_str("[]");
                }
                self.out.push(']');
            }
            6 => {
                // template literal type
                self.out.push_str("`pre_${");
                self.gen_ts_type(depth - 1);
                self.out.push_str("}_post`");
            }
            7 => {
                // keyof / typeof / readonly
                match self.rng.usize(3) {
                    0 => {
                        self.out.push_str("keyof ");
                        self.gen_ts_type(depth - 1);
                    }
                    1 => {
                        self.out.push_str("typeof ");
                        self.safe_ident();
                        if self.rng.chance(1, 2) {
                            self.out.push('.');
                            self.safe_ident();
                        }
                    }
                    _ => {
                        self.out.push_str("readonly ");
                        self.gen_ts_type(0);
                        self.out.push_str("[]");
                    }
                }
            }
            8 => {
                // function / constructor type
                if self.rng.chance(1, 3) {
                    if self.rng.chance(1, 2) {
                        self.out.push_str("abstract ");
                    }
                    self.out.push_str("new ");
                }
                self.maybe_type_params(depth - 1);
                self.out.push_str("(a: ");
                self.gen_ts_type(depth - 1);
                self.out.push_str(") => ");
                self.gen_ts_return_type(depth - 1);
            }
            9 => {
                // object type literal
                self.out.push_str("{ ");
                self.gen_ts_type_members(depth - 1);
                self.out.push_str(" }");
            }
            10 => {
                // import type
                self.out.push_str("import('mod'");
                if self.rng.chance(1, 2) {
                    self.out.push_str(", { with: { type: 'json' } }");
                }
                self.out.push_str(").Foo<");
                self.gen_ts_type(depth - 1);
                self.out.push('>');
            }
            11 => {
                // parenthesized type
                self.out.push('(');
                self.gen_ts_type(depth - 1);
                self.out.push(')');
            }
            12 => {
                // type reference with type arguments
                self.type_ident();
                self.out.push('<');
                self.gen_ts_type(depth - 1);
                self.out.push('>');
            }
            13 => {
                // JSDoc nullable / non-nullable
                self.out.push_str(*self.rng.pick(&["?", "!"]));
                self.gen_ts_type(0);
            }
            _ => self.gen_ts_type(0),
        }
    }
}

const MUTATION_TOKENS: &[&str] = &[
    "(", ")", "[", "]", "{", "}", ",", ";", ":", "?", ".", "?.", "...", "=>", "=", "<", ">", "!",
    "/*c*/", "//c\n", "\n", " as ", " satisfies ", " await ", " yield ", " async ", " function ",
    " class ", " import ", " export ", " type ", " interface ", " enum ", " using ", " extends ",
    " keyof ", " infer ", " readonly ", " of ", " in ", "`", "'", "\"", "/", "#", "@",
];

fn char_boundaries(s: &str) -> Vec<usize> {
    let mut bounds: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    bounds.push(s.len());
    bounds
}

fn mutate_source(rng: &mut Rng, seed_a: &str, seed_b: &str) -> String {
    let mut s = seed_a.to_string();
    let ops = rng.range(1, 4);
    for _ in 0..ops {
        let bounds = char_boundaries(&s);
        let n = bounds.len(); // >= 1
        match rng.usize(6) {
            0 => {
                // Truncate at a valid UTF-8 char boundary (EOF error recovery!)
                let cut = bounds[rng.usize(n)];
                s.truncate(cut);
            }
            1 => {
                // Inject punctuation / keyword / comment at a valid char boundary
                let pos = bounds[rng.usize(n)];
                let tok = *rng.pick(MUTATION_TOKENS);
                s.insert_str(pos, tok);
            }
            2 if n >= 2 => {
                // Delete a random UTF-8-safe slice
                let i = rng.usize(n - 1);
                let max_end = (i + 16).min(n - 1);
                let j = rng.range(i + 1, max_end);
                s.replace_range(bounds[i]..bounds[j], "");
            }
            3 if n >= 2 => {
                // Duplicate a random UTF-8-safe chunk
                let i = rng.usize(n - 1);
                let max_end = (i + 16).min(n - 1);
                let j = rng.range(i + 1, max_end);
                let chunk = s[bounds[i]..bounds[j]].to_string();
                let pos = bounds[rng.usize(n)];
                s.insert_str(pos, &chunk);
            }
            4 => {
                // Splice a chunk from seed_b into s
                let b_bounds = char_boundaries(seed_b);
                if b_bounds.len() >= 2 {
                    let i = rng.usize(b_bounds.len() - 1);
                    let max_end = (i + 24).min(b_bounds.len() - 1);
                    let j = rng.range(i + 1, max_end);
                    let chunk = &seed_b[b_bounds[i]..b_bounds[j]];
                    let pos = bounds[rng.usize(n)];
                    s.insert_str(pos, chunk);
                }
            }
            _ if n >= 2 => {
                // Replace a short span with a syntax token
                let i = rng.usize(n - 1);
                let max_end = (i + 6).min(n - 1);
                let j = rng.range(i + 1, max_end);
                let tok = *rng.pick(MUTATION_TOKENS);
                s.replace_range(bounds[i]..bounds[j], tok);
            }
            _ => {}
        }
        // Cap length so pathological duplications stay fast
        if s.len() > 2048 {
            let b = char_boundaries(&s);
            let cut = b.into_iter().take_while(|&p| p <= 2048).last().unwrap_or(0);
            s.truncate(cut);
        }
    }
    s
}

#[test]
fn oracle_fuzz_grammar() {
    let seed = fuzz_seed(0x1111_2222_3333_4444);
    let cases = fuzz_cases(DEFAULT_GRAMMAR_CASES);
    let mut rng = Rng::new(seed);
    let profiles = all_lang_profiles();

    for idx in 0..cases {
        let profile = *rng.pick(&profiles);
        let preserve_parens = !rng.chance(1, 5);
        let is_expr = !profile.source_type.is_typescript_definition() && rng.chance(1, 3);

        let source = {
            let mut g = GrammarGen::new(&mut rng, profile.source_type);
            if is_expr {
                g.gen_standalone_expr()
            } else {
                g.gen_program()
            }
        };

        let label = format!(
            "fuzz_grammar seed={seed:#x} case={idx} lang={} expr={is_expr} parens={preserve_parens}",
            profile.name
        );
        let check = if is_expr { check_expression_with_options } else { check_program_with_options };
        check(&label, &source, profile.source_type, preserve_parens, DiagnosticCheck::Exact);
    }
}

#[test]
fn oracle_fuzz_mutation() {
    let seed = fuzz_seed(0xAAAA_BBBB_CCCC_DDDD);
    let cases = fuzz_cases(DEFAULT_MUTATION_CASES);
    let mut rng = Rng::new(seed);
    let profiles = all_lang_profiles();

    // Build seed pool from hand-written corpus + a batch of grammar-generated programs/expressions.
    let mut pool: Vec<(SourceType, String, bool)> = Vec::new();
    for (_, st, src) in hand_written_program_cases() {
        pool.push((st, src.to_string(), false));
    }
    for (_, st, src) in hand_written_expression_cases() {
        pool.push((st, src.to_string(), true));
    }
    for _ in 0..64 {
        let profile = *rng.pick(&profiles);
        let is_expr = !profile.source_type.is_typescript_definition() && rng.chance(1, 3);
        let src = {
            let mut g = GrammarGen::new(&mut rng, profile.source_type);
            if is_expr {
                g.gen_standalone_expr()
            } else {
                g.gen_program()
            }
        };
        pool.push((profile.source_type, src, is_expr));
    }

    for idx in 0..cases {
        let (seed_st, seed_a, seed_is_expr) = &pool[rng.usize(pool.len())];
        let (_, seed_b, _) = &pool[rng.usize(pool.len())];
        let st = if rng.chance(4, 5) {
            *seed_st
        } else {
            rng.pick(&profiles).source_type
        };
        let is_expr = if rng.chance(4, 5) {
            *seed_is_expr
        } else {
            rng.chance(1, 3)
        };
        let preserve_parens = !rng.chance(1, 5);
        let mutated = mutate_source(&mut rng, seed_a, seed_b);

        let label = format!(
            "fuzz_mutation seed={seed:#x} case={idx} expr={is_expr} parens={preserve_parens}"
        );
        let check = if is_expr { check_expression_with_options } else { check_program_with_options };
        check(&label, &mutated, st, preserve_parens, DiagnosticCheck::Count);
    }
}

#[test]
fn oracle_fuzz_regressions_0164() {
    let ts = SourceType::ts();
    let js = SourceType::mjs();
    for (ty, source) in [
        (SourceType::d_ts(), "export as namespace"),
        (SourceType::d_ts(), "export as namespace {"),
        (SourceType::d_ts(), "export as namespace GlobalLib;"),
        (js, "for (;;) using k outer;"),
        (js, "for (;;) using ak;"),
        (js, "for (using x of xs) {}"),
        (js, "export var [a, a, a] = xs;"),
        (js, "export { a }; export { a }; export { a };"),
        (js, "({...{ await }}=x)"),
        (js, "({await} = obj)"),
        (js, "/*#__PURE__*/(1, new Foo(1, "),
        (ts, "/*@__NO_SIDE_EFFECTS__*/ (function f() {"),
        (js, "/*#__PURE__*/ async(1,"),
        (SourceType::script(), "throw /*#__PURE__*/ async(class V extends await #bad);"),
        (ts, "const x = async (a = () => {}) => ( async ber) => a(b);"),
        (ts, "async (async ber) => ber"),
        (ts, "type T = `pre_${!unique symbol}_post`;"),
        (ts, "type T = `a${K a b}b${T}c`;"),
        (ts, "type T = `a${K /*c*/ extra}b${/*d*/ T}c`;"),
        (ts, "type T = `a${K}b${T}c`;"),
        (ts, "([a as b = 1, ...c] = x)"),
        (ts, "([(a as b) = 1] = x)"),
    ] {
        for parens in [true, false] {
            check_program_with_options("fuzz regression", source, ty, parens, DiagnosticCheck::Exact);
        }
    }
    check_expression_with_options(
        "destructuring default", "([a as b = 1, ...c] = x)", ts, false, DiagnosticCheck::Exact,
    );
}

#[test]
fn deep_member_chain_comment() {
    // Parsing the chain is iterative. Comment attachment must be too.
    // Avoid the recursive upstream AST visitor for this stress case.
    let source = format!("a /* hi */ .b{}", ".c".repeat(20_000));
    let alloc = Allocator::new();
    let result = oxc_flat_parser::Parser::new(&alloc, &source, SourceType::mjs()).parse();
    let buffer = OwnedBuffer(result.buffer);
    unsafe { crate::free_regex_buffer(result.regex) };
    assert!(!result.panicked);
    assert_eq!(buffer.comments().len(), 1);
    let comment = &buffer.comments()[0];
    assert_eq!(comment.node.0, 0);
    assert_eq!(comment.placement, crate::types::CommentPlacement::Trailing);
}

#[test]
fn oracle_comment_attachment_0164() {
    let mjs = SourceType::mjs();
    let ts = SourceType::ts();
    let tsx = SourceType::tsx();
    let cases: &[(&str, SourceType, &str)] = &[
        // Pure / no-side-effects annotations on calls, members, containers and assertions
        ("js", mjs, "/*#__PURE__*/ (a().b);"),
        ("js", mjs, "/*#__PURE__*/ (a().b).c;"),
        ("js", mjs, "/*#__PURE__*/ (new Foo().b);"),
        ("js", mjs, "/*#__PURE__*/ (a(), b());"),
        ("js", mjs, "/*#__PURE__*/ ((a().b));"),
        ("js", mjs, "/*#__PURE__*/ (a?.().b);"),
        ("js", mjs, "/*#__PURE__*/ (a().b)!;"),
        ("js", mjs, "x = /*#__PURE__*/ (a().b);"),
        ("js", mjs, "class C extends /*#__PURE__*/ (a().b) {}"),
        ("js", mjs, "/*#__PURE__*/ (a?.().b!);"),
        ("js", mjs, "/*#__PURE__*/ (a?.b.c!);"),
        ("js", mjs, "/*#__PURE__*/ a().b().c;"),
        ("js", mjs, "/*#__PURE__*/ foo()?.a.b;"),
        ("js", mjs, "/*#__PURE__*/ foo?.().a.b;"),
        ("js", mjs, "/*#__PURE__*/ (test()).a.b;"),
        ("ts", ts, "/*#__PURE__*/ (a());"),
        ("ts", ts, "/*#__PURE__*/ ((a()));"),
        ("ts", ts, "/*#__PURE__*/ (a?.());"),
        ("ts", ts, "/*#__PURE__*/ (a?.b());"),
        ("ts", ts, "/*#__PURE__*/ (a() as any);"),
        ("ts", ts, "/*#__PURE__*/ (a().b)();"),
        ("ts", ts, "x = /*#__PURE__*/ (a());"),
        ("ts", ts, "class C extends /*#__PURE__*/ (a()) {}"),
        ("ts", ts, "/*#__PURE__*/ (a?.()!);"),
        ("ts", ts, "/*#__PURE__*/ (a?.b()!);"),
        ("ts", ts, "/*#__PURE__*/ <any>a();"),
        ("ts", ts, "/*#__PURE__*/ <any>(a());"),
        ("ts", ts, "/*#__PURE__*/ <any>a().b;"),
        ("ts", ts, "/*#__PURE__*/ <any>(a()).b;"),
        ("ts", ts, "/*#__PURE__*/ <any><unknown>a().b;"),
        ("ts", ts, "/*#__PURE__*/ (a().b as any);"),
        ("ts", ts, "/*#__PURE__*/ (a().b)!;"),
        // No-inline annotations
        ("js", mjs, "/* @__NOINLINE__ */ f();"),
        ("js", mjs, "/* #__NOINLINE__ */ (f())();"),
        ("js", mjs, "/*#__NOINLINE__*/ (f())?.();"),
        ("js", mjs, "/*#__NOINLINE__*/ f()?.();"),
        ("js", mjs, "/*#__NOINLINE__*/ (f());"),
        // General comment placement around statements, lists, patterns and types
        ("js", mjs, "foo(); // x\n/* y */ bar();"),
        ("js", mjs, "f(a /* c */, b);"),
        ("js", mjs, "f(a, /* c */ b);"),
        ("js", mjs, "f(/*a*/ x, // b\n /*c*/ y, /*d*/ z /*e*/);"),
        ("js", mjs, "new F(/*a*/ x[/*b*/ key], /*c*/ { x: /*d*/ y });"),
        ("js", mjs, "f(/*a*/ (x), /*b*/ [/*c*/ a, /*d*/ b], /*e*/ ...rest);"),
        ("js", mjs, "f(/*a*/ /*#__PURE__*/ g(), /*b*/ /*#__PURE__*/ x);"),
        ("js", mjs, "const [/*a*/, /*b*/, /*c*/ x, /*d*/,] = arr;"),
        ("js", mjs, "[/*a*/, /*b*/ x, /*c*/, /*d*/ y] = arr;"),
        ("js", mjs, "a /* hi */ .b.c;"),
        ("js", mjs, "({x = f(/*a*/ y)} = obj);"),
        ("ts", ts, "function f(/*a*/ this: T, /*b*/ x: U) {}"),
        ("ts", ts, "interface I { [key: /*a*/ string]: /*b*/ number }"),
        ("ts", ts, "type A = { [k /* hi */ : string]: number };"),
        ("ts", ts, "type A = { [\\u006B/* hi */: string]: number };"),
        ("ts", ts, "interface I { [名前\u{feff}// key\n: string]: number }"),
        ("ts", ts, "interface I { [key?: string]: number }"),
        ("ts", ts, "declare module 'm' with { type: `${f(/*a*/ x)}` } {}"),
        ("js", mjs, "const {a /* c */, b} = x;"),
        ("js", mjs, "const [a, /* c */ b] = x;"),
        ("js", mjs, "const {\n  // lead\n  a,\n  // trail\n  b,\n} = x;"),
        ("js", mjs, "function f(/* c */ a, b /* d */) {}"),
        ("js", mjs, "/*#__PURE__*/ (/* a */ (x) /* b */) /* c */ = y;"),
        ("ts", ts, "[/* a */ a]: string;"),
        ("ts", ts, "interface I { [/* a */ k: string]: /* b */ number; }"),
        ("ts", ts, "class C { /* a */ @dec /* b */ m() {} }"),
        ("ts", ts, "enum E { /* a */ A = /* b */ 1, /* c */ B }"),
        ("ts", ts, "type T = /* a */ A<B> /* b */ & C;"),
        ("json", tsx, "const x = <div>{/* c */}</div>;"),
        ("js", mjs, "/*#__PURE__*/ (a().b)\n.c;"),
        ("js", mjs, "f(/*#__PURE__*/ g());"),
        ("js", mjs, "f(a, /*#__PURE__*/ g());"),
        // Fatal parse comments become dangling on Program
        ("js", mjs, "foo(/* x */"),
    ];
    for &(label, source_type, source) in cases {
        check_program(label, source, source_type);
        if !source.contains("</") {
            check_program_with_options(
                label,
                source,
                source_type,
                false,
                DiagnosticCheck::Exact,
            );
        }
    }
}

#[test]
fn oracle_parser_semantics_0164() {
    let mjs = SourceType::mjs();
    let ts = SourceType::ts();
    let tsx = SourceType::tsx();
    let cases: &[(&str, SourceType, &str)] = &[
        // TypeScript enum numeric member names
        ("ts", ts, "enum E { '1' }"),
        ("ts", ts, "enum E { '-1' }"),
        ("ts", ts, "enum E { '1.0' }"),
        ("ts", ts, "enum E { '1e3' }"),
        ("ts", ts, "enum E { '1a', '01', 'NaN' }"),
        ("ts", ts, "enum E { `1` }"),
        // Parameter initializers in signatures
        ("ts", ts, "declare function f(a = 1): void;"),
        ("ts", ts, "interface I { m(a = 1): void; }"),
        ("ts", ts, "declare class C { constructor(a = 1); }"),
        ("ts", ts, "type F = (a = 1) => void;"),
        ("ts", ts, "interface I { new(a = 1): never; }"),
        // TypeScript class implements and property modifiers
        ("ts", ts, "class C implements this {}"),
        ("ts", ts, "class C implements true {}"),
        ("ts", ts, "class C implements A, null {}"),
        ("ts", ts, "class C { declare #x = 1; abstract #y = 2; }"),
        ("ts", ts, "class C { abstract #x; }"),
        ("ts", ts, "class C { readonly x!: number; }"),
        ("ts", ts, "class C { x\n! = 1; }"),
        ("ts", ts, "class C { x!: number; }"),
        ("dts", SourceType::d_ts(), "declare class A { @dec m(): void; ; # x: string; }"),
        ("ts", ts, "class A { declare accessor x = 1; }"),
        ("ts", ts, "abstract class A { abstract accessor x = 1; }"),
        ("ts", ts, "declare class A { accessor x: number = 1; }"),
        // Type-argument trailing commas
        ("ts", ts, "type T = Foo<A,>;"),
        ("ts", ts, "const x = f<A,>();"),
        ("ts", ts, "const x = new Foo<A,>;"),
        ("ts", ts, "type T = Foo<A,B,>;"),
        // Type predicate reserved / qualified names
        ("ts", ts, "type F = (x: any) => string is number;"),
        ("ts", ts, "type F = (x: any) => typeof is string;"),
        ("ts", ts, "type F = (x: any) => asserts await is string;"),
        ("ts", ts, "type F = (x: any) => asserts string is number;"),
        // Index signature names
        ("ts", ts, "interface I { [string]: number }"),
        ("ts", ts, "interface I { [\"k\"]: number }"),
        // Namespace / module declaration placement
        ("ts", ts, "namespace N { export const x = 1; }"),
        ("ts", ts, "namespace N { import x from 'm'; }"),
        ("ts", ts, "namespace N { export { x } from 'm'; }"),
        ("ts", ts, "namespace N { import x = require('m'); }"),
        ("ts", ts, "declare module 'm' { import x from 'x'; export {}; }"),
        ("ts", ts, "declare global { import x from 'x'; }"),
        ("ts", ts, "export {}; await interface I {}"),
        // Import source and escaped export `as`
        ("js", mjs, "import source from 'source';"),
        ("js", mjs, "import source from from 'source';"),
        ("js", mjs, "import source source from 'source';"),
        ("js", mjs, "import source * as ns from 'source';"),
        ("js", mjs, "import source { x } from 'source';"),
        ("ts", ts, "export { type as as } from 'm';"),
        ("ts", ts, "export { type as as as } from 'm';"),
        ("ts", ts, "export { a \\u0061s b } from 'm';"),
        ("ts", ts, "export { type as \\u0061s as } from 'm';"),
        // Optional chaining / TS assertion assignment changes
        ("js", mjs, "([x] += y);"),
        ("js", mjs, "({x} /= y);"),
        ("ts", ts, "({ export a, b: c = 2 } /= syn[...(funcc (...obj) => y);"),
        ("ts", ts, "a as T = b;"),
        ("ts", ts, "a satisfies T = b;"),
        ("ts", ts, "a<T> = b;"),
        ("ts", ts, "f<T>();\nnew C<T>;\na?.b<T>();\na?.b<T>.c;"),
        ("tsx", tsx, "const x = <div>{a?.b<T>()}</div>;"),
    ];
    for &(label, source_type, source) in cases {
        check_program(label, source, source_type);
    }
}

#[test]
fn oracle_parser_0165() {
    let mjs = SourceType::mjs();
    let ts = SourceType::ts();
    let tsx = SourceType::tsx();

    // Comments inside and around stripped grouping parentheses (preserve_parens false).
    let comment_cases: &[(&str, SourceType, &str)] = &[
        ("js", mjs, "f((a) /* c */, b);"),
        ("js", mjs, "f(a /* c */, (b));"),
        ("js", mjs, "[(a) /* c */, b];"),
        ("js", mjs, "[(a, /* c */ b), c];"),
        ("js", mjs, "f(/* a */ (x) /* b */, y);"),
        ("js", mjs, "f((/* a */ x /* b */), y);"),
        ("js", mjs, "f((x), /* b */ (y));"),
        ("js", mjs, "((a) /* c */, b);"),
        ("js", mjs, "[(a) /* c */];"),
        ("js", mjs, "({ a: (b) /* c */, d: e });"),
        ("js", mjs, "f(((a)) /* c */, b);"),
        ("js", mjs, "f(/* outer */ ((a)) /* c */, b);"),
        ("js", mjs, "f((a) /* c */\n, b);"),
        ("js", mjs, "f((a /* c */), /* d */ b);"),
        ("ts", ts, "f((a) /* c */, b);"),
        ("ts", ts, "function f(x: unknown): x is (/* a */ string /* b */) { return true; }"),
        ("ts", ts, "const f = (x: unknown): x is (/* a */ string) => true;"),
        ("ts", ts, "function f(x: unknown): asserts x is (/* a */ string) {}"),
        ("ts", ts, "function f(x: unknown): x is (string) /* c */ { return true; }"),
        ("ts", ts, "type T = (/* a */ string /* b */);"),
        ("ts", ts, "type T = ((/* a */ string));"),
        ("tsx", tsx, "const x = <C p={(/* a */ 1)} />;"),
    ];
    for &(label, source_type, source) in comment_cases {
        check_program(label, source, source_type);
        check_program_with_options(label, source, source_type, false, DiagnosticCheck::Exact);
    }

    let cases: &[(&str, SourceType, &str)] = &[
        // `declare` clears the Await context.
        ("ts", ts, "declare const x = await;"),
        ("ts", ts, "declare const x = await y;"),
        ("ts", ts, "declare namespace N { const x = await y; }"),
        ("ts", ts, "declare module 'm' { const x = await y; }"),
        ("ts", ts, "declare class C { [await]: number }"),
        ("ts", ts, "declare function f(): typeof await;"),
        ("ts", SourceType::d_ts(), "declare const x = await y;"),
        // Parameter decorators are invalid on class method overload / signature members.
        ("ts", ts, "class C { m(@dec x: number); }"),
        ("ts", ts, "class C { constructor(@dec x: number); }"),
        ("ts", ts, "class C { m(@dec ...x: number[]); }"),
        ("ts", ts, "abstract class C { abstract m(@dec x: number); }"),
        ("ts", ts, "declare class C { m(@dec x: number); }"),
        ("ts", ts, "class C { m(@dec x: number) {} }"),
        ("ts", ts, "class C { /* a */ @dec /* b */ m(@e /* c */ x: number); }"),
        ("js", mjs, "class C { m(@dec x); }"),
        // `yield` is allowed in signature parameter names inside a generator.
        ("ts", ts, "function* g() { type F = (yield: number) => void; }"),
        ("ts", ts, "function* g() { interface I { m(yield: number): void; } }"),
        ("ts", ts, "function* g() { type C = new (yield: number) => void; }"),
        ("ts", ts, "function* g() { type A = { m(yield: number): void }; }"),
        ("ts", ts, "function* g() { type F = (await: number) => void; }"),
        ("ts", ts, "type F = (yield: number) => void;"),
        // Hex escape parsing in identifiers.
        ("js", mjs, r"const \u0061 = 1; const b = \u0062c;"),
        ("js", mjs, r"const \uXYZ = 1;"),
    ];
    for &(label, source_type, source) in cases {
        check_program(label, source, source_type);
    }
}
