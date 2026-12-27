//! ELF: an object written for ld.lld, and what is read from the file it makes of it.  The machine
//! is arm64, whose C structures and system calls these programs have too; of its relocations we use
//! the ones that every machine has.
use anyhow::{ensure, Context, Result};
use std::collections::HashMap;

/// Where a function's "address" begins: function number k of a file's part of the table is at
/// FUNCTIONS + k.  So one number says which base has to be added to it.
pub const FUNCTIONS: u64 = 1 << 32;
pub const NOBITS: u32 = 8;
pub const PROGBITS: u32 = 1;
pub const INIT_ARRAY: u32 = 14;
pub const FINI_ARRAY: u32 = 15;
pub const PREINIT_ARRAY: u32 = 16;
pub const WRITE: u64 = 1;
pub const ALLOC: u64 = 2;
pub const EXEC: u64 = 4;
pub const MERGE: u64 = 0x10;
pub const STRINGS: u64 = 0x20;
pub const TLS: u64 = 0x400;
/// Relocations of arm64: an address of 64 bits, the distance to one in 32; and in a finished file:
/// the address of data and of a function for a slot, a file's number for __tls_get_addr, an offset
/// in its thread-local data, and the distance of these from the thread pointer.
pub const ABS64: u32 = 257;
pub const PREL32: u32 = 261;
pub const GLOB_DAT: u32 = 1025;
pub const JUMP_SLOT: u32 = 1026;
pub const DTPMOD64: u32 = 1028;
pub const DTPREL64: u32 = 1029;
pub const TPREL64: u32 = 1030;
/// An entry of .dynamic: the name that others need the file by.
const SONAME: u64 = 14;

#[derive(Default)]
pub struct Section {
    pub name: String,
    pub kind: u32,
    pub flags: u64,
    pub align: u64,
    pub size: u64,
    pub bytes: Vec<u8>,
    pub relocs: Vec<Reloc>,
}
pub struct Reloc {
    pub at: u64,
    pub kind: u32,
    pub symbol: usize,
    pub addend: i64,
}
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Is {
    #[default]
    Nothing = 0,
    Object = 1,
    Function = 2,
    Tls = 6,
}
#[derive(Default)]
pub struct Symbol {
    pub name: String,
    pub local: bool,
    pub weak: bool,
    pub hidden: bool,
    pub is: Is,
    pub section: Option<usize>,
    pub value: u64,
    pub size: u64,
}

impl Section {
    pub fn new(name: &str, kind: u32, flags: u64) -> Section {
        Section {
            name: name.into(),
            kind,
            flags,
            align: 1,
            ..Default::default()
        }
    }
    /// Makes room for SIZE bytes, and says where.
    pub fn room(&mut self, size: u64, align: u64) -> u64 {
        let at = self.size.next_multiple_of(align);
        self.align = self.align.max(align);
        self.size = at + size;
        if self.kind != NOBITS {
            self.bytes.resize(self.size as usize, 0)
        }
        at
    }
    pub fn put(&mut self, bytes: &[u8], align: u64) -> u64 {
        let at = self.room(bytes.len() as u64, align);
        if self.kind != NOBITS {
            self.bytes[at as usize..].copy_from_slice(bytes)
        }
        at
    }
}
struct Strings {
    bytes: Vec<u8>,
}
impl Strings {
    fn add(&mut self, s: &str) -> u32 {
        if s.is_empty() {
            return 0;
        }
        let at = self.bytes.len();
        self.bytes.extend(s.as_bytes());
        self.bytes.push(0);
        at as u32
    }
}

/// The object as a file.
pub fn object(sections: &[Section], symbols: &[Symbol]) -> Vec<u8> {
    let mut names = Strings { bytes: vec![0] };
    let mut strings = Strings { bytes: vec![0] };
    let mut out = vec![0; 64];
    let mut heads: Vec<[u64; 10]> = vec![[0; 10]];
    let mut add = |out: &mut Vec<u8>,
                   name: &str,
                   kind: u32,
                   flags: u64,
                   bytes: &[u8],
                   size: u64,
                   link: usize,
                   info: usize,
                   align: u64,
                   entry: u64| {
        out.resize(out.len().next_multiple_of(align.max(1) as usize), 0);
        heads.push([
            names.add(name) as u64,
            kind as u64,
            flags,
            0,
            out.len() as u64,
            size,
            link as u64,
            info as u64,
            align,
            entry,
        ]);
        out.extend(bytes)
    };
    for s in sections {
        add(
            &mut out,
            &s.name,
            s.kind,
            s.flags,
            &s.bytes,
            s.size,
            0,
            0,
            s.align,
            if s.flags & MERGE != 0 { 1 } else { 0 },
        )
    }
    // ELF wants the names that are the file's own first.
    let mut order: Vec<usize> = (0..symbols.len()).collect();
    order.sort_by_key(|&i| !symbols[i].local);
    let mut number = vec![0; symbols.len()];
    let mut table = vec![0; 24];
    for (n, &i) in order.iter().enumerate() {
        let s = &symbols[i];
        number[i] = n as u64 + 1;
        let bind = if s.local {
            0
        } else if s.weak {
            2
        } else {
            1u8
        };
        table.extend(strings.add(&s.name).to_le_bytes());
        table.extend([bind << 4 | s.is as u8, if s.hidden { 2 } else { 0 }]);
        table.extend((s.section.map_or(0, |x| x + 1) as u16).to_le_bytes());
        table.extend(s.value.to_le_bytes());
        table.extend(s.size.to_le_bytes());
    }
    let symtab = 1 + sections.len() + sections.iter().filter(|s| !s.relocs.is_empty()).count();
    for (i, s) in sections
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.relocs.is_empty())
    {
        let mut r = vec![];
        for x in &s.relocs {
            r.extend(x.at.to_le_bytes());
            r.extend((number[x.symbol] << 32 | x.kind as u64).to_le_bytes());
            r.extend(x.addend.to_le_bytes())
        }
        add(
            &mut out,
            &format!(".rela{}", s.name),
            4,
            0x40,
            &r,
            r.len() as u64,
            symtab,
            i + 1,
            8,
            24,
        );
    }
    let own = 1 + symbols.iter().filter(|s| s.local).count();
    add(
        &mut out,
        ".symtab",
        2,
        0,
        &table,
        table.len() as u64,
        symtab + 1,
        own,
        8,
        24,
    );
    add(
        &mut out,
        ".strtab",
        3,
        0,
        &strings.bytes,
        strings.bytes.len() as u64,
        0,
        0,
        1,
        0,
    );
    add(&mut out, ".note.GNU-stack", PROGBITS, 0, &[], 0, 0, 0, 1, 0);
    let at = names.add(".shstrtab");
    let start = out.len();
    out.extend(&names.bytes);
    heads.push([
        at as u64,
        3,
        0,
        0,
        start as u64,
        names.bytes.len() as u64,
        0,
        0,
        1,
        0,
    ]);
    out.resize(out.len().next_multiple_of(8), 0);
    let shoff = out.len() as u64;
    for h in &heads {
        head(&mut out, h)
    }
    out[..16].copy_from_slice(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    for (at, v) in [
        (16, 1u16),
        (18, 183),
        (52, 64),
        (58, 64),
        (60, heads.len() as u16),
        (62, heads.len() as u16 - 1),
    ] {
        out[at..at + 2].copy_from_slice(&v.to_le_bytes())
    } // REL, arm64, sizes and counts
    out[20..24].copy_from_slice(&1u32.to_le_bytes());
    out[40..48].copy_from_slice(&shoff.to_le_bytes());
    out
}
fn head(out: &mut Vec<u8>, h: &[u64; 10]) {
    for (i, v) in h.iter().enumerate() {
        if matches!(i, 0 | 1 | 6 | 7) {
            out.extend((*v as u32).to_le_bytes())
        } else {
            out.extend(v.to_le_bytes())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Something with the sections that `File` reads, made by `object`: a name, a needed library, a
    /// relocation.
    fn library() -> Vec<u8> {
        let mut dynstr = Section::new(".dynstr", PROGBITS, ALLOC);
        dynstr.put(b"\0one\0libtwo.so\0", 1);
        let mut dynsym = Section::new(".dynsym", PROGBITS, ALLOC);
        dynsym.put(&[0; 24], 8);
        dynsym.put(
            &[
                &1u32.to_le_bytes()[..],
                &[0x12, 0],
                &5u16.to_le_bytes(),
                &(FUNCTIONS + 2).to_le_bytes(),
                &1u64.to_le_bytes(),
            ]
            .concat(),
            8,
        );
        let mut dynamic = Section::new(".dynamic", PROGBITS, ALLOC | WRITE);
        dynamic.put(&[1u64, 5, 0, 0].map(u64::to_le_bytes).concat(), 8);
        let mut rela = Section::new(".rela.dyn", PROGBITS, ALLOC);
        rela.put(
            &[8u64, 1 << 32 | ABS64 as u64, 7]
                .map(u64::to_le_bytes)
                .concat(),
            8,
        );
        object(&[dynstr, dynsym, dynamic, rela], &[])
    }
    #[test]
    fn what_is_read() {
        let f = File::read(library()).unwrap();
        assert_eq!(f.dynsym(), [("one".to_string(), FUNCTIONS + 2, true)]);
        let r = f.relocs()[0];
        assert_eq!((r.1, r.2, r.3, r.4), (8, ABS64, 1, 7));
        assert_eq!(f.words(".dynamic"), [1, 5, 0, 0]);
        assert!(f.section(".nothing").is_none() && f.words(".nothing").is_empty());
        let f = File::read(File::read(library()).unwrap().named("a name")).unwrap();
        let (d, strings) = (f.words(".dynamic"), f.section(".dynstr").unwrap().1);
        assert_eq!(
            (d[0], f.string(strings + d[1]).as_str(), &d[2..]),
            (SONAME, "a name", &[1, 5, 0, 0][..])
        );
        let again = File::read(f.bytes).unwrap();
        let bytes = again.bytes.clone();
        assert_eq!(again.named("another"), bytes);
        let f = File::read(File::read(library()).unwrap().finish().unwrap()).unwrap();
        assert_eq!(f.dynsym().len(), 1);
        assert!(f.section(".symtab").is_none() && f.section(".note.GNU-stack").is_none());
    }
    /// A damaged file: an error, or something else than before, but no panic.
    #[test]
    fn a_wrong_byte() {
        let right = library();
        for at in 0..right.len() {
            for byte in [0, 1, 0x7f, 0x80, 0xff] {
                let mut wrong = right.clone();
                wrong[at] = byte;
                if let Ok(f) = File::read(wrong) {
                    f.dynsym();
                    f.relocs();
                    f.words(".dynamic");
                    f.named("name");
                }
            }
            if let Ok(f) = File::read(right[..at].to_vec()) {
                f.dynsym();
                f.named("name");
            }
        }
        assert!(File::read(vec![]).is_err() && File::read(b"\x7fELF\x01\x01".repeat(20)).is_err());
    }
}

/// A file that ld.lld has made.
pub struct File {
    pub bytes: Vec<u8>,
    sections: HashMap<String, [u64; 10]>,
}
impl File {
    pub fn read(bytes: Vec<u8>) -> Result<File> {
        ensure!(
            bytes.len() > 64 && bytes.starts_with(b"\x7fELF\x02\x01"),
            "not an ELF file of 64 bits"
        );
        let mut f = File {
            bytes,
            sections: HashMap::new(),
        };
        // (Every section lies within the file: whoever reads a word or an entry of one relies on
        // it.)
        let (at, count, names) = (f.u64(40), f.u16(60) as u64, f.u16(62) as u64);
        let size = f.bytes.len() as u64;
        let within = |at: u64, n: u64| at.checked_add(n).is_some_and(|end| end <= size);
        ensure!(
            within(at, count * 64) && names < count,
            "the headers of its sections are not where it says"
        );
        let read = |i: u64| {
            let o = at + i * 64;
            [
                f.u32(o) as u64,
                f.u32(o + 4) as u64,
                f.u64(o + 8),
                f.u64(o + 16),
                f.u64(o + 24),
                f.u64(o + 32),
                f.u32(o + 40) as u64,
                f.u32(o + 44) as u64,
                f.u64(o + 48),
                f.u64(o + 56),
            ]
        };
        ensure!(
            (1..count)
                .map(read)
                .all(|h| h[1] == NOBITS as u64 || within(h[4], h[5])),
            "a section lies outside of it"
        );
        let strings = read(names)[4];
        f.sections = (1..count)
            .map(|i| {
                let h = read(i);
                (f.string(strings + h[0]), h)
            })
            .collect();
        Ok(f)
    }
    pub fn u16(&self, at: u64) -> u16 {
        u16::from_le_bytes(self.bytes[at as usize..at as usize + 2].try_into().unwrap())
    }
    pub fn u32(&self, at: u64) -> u32 {
        u32::from_le_bytes(self.bytes[at as usize..at as usize + 4].try_into().unwrap())
    }
    pub fn u64(&self, at: u64) -> u64 {
        u64::from_le_bytes(self.bytes[at as usize..at as usize + 8].try_into().unwrap())
    }
    pub fn string(&self, at: u64) -> String {
        self.bytes
            .get(at as usize..)
            .unwrap_or_default()
            .iter()
            .take_while(|b| **b != 0)
            .map(|b| *b as char)
            .collect()
    }
    /// A section's address, its place in the file and its size.
    pub fn section(&self, name: &str) -> Option<(u64, u64, u64)> {
        self.sections.get(name).map(|h| (h[3], h[4], h[5]))
    }
    /// The 64-bit words of a section.
    pub fn words(&self, name: &str) -> Vec<u64> {
        self.section(name).map_or(vec![], |(_, at, size)| {
            (0..size / 8).map(|i| self.u64(at + i * 8)).collect()
        })
    }
    /// The relocations left for ld.so: where they stand in the file, the place they are for, type,
    /// symbol, addend.
    pub fn relocs(&self) -> Vec<(u64, u64, u32, u32, i64)> {
        self.section(".rela.dyn").map_or(vec![], |(_, at, size)| {
            (0..size / 24)
                .map(|i| at + i * 24)
                .map(|o| {
                    (
                        o,
                        self.u64(o),
                        self.u32(o + 8),
                        self.u32(o + 12),
                        self.u64(o + 16) as i64,
                    )
                })
                .collect()
        })
    }
    /// The dynamic symbols: name, value, whether the file has it itself.
    pub fn dynsym(&self) -> Vec<(String, u64, bool)> {
        let Some((_, strings, _)) = self.section(".dynstr") else {
            return vec![];
        };
        self.section(".dynsym").map_or(vec![], |(_, at, size)| {
            (1..size / 24)
                .map(|i| at + i * 24)
                .map(|o| {
                    (
                        self.string(strings + self.u32(o) as u64),
                        self.u64(o + 8),
                        self.u16(o + 6) != 0,
                    )
                })
                .collect()
        })
    }
    /// The file with the soname NAME, if it has none: for ld.lld, which looks only at the headers
    /// of the sections.  So longer copies of two of them stand at the end.
    pub fn named(mut self, name: &str) -> Vec<u8> {
        let mut dynamic = self.words(".dynamic");
        let (Some((_, at, size)), Some(_)) = (self.section(".dynstr"), self.section(".dynamic"))
        else {
            return self.bytes;
        };
        if dynamic.chunks(2).any(|d| d[0] == SONAME) {
            return self.bytes;
        }
        dynamic.splice(..0, [SONAME, size]);
        let strings = [
            &self.bytes[at as usize..(at + size) as usize],
            name.as_bytes(),
            b"\0",
        ]
        .concat();
        for (section, bytes) in [
            (".dynstr", strings),
            (
                ".dynamic",
                dynamic.iter().flat_map(|w| w.to_le_bytes()).collect(),
            ),
        ] {
            let (heads, h) = (self.u64(40), self.sections[section]);
            let o = (1..self.u16(60) as u64)
                .map(|i| heads + i * 64)
                .find(|&o| self.u32(o + 4) as u64 == h[1] && self.u64(o + 24) == h[4])
                .unwrap() as usize;
            self.bytes.resize(self.bytes.len().next_multiple_of(8), 0);
            let place = [self.bytes.len() as u64, bytes.len() as u64];
            self.bytes.extend(bytes);
            for (i, v) in place.iter().enumerate() {
                self.bytes[o + 24 + i * 8..o + 32 + i * 8].copy_from_slice(&v.to_le_bytes())
            }
        }
        self.bytes
    }
    /// The file without what only the linker needed: what is loaded, and the headers of its
    /// sections, for the linker's next user and for readelf.
    pub fn finish(mut self) -> Result<Vec<u8>> {
        let mut kept: Vec<(String, [u64; 10])> = self
            .sections
            .iter()
            .filter(|(_, h)| h[2] & ALLOC != 0)
            .map(|(n, h)| (n.clone(), *h))
            .collect();
        kept.sort_by_key(|(n, h)| (h[4], h[3], n.clone()));
        // sh_link and sh_info mean sections by number: find the old number's section by its place.
        let (at, old) = (self.u64(40), self.u16(60) as u64);
        let place = |s: &File, i: u64| (s.u64(at + i * 64 + 16), s.u64(at + i * 64 + 24));
        let mut moved = HashMap::new();
        for i in 1..old {
            if let Some(n) = kept.iter().position(|(_, h)| {
                (h[3], h[4]) == place(&self, i) && h[1] == self.u32(at + i * 64 + 4) as u64
            }) {
                moved.insert(i, n as u64 + 1);
            }
        }
        let end = kept
            .iter()
            .filter(|(_, h)| h[1] != NOBITS as u64)
            .map(|(_, h)| h[4] + h[5])
            .max()
            .context("an empty file")?;
        self.bytes.truncate(end as usize);
        let mut names = Strings { bytes: vec![0] };
        let mut heads = vec![[0; 10]];
        for (n, h) in &kept {
            let mut h = *h;
            h[0] = names.add(n) as u64;
            h[6] = moved.get(&h[6]).copied().unwrap_or(0);
            heads.push(h)
        }
        let n = names.add(".shstrtab");
        let start = self.bytes.len() as u64;
        self.bytes.extend(&names.bytes);
        heads.push([
            n as u64,
            3,
            0,
            0,
            start,
            names.bytes.len() as u64,
            0,
            0,
            1,
            0,
        ]);
        self.bytes.resize(self.bytes.len().next_multiple_of(8), 0);
        let shoff = self.bytes.len() as u64;
        for h in &heads {
            head(&mut self.bytes, h)
        }
        self.bytes[40..48].copy_from_slice(&shoff.to_le_bytes());
        self.bytes[60..62].copy_from_slice(&(heads.len() as u16).to_le_bytes());
        self.bytes[62..64].copy_from_slice(&(heads.len() as u16 - 1).to_le_bytes());
        Ok(self.bytes)
    }
}
