//! What is in a finished file.  This reads it without the linker's own code: a file that both
//! misunderstand in the same way would look right.
use std::collections::HashMap;
use wasmparser as wp;

pub const FUNCTIONS: u64 = 1 << 32; // what is a function's address and not one of data
pub const NEEDED: u64 = 1;
pub const SONAME: u64 = 14;
pub const RPATH: u64 = 15;
pub const RUNPATH: u64 = 29;
pub const FLAGS: u64 = 30;
pub const FLAGS_1: u64 = 0x6ffffffb;
/// Relocations.
pub const ABS64: u32 = 257;
pub const GLOB_DAT: u32 = 1025;
pub const JUMP_SLOT: u32 = 1026;
pub const RELATIVE: u32 = 1027;
pub const DTPMOD64: u32 = 1028;
pub const DTPREL64: u32 = 1029;
pub const TPREL64: u32 = 1030;

#[derive(Clone, Debug)]
pub struct Section {
    pub name: String,
    pub kind: u32,
    pub flags: u64,
    pub addr: u64,
    pub at: u64,
    pub size: u64,
    pub link: u32,
    pub info: u32,
    pub align: u64,
    pub entry: u64,
}
#[derive(Clone, Debug)]
pub struct Segment {
    pub kind: u32,
    pub flags: u32,
    pub at: u64,
    pub addr: u64,
    pub bytes: u64,
    pub size: u64,
    pub align: u64,
}
/// kind: 1 an object, 2 a function, 6 thread-local.  Bind: 1 global, 2 weak.  Version: as nm writes
/// it, @V, or @@V for the default one.
#[derive(Clone, Debug, PartialEq)]
pub struct Symbol {
    pub name: String,
    pub version: String,
    pub kind: u8,
    pub bind: u8,
    pub other: u8,
    pub here: bool,
    pub value: u64,
    pub size: u64,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Reloc {
    pub at: u64,
    pub kind: u32,
    pub symbol: String,
    pub addend: i64,
}

pub struct Elf {
    pub bytes: Vec<u8>,
    pub sections: Vec<Section>,
    pub segments: Vec<Segment>,
    pub entry: u64,
}
impl Elf {
    pub fn read(bytes: Vec<u8>) -> Elf {
        assert_eq!(&bytes[..7], b"\x7fELF\x02\x01\x01");
        let mut e = Elf {
            bytes,
            sections: vec![],
            segments: vec![],
            entry: 0,
        };
        assert_eq!(
            (e.u16(16), e.u16(18)),
            (3, 183),
            "a file that can be moved, for arm64"
        );
        e.entry = e.u64(24);
        let (at, n) = (e.u64(32), e.u16(56));
        e.segments = (0..n as u64)
            .map(|i| at + i * 56)
            .map(|o| Segment {
                kind: e.u32(o),
                flags: e.u32(o + 4),
                at: e.u64(o + 8),
                addr: e.u64(o + 16),
                bytes: e.u64(o + 32),
                size: e.u64(o + 40),
                align: e.u64(o + 48),
            })
            .collect();
        let (at, n, names) = (e.u64(40), e.u16(60) as u64, e.u16(62) as u64);
        let names = e.u64(at + names * 64 + 24);
        e.sections = (0..n)
            .map(|i| at + i * 64)
            .map(|o| Section {
                name: e.string(names + e.u32(o) as u64),
                kind: e.u32(o + 4),
                flags: e.u64(o + 8),
                addr: e.u64(o + 16),
                at: e.u64(o + 24),
                size: e.u64(o + 32),
                link: e.u32(o + 40),
                info: e.u32(o + 44),
                align: e.u64(o + 48),
                entry: e.u64(o + 56),
            })
            .collect();
        e
    }
    pub fn u16(&self, at: u64) -> u16 {
        u16::from_le_bytes(self.bytes[at as usize..][..2].try_into().unwrap())
    }
    pub fn u32(&self, at: u64) -> u32 {
        u32::from_le_bytes(self.bytes[at as usize..][..4].try_into().unwrap())
    }
    pub fn u64(&self, at: u64) -> u64 {
        u64::from_le_bytes(self.bytes[at as usize..][..8].try_into().unwrap())
    }
    pub fn string(&self, at: u64) -> String {
        let b = &self.bytes[at as usize..];
        String::from_utf8(b[..b.iter().position(|b| *b == 0).unwrap()].to_vec()).unwrap()
    }
    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }
    pub fn segment(&self, kind: u32) -> Option<&Segment> {
        self.segments.iter().find(|s| s.kind == kind)
    }
    /// Where in the file the byte of this address lies; none if it is one of those that begin as 0.
    fn place(&self, addr: u64) -> Option<u64> {
        let s = self
            .segments
            .iter()
            .find(|s| s.kind == 1 && (s.addr..s.addr + s.size).contains(&addr))
            .unwrap_or_else(|| panic!("{addr:#x} is in no segment"));
        (addr < s.addr + s.bytes).then(|| s.at + addr - s.addr)
    }
    pub fn word(&self, addr: u64) -> u64 {
        self.place(addr).map_or(0, |p| self.u64(p))
    }
    pub fn int(&self, addr: u64) -> i32 {
        self.place(addr).map_or(0, |p| self.u32(p) as i32)
    }

    pub fn dynamic(&self) -> Vec<(u64, u64)> {
        let s = self.segment(2).expect("no PT_DYNAMIC");
        (0..s.bytes / 16)
            .map(|i| (self.u64(s.at + i * 16), self.u64(s.at + i * 16 + 8)))
            .take_while(|d| d.0 != 0)
            .collect()
    }
    pub fn tag(&self, tag: u64) -> Option<u64> {
        self.dynamic().iter().find(|d| d.0 == tag).map(|d| d.1)
    }
    /// The names behind a tag of .dynamic: NEEDED, SONAME, RUNPATH.
    pub fn named(&self, tag: u64) -> Vec<String> {
        let strings = self.tag(5).map(|a| self.place(a).unwrap()).unwrap();
        self.dynamic()
            .iter()
            .filter(|d| d.0 == tag)
            .map(|d| self.string(strings + d.1))
            .collect()
    }

    /// The dynamic symbols, without the first, which is none.
    pub fn symbols(&self) -> Vec<Symbol> {
        let Some(s) = self.section(".dynsym") else {
            return vec![];
        };
        let strings = self.section(".dynstr").unwrap().at;
        let versions = self.versions();
        (0..s.size / 24)
            .map(|i| (i, s.at + i * 24))
            .map(|(i, o)| {
                let v = self
                    .section(".gnu.version")
                    .map_or(1, |v| self.u16(v.at + i * 2));
                let version = if v & 0x7fff > 1 {
                    format!(
                        "{}{}",
                        if v & 0x8000 == 0 && self.u16(o + 6) != 0 {
                            "@@"
                        } else {
                            "@"
                        },
                        versions[&(v & 0x7fff)]
                    )
                } else {
                    String::new()
                };
                Symbol {
                    name: self.string(strings + self.u32(o) as u64),
                    version,
                    kind: self.bytes[o as usize + 4] & 15,
                    bind: self.bytes[o as usize + 4] >> 4,
                    other: self.bytes[o as usize + 5],
                    here: self.u16(o + 6) != 0,
                    value: self.u64(o + 8),
                    size: self.u64(o + 16),
                }
            })
            .collect()
    }
    /// The versions that the file gives, and those that it wants from others.
    fn versions(&self) -> HashMap<u16, String> {
        let strings = self.section(".dynstr").unwrap().at;
        let mut all = HashMap::new();
        if let Some(s) = self.section(".gnu.version_d") {
            let mut o = s.at;
            loop {
                all.insert(
                    self.u16(o + 4),
                    self.string(strings + self.u32(o + self.u32(o + 12) as u64) as u64),
                );
                let next = self.u32(o + 16) as u64;
                if next == 0 {
                    break;
                }
                o += next
            }
        }
        if let Some(s) = self.section(".gnu.version_r") {
            let mut o = s.at;
            loop {
                let mut a = o + self.u32(o + 8) as u64;
                for _ in 0..self.u16(o + 2) {
                    all.insert(
                        self.u16(a + 6),
                        self.string(strings + self.u32(a + 8) as u64),
                    );
                    a += self.u32(a + 12) as u64
                }
                let next = self.u32(o + 12) as u64;
                if next == 0 {
                    break;
                }
                o += next
            }
        }
        all
    }
    #[track_caller]
    pub fn symbol(&self, name: &str) -> Symbol {
        self.symbols()
            .into_iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("no symbol {name}"))
    }
    /// What the file gives to others, and what it wants from them: names with their versions,
    /// sorted.
    pub fn gives(&self) -> Vec<String> {
        self.list(true)
    }
    pub fn wants(&self) -> Vec<String> {
        self.list(false)
    }
    fn list(&self, here: bool) -> Vec<String> {
        let mut l: Vec<String> = self
            .symbols()
            .iter()
            .skip(1)
            .filter(|s| s.here == here)
            .map(|s| format!("{}{}", s.name, s.version))
            .collect();
        l.sort();
        l
    }

    /// The relocations that ld.so finds in .rela.dyn.
    pub fn relocs(&self) -> Vec<Reloc> {
        let symbols = self.symbols();
        self.section(".rela.dyn").map_or(vec![], |s| {
            (0..s.size / 24)
                .map(|i| s.at + i * 24)
                .map(|o| Reloc {
                    at: self.u64(o),
                    kind: self.u32(o + 8),
                    symbol: symbols[self.u32(o + 12) as usize].name.clone(),
                    addend: self.u64(o + 16) as i64,
                })
                .collect()
        })
    }
    /// The addresses in .relr.dyn: words to which the base is added.
    pub fn relative(&self) -> Vec<u64> {
        let (mut all, mut next) = (vec![], 0);
        let Some(s) = self.section(".relr.dyn") else {
            return all;
        };
        for i in 0..s.size / 8 {
            let w = self.u64(s.at + i * 8);
            if w & 1 == 0 {
                all.push(w);
                next = w + 8
            } else {
                all.extend(
                    (0..63)
                        .filter(|b| w >> (b + 1) & 1 == 1)
                        .map(|b| next + b * 8),
                );
                next += 63 * 8
            }
        }
        all
    }
    /// The relocation for the word at this address.
    #[track_caller]
    pub fn reloc(&self, at: u64) -> Reloc {
        let all: Vec<Reloc> = self.relocs().into_iter().filter(|r| r.at == at).collect();
        assert_eq!(all.len(), 1, "relocations of {at:#x}");
        all[0].clone()
    }
}

pub struct Function {
    pub name: String,
    pub ty: wp::FuncType,
    pub ops: Vec<String>,
}
/// A module, as far as the tests look at one.  Instructions are what wasmparser calls them, in one
/// word with their numbers: LocalGet { local_index: 0 }.
#[derive(Default)]
pub struct Module {
    pub types: Vec<wp::FuncType>,
    pub imports: Vec<(String, String, wp::TypeRef)>,
    pub functions: Vec<Function>,
    pub table: Vec<u32>,
    pub exports: Vec<String>,
    pub imported: u32,
    pub hints: Vec<String>,
}
impl Module {
    pub fn read(bytes: &[u8]) -> Module {
        wp::Validator::new_with_features(wp::WasmFeatures::all())
            .validate_all(bytes)
            .expect("no valid module");
        let mut m = Module::default();
        let (mut types, mut names, mut hints, mut places) =
            (vec![], HashMap::new(), vec![], vec![]);
        for part in wp::Parser::new(0).parse_all(bytes) {
            match part.unwrap() {
                wp::Payload::TypeSection(r) => {
                    m.types = r.into_iter_err_on_gc_types().map(|t| t.unwrap()).collect()
                }
                wp::Payload::ImportSection(r) => {
                    for i in r.into_imports() {
                        let i = i.unwrap();
                        if let wp::TypeRef::Func(t) = i.ty {
                            types.push(t);
                            m.imported += 1
                        }
                        m.imports.push((i.module.into(), i.name.into(), i.ty))
                    }
                }
                wp::Payload::FunctionSection(r) => types.extend(r.into_iter().map(|t| t.unwrap())),
                wp::Payload::ExportSection(r) => {
                    m.exports = r.into_iter().map(|e| e.unwrap().name.to_string()).collect()
                }
                wp::Payload::ElementSection(r) => {
                    for e in r {
                        let e = e.unwrap();
                        if let wp::ElementKind::Active {
                            table_index: None | Some(0),
                            ..
                        } = e.kind
                        {
                            if let wp::ElementItems::Functions(l) = e.items {
                                m.table.extend(l.into_iter().map(|f| f.unwrap()))
                            }
                        }
                    }
                }
                wp::Payload::CodeSectionEntry(b) => {
                    places.push(b.clone());
                    let n = m.functions.len();
                    let ty = m.types[types[m.imported as usize + n] as usize].clone();
                    m.functions.push(Function {
                        name: String::new(),
                        ty,
                        ops: b
                            .get_operators_reader()
                            .unwrap()
                            .into_iter()
                            .map(|o| format!("{:?}", o.unwrap()))
                            .collect(),
                    })
                }
                wp::Payload::CustomSection(c) => match c.as_known() {
                    wp::KnownCustom::Name(n) => {
                        for s in n {
                            if let Ok(wp::Name::Function(l)) = s {
                                for n in l {
                                    let n = n.unwrap();
                                    names.insert(n.index, n.name.to_string());
                                }
                            }
                        }
                    }
                    wp::KnownCustom::BranchHints(b) => {
                        for f in b {
                            let f = f.unwrap();
                            for h in f.hints {
                                hints.push((f.func, h.unwrap().func_offset))
                            }
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        // What a hint stands at: a branch, and never the middle of something else.
        m.hints = hints
            .iter()
            .map(|(f, at)| {
                let b = &places[(f - m.imported) as usize];
                let op = b
                    .get_operators_reader()
                    .unwrap()
                    .into_iter_with_offsets()
                    .map(|o| o.unwrap())
                    .find(|o| o.1 == b.range().start + *at as usize)
                    .expect("a hint inside of an instruction")
                    .0;
                assert!(
                    matches!(op, wp::Operator::If { .. } | wp::Operator::BrIf { .. }),
                    "a hint at {op:?}"
                );
                format!("{op:?}")
            })
            .collect();
        for (i, f) in m.functions.iter_mut().enumerate() {
            f.name = names.remove(&(m.imported + i as u32)).unwrap_or_default()
        }
        m
    }
    #[track_caller]
    pub fn function(&self, name: &str) -> &Function {
        self.functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| {
                panic!(
                    "no function {name} among {:?}",
                    self.functions.iter().map(|f| &f.name).collect::<Vec<_>>()
                )
            })
    }
    pub fn has(&self, name: &str) -> bool {
        self.functions.iter().any(|f| f.name == name)
    }
    /// The function in this place of the file's part of the table.
    #[track_caller]
    pub fn at(&self, place: u64) -> &Function {
        &self.functions[(self.table[place as usize] - self.imported) as usize]
    }
}

pub struct File {
    pub elf: Elf,
    pub module: Module,
    pub resume: Module,
    pub sections: Vec<String>,
}
impl File {
    pub fn read(bytes: Vec<u8>) -> File {
        let mut sections = vec![];
        let (mut elf, mut resume) = (None, None);
        for part in wp::Parser::new(0).parse_all(&bytes) {
            let part = part.unwrap();
            if let wp::Payload::CustomSection(c) = &part {
                match c.name() {
                    "linux.elf" => {
                        assert_eq!(c.data_offset(), 24, "the ELF file begins at byte 24");
                        elf = Some(Elf::read(c.data().to_vec()))
                    }
                    "resume" => resume = Some(Module::read(c.data())),
                    _ => {}
                }
                sections.push(c.name().to_string())
            } else if let Some((id, _)) = part.as_section() {
                sections.push(id.to_string())
            }
        }
        assert_eq!(
            (
                sections.first().unwrap().as_str(),
                sections.last().unwrap().as_str()
            ),
            ("linux.elf", "resume")
        );
        File {
            module: Module::read(&bytes),
            elf: elf.unwrap(),
            resume: resume.unwrap(),
            sections,
        }
    }
}
