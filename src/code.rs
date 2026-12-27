//! The code: the joined object's functions, written once more with everything known that wasm-ld
//! left open.  The module that comes out imports what every file imports and gives nothing by name:
//! its functions stand in the table, from __table_base on, and ELF's symbols say which is which.
//!
//! *One type.*  WebAssembly checks a function's type at every call through the table, and C
//! programs often call by another type than the function's, some on purpose (GLib, GTK).  So all
//! functions in the table have one type, sixteen numbers of 64 bits that give another: in front of
//! each stands an entry of that type, which passes on what the function takes.  A caller converts
//! its arguments and fills up with zeros.  A smaller number is the lower half of its 64 bits.  Of
//! more than sixteen arguments, the sixteenth and those behind it wait in the caller's part of the
//! C stack, 8 bytes for each, and the sixteenth number is their address.  Left alone are only types
//! with vectors.  Calls within a file go straight to the function.  And who calls another file's
//! function by its name, and by its own type, needs none of that: a function that others can name
//! has a second place in the table, behind the entry's, where it stands itself (3.6 ns for a call
//! by the one type, 2.2 without it, on Node).
use crate::object::{within, Kind, Object};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::HashMap;
use wasm_encoder::reencode::Reencode;
use wasm_encoder::{self as we, Instruction as I};
use wasmparser::{self as wp, Operator as Op, RelocationType as R, ValType as T};

/// Where the ELF linker has put everything.
#[derive(Default)]
pub struct Places {
    pub address: HashMap<usize, u64>, // a symbol's address, counted from the memory base; that of a thread-local variable from its file's thread-local data
    pub slot: HashMap<usize, u64>, // for a symbol that another file gives, or may give: the address of the word with its address; of the two words for __tls_get_addr
    pub nobodys: std::collections::HashSet<usize>, // weak symbols that no file gives
    pub direct: HashMap<usize, (u64, wp::FuncType)>, // for a function of another file that is called by its own type, which is this: the address of the word with the place of the function itself
    pub place: HashMap<u32, u64>, // a function's place in the file's part of the table
    pub table: Vec<(u32, bool)>, // and the other way round; true: here stands the function itself, false: its entry
    pub get_addr: Option<usize>, // the symbol of __tls_get_addr, if somebody has to ask it
    pub own: Own,
}
/// How the code finds the file's own thread-local data.  A program's are the first: they begin
/// where the thread pointer points.  A library that is there when the program starts has them at a
/// distance from it that ld.so writes into a word, and any other library asks __tls_get_addr, with
/// two words.  The compiler says which of the two an access is (ELF's "initial exec", glibc's
/// libc.so).
#[derive(Default, Clone, Copy)]
pub struct Own {
    pub program: bool,
    pub distance: Option<u64>,
    pub words: Option<u64>,
}
/// How many numbers the one type takes.  The kernel calls by it too.
const ONE: usize = 16;
/// The largest memory: 4 GiB.  All threads of a program see it, and the clock's.
const MOST_PAGES: u64 = 65536;
use std::cell::Cell;
const SP: u32 = 0;
const MEMORY: u32 = 1;
const TABLE: u32 = 2; // the first three globals

/// The type of __tls_get_addr.
pub fn asks_type() -> wp::FuncType {
    wp::FuncType::new([T::I64], [T::I64])
}

fn number(t: &T) -> bool {
    matches!(t, T::I32 | T::I64 | T::F32 | T::F64)
}
fn fits(t: &wp::FuncType) -> bool {
    t.results().len() <= 1 && t.params().iter().chain(t.results()).all(number)
}
/// How many arguments of the type travel as numbers, and how many wait in memory.
fn split(t: &wp::FuncType) -> (usize, usize) {
    let n = t.params().len();
    if n > ONE {
        (ONE - 1, n - (ONE - 1))
    } else {
        (n, 0)
    }
}
fn word(i: usize) -> we::MemArg {
    we::MemArg {
        offset: 8 * i as u64,
        align: 3,
        memory_index: 0,
    }
}
/// From a type to 64 bits, and back.
fn widen(t: &T) -> &'static [I<'static>] {
    match t {
        T::I32 => &[I::I64ExtendI32U],
        T::F32 => &[I::I32ReinterpretF32, I::I64ExtendI32U],
        T::F64 => &[I::I64ReinterpretF64],
        _ => &[],
    }
}
fn narrow(t: &T) -> &'static [I<'static>] {
    match t {
        T::I32 => &[I::I32WrapI64],
        T::F32 => &[I::I32WrapI64, I::F32ReinterpretI32],
        T::F64 => &[I::F64ReinterpretI64],
        _ => &[],
    }
}
fn put(out: &mut we::Function, code: &[I]) {
    for i in code {
        out.instruction(i);
    }
}

struct Writer<'a> {
    o: &'a Object<'a>,
    p: &'a Places,
    functions: Vec<u32>,
    globals: Vec<u32>,
    one: u32,
    asks: u32,
    tls: u32,
    thread_pointer: u32,
    base: Base,
}
/// The address of the file's data, in the function that is being written.  It is a global that
/// changes when the CPU goes on with another process: so an engine has to look again after each
/// call, and by a detour.  But a function runs for one process only.  One that wants the address
/// more than once, or in a loop, takes it into a local when it begins.
#[derive(Default)]
struct Base {
    local: Cell<Option<u32>>,
    wanted: Cell<u32>,
    loops: Cell<u32>,
}
impl Reencode for Writer<'_> {
    type Error = std::convert::Infallible;
    fn function_index(
        &mut self,
        f: u32,
    ) -> Result<u32, we::reencode::Error<std::convert::Infallible>> {
        Ok(self.functions[f as usize])
    }
    fn global_index(
        &mut self,
        g: u32,
    ) -> Result<u32, we::reencode::Error<std::convert::Infallible>> {
        Ok(self.globals[g as usize])
    }
}

pub fn module(o: &Object, p: &Places, names: bool) -> Result<Vec<u8>> {
    let same = &mut we::reencode::RoundtripReencoder;
    let mut m = we::Module::new();
    let mut types = we::TypeSection::new();
    for t in &o.types {
        types.ty().func_type(&same.func_type(t.clone())?);
    }
    let one = types.len();
    types
        .ty()
        .function([we::ValType::I64; ONE], [we::ValType::I64]);
    let tls_type = types.len();
    types.ty().function([], [we::ValType::I64]);
    let asks = types.len();
    types.ty().function([we::ValType::I64], [we::ValType::I64]);
    m.section(&types);

    let mut imports = we::ImportSection::new();
    let word = |mutable| we::GlobalType {
        val_type: we::ValType::I64,
        mutable,
        shared: false,
    };
    imports.import(
        "env",
        "memory",
        we::MemoryType {
            minimum: 0,
            maximum: Some(MOST_PAGES),
            memory64: true,
            shared: true,
            page_size_log2: None,
        },
    );
    imports.import(
        "env",
        "__indirect_function_table",
        we::TableType {
            element_type: we::RefType::FUNCREF,
            table64: true,
            minimum: 0,
            maximum: None,
            shared: false,
        },
    );
    // (__memory_base can't change, as the file says it.  A host that has all processes in one
    // memory makes it a variable when it loads the file: see Base.)
    imports.import("env", "__stack_pointer", word(true));
    imports.import("env", "__memory_base", word(false));
    imports.import("env", "__table_base", word(false));
    // Whose numbers change: the functions of other files are not imported any more, the globals
    // that every file has come first.
    let (mut functions, mut globals, mut next, mut next_global, mut thread_pointer) =
        (vec![], vec![], 0, 3, None);
    for (f, i) in o
        .imports
        .iter()
        .filter(|i| matches!(i.ty, wp::TypeRef::Func(_)))
        .enumerate()
    {
        if o.from_kernel(f as u32) {
            imports.import(
                i.module,
                i.name,
                we::EntityType::Function(o.type_of(f as u32)),
            );
            functions.push(next);
            next += 1
        } else {
            functions.push(u32::MAX)
        }
    }
    for i in &o.imports {
        if let wp::TypeRef::Global(t) = i.ty {
            globals.push(match i.name {
                "__stack_pointer" => SP,
                "__memory_base" => MEMORY,
                "__table_base" => TABLE,
                "__tls_base" | "__tls_static_base" => u32::MAX,
                _ => {
                    imports.import(i.module, i.name, same.global_type(t)?);
                    if i.name == "__thread_pointer" {
                        thread_pointer = Some(next_global)
                    }
                    next_global += 1;
                    next_global - 1
                }
            })
        }
    }
    if thread_pointer.is_none() && (p.own.program || p.own.distance.is_some()) {
        imports.import("env", "__thread_pointer", word(true));
        thread_pointer = Some(next_global)
    }
    for i in 0..o.tags.len() as u32 {
        let name = o
            .symbols
            .iter()
            .find(|s| s.kind == Kind::Tag(i))
            .context("a tag without a name")?
            .name;
        imports.import(
            "env",
            name,
            we::EntityType::Tag(same.tag_type(o.tags[i as usize])?),
        );
    }
    m.section(&imports);
    let bodies = o.bodies.len() as u32;
    functions.extend(next..next + bodies); // (wasm-ld -r also leaves globals that nobody can name: its own slots, for a link that it doesn't make.)
    if let Some(g) = o
        .symbols
        .iter()
        .find(|s| matches!(s.kind, Kind::Global(g) if g >= o.imported_globals))
    {
        bail!(
            "{}: a global of its own, which a copy of the program would not have",
            g.name
        )
    }
    globals.resize(globals.len() + o.globals.len(), u32::MAX);

    // Behind the object's own functions: where the file's thread-local data are, and the entries.
    let tls = next + bodies;
    let mut entries: Vec<u32> = vec![];
    let first_entry = tls + p.own.words.is_some() as u32;
    let is_one = |t: &wp::FuncType| t.params() == [T::I64; ONE] && t.results() == [T::I64]; // (such a function is its own entry)
    let table: Vec<u32> = p
        .table
        .iter()
        .map(|(f, itself)| {
            if !itself
                && fits(&o.types[o.type_of(*f) as usize])
                && !is_one(&o.types[o.type_of(*f) as usize])
            {
                entries.push(*f);
                first_entry + entries.len() as u32 - 1
            } else {
                functions[*f as usize]
            }
        })
        .collect();
    let mut w = Writer {
        o,
        p,
        functions,
        globals,
        one,
        asks,
        tls,
        thread_pointer: thread_pointer.unwrap_or(u32::MAX),
        base: Base::default(),
    };
    let mut list = we::FunctionSection::new();
    for i in 0..bodies {
        list.function(o.type_of(o.imported + i));
    }
    if p.own.words.is_some() {
        list.function(tls_type);
    }
    for _ in &entries {
        list.function(one);
    }
    m.section(&list);
    if !table.is_empty() {
        m.section(we::ElementSection::new().active(
            None,
            &we::ConstExpr::global_get(TABLE),
            we::Elements::Functions(table.into()),
        ));
    }
    let mut code = we::CodeSection::new();
    let name = |f: u32| o.names.get(&f).copied().unwrap_or("a function");
    let mut nothing = we::Function::new([]);
    nothing.instruction(&I::Unreachable);
    nothing.instruction(&I::End);
    for (i, b) in o.bodies.iter().enumerate() {
        if o.dead.get(i) == Some(&true) {
            code.function(&nothing);
            continue;
        }
        code.function(
            &w.function(b)
                .with_context(|| format!("in {}", name(o.imported + i as u32)))?,
        );
    }
    if let Some(pair) = p.own.words {
        let mut f = we::Function::new([]);
        w.tls_address(&mut f, pair);
        f.instruction(&I::End);
        code.function(&f);
    }
    for f in &entries {
        code.function(&w.entry(*f));
    }
    m.section(&code);
    if names {
        let mut map = we::NameMap::new();
        let mut all: Vec<(u32, &str)> = o
            .names
            .iter()
            .map(|(f, n)| (w.functions[*f as usize], *n))
            .filter(|(f, _)| *f != u32::MAX)
            .collect();
        all.sort();
        all.dedup_by_key(|x| x.0);
        for (f, n) in all {
            map.append(f, n)
        }
        if p.own.words.is_some() {
            map.append(tls, "__tls_base")
        }
        for (i, f) in entries.iter().enumerate() {
            map.append(first_entry + i as u32, &format!("{}.entry", name(*f)))
        }
        let mut section = we::NameSection::new();
        section.functions(&map);
        m.section(&section);
    }
    Ok(m.finish())
}

/// Locals of our own, in which operands wait: so many of each type.
#[derive(Default, Clone, Copy)]
struct Waiting {
    first: [u32; 4],
    used: [u32; 4],
}
const KINDS: [T; 4] = [T::I32, T::I64, T::F32, T::F64];
impl Waiting {
    fn local(&mut self, t: &T) -> u32 {
        let k = KINDS.iter().position(|x| x == t).unwrap();
        self.used[k] += 1;
        self.first[k] + self.used[k] - 1
    }
    /// What a call by a type of these arguments needs at most, a number for the table, and an
    /// address.
    fn room(&mut self, params: &[T]) {
        for (k, t) in KINDS.iter().enumerate() {
            self.used[k] = self.used[k]
                .max(params.iter().filter(|p| *p == t).count() as u32 + 2 * (*t == T::I64) as u32)
        }
    }
}

impl Writer<'_> {
    fn function(&mut self, body: &wp::FunctionBody) -> Result<we::Function> {
        self.base = Base::default();
        let written = self.body(body, false)?;
        if self.base.wanted.get() < 2 {
            return Ok(written);
        }
        let written = self.body(body, true)?;
        self.base = Base::default();
        Ok(written)
    }
    fn body(&mut self, body: &wp::FunctionBody, local: bool) -> Result<we::Function> {
        let ops = body
            .get_operators_reader()?
            .into_iter_with_offsets()
            .collect::<Result<Vec<_>, _>>()?;
        let open = |n: usize, at: usize| {
            // Types, tags and the table have the right numbers already.
            let end = ops.get(n + 1).map_or(body.range().end, |x| x.1);
            within(&self.o.code, at..end)
                .iter()
                .find(|e| !matches!(e.ty, R::TypeIndexLeb | R::EventIndexLeb | R::TableNumberLeb))
        };
        // How many operands have to wait in locals at a time?
        let mut room = Waiting::default();
        let mut any = false;
        for (n, (op, at)) in ops.iter().enumerate() {
            match op {
                Op::CallIndirect { type_index, .. } | Op::ReturnCallIndirect { type_index, .. } => {
                    room.room(self.o.types[*type_index as usize].params());
                    any = true
                }
                Op::Call { function_index } | Op::ReturnCall { function_index } => {
                    if let Some(e) = open(n, *at) {
                        if self.other_way(e.index as usize, *function_index) {
                            room.room(
                                self.o.types[self.o.type_of(*function_index) as usize].params(),
                            );
                            any = true
                        }
                    }
                }
                _ => {}
            }
        }
        let mut locals = vec![];
        let mut count = self.params_of(body);
        for l in body.get_locals_reader()? {
            let (n, t) = l?;
            locals.push((n, self.val_type(t)?));
            count += n;
        }
        if any {
            for (k, t) in KINDS.iter().enumerate() {
                room.first[k] = count;
                count += room.used[k];
                if room.used[k] > 0 {
                    locals.push((room.used[k], self.val_type(*t)?))
                }
            }
        }
        room.used = [0; 4];
        if local {
            locals.push((1, we::ValType::I64));
        }
        let mut out = we::Function::new(locals);
        if local {
            out.instruction(&I::GlobalGet(MEMORY));
            out.instruction(&I::LocalSet(count));
            self.base.local.set(Some(count));
        }
        let mut blocks = vec![];
        for (n, (op, at)) in ops.iter().enumerate() {
            match op {
                Op::Loop { .. } => blocks.push(1),
                Op::Block { .. } | Op::If { .. } | Op::TryTable { .. } | Op::Try { .. } => {
                    blocks.push(0)
                }
                Op::End => {
                    blocks.pop();
                }
                _ => {}
            }
            self.base.loops.set(blocks.iter().sum());
            let e = open(n, *at);
            if let Op::CallIndirect {
                type_index,
                table_index,
            }
            | Op::ReturnCallIndirect {
                type_index,
                table_index,
            } = op
            {
                if *table_index != 0 {
                    bail!("a second table")
                }
                self.through_table(
                    &mut out,
                    *type_index,
                    None,
                    matches!(op, Op::ReturnCallIndirect { .. }),
                    room,
                )?;
                continue;
            }
            let Some(e) = e else {
                out.instruction(&self.instruction(op.clone())?);
                continue;
            };
            let (s, name) = (e.index as usize, self.o.symbols[e.index as usize].name);
            match (op, e.ty) {
                (Op::Call { function_index }, R::FunctionIndexLeb) => {
                    self.call(&mut out, s, self.o.type_of(*function_index), false, room)?
                }
                (Op::ReturnCall { function_index }, R::FunctionIndexLeb) => {
                    self.call(&mut out, s, self.o.type_of(*function_index), true, room)?
                }
                (Op::GlobalGet { global_index: g }, R::GlobalIndexLeb)
                    if matches!(self.o.symbols[s].kind, Kind::Global(_)) =>
                {
                    match name {
                        "__tls_base" | "__tls_static_base" => {
                            self.tls_base(&mut out, name == "__tls_static_base")
                        }
                        "__memory_base" => out.instruction(&self.memory()).ignore(),
                        _ => out
                            .instruction(&I::GlobalGet(self.globals[*g as usize]))
                            .ignore(),
                    }
                }
                (Op::GlobalSet { global_index: g }, R::GlobalIndexLeb)
                    if !name.starts_with("__tls_") =>
                {
                    out.instruction(&I::GlobalSet(self.globals[*g as usize]))
                        .ignore()
                }
                (Op::GlobalGet { .. }, R::GlobalIndexLeb) => self.address(&mut out, s)?,
                // The address 0, for code that is going to add a base.
                (Op::I64Const { .. }, R::MemoryAddrRelSleb64 | R::TableIndexRelSleb64)
                    if self.p.nobodys.contains(&s) =>
                {
                    out.instruction(&I::I64Const(e.addend));
                    out.instruction(&if e.ty == R::TableIndexRelSleb64 {
                        I::GlobalGet(TABLE)
                    } else {
                        self.memory()
                    });
                    out.instruction(&I::I64Sub);
                }
                (Op::I64Const { .. }, R::MemoryAddrRelSleb64 | R::MemoryAddrTlsSleb64) => out
                    .instruction(&I::I64Const(
                        *self
                            .p
                            .address
                            .get(&s)
                            .with_context(|| format!("{name} has no address"))?
                            as i64
                            + e.addend,
                    ))
                    .ignore(),
                (Op::I64Const { .. }, R::TableIndexRelSleb64) => out
                    .instruction(&I::I64Const(self.place(s)? as i64))
                    .ignore(),
                _ => bail!(
                    "{op:?} needs the final place of {name} ({:?}): compile it with -fPIC",
                    e.ty
                ),
            }
        }
        Ok(out)
    }
    /// How many arguments the function with this body has.
    fn params_of(&self, body: &wp::FunctionBody) -> u32 {
        let i = self
            .o
            .bodies
            .partition_point(|b| b.range().start < body.range().start);
        self.o.types[self.o.type_of(self.o.imported + i as u32) as usize]
            .params()
            .len() as u32
    }
    /// Where this file's thread-local data are; if it has none, any number does, as long as it is
    /// always the same.
    fn tls_base(&self, out: &mut we::Function, early: bool) {
        match self.p.own {
            Own { program: true, .. } => {
                out.instruction(&I::GlobalGet(self.thread_pointer)).ignore()
            }
            Own {
                distance: Some(d),
                words,
                ..
            } if early || words.is_none() => {
                out.instruction(&I::GlobalGet(self.thread_pointer));
                self.load(out, d);
                out.instruction(&I::I64Add);
            }
            Own { words: Some(_), .. } => out.instruction(&I::Call(self.tls)).ignore(),
            _ => out.instruction(&I::I64Const(0)).ignore(),
        }
    }
    fn number(&self, s: usize) -> Result<u32> {
        match self.o.symbols[s].kind {
            Kind::Function(f) => Ok(f),
            _ => Err(anyhow!("{} is not a function", self.o.symbols[s].name)),
        }
    }
    fn place(&self, s: usize) -> Result<u64> {
        self.p
            .place
            .get(&self.number(s)?)
            .copied()
            .with_context(|| format!("{} has no place in the table", self.o.symbols[s].name))
    }
    fn memory(&self) -> I<'static> {
        let b = &self.base;
        b.wanted
            .set(b.wanted.get() + 1 + (b.loops.get() > 0) as u32);
        b.local.get().map_or(I::GlobalGet(MEMORY), I::LocalGet)
    }
    fn load(&self, out: &mut we::Function, slot: u64) {
        out.instruction(&self.memory());
        out.instruction(&I::I64Load(we::MemArg {
            offset: slot,
            align: 3,
            memory_index: 0,
        }));
    }

    /// Our function in front of function F, by the one type.  It has to come back to widen the
    /// result; not where that has 64 bits, and it doesn't if F goes on to others by tail calls, for
    /// then each step would leave an entry on the stack.  (Else it does: that is the faster way.)
    fn entry(&self, f: u32) -> we::Function {
        let mut out = we::Function::new([]);
        let t = &self.o.types[self.o.type_of(f) as usize];
        let (numbers, _) = split(t);
        for (i, p) in t.params().iter().enumerate() {
            if i < numbers {
                out.instruction(&I::LocalGet(i as u32));
            } else {
                out.instruction(&I::LocalGet(ONE as u32 - 1));
                out.instruction(&I::I64Load(word(i - numbers)));
            }
            put(&mut out, narrow(p))
        }
        if t.results() == [T::I64] && self.goes_on(f) {
            out.instruction(&I::ReturnCall(self.functions[f as usize]));
            out.instruction(&I::End);
            return out;
        }
        out.instruction(&I::Call(self.functions[f as usize]));
        match t.results() {
            [r] => put(&mut out, widen(r)),
            _ => out.instruction(&I::I64Const(0)).ignore(),
        }
        out.instruction(&I::End);
        out
    }
    /// Does function F call others by tail calls?
    fn goes_on(&self, f: u32) -> bool {
        self.o.bodies[(f - self.o.imported) as usize]
            .get_operators_reader()
            .is_ok_and(|r| {
                r.into_iter().any(|op| {
                    matches!(
                        op,
                        Ok(Op::ReturnCall { .. } | Op::ReturnCallIndirect { .. })
                    )
                })
            })
    }
    /// Does a call of symbol S by function F's type not go straight to the function?
    fn other_way(&self, s: usize, f: u32) -> bool {
        self.p.slot.contains_key(&s)
            || self.p.direct.contains_key(&s)
            || !matches!(self.number(s), Ok(own) if self.functions[own as usize] != u32::MAX && self.o.type_of(own) == self.o.type_of(f))
    }
    /// A call by type TYPE_INDEX: to a function that another file gives, or may give in our place,
    /// through its slot; to one that nobody gives (a weak name) through 0, which traps as it
    /// should; else straight to it, if necessary with the arguments made to fit.
    fn call(
        &self,
        out: &mut we::Function,
        s: usize,
        type_index: u32,
        tail: bool,
        room: Waiting,
    ) -> Result<()> {
        // By its own type there is nothing to convert, and no entry on the way.
        if let Some((x, _)) = self
            .p
            .direct
            .get(&s)
            .filter(|(_, t)| *t == self.o.types[type_index as usize])
        {
            self.load(out, *x);
            out.instruction(&if tail {
                I::ReturnCallIndirect {
                    type_index,
                    table_index: 0,
                }
            } else {
                I::CallIndirect {
                    type_index,
                    table_index: 0,
                }
            });
            return Ok(());
        }
        let f = self.number(s)?;
        let here = self.functions[f as usize];
        let slot = self.p.slot.get(&s);
        if slot.is_some() || here == u32::MAX {
            return self.through_table(out, type_index, Some(slot.copied()), tail, room);
        }
        let (from, to) = (
            &self.o.types[type_index as usize],
            &self.o.types[self.o.type_of(f) as usize],
        );
        if from == to {
            out.instruction(&if tail {
                I::ReturnCall(here)
            } else {
                I::Call(here)
            });
            return Ok(());
        }
        if !fits(from) || !fits(to) {
            bail!(
                "{} is called by the type {from}, and is of type {to}",
                self.o.symbols[s].name
            )
        }
        self.convert(out, from.params(), to.params(), room);
        if tail {
            if to.results() != from.results() {
                bail!("{} is called by the type {from}, and is of type {to}: that can't be a tail call", self.o.symbols[s].name)
            }
            out.instruction(&I::ReturnCall(here));
            return Ok(());
        }
        out.instruction(&I::Call(here));
        match (to.results(), from.results()) {
            (a, b) if a == b => {}
            ([a], [b]) => {
                put(out, widen(a));
                put(out, narrow(b))
            }
            ([_], []) => out.instruction(&I::Drop).ignore(),
            (_, b) => {
                for b in b {
                    out.instruction(&I::I64Const(0));
                    put(out, narrow(b))
                }
            }
        }
        Ok(())
    }
    /// A call through the table.  The function's number lies on top of the arguments, or in a slot;
    /// Some (None): it is 0, nobody's. A tail call takes no room on the stack, or the program that
    /// relies on it soon has none: so where the one type can't have it, that is an error and no
    /// other call.  There the result is a number of 64 bits, and nobody could take back the
    /// caller's part of the C stack.
    fn through_table(
        &self,
        out: &mut we::Function,
        type_index: u32,
        slot: Option<Option<u64>>,
        tail: bool,
        mut room: Waiting,
    ) -> Result<()> {
        let t = &self.o.types[type_index as usize];
        let fits = fits(t);
        let on_top = if fits && slot.is_none() {
            let l = room.local(&T::I64);
            out.instruction(&I::LocalSet(l));
            Some(l)
        } else {
            None
        };
        let (numbers, waiting) = split(t);
        if tail && fits && (waiting > 0 || t.results() != [T::I64]) {
            bail!("a tail call through a pointer, by the type {t}: it can be one if the function gives 64 bits (a pointer, a long) and takes no more than {ONE} arguments")
        }
        let size = (8 * waiting).next_multiple_of(16) as i64;
        let mut memory = None;
        if fits && waiting > 0 {
            let locals: Vec<u32> = t.params()[numbers..]
                .iter()
                .map(|t| room.local(t))
                .collect();
            for l in locals.iter().rev() {
                out.instruction(&I::LocalSet(*l));
            }
            let at = room.local(&T::I64);
            memory = Some(at);
            for i in [
                I::GlobalGet(SP),
                I::I64Const(size),
                I::I64Sub,
                I::LocalTee(at),
                I::GlobalSet(SP),
            ] {
                out.instruction(&i);
            }
            for (i, (l, t)) in locals.iter().zip(&t.params()[numbers..]).enumerate() {
                out.instruction(&I::LocalGet(at));
                out.instruction(&I::LocalGet(*l));
                put(out, widen(t));
                out.instruction(&I::I64Store(word(i)));
            }
            self.convert(out, &t.params()[..numbers], &[T::I64; ONE - 1], room);
            out.instruction(&I::LocalGet(at));
        } else if fits {
            self.convert(out, t.params(), &[T::I64; ONE], room)
        }
        match (slot, on_top) {
            (Some(Some(x)), _) => self.load(out, x),
            (Some(None), _) => out.instruction(&I::I64Const(0)).ignore(),
            (None, Some(l)) => out.instruction(&I::LocalGet(l)).ignore(),
            _ => {}
        }
        if !fits {
            out.instruction(&if tail {
                I::ReturnCallIndirect {
                    type_index,
                    table_index: 0,
                }
            } else {
                I::CallIndirect {
                    type_index,
                    table_index: 0,
                }
            });
            return Ok(());
        }
        if tail {
            out.instruction(&I::ReturnCallIndirect {
                type_index: self.one,
                table_index: 0,
            });
            return Ok(());
        }
        out.instruction(&I::CallIndirect {
            type_index: self.one,
            table_index: 0,
        });
        if let Some(at) = memory {
            for i in [
                I::LocalGet(at),
                I::I64Const(size),
                I::I64Add,
                I::GlobalSet(SP),
            ] {
                out.instruction(&i);
            }
        }
        match t.results() {
            [r] => put(out, narrow(r)),
            _ => out.instruction(&I::Drop).ignore(),
        }
        Ok(())
    }
    /// The operands on the stack, of these types, made into others; what is missing becomes 0, what
    /// is too much is dropped.
    fn convert(&self, out: &mut we::Function, from: &[T], to: &[T], mut room: Waiting) {
        for _ in to.len()..from.len() {
            out.instruction(&I::Drop);
        }
        let from = &from[..from.len().min(to.len())];
        // What lies above the first operand that has to change waits in locals.
        if let Some(first) = from.iter().zip(to).position(|(a, b)| a != b) {
            let locals: Vec<u32> = from[first + 1..].iter().map(|t| room.local(t)).collect();
            for l in locals.iter().rev() {
                out.instruction(&I::LocalSet(*l));
            }
            let change = |out: &mut we::Function, a: &T, b: &T| {
                if a != b {
                    put(out, widen(a));
                    put(out, narrow(b))
                }
            };
            change(out, &from[first], &to[first]);
            for (i, l) in locals.iter().enumerate() {
                out.instruction(&I::LocalGet(*l));
                change(out, &from[first + 1 + i], &to[first + 1 + i])
            }
        }
        for t in &to[from.len()..] {
            out.instruction(&I::I64Const(0));
            put(out, narrow(t))
        }
    }
    /// The address of something that the compiler could not take for our own.
    fn address(&self, out: &mut we::Function, s: usize) -> Result<()> {
        let symbol = &self.o.symbols[s];
        let slot = self.p.slot.get(&s);
        let (base, at) = match symbol.kind {
            _ if symbol.tls() && slot.is_some() => {
                self.tls_address(out, slot.copied().unwrap());
                return Ok(());
            }
            _ if slot.is_some() => {
                self.load(out, *slot.unwrap());
                return Ok(());
            }
            _ if self.p.nobodys.contains(&s) => {
                out.instruction(&I::I64Const(0));
                return Ok(());
            }
            Kind::Data { .. } if symbol.tls() => {
                self.tls_base(out, false);
                out.instruction(&I::I64Const(self.p.address[&s] as i64));
                out.instruction(&I::I64Add);
                return Ok(());
            }
            // (Data that no object has is the linker's: the ends of a section, for example.)
            Kind::Data { .. } | Kind::ForeignData => (self.memory(), self.p.address[&s]),
            Kind::Function(f) if f >= self.o.imported => (I::GlobalGet(TABLE), self.place(s)?),
            _ => bail!("{} has no address", symbol.name),
        };
        out.instruction(&base);
        out.instruction(&I::I64Const(at as i64));
        out.instruction(&I::I64Add);
        Ok(())
    }
    /// A place in some file's thread-local data, as ELF's "general dynamic" does it: __tls_get_addr
    /// (the two words).
    fn tls_address(&self, out: &mut we::Function, pair: u64) {
        out.instruction(&self.memory());
        out.instruction(&I::I64Const(pair as i64));
        out.instruction(&I::I64Add);
        let s = self.p.get_addr.unwrap();
        if let Some((x, _)) = self.p.direct.get(&s) {
            self.load(out, *x);
            out.instruction(&I::CallIndirect {
                type_index: self.asks,
                table_index: 0,
            });
            return;
        }
        match self.p.slot.get(&s) {
            Some(x) => {
                for _ in 1..ONE {
                    out.instruction(&I::I64Const(0));
                }
                self.load(out, *x);
                out.instruction(&I::CallIndirect {
                    type_index: self.one,
                    table_index: 0,
                })
            }
            None => out.instruction(&I::Call(self.functions[self.number(s).unwrap() as usize])),
        };
    }
}
trait Ignore {
    fn ignore(self);
}
impl<T> Ignore for T {
    fn ignore(self) {}
}
