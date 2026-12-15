//! Structural regions open in preorder and close on their postorder AST row.
//! The parent column doubles as the stack of open regions.
use crate::{
    Node, Tag,
    flat_builder::freeze,
    types::{OptRegionId, RegionBuffer},
};

impl Tag {
    #[inline]
    pub fn is_region(self) -> bool {
        use Tag::*;
        matches!(
            self,
            Program | BlockStatement | IfStatement | DoWhileStatement | WhileStatement
                | ForStatement | ForInStatement | ForOfStatement | WithStatement
                | SwitchStatement | SwitchCase | LabeledStatement | TryStatement | CatchClause
                | Function | FormalParameters | FunctionBody | ArrowFunctionExpression
                | Class | ClassBody | StaticBlock
        )
    }
}

impl RegionBuffer {
    pub fn empty() -> Self {
        RegionBuilder::new(0).finish()
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RegionCheckpoint {
    len: u32,
    current: OptRegionId,
}

pub(crate) struct RegionBuilder {
    first: Vec<Node>,
    last: Vec<Node>,
    parent: Vec<OptRegionId>,
    after: Vec<u32>,
    current: OptRegionId,
}

impl RegionBuilder {
    pub fn new(rows: usize) -> Self {
        let capacity = rows / 16;
        Self {
            first: Vec::with_capacity(capacity),
            last: Vec::with_capacity(capacity),
            parent: Vec::with_capacity(capacity),
            after: Vec::with_capacity(capacity),
            current: OptRegionId::NONE,
        }
    }

    #[inline]
    pub fn open(&mut self, first: Node) {
        self.parent.push(self.current);
        self.current = OptRegionId(self.first.len() as u32);
        self.first.push(first);
        self.last.push(Node(0));
        self.after.push(0);
    }

    /// A class is recognized after its decorators, which can contain other
    /// regions. Insert before that suffix and shift only IDs inside it.
    pub fn open_class(&mut self, first: Node) {
        let mut i = self.first.len();
        while i > 0 && self.after[i - 1] != 0 && self.first[i - 1] >= first {
            i -= 1;
        }
        if i == self.first.len() {
            return self.open(first);
        }
        let class = OptRegionId(i as u32);
        self.first.insert(i, first);
        self.last.insert(i, Node(0));
        self.parent.insert(i, self.current);
        self.after.insert(i, 0);
        for j in i + 1..self.first.len() {
            let parent = self.parent[j];
            self.parent[j] = if parent == self.current { class } else { OptRegionId(parent.0 + 1) };
            self.after[j] += 1;
        }
        self.current = class;
    }

    #[inline]
    pub fn close(&mut self, last: Node) {
        let i = self.current.0 as usize;
        self.last[i] = last;
        self.after[i] = self.first.len() as u32;
        self.current = self.parent[i];
    }

    #[inline]
    pub fn checkpoint(&self) -> RegionCheckpoint {
        RegionCheckpoint { len: self.first.len() as u32, current: self.current }
    }

    #[inline]
    pub fn rewind(&mut self, cp: RegionCheckpoint) {
        let len = cp.len as usize;
        self.first.truncate(len);
        self.last.truncate(len);
        self.parent.truncate(len);
        self.after.truncate(len);
        self.current = cp.current;
    }

    pub fn finish(self) -> RegionBuffer {
        debug_assert_eq!(self.current, OptRegionId::NONE);
        let (first, len) = freeze(self.first);
        RegionBuffer {
            first,
            last: freeze(self.last).0,
            parent: freeze(self.parent).0,
            after: freeze(self.after).0,
            len,
        }
    }
}
