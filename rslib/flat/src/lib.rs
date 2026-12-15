//! Native flat syntax tree parser C ABI.

use std::ptr::NonNull;

use oxc_allocator::Allocator;
pub use oxc_flat_parser::types::{self, Buffer, Data, ParseResult, Tag};
#[cfg(not(test))]
use oxc_zig_common::ZigGlobalAlloc;

#[cfg(feature = "oracle")]
mod oracle;
#[cfg(feature = "oracle")]
pub use oracle::{oxc_flat_from_expression, oxc_flat_from_program};
#[cfg(all(test, feature = "oracle"))]
mod oracle_tests;

#[cfg(not(test))]
#[global_allocator]
static ALLOC: ZigGlobalAlloc = ZigGlobalAlloc;

/// Parse source directly into a flat syntax tree buffer without an intermediate AST.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_parse(
    source_ptr: *const u8,
    source_len: usize,
    source_type: types::SourceType,
) -> ParseResult {
    let source = unsafe {
        let slice = std::slice::from_raw_parts(source_ptr, source_len);
        std::str::from_utf8_unchecked(slice)
    };
    let ret = {
        let allocator = Allocator::new();
        oxc_flat_parser::Parser::new(
            &allocator,
            source,
            oxc_flat_parser::convert::decode_source_type(source_type),
        )
        .parse()
    };
    ParseResult {
        buffer: ret.buffer,
        error_count: ret.errors.len(),
        panicked: ret.panicked,
    }
}

/// Parse a single expression directly into a flat syntax tree buffer.
/// On syntax error returns an empty buffer (`len == 0`) with `error_count > 0` and `panicked = true`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_parse_expression(
    source_ptr: *const u8,
    source_len: usize,
    source_type: types::SourceType,
) -> ParseResult {
    let source = unsafe {
        let slice = std::slice::from_raw_parts(source_ptr, source_len);
        std::str::from_utf8_unchecked(slice)
    };
    let res = {
        let allocator = Allocator::new();
        oxc_flat_parser::Parser::new(
            &allocator,
            source,
            oxc_flat_parser::convert::decode_source_type(source_type),
        )
        .parse_expression()
    };
    match res {
        Ok(buffer) => ParseResult {
            buffer,
            error_count: 0,
            panicked: false,
        },
        Err(errors) => ParseResult {
            buffer: empty_buffer(),
            error_count: errors.len().max(1),
            panicked: true,
        },
    }
}

/// Takes ownership of an unmodified buffer returned by one of the parsers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_free(buffer: Buffer) {
    unsafe {
        let chunks = buffer.len.div_ceil(64);
        free_slice(buffer.tags, buffer.len);
        free_slice(buffer.data, buffer.len);
        free_slice(buffer.starts, buffer.len);
        free_slice(buffer.ends, buffer.ends_len);
        free_slice(buffer.end_bases, chunks);
        free_slice(buffer.end_bits, chunks);
        free_slice(buffer.bytes, buffer.bytes_len);
        free_slice(buffer.comments, buffer.comments_len);
    }
}

fn empty_buffer() -> Buffer {
    Buffer {
        tags: freeze(Vec::new()).0,
        len: 0,
        data: freeze(Vec::new()).0,
        starts: freeze(Vec::new()).0,
        ends: freeze(Vec::new()).0,
        ends_len: 0,
        end_bases: freeze(Vec::new()).0,
        end_bits: freeze(Vec::new()).0,
        bytes: freeze(Vec::new()).0,
        bytes_len: 0,
        comments: freeze(Vec::new()).0,
        comments_len: 0,
    }
}

unsafe fn free_slice<T>(ptr: NonNull<T>, len: usize) {
    let slice = std::ptr::slice_from_raw_parts_mut(ptr.as_ptr(), len);
    unsafe { drop(Box::from_raw(slice)) };
}

pub(crate) fn freeze<T>(items: Vec<T>) -> (NonNull<T>, usize) {
    let slice = Box::leak(items.into_boxed_slice());
    (NonNull::from(&mut *slice).cast(), slice.len())
}
