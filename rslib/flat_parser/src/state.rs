use rustc_hash::{FxHashMap, FxHashSet};

use oxc_allocator::{Allocator, ArenaVec};
use oxc_span::Span;

use crate::{flat_builder::Node, top_level_await::StatementCheckpoint, ts::TypeArgumentLookahead};

/// The diagnostic span and flat node of a shorthand property awaiting cover validation.
#[derive(Debug, Copy, Clone)]
pub struct CoverInitializedName {
    pub span: Span,
    pub node: Node,
}

pub struct ParserState<'a> {
    /// Positions of `(` tokens whose `( … ) : Type =>` continuation was rejected as an arrow
    /// function, so that enclosing speculation does not try the same return type twice.
    pub not_parenthesized_arrow: FxHashSet<u32>,

    /// Whether an identifier named `await` was checked where `await` is not reserved.
    /// Tells whether the arguments of `async(…)` have to be parsed again as parameters.
    pub mentions_await: bool,

    /// Number of cover lists whose elements are currently being parsed.
    pub cover_depth: u32,

    /// Start offsets of the expressions directly inside parentheses that were parsed while an
    /// enclosing cover list was still undecided, in source order.
    pub cover_parenthesized: ArenaVec<'a, u32>,

    /// Zero outside speculative expression type arguments; otherwise their nesting depth.
    pub type_argument_depth: u32,

    /// Allocated only after nested speculation fails or needs delimiter lookahead.
    pub type_argument_lookahead: Option<Box<TypeArgumentLookahead>>,

    /// Temporary storage for `CoverInitializedName` `({ foo = bar })`.
    /// Keyed by `ObjectProperty`'s span.start.
    pub cover_initialized_name: FxHashMap<u32, CoverInitializedName>,

    /// Trailing comma spans for `ArrayExpression` and `ObjectExpression` ending in a spread.
    /// Used for error reporting when covering a rest assignment target.
    /// Keyed by the expression start and consumed when checked.
    pub trailing_commas: FxHashMap<u32, Span>,

    /// Checkpoints of the top-level statements from the first with an `await` identifier on,
    /// when `sourceType` is `unambiguous` and no module syntax has been found yet.
    ///
    /// See `top_level_await.rs`.
    pub statement_checkpoints: Vec<StatementCheckpoint<'a>>,

    /// Flag to track if an `await` identifier was encountered during statement parsing.
    /// Used to determine if a statement needs to be stored for potential reparsing
    /// in unambiguous mode.
    pub encountered_await_identifier: bool,
}

impl<'a> ParserState<'a> {
    pub fn new(allocator: &'a Allocator) -> Self {
        Self {
            not_parenthesized_arrow: FxHashSet::default(),
            mentions_await: false,
            cover_depth: 0,
            cover_parenthesized: ArenaVec::new_in(&allocator),
            type_argument_depth: 0,
            type_argument_lookahead: None,
            cover_initialized_name: FxHashMap::default(),
            trailing_commas: FxHashMap::default(),
            statement_checkpoints: Vec::new(),
            encountered_await_identifier: false,
        }
    }
}
