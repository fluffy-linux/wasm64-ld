//! Makes a file able to leave the engine's stack in the middle of a system call, and to go on
//! later: in the same instances, or in others on a copy of the memory.  fork needs that, and so
//! does storing a running machine: the engine hides the stack, so the program itself has to put it
//! into its memory.
//!
//! The kernel answers a system call with SAVE.  Then every function on the stack puts what it still
//! needs into a frame below the C stack and returns to its caller, up to the function that the
//! kernel called.  The kernel sees that the global `leaving` is set, sets it back to 0, and finds
//! the frames at the address in the global `frame`.  To go on, it calls __resume (that address),
//! which builds the stack again from the frames and makes the system call restart_syscall in the
//! place of the one that was answered with SAVE.  __resume is in a second module: nothing of it is
//! compiled until a program goes on for the first time.
//!
//! A program that computes for long makes no system calls.  But it has polls in its loops: calls
//! through a table of their own, "kw_prog:refuel", which the kernel fills (tick.rs).  A poll can be
//! answered with SAVE too, there the smallest i32; the program goes on with the same poll once
//! more.
//!
//! A program consists of several files, whose frames lie in one stack, and one file's resume
//! function calls another's.  Therefore they have in common, as imports that the kernel makes for
//! each process, the globals __leaving and __frame, and the table __resume_table that leads to all
//! files' resume functions, where each file has its own places from its __resume_base on, as many
//! as it says in "resume.places".  Of the other files nothing is known here: so each call through
//! the table may lead to a system call.
//!
//! Making an instance changes nothing in the memory.
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use wasm_encoder::reencode::Reencode;
use wasm_encoder::{self as we, Encode, Instruction as I};
use wasmparser::{self as wp, Operator as Op, ValType};

mod emit;
mod tick;
mod tree;
mod verify;
mod write;
use emit::{Helper, Module, Rewriting};

/// A finished module: with looks at the clock, able to leave the stack; and the second module.
pub fn prepare(bytes: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    park(&tick::looks(&complete(bytes)?)?)
}

/// The module with the imports that all we add needs, though its code may do without: the memory
/// and the C stack pointer, for our frames lie there; and both tags of exceptions: a handler that
/// only cleans up (a C++ destructor's) holds whatever another file has thrown, and has to store it
/// (Helper::Pack).  They come last, and nothing of these kinds is the module's own: so no number
/// changes.
fn complete(bytes: &[u8]) -> Result<Vec<u8>> {
    let p = read(bytes)?;
    let there = |name: &str| p.imports.iter().any(|i| i.name == name);
    let mut types = we::TypeSection::new();
    let mut imports = we::ImportSection::new();
    for t in &p.types {
        types.ty().function(
            t.params().iter().map(|t| value(*t)),
            t.results().iter().map(|t| value(*t)),
        );
    }
    types.ty().function([we::ValType::I64], []);
    let payload = p.types.len() as u32;
    for i in &p.imports {
        imports.import(i.module, i.name, Same.entity_type(i.ty)?);
    }
    if !there("memory") {
        imports.import(
            "env",
            "memory",
            we::MemoryType {
                minimum: 0,
                maximum: Some(65536),
                memory64: false,
                shared: true,
                page_size_log2: None,
            },
        );
    }
    if !there("__stack_pointer") {
        imports.import(
            "env",
            "__stack_pointer",
            we::GlobalType {
                val_type: we::ValType::I64,
                mutable: true,
                shared: false,
            },
        );
    }
    for tag in ["__cpp_exception", "__c_longjmp"] {
        if !there(tag) {
            imports.import(
                "env",
                tag,
                we::TagType {
                    kind: we::TagKind::Exception,
                    func_type_idx: payload,
                },
            );
        }
    }
    let mut out = bytes[..8].to_vec();
    we::Section::append_to(&types, &mut out);
    we::Section::append_to(&imports, &mut out);
    let mut end = 8;
    for part in wp::Parser::new(0).parse_all(bytes) {
        if let Some((id, range)) = part?.as_section() {
            if !matches!(id, 1 | 2) {
                out.extend(&bytes[end..range.end])
            }
            end = range.end
        }
    }
    Ok(out)
}
/// Says something about the work, if somebody wants to know.
fn say(what: String) {
    if std::env::var_os("LD_KEEP").is_some() {
        eprintln!("{what}")
    }
}

/// The program's file, section by section.
#[derive(Default)]
pub struct Input<'a> {
    pub types: Vec<wp::FuncType>,
    pub imports: Vec<wp::Import<'a>>,
    pub imported: u32, // imported: how many of them are functions
    pub funcs: Vec<u32>,
    pub all_tables: Vec<wp::TableType>,
    pub all_tags: Vec<wp::TagType>,
    pub all_globals: Vec<wp::GlobalType>, // the types of all there are, the imported ones' first
    pub tables: Vec<wp::Table<'a>>,
    pub exports: Vec<wp::Export<'a>>, // its own: for its polls
    pub elements: Vec<wp::Element<'a>>,
    pub bodies: Vec<wp::FunctionBody<'a>>,
    pub names: HashMap<u32, &'a str>,
    pub hints: BTreeMap<usize, bool>, // branches that the module says are likely taken, or not: by their place in the file
}
fn read(bytes: &[u8]) -> Result<Input<'_>> {
    let mut p = Input::default();
    let mut hints = vec![];
    for part in wp::Parser::new(0).parse_all(bytes) {
        match part? {
            wp::Payload::TypeSection(r) => {
                for t in r.into_iter_err_on_gc_types() {
                    p.types.push(t?)
                }
            }
            wp::Payload::ImportSection(r) => {
                for i in r.into_imports() {
                    let i = i?;
                    match i.ty {
                        wp::TypeRef::Func(t) => {
                            p.funcs.push(t);
                            p.imported += 1
                        }
                        wp::TypeRef::Table(t) => p.all_tables.push(t),
                        wp::TypeRef::Tag(t) => p.all_tags.push(t),
                        wp::TypeRef::Global(t) => p.all_globals.push(t),
                        _ => {}
                    }
                    p.imports.push(i)
                }
            }
            wp::Payload::FunctionSection(r) => {
                for t in r {
                    p.funcs.push(t?)
                }
            }
            wp::Payload::TableSection(r) => {
                for t in r {
                    let t = t?;
                    p.all_tables.push(t.ty);
                    p.tables.push(t)
                }
            }
            // An instance can be made whenever the kernel likes: nothing may come of that but
            // functions in the table.  And globals of a file's own nobody would save.
            wp::Payload::MemorySection(_)
            | wp::Payload::TagSection(_)
            | wp::Payload::GlobalSection(_)
            | wp::Payload::StartSection { .. }
            | wp::Payload::DataSection(_) => {
                bail!("it has a memory, a tag, a global, a start function or data of its own")
            }
            wp::Payload::ExportSection(r) => {
                for e in r {
                    p.exports.push(e?)
                }
            }
            wp::Payload::ElementSection(r) => {
                for e in r {
                    p.elements.push(e?)
                }
            }
            wp::Payload::CodeSectionEntry(b) => p.bodies.push(b),
            wp::Payload::CustomSection(c) => match (c.as_known(), c.name()) {
                (wp::KnownCustom::Name(n), _) => {
                    for s in n {
                        if let Ok(wp::Name::Function(m)) = s {
                            for n in m {
                                let n = n?;
                                p.names.insert(n.index, n.name);
                            }
                        }
                    }
                }
                (wp::KnownCustom::BranchHints(b), _) => {
                    for f in b {
                        let f = f?;
                        for h in f.hints {
                            hints.push((f.func, h?))
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    for (f, h) in hints {
        if let Some(b) = f
            .checked_sub(p.imported)
            .and_then(|f| p.bodies.get(f as usize))
        {
            p.hints
                .insert(b.range().start + h.func_offset as usize, h.taken);
        }
    }
    Ok(p)
}
impl<'a> Input<'a> {
    /// The table through which the program calls its poll.
    fn polls(&self) -> Option<u32> {
        self.exports
            .iter()
            .find(|e| e.name == POLLS)
            .map(|e| e.index)
    }
    /// The functions that a call through the table can reach.
    fn taken(&self) -> Result<BTreeSet<u32>> {
        let mut taken = BTreeSet::new();
        for e in &self.elements {
            match e.items.clone() {
                wp::ElementItems::Functions(r) => {
                    for f in r {
                        taken.insert(f?);
                    }
                }
                wp::ElementItems::Expressions(_, r) => {
                    for x in r {
                        for o in x?.get_operators_reader() {
                            if let Op::RefFunc { function_index } = o? {
                                taken.insert(function_index);
                            }
                        }
                    }
                }
            }
        }
        Ok(taken)
    }
    fn name(&self, f: u32) -> String {
        format!("function {f} {}", self.names.get(&f).unwrap_or(&""))
    }
    /// Calls `each` with every function of the file and a validator for it.
    fn functions(
        &self,
        bytes: &'a [u8],
        mut each: impl FnMut(
            u32,
            &mut wp::FuncValidator<wp::ValidatorResources>,
            &wp::FunctionBody<'a>,
        ) -> Result<()>,
    ) -> Result<()> {
        let mut v = wp::Validator::new_with_features(wp::WasmFeatures::all());
        let mut space = Default::default();
        let mut f = self.imported;
        for part in wp::Parser::new(0).parse_all(bytes) {
            let wp::ValidPayload::Func(function, body) = v.payload(&part?)? else {
                continue;
            };
            let mut function = function.into_validator(space);
            each(f, &mut function, &body).with_context(|| self.name(f))?;
            space = function.into_allocations();
            f += 1;
        }
        Ok(())
    }
}

/// What there is to know about the program while its functions are rewritten.
pub struct World<'a> {
    pub input: Input<'a>,
    pub types: Vec<wp::FuncType>,
    pub funcs: Vec<u32>,
    more: RefCell<Vec<wp::FuncType>>, // types that we need and the program has not
    pub syscall: u32,
    pub sp: u32,
    pub polls: u32, // the import linux.syscall (u32::MAX: this file has none), the global __stack_pointer, the table through which the file polls
    memory: Option<u32>, // the global __memory_base
    pub may: HashSet<u32>, // the functions that can be on the stack at a SAVE
}
impl World<'_> {
    /// Can this call lead to a system call or a poll that is answered with SAVE?
    pub fn is_site(&self, op: &Op) -> bool {
        match op {
            Op::Call { function_index: f } => *f == self.syscall || self.may.contains(f),
            Op::CallIndirect { .. } => true,
            _ => false,
        }
    }
    pub fn is_poll(&self, op: &Op) -> bool {
        matches!(op, Op::CallIndirect { table_index: t, .. } if *t == self.polls)
    }
    pub fn ty(&self, takes: &[ValType], gives: &[ValType]) -> u32 {
        let same = |t: &wp::FuncType| t.params() == takes && t.results() == gives;
        if let Some(i) = self.types.iter().position(same) {
            return i as u32;
        }
        let mut more = self.more.borrow_mut();
        let i = more.iter().position(same).unwrap_or_else(|| {
            more.push(wp::FuncType::new(takes.to_vec(), gives.to_vec()));
            more.len() - 1
        });
        (self.types.len() + i) as u32
    }
    /// A block that gives these.
    pub fn block(&self, gives: &[ValType]) -> we::BlockType {
        match gives {
            [] => we::BlockType::Empty,
            [t] => we::BlockType::Result(value(*t)),
            _ => we::BlockType::FunctionType(self.ty(&[], gives)),
        }
    }
    /// The table with what calls the program's functions for the resume functions (Module::call);
    /// behind the program's own table, if it has one.
    pub fn functions(&self) -> u32 {
        self.input.all_tables.len() as u32
    }
    /// Our globals: behind the program's here, before them in the resume functions' module.  The
    /// first: the address of the lowest frame so far while the program leaves the stack; of the
    /// next one while it is built again.
    pub fn frame(&self, there: bool) -> u32 {
        if there {
            0
        } else {
            self.input.all_globals.len() as u32
        }
    }
    pub fn leaving(&self, there: bool) -> u32 {
        self.frame(there) + 1
    }
    /// Where a file's own entries begin in the table of the resume functions' modules.  Its sites'
    /// numbers begin at SPAN times that.
    pub fn base(&self, there: bool) -> u32 {
        self.frame(there) + 2
    }
    pub fn global_there(&self, g: u32) -> u32 {
        3 + g
    }
    /// What a frame has to keep of the globals.  (Not where the file's data are: that is for the
    /// kernel to say when it goes on with a process.)
    pub fn mutable(&self) -> Vec<(u32, ValType)> {
        self.input
            .all_globals
            .iter()
            .enumerate()
            .filter(|(i, g)| g.mutable && Some(*i as u32) != self.memory)
            .map(|(i, g)| (i as u32, g.content_type))
            .collect()
    }
}

/// The table through which a program polls.
const POLLS: &str = "kw_prog:refuel";
/// The poll, where a function's number is asked for.
pub const POLL: u32 = u32::MAX - 1;

/// So many numbers for sites belong to one entry in the table of the resume functions' modules, and
/// so many of these to one function: see write::Out::numbers.
pub const SPAN: u32 = 65536;
pub const SITES: u32 = 64;
/// The number of a function that isn't there.
pub const NOBODY: u32 = u32::MAX;

/// Everything keeps its number.
pub struct Same;
impl Reencode for Same {
    type Error = std::convert::Infallible;
}
pub fn value(t: ValType) -> we::ValType {
    Same.val_type(t).unwrap()
}
pub fn exception(t: ValType) -> bool {
    matches!(t, ValType::Ref(r) if r == wp::RefType::EXN || r == wp::RefType::EXNREF)
}
pub const EXN: we::HeapType = we::HeapType::Abstract {
    shared: false,
    ty: we::AbstractHeapType::Exn,
};
pub fn zero(t: ValType) -> I<'static> {
    match t {
        ValType::I32 => I::I32Const(0),
        ValType::I64 => I::I64Const(0),
        ValType::F32 => I::F32Const(0f32.into()),
        ValType::F64 => I::F64Const(0f64.into()),
        ValType::V128 => I::V128Const(0),
        t if exception(t) => I::RefNull(EXN),
        ValType::Ref(r) => I::RefNull(Same.heap_type(r.heap_type()).unwrap()),
    }
}
pub fn at(offset: u32) -> we::MemArg {
    we::MemArg {
        offset: offset as u64,
        align: 2,
        memory_index: 0,
    }
}

fn park(bytes: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let p = read(bytes)?;
    let import = |like: fn(&wp::TypeRef) -> bool, name: &str| {
        p.imports
            .iter()
            .filter(|i| like(&i.ty))
            .position(|i| i.name == name)
            .map(|i| i as u32)
    };
    let polls = p.polls().context("it has no polls")?;
    let (syscall, sp) = (
        import(|t| matches!(t, wp::TypeRef::Func(_)), "syscall").unwrap_or(u32::MAX),
        import(|t| matches!(t, wp::TypeRef::Global(_)), "__stack_pointer").unwrap(),
    );
    let memory = import(|t| matches!(t, wp::TypeRef::Global(_)), "__memory_base");

    // Which functions can be on the stack when a system call is answered with SAVE?  Those that
    // make one, that poll, or call through the table; and all their callers.
    let mut callers: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut found: Vec<u32> = vec![];
    for (i, b) in p.bodies.iter().enumerate() {
        let f = p.imported + i as u32;
        let mut leads = false;
        for op in b.get_operators_reader()? {
            match op? {
                Op::Call { function_index: g } | Op::ReturnCall { function_index: g } => {
                    if g == syscall {
                        leads = true
                    } else {
                        callers.entry(g).or_default().push(f)
                    }
                }
                Op::CallIndirect { .. } | Op::ReturnCallIndirect { .. } => leads = true,
                op @ (Op::CallRef { .. } | Op::ReturnCallRef { .. }) => {
                    bail!("{op:?} is not supported")
                }
                // When a process ends, the next one that begins with the same files gets its
                // instances, with the function table, if the files are the system's own.  So such
                // a file has to leave the table as it was.  And memory comes from the kernel, by
                // mmap: what a program takes itself, the kernel doesn't know, nor clear for the
                // next one.
                op @ (Op::TableSet { .. }
                | Op::TableGrow { .. }
                | Op::TableFill { .. }
                | Op::TableCopy { .. }
                | Op::TableInit { .. }
                | Op::MemoryGrow { .. }) => {
                    bail!("{op:?}: only the kernel may change the table or the memory's size")
                }
                _ => {}
            }
        }
        if leads {
            found.push(f)
        }
    }
    let mut may: HashSet<u32> = found.iter().copied().collect();
    while let Some(f) = found.pop() {
        for g in callers.get(&f).into_iter().flatten() {
            if may.insert(*g) {
                found.push(*g)
            }
        }
    }
    let w = World {
        types: p.types.clone(),
        funcs: p.funcs.clone(),
        input: p,
        more: RefCell::default(),
        syscall,
        sp,
        polls,
        memory,
        may,
    };

    // Rewrite them.  A frame begins with its site's number: see write::Out::numbers.
    let mut order: Vec<u32> = w.may.iter().copied().collect();
    order.sort();
    let mut out = write::Out {
        program: Module::new(false, w.funcs.len() as u32),
        resume: Module::new(true, order.len() as u32),
        changed: HashMap::new(),
        resumes: vec![],
        places: vec![
            (vec![ValType::I64], vec![NOBODY]),
            (vec![ValType::I32], vec![NOBODY]),
        ],
        sites: 0,
        order,
    };
    w.input.functions(bytes, |f, v, body| {
        if !w.may.contains(&f) {
            return Ok(());
        }
        let tree = tree::read(v, body, &w, f)?;
        if tree.sites == 0 {
            out.resumes
                .push((write::function(vec![], &[I::Unreachable]), vec![]));
            return Ok(());
        } // its frame is never needed: see tree::number
        let first = out.numbers(&tree.results, tree.sites)?;
        let a = Rewriting::new(&w, &tree, first, &mut out.program)?;
        let pads = a.pads.len();
        let a = a.program()?;
        let ours = (
            if w.syscall == u32::MAX {
                u32::MAX
            } else {
                out.program.helper(Helper::Syscall)
            },
            out.program.helper(Helper::Poll),
        );
        verify::function(&w, f, body, &a.0.clone().into_raw_body(), pads, ours)
            .context("the changed function is wrong")?;
        let b = Rewriting::new(&w, &tree, first, &mut out.resume)?.resume()?;
        out.changed.insert(f, a);
        out.resumes.push(b);
        Ok(())
    })?;
    let done = out.modules(&w)?;
    check(&done.0).context("the rewritten program is wrong")?;
    Ok(done)
}
fn check(bytes: &[u8]) -> Result<()> {
    wp::Validator::new_with_features(wp::WasmFeatures::all()).validate_all(bytes)?;
    Ok(())
}

/// What wasm-opt doesn't leave today, but could: blocks with parameters, hints, tables, exports and
/// lists of its own.  That a program does the same after all this, tests/all says.
#[cfg(test)]
mod tests {
    use super::*;
    use wasm_encoder::{BlockType, ValType::*};
    /// A module with the imports that every one has, a system call (function 0, of type 0) and
    /// FUNCTIONS, by type 1: i64 -> i64.  More sections come from `more`, asked before each of
    /// ours.
    fn module(functions: &[&[I]], more: impl Fn(u8, &mut we::Module)) -> Vec<u8> {
        let mut m = we::Module::new();
        let mut t = we::TypeSection::new();
        t.ty().function([I64; 7], [I64]);
        t.ty().function([I64], [I64]);
        t.ty().function([I64, I64], [I64]);
        t.ty().function([], [I64, I64]);
        m.section(&t);
        let mut i = we::ImportSection::new();
        i.import("linux", "syscall", we::EntityType::Function(0));
        i.import(
            "env",
            "__indirect_function_table",
            we::TableType {
                element_type: we::RefType::FUNCREF,
                table64: false,
                minimum: 0,
                maximum: None,
                shared: false,
            },
        );
        m.section(&i);
        let mut f = we::FunctionSection::new();
        for _ in functions {
            f.function(1);
        }
        m.section(&f);
        for s in [4, 5, 6, 7, 8, 9, 12] {
            more(s, &mut m)
        }
        let mut c = we::CodeSection::new();
        for f in functions {
            c.function(&write::function(vec![(1, I64)], f));
        }
        m.section(&c);
        more(11, &mut m);
        m.finish()
    }
    fn ask() -> Vec<I<'static>> {
        let mut c = vec![I::I64Const(172)];
        c.extend((0..6).map(|_| I::I64Const(0)));
        c.push(I::Call(0));
        c
    }
    /// A finished module.  (`read` refuses one: it has a global of its own.)
    #[derive(Default)]
    struct Finished<'a> {
        bodies: Vec<wp::FunctionBody<'a>>,
        imported: u32,
        hints: Vec<(u32, wp::BranchHint)>,
        tables: usize,
        exports: Vec<(&'a str, u32)>,
    }
    fn finished(bytes: &[u8]) -> Finished<'_> {
        let mut f = Finished::default();
        for part in wp::Parser::new(0).parse_all(bytes) {
            match part.unwrap() {
                wp::Payload::CodeSectionEntry(b) => f.bodies.push(b),
                wp::Payload::ImportSection(r) => {
                    f.imported = r
                        .into_imports()
                        .filter(|i| matches!(i.as_ref().unwrap().ty, wp::TypeRef::Func(_)))
                        .count() as u32
                }
                wp::Payload::TableSection(r) => f.tables = r.count() as usize,
                wp::Payload::ExportSection(r) => {
                    f.exports = r
                        .into_iter()
                        .map(|e| e.unwrap())
                        .map(|e| (e.name, e.index))
                        .collect()
                }
                wp::Payload::CustomSection(c) => {
                    if let wp::KnownCustom::BranchHints(b) = c.as_known() {
                        for h in b {
                            let h = h.unwrap();
                            f.hints
                                .extend(h.hints.into_iter().map(|x| (h.func, x.unwrap())))
                        }
                    }
                }
                _ => {}
            }
        }
        f
    }
    /// Each hint in the module stands at an `if` or a `br_if`: function, instruction, likely.
    fn hints(bytes: &[u8]) -> Vec<(u32, String, bool)> {
        let f = finished(bytes);
        f.hints
            .iter()
            .map(|(n, h)| {
                let b = &f.bodies[(n - f.imported) as usize];
                let op = b
                    .get_operators_reader()
                    .unwrap()
                    .into_iter_with_offsets()
                    .map(|o| o.unwrap())
                    .find(|o| o.1 == b.range().start + h.func_offset as usize)
                    .expect("a hint inside of an instruction")
                    .0;
                (
                    n - f.imported,
                    format!("{op:?}").split(' ').next().unwrap().to_string(),
                    h.taken,
                )
            })
            .collect()
    }

    #[test]
    fn hints_stay_where_they_were() {
        // Function 1 is changed, as it calls the kernel, and it goes on at this branch; function 2
        // isn't.
        let branch = [
            I::Block(BlockType::Empty),
            I::LocalGet(0),
            I::I32WrapI64,
            I::BrIf(0),
            I::Nop,
            I::End,
            I::LocalGet(0),
        ];
        let at = |c: &[I]| write::function(vec![(1, I64)], c).byte_len() as u32 - 1;
        let mut a = ask();
        a.push(I::Drop);
        a.extend(branch.clone());
        let places = [at(&a[..a.len() - 4]), at(&branch[..3])];
        let bytes = module(&[&a, &branch], |s, m| {
            if s == 12 {
                let mut h = we::BranchHints::new();
                for (f, at) in [1, 2].iter().zip(places) {
                    h.function_hints(
                        *f,
                        [we::BranchHint {
                            branch_func_offset: at,
                            branch_hint_value: 1,
                        }],
                    );
                }
                m.section(&h);
            }
        });
        assert_eq!(
            hints(&bytes),
            [(0, "BrIf".into(), true), (1, "BrIf".into(), true)]
        );
        let (program, resume) = prepare(&bytes).unwrap();
        assert_eq!(
            hints(&program),
            [(0, "BrIf".into(), true), (1, "BrIf".into(), true)]
        );
        assert_eq!(hints(&resume), [(0, "BrIf".into(), true)]);
    }
    #[test]
    fn blocks_with_parameters_and_results() {
        let mut f = ask();
        f.extend([
            I::LocalGet(0),
            I::Block(BlockType::FunctionType(2)),
            I::I64Add,
        ]);
        f.extend(ask());
        f.extend([
            I::I64Mul,
            I::End,
            I::LocalGet(0),
            I::I64Eqz,
            I::If(BlockType::FunctionType(1)),
        ]);
        f.extend(ask());
        f.extend([I::I64Sub, I::Else, I::LocalSet(1)]);
        f.extend(ask());
        f.extend([I::LocalGet(1), I::I64Xor, I::End]);
        f.extend([
            I::Block(BlockType::FunctionType(3)),
            I::LocalGet(0),
            I::LocalGet(1),
            I::End,
        ]);
        f.extend(ask());
        f.extend([I::I64Add, I::I64Add, I::I64Add]);
        let (program, resume) = prepare(&module(&[&f], |_, _| {})).unwrap();
        assert!(finished(&program).bodies.len() > 1 && finished(&resume).bodies.len() > 1);
        let mut f = vec![I::LocalGet(0), I::Loop(BlockType::FunctionType(1))];
        f.extend(ask());
        f.extend([I::I64Add, I::End]);
        assert!(
            format!("{:#}", prepare(&module(&[&f], |_, _| {})).unwrap_err())
                .contains("with parameters")
        );
    }
    #[test]
    fn tables_exports_and_lists_of_its_own() {
        let mut f = ask();
        f.extend([
            I::I32Const(0),
            I::CallIndirect {
                type_index: 1,
                table_index: 1,
            },
        ]);
        let bytes = module(&[&f, &[I::LocalGet(0)]], |s, m| match s {
            4 => {
                let mut t = we::TableSection::new();
                t.table(we::TableType {
                    element_type: we::RefType::FUNCREF,
                    table64: false,
                    minimum: 3,
                    maximum: Some(3),
                    shared: false,
                });
                m.section(&t);
            }
            7 => {
                let mut e = we::ExportSection::new();
                e.export("f", we::ExportKind::Func, 1);
                m.section(&e);
            }
            9 => {
                let mut e = we::ElementSection::new();
                e.active(
                    Some(1),
                    &we::ConstExpr::i32_const(0),
                    we::Elements::Expressions(
                        we::RefType::FUNCREF,
                        vec![
                            we::ConstExpr::ref_func(2),
                            we::ConstExpr::ref_null(we::HeapType::FUNC),
                        ]
                        .into(),
                    ),
                );
                m.section(&e);
            }
            _ => {}
        });
        assert!(read(&bytes).unwrap().taken().unwrap().contains(&2));
        let p = prepare(&bytes).unwrap().0;
        let f = finished(&p);
        assert_eq!(f.tables, 3, "its own, the polls', and the callers'");
        assert!(f.exports.contains(&("f", 1)) && f.exports.contains(&(POLLS, 2)));
    }
    #[test]
    fn what_it_does_not_know() {
        let wrong = |functions: &[&[I]], more: &dyn Fn(u8, &mut we::Module)| {
            format!("{:#}", prepare(&module(functions, more)).unwrap_err())
        };
        let plain: &[I] = &[I::LocalGet(0)];
        let number = we::GlobalType {
            val_type: I32,
            mutable: true,
            shared: false,
        };
        for section in [5, 6, 8, 11] {
            let e = wrong(&[plain], &|s, m| {
                if s == section {
                    match s {
                        5 => {
                            let mut x = we::MemorySection::new();
                            x.memory(we::MemoryType {
                                minimum: 1,
                                maximum: None,
                                memory64: false,
                                shared: false,
                                page_size_log2: None,
                            });
                            m.section(&x);
                        }
                        6 => {
                            let mut x = we::GlobalSection::new();
                            x.global(number, &we::ConstExpr::i32_const(0));
                            m.section(&x);
                        }
                        8 => {
                            m.section(&we::StartSection { function_index: 1 });
                        }
                        _ => {
                            let mut x = we::DataSection::new();
                            x.passive([1]);
                            m.section(&x);
                        }
                    }
                }
            });
            assert!(e.contains("of its own"), "{section}: {e}");
        }
        let mut f = ask();
        f.extend([
            I::Block(BlockType::Empty),
            I::RefNull(we::HeapType::FUNC),
            I::BrOnNull(0),
            I::Drop,
            I::End,
        ]);
        assert!(wrong(&[&f], &|_, _| {}).contains("BrOnNull"));
        let mut f = ask();
        f.push(I::ElemDrop(0));
        assert!(wrong(&[&f], &|s, m| if s == 9 {
            let mut e = we::ElementSection::new();
            e.passive(we::Elements::Functions(vec![1].into()));
            m.section(&e);
        })
        .contains("ElemDrop"));
        assert!(wrong(
            &[&[
                I::LocalGet(0),
                I::RefNull(we::HeapType::Concrete(1)),
                I::CallRef(1)
            ]],
            &|_, _| {}
        )
        .contains("CallRef"));
        let once = tick::looks(&complete(&module(&[plain], |_, _| {})).unwrap()).unwrap();
        assert!(format!("{:#}", tick::looks(&once).unwrap_err()).contains("polls already"));
    }
    /// What a process leaves serves the next one with the same files: no function may write to the
    /// table, nor make the memory larger, not even one that is never called or makes no call.
    #[test]
    fn what_would_reach_the_next_process() {
        let null = I::RefNull(we::HeapType::FUNC);
        let (place, n) = (I::I32Const(0), I::I32Const(1));
        for (code, name) in [
            (
                vec![place.clone(), null.clone(), I::TableSet(0)],
                "TableSet",
            ),
            (
                vec![null.clone(), n.clone(), I::TableGrow(0), I::Drop],
                "TableGrow",
            ),
            (
                vec![place.clone(), null.clone(), n.clone(), I::TableFill(0)],
                "TableFill",
            ),
            (
                vec![
                    place.clone(),
                    place.clone(),
                    n.clone(),
                    I::TableCopy {
                        src_table: 0,
                        dst_table: 0,
                    },
                ],
                "TableCopy",
            ),
            (
                vec![
                    place.clone(),
                    place.clone(),
                    n.clone(),
                    I::TableInit {
                        elem_index: 0,
                        table: 0,
                    },
                ],
                "TableInit",
            ),
            (vec![n.clone(), I::MemoryGrow(0), I::Drop], "MemoryGrow"),
        ] {
            let mut f = code;
            f.push(I::LocalGet(0));
            let e = format!(
                "{:#}",
                prepare(&module(&[&[I::LocalGet(0)], &f], |_, _| {})).unwrap_err()
            );
            assert!(e.contains(name) && e.contains("only the kernel may"), "{e}");
        }
    }
    /// The verifier sees what the rewriting must not do: a word of the original that is lost or
    /// another, and a call after which nobody looks whether the program leaves.
    #[test]
    fn the_verifier() {
        let mut f = ask();
        f.extend([I::LocalGet(0), I::I64Add]);
        let bytes = tick::looks(&complete(&module(&[&f], |_, _| {})).unwrap()).unwrap();
        let p = read(&bytes).unwrap();
        let polls = p.polls().unwrap();
        let w = World {
            types: p.types.clone(),
            funcs: p.funcs.clone(),
            input: p,
            more: RefCell::default(),
            syscall: 0,
            sp: 1,
            polls,
            memory: None,
            may: HashSet::from([1]),
        };
        w.input
            .functions(&bytes, |f, v, body| {
                let tree = tree::read(v, body, &w, f)?;
                let mut m = Module::new(false, 100);
                let r = Rewriting::new(&w, &tree, 0, &mut m)?;
                let pads = r.pads.len();
                let ours = (100, 101);
                let right = r.program()?.0.into_raw_body();
                assert_eq!(m.helper(Helper::Syscall), 100);
                verify::function(&w, f, body, &right, pads, ours)?;
                let ops = wp::FunctionBody::new(wp::BinaryReader::new(&right, 0))
                    .get_operators_reader()?
                    .into_iter_with_offsets()
                    .collect::<Result<Vec<_>, _>>()?;
                let first = ops[0].1;
                let mut refused = 0;
                for skip in 0..ops.len() - 1 {
                    let mut new = right[..first].to_vec();
                    for (i, (_, at)) in ops.iter().enumerate() {
                        if i != skip {
                            new.extend(&right[*at..ops.get(i + 1).map_or(right.len(), |x| x.1)])
                        }
                    }
                    let same = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        verify::function(&w, f, body, &new, pads, ours).is_ok()
                    }));
                    if !matches!(same, Ok(true)) {
                        refused += 1
                    }
                }
                assert!(
                    refused * 10 >= ops.len() * 7,
                    "of {} words it misses only {refused}",
                    ops.len()
                );
                Ok(())
            })
            .unwrap();
    }
}
