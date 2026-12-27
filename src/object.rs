//! The one object that `wasm-ld -r` leaves: its sections, and its "linking" section, which names
//! every function and every piece of data, and says which places in the code and the data depend on
//! them.
use anyhow::{Context, Result};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use wasmparser::{self as wp, RelocationEntry, SymbolFlags as F};

/// What a name stands for: a function, a global, a tag, each by its number in the object; a piece
/// of data; or something that no other file can name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Function(u32),
    Data {
        segment: usize,
        offset: u64,
        size: u64,
    },
    ForeignData,
    Global(u32),
    Tag(u32),
    Other,
}

#[derive(Clone, Debug)]
pub struct Symbol<'a> {
    pub name: &'a str,
    pub flags: F,
    pub kind: Kind,
}
impl Symbol<'_> {
    pub fn defined(&self) -> bool {
        !self.flags.contains(F::UNDEFINED)
    }
    pub fn local(&self) -> bool {
        self.flags.contains(F::BINDING_LOCAL)
    }
    pub fn weak(&self) -> bool {
        self.flags.contains(F::BINDING_WEAK)
    }
    pub fn hidden(&self) -> bool {
        self.flags.contains(F::VISIBILITY_HIDDEN)
    }
    pub fn tls(&self) -> bool {
        self.flags.contains(F::TLS)
    }
}

pub struct Segment<'a> {
    pub name: &'a str,
    pub align: u64,
    pub flags: wp::SegmentFlags,
    pub bytes: &'a [u8],
    start: usize,
}

#[derive(Default)]
pub struct Object<'a> {
    bytes: &'a [u8],
    pub types: Vec<wp::FuncType>,
    pub imports: Vec<wp::Import<'a>>,
    pub imported: u32,   // imported: how many of the imports are functions
    pub funcs: Vec<u32>, // every function's type, the imported ones' first
    pub tags: Vec<wp::TagType>,
    pub globals: Vec<wp::Global<'a>>,
    pub imported_globals: u32,
    pub bodies: Vec<wp::FunctionBody<'a>>,
    pub segments: Vec<Segment<'a>>,
    pub symbols: Vec<Symbol<'a>>,
    pub init: Vec<usize>, // init: the constructors, in the order in which they run
    pub code: Vec<RelocationEntry>,
    pub data: Vec<(usize, u64, RelocationEntry)>, // code: sorted by place in the file; data: segment, place in it
    pub names: std::collections::HashMap<u32, &'a str>,
    pub dead: Vec<bool>, // functions that --gc-sections has taken out (gc.rs); empty: none
}

pub fn read(bytes: &[u8]) -> Result<Object<'_>> {
    let mut o = Object {
        bytes,
        ..Object::default()
    };
    let (mut code_at, mut data_at) = (0, 0);
    let (mut linking, mut relocs) = (None, vec![]);
    for part in wp::Parser::new(0).parse_all(bytes) {
        match part? {
            wp::Payload::TypeSection(r) => {
                for t in r.into_iter_err_on_gc_types() {
                    o.types.push(t?)
                }
            }
            wp::Payload::ImportSection(r) => {
                for i in r.into_imports() {
                    let i = i?;
                    match i.ty {
                        wp::TypeRef::Func(t) => {
                            o.funcs.push(t);
                            o.imported += 1
                        }
                        wp::TypeRef::Global(_) => o.imported_globals += 1,
                        wp::TypeRef::Tag(t) => o.tags.push(t),
                        _ => {}
                    }
                    o.imports.push(i)
                }
            }
            wp::Payload::FunctionSection(r) => {
                for t in r {
                    o.funcs.push(t?)
                }
            }
            wp::Payload::TagSection(r) => {
                for t in r {
                    o.tags.push(t?)
                }
            }
            wp::Payload::GlobalSection(r) => {
                for g in r {
                    o.globals.push(g?)
                }
            }
            wp::Payload::DataSection(r) => {
                data_at = r.range().start;
                for d in r {
                    let d = d?;
                    o.segments.push(Segment {
                        name: "",
                        align: 1,
                        flags: wp::SegmentFlags::empty(),
                        bytes: d.data,
                        start: d.data.as_ptr() as usize - bytes.as_ptr() as usize,
                    })
                }
            }
            wp::Payload::CodeSectionStart { range, .. } => code_at = range.start,
            wp::Payload::CodeSectionEntry(b) => o.bodies.push(b),
            wp::Payload::CustomSection(c) => match c.as_known() {
                wp::KnownCustom::Linking(l) => linking = Some(l),
                wp::KnownCustom::Reloc(r) if matches!(c.name(), "reloc.CODE" | "reloc.DATA") => {
                    relocs.push((c.name(), r))
                }
                // (After a second -r wasm-ld counts names that it doesn't write, those of functions
                // whose place others took.  Names are only for messages and for who debugs.)
                wp::KnownCustom::Name(n) => {
                    for s in n {
                        if let Ok(wp::Name::Function(m)) = s {
                            for n in m.into_iter().map_while(Result::ok) {
                                o.names.insert(n.index, n.name);
                            }
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    for part in linking.context("it is no object: it has no section \"linking\"")? {
        match part? {
            wp::Linking::SegmentInfo(r) => {
                for (i, s) in r.into_iter().enumerate() {
                    let s = s?;
                    let d = &mut o.segments[i];
                    d.name = s.name;
                    d.align = 1 << s.alignment;
                    d.flags = s.flags
                }
            }
            wp::Linking::SymbolTable(r) => {
                for s in r {
                    let s = symbol(&o, s?)?;
                    o.symbols.push(s)
                }
            }
            wp::Linking::InitFuncs(r) => {
                let mut l = r.into_iter().collect::<Result<Vec<_>, _>>()?;
                l.sort_by_key(|f| f.priority);
                o.init = l.iter().map(|f| f.symbol_index as usize).collect()
            }
            _ => {}
        }
    }
    for (name, r) in relocs {
        for e in r.entries() {
            let mut e = e?;
            if name == "reloc.CODE" {
                e.offset += code_at as u32;
                o.code.push(e)
            } else {
                let at = data_at + e.offset as usize;
                let s = o.segments.partition_point(|s| s.start <= at) - 1;
                o.data.push((s, (at - o.segments[s].start) as u64, e))
            }
        }
    }
    o.code.sort_by_key(|e| e.offset);
    by_another_type(&mut o)?;
    versions(&mut o);
    Ok(o)
}
/// NAME@@VERSION, from the assembler's .symver, is NAME for everybody who names no version.  If the
/// object has NAME itself for the same thing, it is one symbol too many: whoever uses it means the
/// other.  (NAME@VERSION is a name of its own: ld.lld reads the version out of it.)
fn versions(o: &mut Object) {
    let default: std::collections::HashMap<&str, u32> = o
        .symbols
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.name.split_once("@@").map(|(n, _)| (n, i as u32)))
        .collect();
    if default.is_empty() {
        return;
    }
    let twice: std::collections::HashMap<u32, u32> = o
        .symbols
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            default
                .get(s.name)
                .filter(|d| s.defined() && o.symbols[**d as usize].kind == s.kind)
                .map(|d| (i as u32, *d))
        })
        .collect();
    for e in o.code.iter_mut().chain(o.data.iter_mut().map(|d| &mut d.2)) {
        if !matches!(e.ty, wp::RelocationType::TypeIndexLeb) {
            if let Some(d) = twice.get(&e.index) {
                e.index = *d
            }
        }
    }
    for i in o.init.iter_mut() {
        if let Some(d) = twice.get(&(*i as u32)) {
            *i = *d as usize
        }
    }
    for i in twice.keys() {
        o.symbols[*i as usize].kind = Kind::Other
    }
}
/// A function that is called by another type than its own: wasm-ld -r gives such calls a name of
/// their own, signature_mismatch:N:NAME, with the caller's type.  Here they become calls of NAME
/// again; that the call's type is another one shows where its code is written (code.rs).
fn by_another_type(o: &mut Object) -> Result<()> {
    const PREFIX: &str = "signature_mismatch:";
    if !o.symbols.iter().any(|s| s.name.starts_with(PREFIX)) {
        return Ok(());
    }
    let own: std::collections::HashMap<&str, u32> = o
        .symbols
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.local() && matches!(s.kind, Kind::Function(_)))
        .map(|(i, s)| (s.name, i as u32))
        .collect();
    let mut means = std::collections::HashMap::new();
    for (i, s) in o.symbols.iter().enumerate() {
        if let Some(name) = s.name.strip_prefix(PREFIX) {
            let name = name.split_once(':').context("a strange name")?.1;
            means.insert(
                i as u32,
                *own.get(name)
                    .with_context(|| format!("no function {name}"))?,
            );
        }
    }
    for e in o.code.iter_mut().chain(o.data.iter_mut().map(|d| &mut d.2)) {
        if let Some(s) = means.get(&e.index) {
            if !matches!(e.ty, wp::RelocationType::TypeIndexLeb) {
                e.index = *s
            }
        }
    }
    for i in means.keys() {
        o.symbols[*i as usize].kind = Kind::Other
    }
    Ok(())
}
fn symbol<'a>(o: &Object<'a>, s: wp::SymbolInfo<'a>) -> Result<Symbol<'a>> {
    // The name of what is not defined here stands in the list of imports, unless the symbol has one
    // of its own.
    let imported = |name: Option<&'a str>, index: u32, is: fn(&wp::TypeRef) -> bool| {
        name.or_else(|| {
            o.imports
                .iter()
                .filter(|i| is(&i.ty))
                .nth(index as usize)
                .map(|i| i.name)
        })
        .context("a symbol without a name")
    };
    Ok(match s {
        wp::SymbolInfo::Func { flags, index, name } => Symbol {
            name: imported(name, index, |t| matches!(t, wp::TypeRef::Func(_)))?,
            flags,
            kind: Kind::Function(index),
        },
        wp::SymbolInfo::Global { flags, index, name } => Symbol {
            name: imported(name, index, |t| matches!(t, wp::TypeRef::Global(_)))?,
            flags,
            kind: Kind::Global(index),
        },
        wp::SymbolInfo::Event { flags, index, name } => Symbol {
            name: imported(name, index, |t| matches!(t, wp::TypeRef::Tag(_)))?,
            flags,
            kind: Kind::Tag(index),
        },
        wp::SymbolInfo::Data {
            flags,
            name,
            symbol,
        } => Symbol {
            name,
            flags,
            kind: symbol.map_or(Kind::ForeignData, |d| Kind::Data {
                segment: d.index as usize,
                offset: d.offset as u64,
                size: d.size as u64,
            }),
        },
        wp::SymbolInfo::Table { flags, .. } | wp::SymbolInfo::Section { flags, .. } => Symbol {
            name: "",
            flags,
            kind: Kind::Other,
        },
    })
}
/// The names that the objects in an archive define for others.  A thin archive has only its
/// members' paths, counted from where it lies: "/N" is the one that begins at byte N of the member
/// "//".
pub fn archive_names(path: &Path) -> Result<Vec<String>> {
    let bytes = std::fs::read(path)?;
    let thin = bytes.starts_with(b"!<thin>\n");
    let (mut names, mut at, mut long) = (vec![], 8, &b""[..]);
    if !thin && !bytes.starts_with(b"!<arch>\n") {
        return Ok(names);
    }
    while let Some(head) = bytes.get(at..at + 60) {
        let number =
            |field: &[u8]| -> Result<usize> { Ok(std::str::from_utf8(field)?.trim().parse()?) };
        let size = number(&head[48..58])?;
        at += 60;
        let elsewhere = thin && head[1].is_ascii_digit();
        let member = if elsewhere {
            let name = long.get(number(&head[1..16])?..).context("no such name")?;
            let name = &name[..name
                .windows(2)
                .position(|w| w == b"/\n")
                .context("a name without an end")?];
            std::fs::read(
                path.with_file_name("")
                    .join(std::ffi::OsStr::from_bytes(name)),
            )?
        } else {
            let m = bytes.get(at..at + size).context("it is cut off")?;
            at += size.next_multiple_of(2);
            if head.starts_with(b"//") {
                long = m
            }
            m.to_vec()
        };
        if member.starts_with(b"\0asm") {
            names.extend(
                read(&member)?
                    .symbols
                    .iter()
                    .filter(|s| s.defined() && !s.local())
                    .map(|s| s.name.to_string()),
            )
        }
    }
    Ok(names)
}
impl<'a> Object<'a> {
    /// Is it a function that the kernel gives (an import from another module than "env", such as
    /// linux.syscall), and not another file?
    pub fn from_kernel(&self, f: u32) -> bool {
        f < self.imported
            && self
                .imports
                .iter()
                .filter(|i| matches!(i.ty, wp::TypeRef::Func(_)))
                .nth(f as usize)
                .unwrap()
                .module
                != "env"
    }
    pub fn type_of(&self, f: u32) -> u32 {
        self.funcs[f as usize]
    }
    /// The type by which the call at this place in the code calls: that of the function whose
    /// number stands there, in five bytes.
    pub fn called_as(&self, e: &RelocationEntry) -> &wp::FuncType {
        let at = e.offset as usize;
        &self.types[self.type_of(
            self.bytes[at..at + 5]
                .iter()
                .rev()
                .fold(0, |n, b| n << 7 | (b & 127) as u32),
        ) as usize]
    }
}
/// The relocations that lie in this part of the file.
pub fn within<'r>(
    all: &'r [RelocationEntry],
    range: std::ops::Range<usize>,
) -> &'r [RelocationEntry] {
    let at = |x: usize| all.partition_point(|e| (e.offset as usize) < x);
    &all[at(range.start)..at(range.end)]
}
