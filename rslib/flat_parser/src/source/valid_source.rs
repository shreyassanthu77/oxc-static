//! [`ValidSource`] - source text which has been validated, and so can be parsed.

use std::{ptr::NonNull, slice, str};

use oxc_allocator::Allocator;
use oxc_span::SourceType;

use crate::{
    MAX_LEN,
    diagnostics::{self, ParserDiagnostic},
};

/// Source text which has been validated, and so can be parsed.
///
/// Its source text is valid UTF-8, and no longer than [`MAX_LEN`].
///
/// `ParserImpl::new` takes a `ValidSource`, so a `ParserImpl` cannot be created for source text
/// which has not been validated.
pub struct ValidSource<'a> {
    /// Pointer to start of source text.
    ptr: NonNull<u8>,
    /// Length of source text in bytes.
    len: usize,
    /// Source type to parse source as.
    source_type: SourceType,
    /// Allocator to allocate the AST in.
    allocator: &'a Allocator,
}

impl<'a> ValidSource<'a> {
    /// Create a [`ValidSource`] from a `&str`, without copying it.
    ///
    /// # Errors
    ///
    /// Returns the [`ParserDiagnostic`] to report, if source text is longer than [`MAX_LEN`].
    #[inline]
    pub fn from_str(
        source_text: &'a str,
        source_type: SourceType,
        allocator: &'a Allocator,
    ) -> Result<Self, ParserDiagnostic<'a>> {
        if source_text.len() > MAX_LEN {
            return Err(diagnostics::overlong_source());
        }

        // `source_text` is a `&'a str`, so its bytes are valid UTF-8, are valid for reads for `'a`,
        // and nothing writes to them during `'a`
        let ptr = NonNull::from(source_text).cast::<u8>();
        Ok(Self { ptr, len: source_text.len(), source_type, allocator })
    }

    /// Get source text.
    #[inline]
    pub fn source_text(&self) -> &'a str {
        // SAFETY: `ptr` points to `len` bytes, which are valid for reads for `'a`,
        // and nothing writes to them during `'a`
        let bytes = unsafe { slice::from_raw_parts(self.ptr.as_ptr(), self.len) };
        // SAFETY: Those bytes are valid UTF-8
        unsafe { str::from_utf8_unchecked(bytes) }
    }

    /// Get pointer to start of source text.
    #[inline]
    pub fn as_ptr(&self) -> *const u8 {
        self.ptr.as_ptr().cast_const()
    }

    /// Get length of source text in bytes.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Get [`SourceType`] which source will be parsed as.
    #[inline]
    pub fn source_type(&self) -> SourceType {
        self.source_type
    }

    /// Get [`Allocator`] to allocate the AST in.
    #[inline]
    pub fn allocator(&self) -> &'a Allocator {
        self.allocator
    }
}
