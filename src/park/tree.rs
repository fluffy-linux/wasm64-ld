//! A function as a tree, with what the rewriting must know at every call: what lies on the operand
//! stack below it, and which locals are still needed after it. WebAssembly's validator knows the
//! operand stack's types, so it runs beside the reader.
use super::*;

/// An operand: its type, and that it is the `nth` result of node `by`.
#[derive(Clone, Copy)]
pub struct Operand {
    pub ty: ValType,
    pub by: usize,
    pub nth: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Block,
    Loop,
    If,
    Try,
}

pub enum What<'a> {
    Op(Op<'a>),
    /// A call after which the program may have to leave the stack: the only places where a
    /// rewritten function differs.
    Site(Op<'a>),
    Block {
        kind: Kind,
        bt: wp::BlockType,
        catches: Vec<wp::Catch>,
        body: Vec<Node<'a>>,
        other: Option<Vec<Node<'a>>>,
    },
}
pub struct Node<'a> {
    pub id: usize,
    pub what: What<'a>,
    pub height: usize, // how many operands of this function lie below the node's parameters
    pub params: Vec<ValType>,
    pub results: Vec<ValType>,
    pub under: Vec<Operand>, // those of them that this sequence of instructions pushed itself, or got as its block's parameters
    pub sites: Range<usize>, // the sites inside, counted through the function
    pub hint: Option<bool>,  // is the branch here likely taken?  If the module says so
}
pub struct Function<'a> {
    pub params: Vec<ValType>,
    pub results: Vec<ValType>,
    pub locals: Vec<ValType>,
    pub body: Vec<Node<'a>>,
    pub sites: usize,
}

type Validator = wp::FuncValidator<wp::ValidatorResources>;
struct Reader<'a, 'v, 'w> {
    v: &'v mut Validator,
    ops: std::iter::Peekable<wp::OperatorsIteratorWithOffsets<'a>>,
    w: &'w World<'a>,
    ids: usize,
}

/// The function's tree.  Code that can't be reached is dropped: the validator has no types for it.
pub fn read<'a>(
    v: &mut Validator,
    body: &wp::FunctionBody<'a>,
    w: &World<'a>,
    f: u32,
) -> Result<Function<'a>> {
    let ty = &w.types[w.funcs[f as usize] as usize];
    v.read_locals(&mut body.get_binary_reader())?;
    let locals = (ty.params().len() as u32..v.len_locals())
        .map(|i| v.get_local_type(i).unwrap())
        .collect();
    let mut r = Reader {
        v,
        ops: body
            .get_operators_reader()?
            .into_iter_with_offsets()
            .peekable(),
        w,
        ids: 0,
    };
    let (mut body, _) = r.sequence(vec![])?;
    let mut sites = 0;
    number(&mut body, true, ty.results(), &mut sites);
    Ok(Function {
        params: ty.params().to_vec(),
        results: ty.results().to_vec(),
        locals,
        body,
        sites,
    })
}
impl<'a> Reader<'a, '_, '_> {
    fn top(&self, n: usize) -> Vec<ValType> {
        (0..n)
            .rev()
            .map(|d| self.v.get_operand_type(d).flatten().unwrap_or(ValType::I32))
            .collect()
    }
    /// The instructions up to the `end` (false) or `else` (true) of the block that is open.
    /// `stack`: the block's parameters.
    fn sequence(&mut self, mut stack: Vec<Operand>) -> Result<(Vec<Node<'a>>, bool)> {
        let mut nodes: Vec<Node> = vec![];
        loop {
            let (op, at) = self.ops.next().context("the function has no end")??;
            if matches!(op, Op::End | Op::Else) {
                self.v.op(at, &op)?;
                return Ok((nodes, matches!(op, Op::Else)));
            }
            let (takes, _) = op
                .operator_arity(&self.v.visitor(at))
                .with_context(|| format!("{op:?}: how many operands?"))?;
            let takes = takes as usize;
            let height = self.v.operand_stack_height() as usize - takes;
            let params = self.top(takes);
            let mut given = stack.split_off(stack.len() - takes);
            let under = stack.clone();
            let id = self.ids;
            self.ids += 1;
            let hint = self.w.input.hints.get(&at).copied();
            let block = match &op {
                Op::Block { blockty } => Some((Kind::Block, *blockty, vec![])),
                Op::Loop { blockty } => Some((Kind::Loop, *blockty, vec![])),
                Op::If { blockty } => Some((Kind::If, *blockty, vec![])),
                Op::TryTable { try_table } => {
                    Some((Kind::Try, try_table.ty, try_table.catches.clone()))
                }
                Op::Try { .. }
                | Op::Catch { .. }
                | Op::CatchAll
                | Op::Rethrow { .. }
                | Op::Delegate { .. } => bail!("the old encoding of exceptions"),
                _ => None,
            };
            if matches!(op, Op::If { .. }) {
                given.pop();
            } // the condition
            ensure!(
                given.is_empty() || !matches!(op, Op::Loop { .. } | Op::TryTable { .. }),
                "a loop or a try block with parameters"
            );
            let leaves = matches!(
                op,
                Op::Br { .. }
                    | Op::BrTable { .. }
                    | Op::Return
                    | Op::Unreachable
                    | Op::Throw { .. }
                    | Op::ThrowRef
                    | Op::ReturnCall { .. }
                    | Op::ReturnCallIndirect { .. }
            );
            self.v.op(at, &op)?;
            let what = if let Some((kind, bt, catches)) = block {
                let (body, more) = self.sequence(given.clone())?;
                let other = if more {
                    Some(self.sequence(given)?.0)
                } else {
                    None
                };
                What::Block {
                    kind,
                    bt,
                    catches,
                    body,
                    other,
                }
            } else if self.w.is_site(&op) {
                What::Site(op)
            } else {
                What::Op(op)
            };
            let results = if leaves {
                vec![]
            } else {
                self.top(self.v.operand_stack_height() as usize - height)
            };
            stack.extend(results.iter().enumerate().map(|(nth, ty)| Operand {
                ty: *ty,
                by: id,
                nth,
            }));
            nodes.push(Node {
                id,
                what,
                height,
                params,
                results,
                under,
                sites: 0..0,
                hint,
            });
            if leaves {
                return Ok((nodes, self.skip()?));
            }
        }
    }
    /// Passes over code that can't be reached, up to the end of the sequence.
    fn skip(&mut self) -> Result<bool> {
        let mut depth = 0;
        loop {
            let (op, at) = self.ops.next().context("the function has no end")??;
            self.v.op(at, &op)?;
            match op {
                Op::End | Op::Else if depth == 0 => return Ok(matches!(op, Op::Else)),
                Op::Block { .. } | Op::Loop { .. } | Op::If { .. } | Op::TryTable { .. } => {
                    depth += 1
                }
                Op::End => depth -= 1,
                _ => {}
            }
        }
    }
}
/// Counts the sites.  A call whose results the function returns at once is none: nothing of the
/// function is needed any more, its frame can be left out. `last`: control returns from the
/// function right after this sequence.
fn number(nodes: &mut [Node], last: bool, returns: &[ValType], n: &mut usize) {
    for i in 0..nodes.len() {
        let last = if i + 1 < nodes.len() {
            matches!(nodes[i + 1].what, What::Op(Op::Return))
        } else {
            last
        } && nodes[i].results == returns;
        let first = *n;
        let node = &mut nodes[i];
        match &mut node.what {
            What::Site(op) => {
                if last {
                    node.what = What::Op(op.clone())
                } else {
                    *n += 1
                }
            }
            What::Block {
                kind, body, other, ..
            } => {
                let last = last && *kind != Kind::Try;
                number(body, last, returns, n);
                if let Some(o) = other {
                    number(o, last, returns, n)
                }
            }
            What::Op(_) => {}
        }
        node.sites = first..*n;
    }
}

pub type Set = Vec<u64>;
fn add(a: &mut Set, b: &Set) -> bool {
    let mut more = false;
    for (x, y) in a.iter_mut().zip(b) {
        if *x | y != *x {
            *x |= y;
            more = true
        }
    }
    more
}
pub fn has(s: &Set, i: u32) -> bool {
    s[i as usize / 64] >> (i % 64) & 1 == 1
}

/// Which locals are still needed after each site: the usual walk backwards; a loop is walked until
/// nothing is added.
pub struct Needed {
    pub at: Vec<Set>,
    none: Set,
    labels: Vec<Set>,
    handlers: Vec<Set>,
    loops: HashMap<usize, Set>,
}
pub fn needed(f: &Function) -> Vec<Set> {
    let none = vec![0; (f.params.len() + f.locals.len()) / 64 + 1];
    let mut n = Needed {
        at: vec![none.clone(); f.sites],
        labels: vec![none.clone()],
        none: none.clone(),
        handlers: vec![],
        loops: HashMap::new(),
    };
    n.sequence(&f.body, none);
    n.at
}
impl Needed {
    fn sequence(&mut self, nodes: &[Node], mut after: Set) -> Set {
        for n in nodes.iter().rev() {
            after = self.node(n, after);
        }
        after
    }
    fn label(&self, depth: u32) -> Set {
        self.labels[self.labels.len() - 1 - depth as usize].clone()
    }
    /// What throws can go on at every handler around it.
    fn thrown(&self, mut after: Set) -> Set {
        for h in &self.handlers {
            add(&mut after, h);
        }
        after
    }
    fn inside(&mut self, label: Set, nodes: &[Node], after: Set) -> Set {
        self.labels.push(label);
        let r = self.sequence(nodes, after);
        self.labels.pop();
        r
    }
    fn node(&mut self, n: &Node, mut after: Set) -> Set {
        match &n.what {
            What::Site(_) => {
                after = self.thrown(after);
                add(&mut self.at[n.sites.start], &after);
                after
            }
            What::Op(op) => {
                match op {
                    Op::LocalGet { local_index: l } => after[*l as usize / 64] |= 1 << (l % 64),
                    Op::LocalSet { local_index: l } | Op::LocalTee { local_index: l } => {
                        after[*l as usize / 64] &= !(1 << (l % 64))
                    }
                    Op::Br { relative_depth: d } => after = self.label(*d),
                    Op::BrIf { relative_depth: d } => {
                        add(&mut after, &self.label(*d));
                    }
                    Op::BrTable { targets } => {
                        after = self.label(targets.default());
                        for d in targets.targets() {
                            add(&mut after, &self.label(d.unwrap()));
                        }
                    }
                    Op::Return
                    | Op::Unreachable
                    | Op::ReturnCall { .. }
                    | Op::ReturnCallIndirect { .. } => after = self.none.clone(),
                    Op::Throw { .. } | Op::ThrowRef => after = self.thrown(self.none.clone()),
                    Op::Call { .. } | Op::CallIndirect { .. } => after = self.thrown(after),
                    _ => {}
                }
                after
            }
            What::Block {
                kind: Kind::Block,
                body,
                ..
            } => self.inside(after.clone(), body, after),
            What::Block {
                kind: Kind::If,
                body,
                other,
                ..
            } => {
                let mut a = self.inside(after.clone(), body, after.clone());
                let b = match other {
                    Some(o) => self.inside(after.clone(), o, after),
                    None => after,
                };
                add(&mut a, &b);
                a
            }
            What::Block {
                kind: Kind::Loop,
                body,
                ..
            } => {
                let mut top = self.loops.get(&n.id).unwrap_or(&self.none).clone();
                loop {
                    let r = self.inside(top.clone(), body, after.clone());
                    if !add(&mut top, &r) {
                        break;
                    }
                }
                self.loops.insert(n.id, top.clone());
                top
            }
            What::Block {
                kind: Kind::Try,
                catches,
                body,
                ..
            } => {
                let mut h = self.none.clone();
                for c in catches {
                    add(&mut h, &self.label(target(c)));
                }
                self.handlers.push(h);
                let r = self.inside(after.clone(), body, after);
                self.handlers.pop();
                r
            }
        }
    }
}
pub fn target(c: &wp::Catch) -> u32 {
    match c {
        wp::Catch::One { label, .. }
        | wp::Catch::OneRef { label, .. }
        | wp::Catch::All { label }
        | wp::Catch::AllRef { label } => *label,
    }
}
