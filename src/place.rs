//! Where everything lies, but for the code: the work of ld.lld, the ELF linker, which we ask twice.
//!
//! First with the names alone: which of them does another file give, or may it give in our place?
//! So -shared, visibility, version scripts, -Bsymbolic, --as-needed and the order of the libraries
//! mean exactly what they mean elsewhere.  Then with an ordinary ELF object that has all of the
//! data: out of that comes the finished ELF file.  In both a function is one byte in a segment
//! without contents, at 4 GiB + its place in the file's part of the table: an address below 4 GiB
//! counts from the memory base, one from there on from the table base.
use crate::code::{asks_type, Own, Places};
use crate::elf::{
    self, Is, Reloc, Section, ABS64, ALLOC, EXEC, FINI_ARRAY, FUNCTIONS, INIT_ARRAY, MERGE, NOBITS,
    PREINIT_ARRAY, PREL32, PROGBITS, STRINGS, TLS, WRITE,
};
use crate::object::{Kind, Object, Symbol};
use anyhow::{bail, Context, Result};
use std::collections::{BTreeSet, HashMap, HashSet};
use wasmparser::{RelocationType as R, SegmentFlags};

/// The ELF file's layout.  What ld.so reads first, then what the program may write, then the
/// functions.
pub const SCRIPT: &str = "PHDRS { headers PT_PHDR PHDRS; interp PT_INTERP; names PT_LOAD FILEHDR PHDRS FLAGS(4); data PT_LOAD FLAGS(6); functions PT_LOAD FLAGS(5); dynamic PT_DYNAMIC; tls PT_TLS; stack PT_GNU_STACK FLAGS(6); }
SECTIONS {
	. = SIZEOF_HEADERS;
	.interp : { *(.interp) } :names :interp
	.dynsym : { *(.dynsym) } :names
	.gnu.version : { *(.gnu.version) }
	.gnu.version_d : { *(.gnu.version_d) }
	.gnu.version_r : { *(.gnu.version_r) }
	.gnu.hash : { *(.gnu.hash) }
	.dynstr : { *(.dynstr) }
	.rela.dyn : { *(.rela.dyn) }
	.relr.dyn : { *(.relr.dyn) }
	.dynamic : { *(.dynamic) } :names :dynamic
	. = ALIGN(64);
	.tdata : { *(.tdata) } :data :tls
	.tbss : { *(.tbss) } :data :tls
	.rodata : { *(.rodata .rodata.*) } :data
	.preinit_array : { PROVIDE_HIDDEN(__preinit_array_start = .); *(.preinit_array) PROVIDE_HIDDEN(__preinit_array_end = .); }
	.init_array : { PROVIDE_HIDDEN(__init_array_start = .); *(.init_array) PROVIDE_HIDDEN(__init_array_end = .); }
	.fini_array : { PROVIDE_HIDDEN(__fini_array_start = .); *(SORT_BY_INIT_PRIORITY(.fini_array.*)) *(.fini_array) PROVIDE_HIDDEN(__fini_array_end = .); }
	.data : { *(.data) }
	.ask : { *(.ask) }
	.bss : { *(.bss) }
	.slots (NOLOAD) : { *(.slots) }
	PROVIDE_HIDDEN(_end = .); PROVIDE_HIDDEN(end = .);
	. = 0x100000000;
	.functions (NOLOAD) : { *(.functions) } :functions
}
";
/// For a file that names no dynamic linker.
pub fn script(interpreter: bool) -> String {
    if interpreter {
        SCRIPT.into()
    } else {
        SCRIPT
            .replace(" interp PT_INTERP;", "")
            .replace(" :interp", "")
    }
}

fn like_c(name: &str) -> bool {
    name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
/// Does the symbol concern the ELF linker?  Functions and data do, if the kernel doesn't give them.
fn concerns(o: &Object, s: &Symbol) -> bool {
    match s.kind {
        Kind::Function(f) => f == u32::MAX || !o.from_kernel(f),
        Kind::Data { .. } | Kind::ForeignData => true,
        _ => false,
    }
}
fn described(s: &Symbol) -> elf::Symbol {
    let is = match s.kind {
        _ if s.tls() => Is::Tls,
        Kind::Function(_) => Is::Function,
        _ => Is::Object,
    };
    elf::Symbol {
        name: s.name.into(),
        local: s.local(),
        weak: s.weak(),
        hidden: s.hidden(),
        is,
        ..Default::default()
    }
}

/// Whose is a symbol?  In foreign: another file gives it, or may give it in our place.  In nobodys:
/// nobody does, it is weak, its address is 0.  The rest is ours, or the linker's own.
pub struct Names {
    pub foreign: HashSet<usize>,
    pub nobodys: HashSet<usize>,
    exported: BTreeSet<u32>,
    pub others: Vec<(usize, u32)>,
} // exported: which of our functions other files can call; others: names that --defsym has made for our functions
/// Before --gc-sections: the symbols that this file gives to others, for which ld.lld is asked once
/// more, and its entry.
pub fn given(
    o: &Object,
    entry: &str,
    lld: impl Fn(&str, Vec<u8>, &str) -> Result<elf::File>,
) -> Result<Vec<usize>> {
    let mut sections = vec![Section::new(".data", PROGBITS, ALLOC | WRITE)];
    sections[0].room(8, 8);
    let mine = |s: &Symbol| s.defined() && !s.local() && concerns(o, s);
    let symbols: Vec<elf::Symbol> = o
        .symbols
        .iter()
        .filter(|s| mine(s))
        .map(|s| elf::Symbol {
            section: Some(0),
            is: Is::Object,
            ..described(s)
        })
        .collect();
    let f = lld("given.o", elf::object(&sections, &symbols), "given.elf")?;
    let given: HashSet<String> = f
        .dynsym()
        .into_iter()
        .filter(|(_, _, here)| *here)
        .map(|(name, ..)| name.to_string())
        .collect();
    let base = |n: &str| n.split('@').next().unwrap().to_string();
    Ok(o.symbols
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            mine(s) && (s.name == entry || given.contains(s.name) || given.contains(&base(s.name)))
        })
        .map(|(i, _)| i)
        .collect())
}
/// The first link, of the names alone.
pub fn names(
    o: &Object,
    get_addr: Option<usize>,
    lld: impl Fn(&str, Vec<u8>, &str) -> Result<elf::File>,
) -> Result<Names> {
    let mut sections = vec![
        Section::new(".functions", NOBITS, ALLOC | EXEC),
        Section::new(".data", PROGBITS, ALLOC | WRITE),
        Section::new(".tdata", PROGBITS, ALLOC | WRITE | TLS),
        Section::new(".ask", PROGBITS, ALLOC | WRITE),
    ];
    sections[0].size = o.bodies.len() as u64;
    sections[1].room(8, 8);
    sections[2].room(8, 8);
    // For a section with a name like C's the linker defines __start_NAME and __stop_NAME.
    for n in o
        .segments
        .iter()
        .map(|s| s.name)
        .filter(|n| like_c(n))
        .collect::<BTreeSet<_>>()
    {
        let mut s = Section::new(n, PROGBITS, ALLOC | WRITE);
        s.room(8, 8);
        sections.push(s)
    }
    let (mut symbols, mut asked) = (vec![], vec![]);
    let users = users(o);
    // (An undefined symbol that nobody uses is only a mention: of _setjmp, for example, whose calls
    // the compiler replaces.)
    for (i, s) in o.symbols.iter().enumerate().filter(|(i, s)| {
        concerns(o, s)
            && !s.local()
            && (s.defined() || users.contains_key(i) || get_addr == Some(*i))
    }) {
        let mut e = described(s);
        if s.defined() {
            (e.section, e.value) = match s.kind {
                Kind::Function(f) => (Some(0), (f - o.imported) as u64),
                _ if s.tls() => (Some(2), 0),
                _ => (Some(1), 0),
            }
        }
        // One word with the symbol's address: what kind of relocation is left of it?  The word
        // belongs to who uses the symbol, so that a message about a missing one says that.
        let at = sections[3].room(8, 8);
        sections[3].relocs.push(Reloc {
            at,
            kind: ABS64,
            symbol: symbols.len(),
            addend: 0,
        });
        symbols.push(e);
        asked.push(i);
        if let (false, Some(user)) = (s.defined(), users.get(&i)) {
            symbols.push(elf::Symbol {
                name: user.to_string(),
                local: true,
                is: Is::Function,
                section: Some(3),
                value: at,
                size: 8,
                ..Default::default()
            })
        }
    }
    let f = lld("names.o", elf::object(&sections, &symbols), "names.elf")?;
    let (start, _, _) = f.section(".ask").unwrap_or_default();
    let foreign: HashSet<usize> = f
        .relocs()
        .iter()
        .filter(|r| r.2 == ABS64)
        .map(|r| asked[((r.1 - start) / 8) as usize])
        .collect();
    let words = f.words(".ask");
    // (The addresses of what is ours lie in the words themselves: packed relocations.  0 is
    // nobody's, or the beginning of the file.)
    let nobodys = asked
        .iter()
        .enumerate()
        .filter(|(i, s)| {
            words[*i] == 0
                && !foreign.contains(s)
                && o.symbols[**s].name != "__ehdr_start"
                && !o.symbols[**s].tls()
        })
        .map(|(_, s)| *s)
        .collect();
    let others = asked
        .iter()
        .enumerate()
        .filter(|(i, s)| {
            words[*i] >= FUNCTIONS && !o.symbols[**s].defined() && !foreign.contains(s)
        })
        .map(|(i, s)| (*s, (words[i] - FUNCTIONS) as u32 + o.imported))
        .collect();
    let exported = f
        .dynsym()
        .iter()
        .filter(|(_, value, here)| *here && *value >= FUNCTIONS)
        .map(|(_, value, _)| (value - FUNCTIONS) as u32 + o.imported)
        .collect();
    Ok(Names {
        foreign,
        nobodys,
        exported,
        others,
    })
}
/// For each symbol that isn't defined here the first function or piece of data that uses it.
fn users<'a>(o: &'a Object) -> HashMap<usize, &'a str> {
    let mut users = HashMap::new();
    let missing = |s: u32| o.symbols.get(s as usize).is_some_and(|s| !s.defined());
    let mut b = 0;
    for e in &o.code {
        while o
            .bodies
            .get(b)
            .is_some_and(|b| b.range().end <= e.offset as usize)
        {
            b += 1
        }
        if missing(e.index) && !matches!(e.ty, R::TypeIndexLeb) {
            users.entry(e.index as usize).or_insert(
                o.names
                    .get(&(o.imported + b as u32))
                    .copied()
                    .unwrap_or("a function"),
            );
        }
    }
    for (segment, _, e) in &o.data {
        if missing(e.index) {
            users
                .entry(e.index as usize)
                .or_insert(o.segments[*segment].name);
        }
    }
    users
}

/// The second link, of everything but the code: where all of it lies, and the finished ELF file.
pub fn file_of(
    o: &Object,
    names: &Names,
    options: &crate::options::Options,
    get_addr: Option<usize>,
    lld: impl Fn(&str, Vec<u8>, &str) -> Result<elf::File>,
) -> Result<(Places, Vec<u8>)> {
    let (shared, entry) = (options.shared, options.entry.as_str());
    let Names {
        foreign, exported, ..
    } = names;
    let mut p = Places::default();
    let mut sections: Vec<Section> = vec![];
    let mut by_name = HashMap::new();
    let mut section = |sections: &mut Vec<Section>, name: &str, kind, flags| {
        *by_name.entry(name.to_string()).or_insert_with(|| {
            sections.push(Section::new(name, kind, flags));
            sections.len() - 1
        })
    };
    // The data: a section for each kind of it, as an assembler makes them.
    let segments: Vec<(usize, u64)> = o
        .segments
        .iter()
        .map(|s| {
            let zero = s.bytes.iter().all(|b| *b == 0);
            let is = |p: &str| {
                s.name == p
                    || s.name
                        .strip_prefix(p)
                        .is_some_and(|rest| rest.starts_with('.'))
            };
            let i = if s.flags.contains(SegmentFlags::TLS) || is(".tdata") || is(".tbss") {
                if zero && is(".tbss") {
                    section(&mut sections, ".tbss", NOBITS, ALLOC | WRITE | TLS)
                } else {
                    section(&mut sections, ".tdata", PROGBITS, ALLOC | WRITE | TLS)
                }
            } else if s.name == ".interp" {
                section(&mut sections, s.name, PROGBITS, ALLOC)
            }
            // (a library that is a program, too, names its dynamic linker that way: libc.so.6)
            else if zero && is(".bss") {
                section(&mut sections, ".bss", NOBITS, ALLOC | WRITE)
            } else if s.flags.contains(SegmentFlags::STRINGS) {
                section(
                    &mut sections,
                    ".rodata.str",
                    PROGBITS,
                    ALLOC | MERGE | STRINGS,
                )
            } else if is(".fini_array") {
                section(&mut sections, s.name, FINI_ARRAY, ALLOC | WRITE)
            } else if s.name == ".preinit_array" {
                section(&mut sections, s.name, PREINIT_ARRAY, ALLOC | WRITE)
            } else if is(".rodata") {
                section(&mut sections, ".rodata", PROGBITS, ALLOC | WRITE)
            } else if like_c(s.name) {
                section(&mut sections, s.name, PROGBITS, ALLOC | WRITE)
            } else {
                section(&mut sections, ".data", PROGBITS, ALLOC | WRITE)
            };
            let at = if sections[i].kind == NOBITS {
                sections[i].room(s.bytes.len() as u64, s.align)
            } else {
                sections[i].put(s.bytes, s.align)
            };
            (i, at)
        })
        .collect();
    // The functions that need a place in the table: those that others can call, and those whose
    // address is taken.
    let of = |s: usize| match o.symbols[s].kind {
        Kind::Function(f) if o.symbols[s].defined() => Some(f),
        _ => None,
    };
    let mut table = exported.clone();
    table.extend(names.others.iter().map(|x| x.1));
    table.extend(
        o.symbols
            .iter()
            .enumerate()
            .filter(|(_, s)| s.name == entry)
            .filter_map(|(i, _)| of(i)),
    );
    table.extend(o.init.iter().filter_map(|s| of(*s)));
    table.extend(
        o.data
            .iter()
            .filter(|e| e.2.ty == R::TableIndexI64)
            .filter_map(|e| of(e.2.index as usize)),
    );
    table.extend(
        o.code
            .iter()
            .filter(|e| matches!(e.ty, R::TableIndexRelSleb64 | R::GlobalIndexLeb))
            .filter_map(|e| of(e.index as usize)),
    );
    // Those that others can call have two: the entry of the one type first, then the function
    // itself, for who knows its type.
    for f in table {
        p.place.insert(f, p.table.len() as u64);
        p.table.push((f, false));
        if exported.contains(&f) {
            p.table.push((f, true))
        }
    }
    let functions = section(&mut sections, ".functions", NOBITS, ALLOC | EXEC);
    sections[functions].size = p.table.len() as u64;
    let mut symbols = vec![];
    let mut number = HashMap::new();
    let users = users(o);
    for (i, s) in o.symbols.iter().enumerate().filter(|(i, s)| {
        concerns(o, s) && (s.defined() || users.contains_key(i) || get_addr == Some(*i))
    }) {
        let mut e = described(s);
        match s.kind {
            Kind::Function(f) if s.defined() => {
                let Some(k) = p.place.get(&f) else { continue };
                (e.section, e.value, e.size) =
                    (Some(functions), *k, 1 + exported.contains(&f) as u64)
            }
            Kind::Data {
                segment,
                offset,
                size,
            } => {
                (e.section, e.value, e.size) = (
                    Some(segments[segment].0),
                    segments[segment].1 + offset,
                    size,
                )
            }
            _ => {}
        }
        number.insert(i, symbols.len());
        symbols.push(e);
    }
    let there = |s: u32| {
        number
            .get(&(s as usize))
            .copied()
            .with_context(|| format!("no address for {}", o.symbols[s as usize].name))
    };
    for (segment, at, e) in &o.data {
        let kind = match e.ty {
            R::MemoryAddrI64 | R::TableIndexI64 => ABS64,
            R::MemoryAddrLocrelI32 => PREL32,
            _ => bail!(
                "data in {} needs {} as {:?}, which can't be moved",
                o.segments[*segment].name,
                o.symbols[e.index as usize].name,
                e.ty
            ),
        };
        let (i, start) = segments[*segment];
        sections[i].relocs.push(Reloc {
            at: start + at,
            kind,
            symbol: there(e.index)?,
            addend: e.addend,
        });
    }
    if !o.init.is_empty() {
        let i = section(&mut sections, ".init_array", INIT_ARRAY, ALLOC | WRITE);
        for s in &o.init {
            let at = sections[i].room(8, 8);
            sections[i].relocs.push(Reloc {
                at,
                kind: ABS64,
                symbol: there(*s as u32)?,
                addend: 0,
            })
        }
    }
    // The slots: a word for every symbol of another file that the code uses, two for a thread-local
    // variable, and those that a library needs to find its own thread-local data (code.rs, Own).
    let slots = section(&mut sections, ".slots", NOBITS, ALLOC | WRITE);
    let (mut slot, mut pairs) = (vec![], vec![]);
    // A function that is called by its own type, as the library says that gives it here (or as we
    // do, where another file may give it in our place), has a slot of its own for that: with its
    // second place.
    let type_of = |s: usize| match o.symbols[s].kind {
        Kind::Function(f) if o.symbols[s].defined() => Some(&o.types[o.type_of(f) as usize]),
        Kind::Function(_) => options.given.get(o.symbols[s].name)?.as_ref(),
        _ => None,
    };
    let (mut used, mut direct) = (BTreeSet::new(), BTreeSet::new());
    for e in o
        .code
        .iter()
        .filter(|e| foreign.contains(&(e.index as usize)))
    {
        let s = e.index as usize;
        match e.ty {
            R::FunctionIndexLeb => {
                if type_of(s) == Some(o.called_as(e)) {
                    direct.insert(s);
                } else {
                    used.insert(s);
                }
            }
            R::GlobalIndexLeb => {
                used.insert(s);
            }
            _ => {}
        }
    }
    if let Some(s) = get_addr.filter(|s| foreign.contains(s)) {
        if type_of(s) == Some(&asks_type()) {
            direct.insert(s);
        } else {
            used.insert(s);
        }
    }
    let own = segments.iter().any(|(i, _)| sections[*i].flags & TLS != 0);
    let asks = |name: &str| {
        o.code.iter().any(|e| {
            e.ty == R::GlobalIndexLeb
                && matches!(o.symbols[e.index as usize].kind, Kind::Global(_))
                && o.symbols[e.index as usize].name == name
        })
    };
    let (mut distance, mut words) = (None, None);
    if let (Some(s), true, true) = (get_addr, own, shared) {
        // (Their relocations name no symbol.  Until ld.lld has made them they name that of
        // __tls_get_addr, which is another file's.)
        let mut word = |size| -> Result<u64> {
            let at = sections[slots].room(size, 8);
            sections[slots].relocs.push(Reloc {
                at,
                kind: ABS64,
                symbol: there(s as u32)?,
                addend: 0,
            });
            Ok(at)
        };
        if asks("__tls_static_base") {
            distance = Some(word(8)?)
        }
        if asks("__tls_base") || distance.is_none() {
            words = Some(word(16)?)
        }
    }
    // A program's lie where the thread pointer points only if they begin at a multiple of their
    // alignment.
    let mut tls = sections
        .iter_mut()
        .filter(|s| s.flags & TLS != 0)
        .collect::<Vec<_>>();
    if let Some(most) = tls.iter().map(|s| s.align).max() {
        tls.iter_mut().for_each(|s| s.align = most)
    }
    for s in used {
        let (tls, symbol) = (o.symbols[s].tls(), there(s as u32)?);
        let at = sections[slots].room(if tls { 16 } else { 8 }, 8);
        slot.push((s, at));
        if tls {
            pairs.push(at)
        }
        for at in [at, at + 8].iter().take(1 + tls as usize) {
            sections[slots].relocs.push(Reloc {
                at: *at,
                kind: ABS64,
                symbol,
                addend: 0,
            })
        }
    }
    let direct = direct
        .into_iter()
        .map(|s| {
            let at = sections[slots].room(8, 8);
            sections[slots].relocs.push(Reloc {
                at,
                kind: ABS64,
                symbol: there(s as u32)?,
                addend: 1,
            });
            Ok((s, at))
        })
        .collect::<Result<Vec<_>>>()?;
    // The linker writes the address of everything that the code uses into a section of its own,
    // which is not part of the finished file.
    symbols.push(elf::Symbol {
        name: "slots".into(),
        local: true,
        section: Some(slots),
        ..Default::default()
    });
    let first = symbols.len() - 1;
    let asked: BTreeSet<usize> = o
        .code
        .iter()
        .filter(|e| {
            matches!(e.ty, R::MemoryAddrRelSleb64 | R::MemoryAddrTlsSleb64)
                || !foreign.contains(&(e.index as usize))
                    && e.ty == R::GlobalIndexLeb
                    && matches!(
                        o.symbols[e.index as usize].kind,
                        Kind::Data { .. } | Kind::ForeignData
                    )
        })
        .map(|e| e.index as usize)
        .collect();
    let answers = section(&mut sections, ".answers", PROGBITS, 0);
    for s in asked
        .iter()
        .map(|s| there(*s as u32))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .chain(first..symbols.len())
    {
        let at = sections[answers].room(8, 8);
        sections[answers].relocs.push(Reloc {
            at,
            kind: ABS64,
            symbol: s,
            addend: 0,
        })
    }

    let mut f = lld("data.o", elf::object(&sections, &symbols), "data.elf")?;
    let mut answers = f.words(".answers");
    let start = answers.pop().context("no answers")?;
    p.address = asked.into_iter().zip(answers).collect();
    p.slot = slot.into_iter().map(|(s, at)| (s, start + at)).collect();
    p.direct = direct
        .into_iter()
        .map(|(s, at)| (s, (start + at, type_of(s).unwrap().clone())))
        .collect();
    p.get_addr = get_addr;
    p.own = Own {
        program: own && !shared,
        distance: distance.map(|d| start + d),
        words: words.map(|w| start + w),
    };
    // What ELF's linkers make themselves and we can only describe by its effect gets its name now.
    // A slot that the code only calls through: ld.so may fill it later (lazy binding).
    let slot_symbol: HashMap<u64, (usize, bool)> = p
        .slot
        .iter()
        .map(|(s, at)| (*at, (*s, false)))
        .chain(p.direct.iter().map(|(s, (at, _))| (*at, (*s, true))))
        .collect();
    let taken: HashSet<usize> = o
        .code
        .iter()
        .filter(|e| e.ty == R::GlobalIndexLeb)
        .map(|e| e.index as usize)
        .collect();
    for (at, place, _, symbol, _) in f.relocs() {
        if let Some((s, direct)) = slot_symbol.get(&place) {
            let kind = if !direct
                && (taken.contains(s) || !matches!(o.symbols[*s].kind, Kind::Function(_)))
            {
                elf::GLOB_DAT
            } else {
                elf::JUMP_SLOT
            };
            f.bytes[at as usize + 8..at as usize + 16]
                .copy_from_slice(&((symbol as u64) << 32 | kind as u64).to_le_bytes())
        }
    }
    // DT_RELACOUNT would have ld.so add the memory base to so many words without looking, but some
    // of them can be functions.
    if let Some((_, at, size)) = f.section(".dynamic") {
        for i in (0..size).step_by(16) {
            if f.u64(at + i) == 0x6ffffff9 {
                let v = (at + i + 8) as usize;
                f.bytes[v..v + 8].fill(0)
            }
        }
    }
    let bound: HashSet<u64> = f
        .relocs()
        .iter()
        .filter(|r| r.3 != 0)
        .map(|r| r.1)
        .collect();
    if let Some((_, (s, _))) = slot_symbol.iter().find(|(at, _)| !bound.contains(at)) {
        bail!(
            "{}: the two links don't agree about whose it is",
            o.symbols[*s].name
        )
    }
    // So do the words for thread-local data.
    let mut named: HashMap<u64, (u32, bool)> = pairs
        .iter()
        .flat_map(|pair| {
            [
                (start + pair, (elf::DTPMOD64, true)),
                (start + pair + 8, (elf::DTPREL64, true)),
            ]
        })
        .collect();
    named.extend(p.own.distance.map(|d| (d, (elf::TPREL64, false))));
    named.extend(p.own.words.map(|w| (w, (elf::DTPMOD64, false))));
    for (at, place, _, symbol, _) in f.relocs() {
        if let Some((kind, by_name)) = named.get(&place) {
            f.bytes[at as usize + 8..at as usize + 16].copy_from_slice(
                &(if *by_name { (symbol as u64) << 32 } else { 0 } | *kind as u64).to_le_bytes(),
            )
        }
    }
    Ok((p, f.finish()?))
}
