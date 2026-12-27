//! The two copies of a function that can be on the stack when the program is saved.
//!
//! The first takes the place of the original and does the same, instruction for instruction.  What
//! is added: after each site (a call that can lead to a system call) it looks at the flag
//! `leaving`.  If that is set, the callee came back because the program leaves the stack: the
//! function puts the site's number and the values that it still needs into a frame below the C
//! stack, and returns too.  The code for that stands at the function's end, in "pads".
//!
//! The second, the resume function, takes such a frame from the memory and jumps to the site.
//! Where the original would have called, it calls the next frame's resume function; then it goes on
//! as the original does.  It has the same sites and pads, so it can be saved again.
use super::tree::*;
use super::*;

/// Functions of our own, made when the first code asks for them.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Helper {
    Syscall,
    Poll,
    Call(usize),
    Resume,
    Place(usize),
    Answer,
    Again,
    Save(Vec<ValType>),
    Load(Vec<ValType>),
    Next(Vec<ValType>),
    Pack,
    Unpack,
}

/// One of the two modules in the making: the program itself, or the one with its resume functions.
pub struct Module {
    pub resume: bool,
    pub first_helper: u32,
    pub helpers: Vec<Helper>,
    pub callees: Vec<(wp::FuncType, Vec<u32>)>,
    numbers: HashMap<u32, (usize, usize)>,
}
impl Module {
    pub fn new(resume: bool, first_helper: u32) -> Self {
        Module {
            resume,
            first_helper,
            helpers: vec![],
            callees: vec![],
            numbers: HashMap::new(),
        }
    }
    pub fn helper(&mut self, h: Helper) -> u32 {
        let i = self
            .helpers
            .iter()
            .position(|x| *x == h)
            .unwrap_or_else(|| {
                self.helpers.push(h);
                self.helpers.len() - 1
            });
        self.first_helper + i as u32
    }
    /// Calls a function of the program from the resume functions' module.  A module can only call
    /// another's functions if the engine makes an object for each, and that for every new process:
    /// 7,000 instructions each in Chrome.  So the program calls them itself: it has a function for
    /// each type, Helper::Call, which gets the callee's number behind the arguments, and only these
    /// few stand in the table that both modules share.
    pub fn call(&mut self, w: &World, f: u32) -> [I<'static>; 3] {
        let t = if f == POLL {
            wp::FuncType::new([ValType::I32], [ValType::I32])
        } else {
            w.types[w.funcs[f as usize] as usize].clone()
        };
        let (caller, number) = *self.numbers.entry(f).or_insert_with(|| {
            let i = self
                .callees
                .iter()
                .position(|(of, all)| *of == t && all.len() < 1000)
                .unwrap_or_else(|| {
                    self.callees.push((t.clone(), vec![]));
                    self.callees.len() - 1
                });
            self.callees[i].1.push(f);
            (i, self.callees[i].1.len() - 1)
        });
        [
            I::I32Const(number as i32),
            I::I32Const(caller as i32),
            I::CallIndirect {
                type_index: w.ty(&[t.params(), &[ValType::I32]].concat(), t.results()),
                table_index: w.functions(),
            },
        ]
    }
}

/// Sites that need the same values share a pad.
pub struct Pad {
    values: Vec<u32>,
    sites: Vec<usize>,
    label: u32,
}

/// How many values of each type a frame has room for: a few more than needed, so that a few hundred
/// kinds of frames become a few dozen.
fn room(types: &[ValType]) -> Vec<ValType> {
    let (mut all, mut rest) = (vec![], types);
    while let Some(t) = rest.first() {
        let n = rest.iter().take_while(|x| *x == t).count();
        rest = &rest[n..];
        all.extend(std::iter::repeat_n(
            *t,
            n.next_multiple_of((n.next_power_of_two() / 4).max(1)),
        ));
    }
    all
}
/// The order of the values in a frame: by size, so that they lie aligned.  None: nothing that can
/// be put into memory.
fn rank(t: ValType) -> Option<u32> {
    match t {
        ValType::I32 => Some(0),
        ValType::F32 => Some(1),
        ValType::I64 => Some(2),
        ValType::F64 => Some(3),
        ValType::V128 => Some(4),
        t if exception(t) => Some(5),
        _ => None,
    }
}

/// The type that a local has here.  WebAssembly lets a local that is never null be read only where
/// it can see that it was set before; in a pad, or behind a jump into the middle of the code, it
/// can't.  So ours can all be null, and each time that one of those is read, we promise.
fn nullable(t: ValType) -> ValType {
    match t {
        ValType::Ref(r) => ValType::Ref(r.nullable()),
        t => t,
    }
}

/// What a label of a resume function waits for that was opened early: the place after a site's
/// call, before a loop or a try block, after a block, or between an `if`'s two arms.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum End {
    After,
    Before,
    Block,
    Else,
}

pub struct Rewriting<'a, 'w> {
    w: &'w World<'a>,
    f: &'w Function<'a>,
    first: u32,          // the program's number for the function's first site
    types: Vec<ValType>, // of all locals: the original ones, then ours; see nullable()
    pub pads: Vec<Pad>,
    pad_of: Vec<usize>,
    kept: HashMap<(usize, usize), u32>, // operands that lie below a site's: the local in which they are kept as well
    at: HashMap<(usize, ValType), u32>, // the local for an operand of this height and type
    // The copy that is being written:
    m: &'w mut Module,
    code: Vec<u8>,
    labels: Vec<u32>,
    names: u32,         // every label around the current place, by a name of its own
    original: Vec<u32>, // those that the original code knows, so that its branches find them
    ends: HashMap<(usize, End), u32>, // resume function: the labels that were opened early
    site: u32, // resume function: the local with the site that is still to be reached, counted from 1; 0 if none is
    asleep: bool, // resume function: this is code before the first site; it never runs, so it isn't written
    hints: Vec<(usize, bool)>, // branches whose way is known: where they stand in the code, and whether they are likely taken
}

impl<'a, 'w> Rewriting<'a, 'w> {
    pub fn new(
        w: &'w World<'a>,
        f: &'w Function<'a>,
        first: u32,
        m: &'w mut Module,
    ) -> Result<Self> {
        let types: Vec<ValType> = f
            .params
            .iter()
            .chain(&f.locals)
            .map(|t| nullable(*t))
            .collect();
        let locals = types.len() as u32;
        let mut r = Rewriting {
            w,
            f,
            first,
            types,
            pads: vec![],
            pad_of: vec![0; f.sites],
            kept: HashMap::new(),
            at: HashMap::new(),
            m,
            code: vec![],
            labels: vec![],
            names: 0,
            original: vec![],
            ends: HashMap::new(),
            site: 0,
            asleep: false,
            hints: vec![],
        };
        // What each site needs: the locals that are read later, and the operands that lie below
        // those of its call.
        let mut below = vec![vec![]; f.sites];
        r.below(&f.body, &mut vec![], &mut below);
        for (s, needed) in needed(f).iter().enumerate() {
            let mut values: Vec<u32> = (0..locals)
                .filter(|l| has(needed, *l))
                .chain(below[s].iter().copied())
                .collect();
            values.sort();
            values.dedup();
            for l in &values {
                let t = r.types[*l as usize];
                ensure!(rank(t).is_some(), "it needs a value of type {t} after a call that can lead to a system call; that can't be put into the memory");
            }
            values.sort_by_key(|l| rank(r.types[*l as usize]));
            r.pad_of[s] = r
                .pads
                .iter()
                .position(|p| p.values == values)
                .unwrap_or(r.pads.len());
            if r.pad_of[s] == r.pads.len() {
                r.pads.push(Pad {
                    values,
                    sites: vec![],
                    label: 0,
                })
            }
            let pad = r.pad_of[s];
            r.pads[pad].sites.push(s);
        }
        Ok(r)
    }
    fn local(&mut self, height: usize, ty: ValType) -> u32 {
        let types = &mut self.types;
        *self.at.entry((height, ty)).or_insert_with(|| {
            types.push(nullable(ty));
            types.len() as u32 - 1
        })
    }
    fn below(&mut self, nodes: &[Node], around: &mut Vec<u32>, out: &mut Vec<Vec<u32>>) {
        for n in nodes.iter().filter(|n| !n.sites.is_empty()) {
            let had = around.len();
            let base = n.height - n.under.len();
            for (i, o) in n.under.iter().enumerate() {
                let l = self.local(base + i, o.ty);
                self.kept.insert((o.by, o.nth), l);
                around.push(l);
            }
            match &n.what {
                What::Site(_) => out[n.sites.start] = around.clone(),
                What::Block { body, other, .. } => {
                    self.below(body, around, out);
                    if let Some(o) = other {
                        self.below(o, around, out)
                    }
                }
                What::Op(_) => {}
            }
            around.truncate(had);
        }
    }

    // Writing.
    fn put(&mut self, i: I) {
        i.encode(&mut self.code);
    }
    /// The next instruction is a branch that is likely taken, or not.
    fn hint(&mut self, taken: bool) {
        self.hints.push((self.code.len(), taken));
    }
    fn open(&mut self, i: I) -> u32 {
        self.put(i);
        self.names += 1;
        self.labels.push(self.names);
        self.names
    }
    fn close(&mut self) {
        self.put(I::End);
        self.labels.pop();
    }
    /// How many labels out a branch has to go.
    fn depth(&self, label: u32) -> u32 {
        (self.labels.len() - 1 - self.labels.iter().rposition(|l| *l == label).unwrap()) as u32
    }
    fn original(&self, depth: u32) -> u32 {
        self.depth(self.original[self.original.len() - 1 - depth as usize])
    }
    fn same_block(&self, b: wp::BlockType) -> we::BlockType {
        Same.block_type(b).unwrap()
    }
    /// Moves operands from the stack into the locals of their heights, and back.
    fn down(&mut self, height: usize, types: &[ValType]) {
        for (i, t) in types.iter().enumerate().rev() {
            let l = self.local(height + i, *t);
            self.put(I::LocalSet(l));
        }
    }
    fn up(&mut self, height: usize, types: &[ValType]) {
        for (i, t) in types.iter().enumerate() {
            let l = self.local(height + i, *t);
            self.put(I::LocalGet(l));
            self.never_null(*t);
        }
    }
    fn never_null(&mut self, t: ValType) {
        if nullable(t) != t {
            self.put(I::RefAsNonNull);
        }
    }
    /// Results that will lie below a later site's operands are kept in a local too.
    fn keep(&mut self, n: &Node) {
        if !(0..n.results.len()).any(|i| self.kept.contains_key(&(n.id, i))) {
            return;
        }
        if n.results.len() == 1 {
            let l = self.kept[&(n.id, 0)];
            self.put(I::LocalTee(l));
            self.never_null(n.results[0]);
        } else {
            self.down(n.height, &n.results);
            self.up(n.height, &n.results);
        }
    }

    /// An instruction of the original.  Its branches count other labels here; in the resume
    /// functions' module its functions are called in another way and its globals have other
    /// numbers.
    fn op(&mut self, op: &Op<'a>) -> Result<()> {
        let there = self.m.resume;
        let i = match op {
            Op::Br { relative_depth: d } => I::Br(self.original(*d)),
            Op::BrIf { relative_depth: d } => I::BrIf(self.original(*d)),
            Op::BrTable { targets } => {
                let t: Vec<u32> = targets
                    .targets()
                    .map(|d| self.original(d.unwrap()))
                    .collect();
                I::BrTable(t.into(), self.original(targets.default()))
            }
            Op::BrOnNull { .. }
            | Op::BrOnNonNull { .. }
            | Op::BrOnCast { .. }
            | Op::BrOnCastFail { .. }
            | Op::RefFunc { .. } => bail!("{op:?} is not supported"),
            Op::TableInit { .. } | Op::ElemDrop { .. } => bail!("{op:?} is not supported"),
            Op::Call { function_index: f } if there => self.there(*f),
            Op::ReturnCall { function_index: f } if there => {
                let I::CallIndirect {
                    type_index,
                    table_index,
                } = self.there(*f)
                else {
                    unreachable!()
                };
                I::ReturnCallIndirect {
                    type_index,
                    table_index,
                }
            }
            Op::Call { function_index: f } if *f == self.w.syscall => {
                I::Call(self.m.helper(Helper::Syscall))
            }
            op if self.w.is_poll(op) => {
                if there {
                    self.there(POLL)
                } else {
                    I::Call(self.m.helper(Helper::Poll))
                }
            }
            Op::GlobalGet { global_index: g } if there => I::GlobalGet(self.w.global_there(*g)),
            Op::GlobalSet { global_index: g } if there => I::GlobalSet(self.w.global_there(*g)),
            op => Same.instruction(op.clone()).map_err(|e| anyhow!("{e:?}"))?,
        };
        self.put(i);
        if let Op::LocalGet { local_index: l } | Op::LocalTee { local_index: l } = op {
            let l = *l as usize;
            let p = &self.f.params;
            let t = if l < p.len() {
                p[l]
            } else {
                self.f.locals[l - p.len()]
            };
            self.never_null(t);
        }
        Ok(())
    }
    /// Begins the call of a function of the program from the other module, and gives its last
    /// instruction.
    fn there(&mut self, f: u32) -> I<'static> {
        let [number, caller, call] = self.m.call(self.w, f);
        self.put(number);
        self.put(caller);
        call
    }
    /// After a site's call: did it come back because the program leaves the stack?
    fn check(&mut self, site: usize) {
        let pad = &self.pads[self.pad_of[site]];
        let (label, shared) = (pad.label, pad.sites.len() > 1);
        if shared {
            self.put(I::I32Const((self.first as usize + site) as i32));
        }
        self.put(I::GlobalGet(self.w.leaving(self.m.resume)));
        self.put(I::BrIf(self.depth(label)));
        if shared {
            self.put(I::Drop);
        }
    }
    fn nodes(&mut self, nodes: &[Node<'a>]) -> Result<()> {
        for n in nodes {
            self.node(n)?;
            self.keep(n);
        }
        Ok(())
    }
    fn node(&mut self, n: &Node<'a>) -> Result<()> {
        match &n.what {
            What::Op(op) => {
                if let Some(h) = n.hint {
                    self.hint(h);
                }
                self.op(op)
            }
            What::Site(op) => {
                self.op(op)?;
                self.check(n.sites.start);
                Ok(())
            }
            What::Block {
                kind,
                bt,
                catches,
                body,
                other,
            } => {
                let bt = self.same_block(*bt);
                let i = match kind {
                    Kind::Block => I::Block(bt),
                    Kind::Loop => I::Loop(bt),
                    Kind::If => I::If(bt),
                    Kind::Try => I::TryTable(bt, self.catches(catches).into()),
                };
                if let Some(h) = n.hint {
                    self.hint(h);
                }
                let label = self.open(i);
                self.original.push(label);
                self.nodes(body)?;
                if let Some(o) = other {
                    self.put(I::Else);
                    self.nodes(o)?;
                }
                self.original.pop();
                self.close();
                Ok(())
            }
        }
    }
    fn catches(&self, catches: &[wp::Catch]) -> Vec<we::Catch> {
        catches
            .iter()
            .map(|c| {
                let label = self.original(target(c));
                match c {
                    wp::Catch::One { tag, .. } => we::Catch::One { tag: *tag, label },
                    wp::Catch::OneRef { tag, .. } => we::Catch::OneRef { tag: *tag, label },
                    wp::Catch::All { .. } => we::Catch::All { label },
                    wp::Catch::AllRef { .. } => we::Catch::AllRef { label },
                }
            })
            .collect()
    }
    /// The pads' labels are the outermost ones.  To a shared pad a branch brings the site's number.
    fn open_pads(&mut self) {
        for i in (0..self.pads.len()).rev() {
            let bt = self.w.block(if self.pads[i].sites.len() > 1 {
                &[ValType::I32]
            } else {
                &[]
            });
            self.pads[i].label = self.open(I::Block(bt));
        }
    }
    fn close_pads(&mut self) {
        for i in 0..self.pads.len() {
            self.close();
            let Pad { values, sites, .. } = &self.pads[i];
            let (values, one) = (
                values.clone(),
                if sites.len() == 1 {
                    Some(self.first as usize + sites[0])
                } else {
                    None
                },
            );
            if let Some(site) = one {
                self.put(I::I32Const(site as i32));
            }
            let types: Vec<ValType> = values.iter().map(|l| self.types[*l as usize]).collect();
            let room = room(&types);
            let mut values = values.iter().peekable();
            for t in &room {
                match values.next_if(|l| self.types[**l as usize] == *t) {
                    Some(l) => self.put(I::LocalGet(*l)),
                    None => self.put(zero(*t)),
                }
            }
            let save = self.m.helper(Helper::Save(room));
            self.put(I::Call(save));
            for t in &self.f.results {
                self.put(zero(*t));
            }
            self.put(I::Return);
        }
    }
    fn finish(mut self, params: usize) -> write::Code {
        self.put(I::End);
        let mut runs: Vec<(u32, we::ValType)> = vec![];
        for t in &self.types[params..] {
            let t = value(*t);
            match runs.last_mut() {
                Some(r) if r.1 == t => r.0 += 1,
                _ => runs.push((1, t)),
            }
        }
        let mut f = we::Function::new(runs);
        let before = f.byte_len();
        f.raw(self.code);
        let hints = self
            .hints
            .iter()
            .map(|(at, taken)| we::BranchHint {
                branch_func_offset: (before + at) as u32,
                branch_hint_value: *taken as u32,
            })
            .collect();
        (f, hints)
    }

    /// The function that takes the original's place.
    pub fn program(mut self) -> Result<write::Code> {
        let f = self.f;
        self.open_pads();
        let bt = self.w.block(&f.results);
        let body = self.open(I::Block(bt));
        self.original = vec![body];
        self.nodes(&f.body)?;
        self.close();
        self.put(I::Return);
        self.close_pads();
        Ok(self.finish(f.params.len()))
    }

    /// The function that goes on at one of its sites.  All the original's parameters are locals
    /// here; it has none.
    pub fn resume(mut self) -> Result<write::Code> {
        let f = self.f;
        self.site = self.types.len() as u32;
        self.types.push(ValType::I32);
        self.open_pads();
        let bt = self.w.block(&f.results);
        let body = self.open(I::Block(bt));
        self.original = vec![body];
        // The frame says which site, and has the values that it needs.
        for i in [I::GlobalGet(self.w.frame(true)), I::I32Load(at(0))] {
            self.put(i);
        }
        for i in [
            I::GlobalGet(self.w.base(true)),
            I::I32Const(SPAN as i32),
            I::I32Mul,
            I::I32Sub,
        ] {
            self.put(i);
        }
        for i in [
            I::I32Const(self.first as i32 - 1),
            I::I32Sub,
            I::LocalSet(self.site),
        ] {
            self.put(i);
        }
        let n = self.pads.len();
        let ready = self.open(I::Block(we::BlockType::Empty));
        let mut labels = vec![0; n];
        for i in (0..n).rev() {
            labels[i] = self.open(I::Block(we::BlockType::Empty));
        }
        if n > 1 {
            let to: Vec<u32> = self.pad_of.iter().map(|p| self.depth(labels[*p])).collect();
            self.jump(1, to, None);
        }
        for i in 0..n {
            self.close();
            let mut values = self.pads[i].values.clone();
            let types: Vec<ValType> = values.iter().map(|l| self.types[*l as usize]).collect();
            let room = room(&types);
            let load = self.m.helper(Helper::Load(room.clone()));
            self.put(I::Call(load));
            for (k, t) in room.iter().enumerate().rev() {
                // of each type first what is only room
                let used = k - room.iter().position(|x| x == t).unwrap()
                    < types.iter().filter(|x| *x == t).count();
                if used {
                    self.put(I::LocalSet(values.pop().unwrap()))
                } else {
                    self.put(I::Drop)
                }
            }
            if i + 1 < n {
                let d = self.depth(ready);
                self.put(I::Br(d));
            }
        }
        self.close();
        self.region(&f.body, true)?;
        self.close();
        self.put(I::Return);
        self.close_pads();
        Ok(self.finish(0))
    }
    /// Jumps by the site that is to be reached: `first` goes to to[0], the next to to[1]; what is
    /// none of them, as 0 is, to `other`.
    fn jump(&mut self, first: usize, to: Vec<u32>, other: Option<u32>) {
        let other = other.unwrap_or(to[0]);
        for i in [
            I::LocalGet(self.site),
            I::I32Const(first as i32),
            I::I32Sub,
            I::BrTable(to.into(), other),
        ] {
            self.put(i);
        }
    }
    /// The labels that a region has to open at its start, in the order in which they end.  A region
    /// is what one jump can cross: the function, or the body of a loop or a try block.  Blocks and
    /// ifs don't stop it if their labels are open already.
    fn ends(
        &self,
        nodes: &[Node<'a>],
        out: &mut Vec<(usize, End, Vec<ValType>)>,
        direct: &mut Vec<(usize, usize, Vec<ValType>)>,
        inner: &mut Vec<(usize, Range<usize>)>,
    ) {
        for n in nodes.iter().filter(|n| !n.sites.is_empty()) {
            match &n.what {
                What::Site(_) => {
                    out.push((n.id, End::After, n.results.clone()));
                    direct.push((n.id, n.sites.start, n.results.clone()));
                }
                What::Block {
                    kind: Kind::Loop | Kind::Try,
                    ..
                } => {
                    out.push((n.id, End::Before, vec![]));
                    inner.push((n.id, n.sites.clone()));
                }
                What::Block { body, other, .. } => {
                    self.ends(body, out, direct, inner);
                    if let Some(o) = other {
                        out.push((n.id, End::Else, vec![]));
                        self.ends(o, out, direct, inner);
                    }
                    out.push((n.id, End::Block, n.results.clone()));
                }
                What::Op(_) => {}
            }
        }
    }
    /// A region of a resume function: first the jump to where the site is, if one is still to be
    /// reached; then the original's code.
    ///
    /// All labels are opened before the jump, so that one jump is enough however deep the blocks
    /// lie in each other.  In a `switch` they lie as deep as it has cases, and an interpreter's
    /// loop comes by here at each instruction: a jump per block made such a loop 50 times slower.
    fn region(&mut self, nodes: &[Node<'a>], function: bool) -> Result<()> {
        let (mut ends, mut direct, mut inner) = (vec![], vec![], vec![]);
        self.ends(nodes, &mut ends, &mut direct, &mut inner);
        for (n, end, gives) in ends.iter().rev() {
            let bt = self.w.block(gives);
            let l = self.open(I::Block(bt));
            self.ends.insert((*n, *end), l);
        }
        let start = if function {
            None
        } else {
            Some(self.open(I::Block(we::BlockType::Empty)))
        }; // a function's own start is never what is wanted
        let mut calls = vec![0; direct.len()];
        for i in (0..direct.len()).rev() {
            calls[i] = self.open(I::Block(we::BlockType::Empty));
        }
        let sites = direct
            .iter()
            .map(|d| d.1)
            .chain(inner.iter().map(|i| i.1.start))
            .min()
            .unwrap()
            ..direct
                .iter()
                .map(|d| d.1 + 1)
                .chain(inner.iter().map(|i| i.1.end))
                .max()
                .unwrap();
        let mut to = vec![0; sites.len()];
        for ((_, s, _), label) in direct.iter().zip(calls) {
            to[s - sites.start] = self.depth(label);
        }
        for (n, r) in &inner {
            let d = self.depth(self.ends[&(*n, End::Before)]);
            for s in r.clone() {
                to[s - sites.start] = d;
            }
        }
        let other = start.map(|l| self.depth(l));
        self.jump(sites.start + 1, to, other);
        for (n, _, gives) in &direct {
            // the site is reached: instead of its call, the next frame
            self.close();
            let next = self.m.helper(Helper::Next(gives.clone()));
            let after = self.depth(self.ends[&(*n, End::After)]);
            for i in [
                I::I32Const(0),
                I::LocalSet(self.site),
                I::Call(next),
                I::Br(after),
            ] {
                self.put(i);
            }
        }
        if start.is_some() {
            self.close();
        }
        self.asleep = function;
        self.resumed(nodes)
    }
    /// The labels of a region want an empty operand stack.  What lies below a node with a site in
    /// it is in locals too: it is dropped before, and put back after.
    fn clear(&mut self, n: &Node) {
        if !n.under.is_empty() {
            self.down(n.height, &n.params);
            for _ in &n.under {
                self.put(I::Drop);
            }
            self.up(n.height, &n.params);
        }
    }
    fn put_back(&mut self, n: &Node) {
        if n.under.is_empty() {
            return;
        }
        let under: Vec<ValType> = n.under.iter().map(|o| o.ty).collect();
        self.down(n.height, &n.results);
        self.up(n.height - under.len(), &under);
        self.up(n.height, &n.results);
    }
    /// Ends a label that was opened early.  If somebody jumps to it, the code is awake from here
    /// on.
    fn end(&mut self, n: &Node, end: End, reached: bool) {
        assert_eq!(self.labels.last().copied(), self.ends.remove(&(n.id, end)));
        self.close();
        if reached {
            self.asleep = false
        } else if self.asleep {
            self.put(I::Unreachable)
        }
    }
    fn resumed(&mut self, nodes: &[Node<'a>]) -> Result<()> {
        for n in nodes {
            if n.sites.is_empty() {
                if !self.asleep {
                    self.node(n)?;
                    self.keep(n);
                }
                continue;
            }
            if !self.asleep {
                self.clear(n);
            }
            match &n.what {
                What::Site(op) => {
                    if !self.asleep {
                        self.op(op)?;
                    }
                    self.end(n, End::After, true);
                    self.check(n.sites.start);
                }
                What::Block {
                    kind: kind @ (Kind::Loop | Kind::Try),
                    bt,
                    catches,
                    body,
                    ..
                } => {
                    self.end(n, End::Before, true);
                    let bt = self.same_block(*bt);
                    let i = if *kind == Kind::Loop {
                        I::Loop(bt)
                    } else {
                        I::TryTable(bt, self.catches(catches).into())
                    };
                    let label = self.open(i);
                    self.original.push(label);
                    self.region(body, false)?;
                    self.original.pop();
                    self.close();
                }
                What::Block {
                    kind, body, other, ..
                } => {
                    let end = self.ends[&(n.id, End::Block)];
                    let from_sleep = self.asleep;
                    let (given, condition) = n
                        .params
                        .split_at(n.params.len() - (*kind == Kind::If) as usize); // a block's own parameters wait in locals until its code begins
                    if !given.is_empty() && !from_sleep {
                        self.down(n.height, &n.params);
                        self.up(n.height + given.len(), condition);
                    }
                    if *kind == Kind::If && !from_sleep {
                        let l = self.ends.get(&(n.id, End::Else)).copied().unwrap_or(end);
                        self.put(I::I32Eqz);
                        if let Some(h) = n.hint {
                            self.hint(!h);
                        }
                        let d = self.depth(l);
                        self.put(I::BrIf(d));
                    }
                    self.original.push(end);
                    if !from_sleep {
                        self.up(n.height, given);
                    }
                    self.resumed(body)?;
                    if let Some(o) = other {
                        if !self.asleep {
                            let d = self.depth(end);
                            self.put(I::Br(d));
                        }
                        self.asleep = from_sleep;
                        self.end(n, End::Else, !from_sleep);
                        if !from_sleep {
                            self.up(n.height, given);
                        }
                        self.resumed(o)?;
                    }
                    self.original.pop();
                    self.end(n, End::Block, true);
                }
                What::Op(_) => unreachable!(),
            }
            self.put_back(n);
            self.keep(n);
        }
        Ok(())
    }
}
