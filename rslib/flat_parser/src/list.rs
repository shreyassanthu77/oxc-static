//! Combinators for parsing lists of syntax elements directly into `self.flat`.

use std::ops::ControlFlow;

use oxc_span::Span;

use crate::{
    ParserConfig as Config, ParserImpl,
    diagnostics::{self, ParserDiagnostic},
    flat_builder::Node,
    lexer::Kind,
};

impl<'a, C: Config> ParserImpl<'a, C> {
    /// Parse a list delimited by `open` and `close`, emitting elements directly
    /// into `self.flat`. Returns the number of elements emitted.
    pub(crate) fn parse_normal_list<F>(&mut self, open: Kind, close: Kind, mut f: F) -> usize
    where
        F: FnMut(&mut Self),
    {
        self.parse_normal_list_breakable(open, close, |p| {
            f(p);
            true
        })
    }

    /// Parse a list delimited by `open` and `close`, stopping early if
    /// `parse_element` returns `false`. Returns the number of elements for
    /// which `parse_element` returned `true`.
    pub(crate) fn parse_normal_list_breakable<F>(
        &mut self,
        open: Kind,
        close: Kind,
        mut parse_element: F,
    ) -> usize
    where
        F: FnMut(&mut Self) -> bool,
    {
        let opening_span = self.cur_token().span();
        self.expect(open);
        let mut count = 0;
        while !self.at(close) && !self.has_fatal_error() {
            if !parse_element(self) {
                break;
            }
            count += 1;
        }
        self.expect_closing(close, opening_span);
        count
    }

    /// Parse a `separator`-delimited list ending at `close`, emitting elements
    /// directly into `self.flat`.
    ///
    /// Returns `(element_count, trailing_separator_offset)`.
    pub(crate) fn parse_delimited_list<F>(
        &mut self,
        close: Kind,
        separator: Kind,
        opening_span: Span,
        mut parse_element: F,
    ) -> (usize, Option<u32>)
    where
        F: FnMut(&mut Self),
    {
        let mut count = 0;
        let mut trailing_separator = None;
        while !self.at(close) && !self.has_fatal_error() {
            parse_element(self);
            count += 1;
            if let ControlFlow::Break(trailing) =
                self.parse_delimited_list_separator(close, separator, opening_span)
            {
                trailing_separator = trailing;
                break;
            }
        }
        (count, trailing_separator)
    }

    #[inline]
    pub(crate) fn parse_delimited_list_separator(
        &mut self,
        close: Kind,
        separator: Kind,
        opening_span: Span,
    ) -> ControlFlow<Option<u32>> {
        let kind = self.cur_kind();
        if kind == close || self.has_fatal_error() {
            return ControlFlow::Break(None);
        }
        if kind != separator {
            self.set_fatal_error(diagnostics::expect_closing_or_separator(
                close.to_str(),
                separator.to_str(),
                kind.to_str(),
                self.cur_token().span(),
                opening_span,
            ));
            return ControlFlow::Break(None);
        }
        self.advance(separator);
        let kind = self.cur_kind();
        if kind == close {
            let trailing_separator = self.prev_token_end - 1;
            return ControlFlow::Break(Some(trailing_separator));
        }
        if matches!(kind, Kind::Eof | Kind::Undetermined) {
            return ControlFlow::Break(None);
        }
        ControlFlow::Continue(())
    }

    /// Parse a comma-delimited list that may end with a `...rest` element,
    /// emitting all elements directly into `self.flat`.
    ///
    /// Returns `(non_rest_count, rest_node)`.
    pub(crate) fn parse_delimited_list_with_rest<E, R, D>(
        &mut self,
        close: Kind,
        opening_span: Span,
        mut parse_element: E,
        mut parse_rest: R,
        rest_last_diagnostic: D,
    ) -> (usize, Option<Node>)
    where
        E: FnMut(&mut Self),
        R: FnMut(&mut Self) -> Node,
        D: Fn(Span) -> ParserDiagnostic<'a>,
    {
        let mut count = 0;
        let mut rest: Option<Node> = None;
        let mut first = true;
        loop {
            let kind = self.cur_kind();
            if kind == close || self.has_fatal_error() {
                break;
            }

            if first {
                first = false;
            } else {
                let comma_span = self.cur_token().span();
                if kind != Kind::Comma {
                    let error = diagnostics::expect_closing_or_separator(
                        close.to_str(),
                        Kind::Comma.to_str(),
                        kind.to_str(),
                        comma_span,
                        opening_span,
                    );
                    self.set_fatal_error(error);
                    break;
                }
                self.bump_any();
                let kind = self.cur_kind();
                if kind == close {
                    if rest.is_some() && !self.ctx.has_ambient() {
                        self.error(diagnostics::rest_element_trailing_comma(comma_span));
                    }
                    break;
                }
                if matches!(kind, Kind::Eof | Kind::Undetermined) {
                    break;
                }
            }

            if let Some(r) = rest {
                self.set_fatal_error(rest_last_diagnostic(self.flat.span(r)));
                break;
            }

            let kind = self.cur_kind();
            if kind == Kind::Dot3 {
                rest = Some(parse_rest(self));
            } else {
                parse_element(self);
                count += 1;
            }
        }

        (count, rest)
    }
}
