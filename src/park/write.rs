//! The two modules: the program with its functions changed, and the one with the resume functions,
//! which goes into the first as a custom section.
use super::*;

/// The kernel's answer: save yourself.  To a poll it is an i32.
const SAVE: i64 = i64::MIN;
const SAVE_POLL: i32 = i32::MIN;
/// A function that calls nobody keeps this much below the stack pointer without moving it (clang's
/// red zone, LLVM's WebAssemblyFrameLowering).  At a system call nothing lies there; at a poll in
/// such a function's loop something may.
const RED_ZONE: u32 = 128;
/// arm64's number of restart_syscall.
const RESTART: i64 = 128;
const NONE: we::BlockType = we::BlockType::Empty;
const NUMBER: we::GlobalType = we::GlobalType {
    val_type: we::ValType::I32,
    mutable: true,
    shared: false,
};
const FIXED: we::GlobalType = we::GlobalType {
    mutable: false,
    ..NUMBER
};
fn table(functions: usize) -> we::TableType {
    we::TableType {
        element_type: we::RefType::FUNCREF,
        table64: false,
        minimum: functions as u64,
        maximum: None,
        shared: false,
    }
}

/// A function's new body, and what is known about its branches.  (The engine keeps what the rare
/// way needs out of the usual one's.)
pub type Code = (we::Function, Vec<we::BranchHint>);

pub struct Out {
    pub program: Module,
    pub resume: Module,
    pub order: Vec<u32>, // the functions that can be on the stack at a SAVE
    pub changed: HashMap<u32, Code>, // what takes their place
    pub resumes: Vec<Code>, // their resume functions, in the same order
    pub places: Vec<(Vec<ValType>, Vec<u32>)>, // see `numbers`: for each SPAN of them what its functions give, and for each SITES of these the resume function
    pub sites: usize,                          // how many there are
}
pub fn function(locals: Vec<(u32, we::ValType)>, code: &[I]) -> we::Function {
    let mut f = we::Function::new(locals);
    for i in code {
        f.instruction(i);
    }
    f.instruction(&I::End);
    f
}
fn names(functions: impl Iterator<Item = (u32, String)>) -> we::NameSection {
    let mut m = we::NameMap::new();
    for (i, n) in functions {
        m.append(i, &n);
    }
    let mut s = we::NameSection::new();
    s.functions(&m);
    s
}
fn hints(m: &mut we::Module, all: impl Iterator<Item = (u32, Vec<we::BranchHint>)>) {
    let mut s = we::BranchHints::new();
    for (f, h) in all {
        if !h.is_empty() {
            s.function_hints(f, h);
        }
    }
    if !s.is_empty() {
        m.section(&s);
    }
}
fn types(w: &World) -> we::TypeSection {
    let mut s = we::TypeSection::new();
    for t in w.types.iter().chain(w.more.borrow().iter()) {
        s.ty().function(
            t.params().iter().map(|t| value(*t)),
            t.results().iter().map(|t| value(*t)),
        );
    }
    s
}

impl Out {
    /// The numbers for the sites of the next function: where they begin.  The resume function is
    /// found by them: number / SPAN is a place in a table, and there stands a function,
    /// Helper::Place, that calls all resume functions of this span; they give the same.  An entry
    /// for each resume function would be simpler, but every process has a table of its own, and
    /// Chrome needs some 1,700 instructions for an entry; bash would have 1,500 of them, a GTK
    /// program 56,000.  The first number of the first span is the innermost frame's after a system
    /// call, the first of the second after a poll.
    pub fn numbers(&mut self, gives: &[ValType], sites: usize) -> Result<u32> {
        let n = sites.div_ceil(SITES as usize);
        let most = (SPAN / SITES) as usize;
        ensure!(n <= most, "too many calls that can lead to a system call");
        self.sites += sites;
        let i = self
            .places
            .iter()
            .position(|(of, all)| of == gives && all.len() + n <= most)
            .unwrap_or_else(|| {
                self.places.push((gives.to_vec(), vec![]));
                self.places.len() - 1
            });
        let at = self.places[i].1.len();
        self.places[i]
            .1
            .extend(std::iter::repeat_n(self.resumes.len() as u32, n));
        Ok(i as u32 * SPAN + at as u32 * SITES)
    }

    pub fn modules(mut self, w: &World) -> Result<(Vec<u8>, Vec<u8>)> {
        let system = w.syscall != u32::MAX;
        let syscall = if system {
            self.program.helper(Helper::Syscall)
        } else {
            u32::MAX
        };
        let resume = self.resume.helper(Helper::Resume);
        for (i, (there, h)) in [(system, Helper::Answer), (true, Helper::Again)]
            .into_iter()
            .enumerate()
        {
            if there {
                self.places[i].1[0] = self.resume.helper(h);
            }
        }
        let places = (0..self.places.len())
            .map(|i| self.resume.helper(Helper::Place(i)))
            .collect();
        let there = self.helpers(w, true);
        let callers = (0..self.resume.callees.len())
            .map(|i| self.program.helper(Helper::Call(i)))
            .collect();
        let here = self.helpers(w, false);
        let second = self.second(w, &there, resume, places)?;
        check(&second).context("the module with the resume functions is wrong")?;
        let m = self.first(w, &here, syscall, callers)?;
        let size = |f: &[(u32, we::Function)]| f.iter().map(|f| f.1.byte_len()).sum::<usize>();
        let before: usize = w.input.bodies.iter().map(|b| b.range().len()).sum();
        let kept: usize = w
            .input
            .bodies
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.changed.contains_key(&(w.input.imported + *i as u32)))
            .map(|(_, b)| b.range().len())
            .sum();
        say(format!("park: {} of {} functions changed, {} sites; code {before} -> {} + {} in {} functions of our own; resume functions {} + {} in {}; module {}, the second {}", self.changed.len(), w.input.bodies.len(), self.sites,
            kept + self.changed.values().map(|f| f.0.byte_len()).sum::<usize>(), size(&here), here.len(), self.resumes.iter().map(|f| f.0.byte_len()).sum::<usize>(), size(&there), there.len(), m.len(), second.len()));
        Ok((m.finish(), second))
    }

    /// The program itself.
    fn first(
        &self,
        w: &World,
        helpers: &[(u32, we::Function)],
        syscall: u32,
        callers: Vec<u32>,
    ) -> Result<we::Module> {
        /// The program's calls of linux.syscall come to our function in front of it.
        struct Mine {
            from: u32,
            to: u32,
        }
        impl Reencode for Mine {
            type Error = std::convert::Infallible;
            fn function_index(&mut self, f: u32) -> Result<u32, we::reencode::Error<Self::Error>> {
                Ok(if f == self.from { self.to } else { f })
            }
        }
        let mut mine = Mine {
            from: w.syscall,
            to: syscall,
        };
        let p = &w.input;
        let mut m = we::Module::new();
        m.section(&types(w));
        let mut s = we::ImportSection::new();
        for i in &p.imports {
            s.import(i.module, i.name, Same.entity_type(i.ty)?);
        }
        s.import("env", "__frame", NUMBER);
        s.import("env", "__leaving", NUMBER);
        s.import("env", "__resume_base", FIXED);
        m.section(&s);
        let mut s = we::FunctionSection::new();
        for t in p.funcs[p.imported as usize..]
            .iter()
            .chain(helpers.iter().map(|h| &h.0))
        {
            s.function(*t);
        }
        m.section(&s);
        let mut s = we::TableSection::new();
        for t in &p.tables {
            Same.parse_table(&mut s, t.clone())?;
        }
        s.table(table(callers.len()));
        m.section(&s);
        let mut s = we::GlobalSection::new();
        s.global(FIXED, &we::ConstExpr::i32_const(self.places.len() as i32));
        m.section(&s);
        let mut s = we::ExportSection::new();
        for e in &p.exports {
            Same.parse_export(&mut s, *e)?;
        }
        // For the kernel, and for the resume functions, under the names that `second` imports.
        for i in 0..w.functions() {
            s.export(&format!("resume.table{i}"), we::ExportKind::Table, i);
        }
        s.export("resume.functions", we::ExportKind::Table, w.functions());
        for i in 0..p.all_tags.len() as u32 {
            s.export(&format!("resume.tag{i}"), we::ExportKind::Tag, i);
        }
        s.export("resume.frame", we::ExportKind::Global, w.frame(false));
        s.export("resume.leaving", we::ExportKind::Global, w.leaving(false));
        s.export("resume.places", we::ExportKind::Global, w.base(false) + 1);
        for g in 0..p.all_globals.len() {
            s.export(
                &format!("resume.global{g}"),
                we::ExportKind::Global,
                g as u32,
            );
        }
        m.section(&s);
        let mut s = we::ElementSection::new();
        for e in &p.elements {
            mine.parse_element(&mut s, e.clone())?;
        }
        s.active(
            Some(w.functions()),
            &we::ConstExpr::i32_const(0),
            we::Elements::Functions(callers.into()),
        );
        m.section(&s);
        hints(
            &mut m,
            p.bodies.iter().enumerate().map(|(i, b)| {
                let f = p.imported + i as u32;
                (
                    f,
                    match self.changed.get(&f) {
                        Some((_, h)) => h.clone(),
                        None => p
                            .hints
                            .range(b.range())
                            .map(|(at, taken)| we::BranchHint {
                                branch_func_offset: (at - b.range().start) as u32,
                                branch_hint_value: *taken as u32,
                            })
                            .collect(),
                    },
                )
            }),
        );
        let mut s = we::CodeSection::new();
        for (i, b) in p.bodies.iter().enumerate() {
            match self.changed.get(&(p.imported + i as u32)) {
                Some((f, _)) => {
                    s.function(f);
                }
                None => mine.parse_function_body(&mut s, b.clone())?,
            }
        }
        for (_, f) in helpers {
            s.function(f);
        }
        m.section(&s);
        if !p.names.is_empty() {
            let ours = self.program.helpers.iter().enumerate().map(|(i, h)| {
                (
                    self.program.first_helper + i as u32,
                    format!("resume:{h:?}"),
                )
            });
            m.section(&names(
                p.names
                    .iter()
                    .map(|(i, n)| (*i, n.to_string()))
                    .chain(ours)
                    .collect::<BTreeMap<u32, String>>()
                    .into_iter(),
            ));
        }
        Ok(m)
    }

    /// The module with the resume functions.  Of the program it imports the memory, the tables,
    /// tags and globals.
    fn second(
        &self,
        w: &World,
        helpers: &[(u32, we::Function)],
        resume: u32,
        places: Vec<u32>,
    ) -> Result<Vec<u8>> {
        let p = &w.input;
        let results: Vec<u32> = self
            .order
            .iter()
            .map(|f| w.ty(&[], w.types[w.funcs[*f as usize] as usize].results()))
            .collect();
        let mut m = we::Module::new();
        m.section(&types(w));
        let mut s = we::ImportSection::new();
        for i in &p.imports {
            if let wp::TypeRef::Memory(t) = i.ty {
                s.import(i.module, i.name, Same.memory_type(t)?);
            }
        }
        for (i, t) in p.all_tables.iter().enumerate() {
            s.import("program", &format!("resume.table{i}"), Same.table_type(*t)?);
        }
        s.import("program", "resume.functions", table(0));
        for (i, t) in p.all_tags.iter().enumerate() {
            s.import("program", &format!("resume.tag{i}"), Same.tag_type(*t)?);
        }
        s.import("program", "resume.frame", NUMBER);
        s.import("program", "resume.leaving", NUMBER);
        s.import("env", "__resume_base", FIXED);
        s.import("env", "__resume_table", table(0));
        for (g, t) in p.all_globals.iter().enumerate() {
            s.import(
                "program",
                &format!("resume.global{g}"),
                Same.global_type(*t)?,
            );
        }
        m.section(&s);
        let mut s = we::FunctionSection::new();
        for t in results.iter().chain(helpers.iter().map(|h| &h.0)) {
            s.function(*t);
        }
        m.section(&s);
        let mut s = we::ExportSection::new();
        s.export("__resume", we::ExportKind::Func, resume);
        m.section(&s);
        let mut s = we::ElementSection::new();
        s.active(
            Some(w.functions() + 1),
            &we::ConstExpr::global_get(w.base(true)),
            we::Elements::Functions(places.into()),
        );
        m.section(&s);
        hints(
            &mut m,
            self.resumes
                .iter()
                .enumerate()
                .map(|(i, f)| (i as u32, f.1.clone())),
        );
        let mut s = we::CodeSection::new();
        for f in self
            .resumes
            .iter()
            .map(|f| &f.0)
            .chain(helpers.iter().map(|h| &h.1))
        {
            s.function(f);
        }
        m.section(&s);
        if !p.names.is_empty() {
            let ours = self
                .resume
                .helpers
                .iter()
                .enumerate()
                .map(|(i, h)| (self.resume.first_helper + i as u32, format!("resume:{h:?}")));
            m.section(&names(
                self.order
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        (
                            i as u32,
                            format!("resume.{}", p.names.get(f).unwrap_or(&"")),
                        )
                    })
                    .chain(ours),
            ));
        }
        Ok(m.finish())
    }

    /// Our own functions, with their types.  Making one can ask for others.
    fn helpers(&mut self, w: &World, there: bool) -> Vec<(u32, we::Function)> {
        let (callees, places) = (self.resume.callees.clone(), &self.places);
        let m = if there {
            &mut self.resume
        } else {
            &mut self.program
        };
        let mut all = vec![];
        while all.len() < m.helpers.len() {
            let h = m.helpers[all.len()].clone();
            all.push(helper(w, &h, m, &callees, places));
        }
        all
    }
}

fn size(t: ValType) -> u32 {
    match t {
        ValType::I32 | ValType::F32 => 4,
        ValType::I64 | ValType::F64 => 8,
        _ => 16,
    }
}
fn load(t: ValType, o: u32) -> I<'static> {
    match t {
        ValType::I32 => I::I32Load(at(o)),
        ValType::I64 => I::I64Load(at(o)),
        ValType::F32 => I::F32Load(at(o)),
        ValType::F64 => I::F64Load(at(o)),
        _ => I::V128Load(at(o)),
    }
}
fn store(t: ValType, o: u32) -> I<'static> {
    match t {
        ValType::I32 => I::I32Store(at(o)),
        ValType::I64 => I::I64Store(at(o)),
        ValType::F32 => I::F32Store(at(o)),
        ValType::F64 => I::F64Store(at(o)),
        _ => I::V128Store(at(o)),
    }
}
/// A frame: its site's number, its size, then the values.  Their offsets, and the size, a multiple
/// of 8.  The size is for the kernel: so it can go from frame to frame, and see which files of a
/// program have some.
fn layout(values: impl Iterator<Item = ValType>) -> (Vec<u32>, u32) {
    let mut end = 8;
    let at = values
        .map(|t| {
            let n = size(t);
            if n > 4 {
                end = (end + 7) & !7
            }
            end += n;
            end - n
        })
        .collect();
    (at, (end + 7) & !7)
}

fn helper(
    w: &World,
    h: &Helper,
    m: &mut Module,
    callees: &[(wp::FuncType, Vec<u32>)],
    resumes: &[(Vec<ValType>, Vec<u32>)],
) -> (u32, we::Function) {
    let (i32, i64, exn) = (
        ValType::I32,
        ValType::I64,
        ValType::Ref(wp::RefType::EXNREF),
    );
    let (frame, leaving) = (w.frame(m.resume), w.leaving(m.resume));
    let sp = if m.resume { w.global_there(w.sp) } else { w.sp };
    let globals = w.mutable();
    let (places, globals_size) = layout(globals.iter().map(|g| g.1)); // the innermost frame has the program's globals, the C stack pointer among them
                                                                      // A site's number in a frame:
                                                                      // made one of the whole
                                                                      // process.
    let base: &[I] = &[
        I::GlobalGet(w.base(m.resume)),
        I::I32Const(SPAN as i32),
        I::I32Mul,
        I::I32Add,
    ];
    // An exception that a handler holds can't be stored.  Its tag and its payload can: throwing
    // them once more and catching that makes an equal one.  C++ and longjmp have a tag each, with
    // one number as its payload.
    let payloads: Vec<(u32, ValType)> = w
        .input
        .all_tags
        .iter()
        .enumerate()
        .filter_map(|(i, t)| match w.types[t.func_type_idx as usize].params() {
            [p @ (ValType::I32 | ValType::I64)] => Some((i as u32, *p)),
            _ => None,
        })
        .collect();
    // The innermost frame, after a SAVE, and how it is taken again.
    let leave = |poll: bool| {
        let (number, room) = if poll {
            (SPAN as i32, globals_size + RED_ZONE)
        } else {
            (0, globals_size)
        };
        let mut c = vec![
            I::GlobalGet(sp),
            I::I32WrapI64,
            I::I32Const(room as i32),
            I::I32Sub,
            I::I32Const(-16),
            I::I32And,
            I::GlobalSet(frame),
            I::GlobalGet(frame),
            I::I32Const(number),
        ];
        c.extend_from_slice(base);
        c.extend([
            I::I32Store(at(0)),
            I::GlobalGet(frame),
            I::I32Const(globals_size as i32),
            I::I32Store(at(4)),
        ]);
        for ((g, t), o) in globals.iter().zip(&places) {
            c.extend([I::GlobalGet(frame), I::GlobalGet(*g), store(*t, *o)]);
        }
        c.extend([I::I32Const(1), I::GlobalSet(leaving)]);
        c
    };
    let restore: Vec<I> = globals
        .iter()
        .zip(&places)
        .flat_map(|((g, t), o)| {
            [
                I::GlobalGet(frame),
                load(*t, *o),
                I::GlobalSet(w.global_there(*g)),
            ]
        })
        .collect();
    let mut c: Vec<I> = vec![];
    let (takes, gives, locals): (Vec<ValType>, Vec<ValType>, Vec<ValType>) = match h {
        // In front of linux.syscall.
        Helper::Syscall => {
            c.extend((0..7).map(I::LocalGet));
            c.extend([
                I::Call(w.syscall),
                I::LocalTee(0),
                I::I64Const(SAVE),
                I::I64Eq,
                I::If(NONE),
            ]);
            c.extend(leave(false));
            c.extend([I::End, I::LocalGet(0)]);
            (vec![i64; 7], vec![i64], vec![])
        }
        // In front of the poll.
        Helper::Poll => {
            c.extend([
                I::LocalGet(0),
                I::CallIndirect {
                    type_index: w.ty(&[], &[i32]),
                    table_index: w.polls,
                },
                I::LocalTee(0),
                I::I32Const(SAVE_POLL),
                I::I32Eq,
                I::If(NONE),
            ]);
            c.extend(leave(true));
            c.extend([I::End, I::LocalGet(0)]);
            (vec![i32], vec![i32], vec![])
        }
        // Calls the program's functions of one type for the resume functions: see Module::call.
        // The jump brings the arguments along.
        Helper::Call(i) => {
            let (t, all) = &callees[*i];
            let n = all.len() as u32;
            c.extend(all.iter().map(|_| I::Block(w.block(t.params()))));
            c.extend((0..=t.params().len() as u32).map(I::LocalGet));
            c.push(I::BrTable((0..n).collect(), n - 1));
            for f in all {
                c.push(I::End);
                c.push(I::ReturnCall(if *f == w.syscall {
                    m.helper(Helper::Syscall)
                } else if *f == POLL {
                    m.helper(Helper::Poll)
                } else {
                    *f
                }));
            }
            ([t.params(), &[i32]].concat(), t.results().to_vec(), vec![])
        }
        // __resume (the frames' address).  The outermost frame is that of a function which the
        // kernel has called through the table: all these have one type, and give a number
        // (code.rs).
        Helper::Resume => {
            let next = m.helper(Helper::Next(vec![i64]));
            c.extend([
                I::LocalGet(0),
                I::I32WrapI64,
                I::GlobalSet(frame),
                I::Call(next),
                I::Drop,
            ]);
            (vec![i64], vec![], vec![])
        }
        // The next frame's resume function takes over: its site's number says which.  Tail calls:
        // so that nothing of ours lies between the two on the engine's stack.
        Helper::Next(gives) => {
            c.extend([
                I::GlobalGet(frame),
                I::I32Load(at(0)),
                I::LocalTee(0),
                I::I32Const(SPAN as i32 - 1),
                I::I32And,
                I::I32Const(SITES.ilog2() as i32),
                I::I32ShrU,
            ]);
            c.extend([
                I::LocalGet(0),
                I::I32Const(SPAN.ilog2() as i32),
                I::I32ShrU,
                I::ReturnCallIndirect {
                    type_index: w.ty(&[i32], gives),
                    table_index: w.functions() + 1,
                },
            ]);
            (vec![], gives.clone(), vec![i32])
        }
        Helper::Place(i) => {
            let (gives, all) = &resumes[*i];
            let n = all.len() as u32;
            c.extend(all.iter().map(|_| I::Block(NONE)));
            c.extend([I::LocalGet(0), I::BrTable((0..n).collect(), n - 1)]);
            for f in all {
                c.extend([
                    I::End,
                    if *f == NOBODY {
                        I::Unreachable
                    } else {
                        I::ReturnCall(*f)
                    },
                ]);
            }
            (vec![i32], gives.clone(), vec![])
        }
        // The innermost frame: the program is where it was, in the system call that was answered
        // with SAVE.  It makes the call restart_syscall in its place, as Linux has programs do
        // after a stop signal: so the kernel is asked once more, now with the whole stack there,
        // and can let it wait or save it again.
        Helper::Answer => {
            c.extend(restore);
            c.push(I::I64Const(RESTART));
            c.extend((0..6).map(|_| I::I64Const(0)));
            c.extend(m.call(w, w.syscall));
            (vec![], vec![i64], vec![])
        }
        // The same for a poll, which has no result to wait for: it is done again.
        Helper::Again => {
            c.extend(restore);
            c.push(I::I32Const(0));
            c.extend(m.call(w, POLL));
            (vec![], vec![i32], vec![])
        }
        // A frame from a site's number and the values, and back.
        Helper::Save(values) => {
            let (places, size) = layout(values.iter().copied());
            c.extend([
                I::GlobalGet(frame),
                I::I32Const(size as i32),
                I::I32Sub,
                I::GlobalSet(frame),
                I::GlobalGet(frame),
                I::LocalGet(0),
            ]);
            c.extend_from_slice(base);
            c.extend([
                I::I32Store(at(0)),
                I::GlobalGet(frame),
                I::I32Const(size as i32),
                I::I32Store(at(4)),
            ]);
            for (i, (t, o)) in values.iter().zip(places).enumerate() {
                let v = I::LocalGet(i as u32 + 1);
                if exception(*t) {
                    let pack = m.helper(Helper::Pack);
                    c.extend([
                        v,
                        I::GlobalGet(frame),
                        I::I32Const(o as i32),
                        I::I32Add,
                        I::Call(pack),
                    ])
                } else {
                    c.extend([I::GlobalGet(frame), v, store(*t, o)])
                }
            }
            ([&[i32], values.as_slice()].concat(), vec![], vec![])
        }
        Helper::Load(values) => {
            let (places, size) = layout(values.iter().copied());
            c.extend([
                I::GlobalGet(frame),
                I::LocalTee(0),
                I::I32Const(size as i32),
                I::I32Add,
                I::GlobalSet(frame),
            ]);
            for (t, o) in values.iter().zip(places) {
                c.push(I::LocalGet(0));
                if exception(*t) {
                    let unpack = m.helper(Helper::Unpack);
                    c.extend([I::I32Const(o as i32), I::I32Add, I::Call(unpack)])
                } else {
                    c.push(load(*t, o))
                }
            }
            (vec![], values.clone(), vec![i32])
        }
        // An exception to the address: its tag's number and 1, or 0 for none; its payload 8 further
        // on.
        Helper::Pack => {
            c.extend([
                I::LocalGet(1),
                I::I32Const(0),
                I::I32Store(at(0)),
                I::LocalGet(0),
                I::RefIsNull,
                I::If(NONE),
                I::Return,
                I::End,
            ]);
            for (tag, p) in payloads {
                let l = if p == i32 { 2 } else { 3 };
                let catch = vec![
                    we::Catch::One { tag, label: 0 },
                    we::Catch::All { label: 1 },
                ];
                c.extend([
                    I::Block(NONE),
                    I::Block(we::BlockType::Result(value(p))),
                    I::TryTable(NONE, catch.into()),
                    I::LocalGet(0),
                    I::ThrowRef,
                    I::End,
                    I::Unreachable,
                    I::End,
                ]);
                c.extend([
                    I::LocalSet(l),
                    I::LocalGet(1),
                    I::I32Const(tag as i32 + 1),
                    I::I32Store(at(0)),
                    I::LocalGet(1),
                    I::LocalGet(l),
                    store(p, 8),
                    I::Return,
                    I::End,
                ]);
            }
            c.push(I::Unreachable);
            (vec![exn, i32], vec![], vec![i32, i64])
        }
        Helper::Unpack => {
            c.extend([
                I::LocalGet(0),
                I::I32Load(at(0)),
                I::I32Eqz,
                I::If(NONE),
                I::RefNull(EXN),
                I::Return,
                I::End,
            ]);
            for (tag, p) in payloads {
                c.extend([
                    I::LocalGet(0),
                    I::I32Load(at(0)),
                    I::I32Const(tag as i32 + 1),
                    I::I32Eq,
                    I::If(NONE),
                    I::Block(we::BlockType::FunctionType(w.ty(&[], &[p, exn]))),
                    I::TryTable(NONE, vec![we::Catch::OneRef { tag, label: 0 }].into()),
                ]);
                c.extend([
                    I::LocalGet(0),
                    load(p, 8),
                    I::Throw(tag),
                    I::End,
                    I::Unreachable,
                    I::End,
                    I::LocalSet(1),
                    I::Drop,
                    I::LocalGet(1),
                    I::Return,
                    I::End,
                ]);
            }
            c.push(I::Unreachable);
            (vec![i32], vec![exn], vec![exn])
        }
    };
    (
        w.ty(&takes, &gives),
        function(locals.iter().map(|t| (1, value(*t))).collect(), &c),
    )
}
