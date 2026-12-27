//! A file of this world: an ELF file with everything but the code, in the first section,
//! "linux.elf"; then WebAssembly's module with the code; and last, in the section "resume", the
//! module that builds a stack again.  The first section's size takes five bytes, so that the ELF
//! file always begins at byte 24.
use anyhow::{ensure, Context, Result};
use std::io::Read;
use std::path::Path;

pub const ELF_AT: usize = 24;
const HEAD: &[u8] = b"\0asm\x01\0\0\0";
const NAME: &[u8] = b"linux.elf";
const RESUME: &[u8] = b"resume";

/// Do these first 28 bytes begin such a file?
pub fn is(start: &[u8]) -> bool {
    start.len() >= ELF_AT + 4
        && start.starts_with(HEAD)
        && &start[ELF_AT - NAME.len()..ELF_AT] == NAME
        && &start[ELF_AT..ELF_AT + 4] == b"\x7fELF"
}
/// Where the ELF file ends.
fn elf_end(start: &[u8]) -> usize {
    14 + (0..5)
        .map(|i| ((start[9 + i] & 127) as usize) << (7 * i))
        .sum::<usize>()
}

/// An error if a WebAssembly file ends before its sections do, or behind: a full disk has cut it
/// off.  LLVM's linker crashes on some of those, and says no name.
pub fn whole(path: &Path) -> Result<()> {
    use std::os::unix::fs::FileExt;
    let f = std::fs::File::open(path)?;
    let size = f.metadata()?.len();
    let mut at = 8;
    while at < size {
        let mut b = [0; 11];
        let n = f.read_at(&mut b, at)?;
        let mut len = 0;
        let mut i = 1;
        loop {
            ensure!(i < n, "it is cut off");
            len |= ((b[i] & 127) as u128) << (7 * (i - 1));
            i += 1;
            if b[i - 1] & 128 == 0 {
                break;
            }
        }
        at = at
            .saturating_add(i as u64)
            .saturating_add(len.min(u64::MAX as u128) as u64)
    }
    ensure!(at == size, "it is cut off");
    Ok(())
}
/// The ELF half of the file at PATH; none if it isn't one of ours.
pub fn elf_half(path: &Path) -> Result<Option<Vec<u8>>> {
    let mut start = [0; ELF_AT + 4];
    let mut f = std::fs::File::open(path)?;
    if f.read_exact(&mut start).is_err() || !is(&start) {
        return Ok(None);
    }
    let end = elf_end(&start) as u64;
    ensure!(
        (ELF_AT as u64 + 4..=f.metadata()?.len()).contains(&end),
        "{}: it is cut off",
        path.display()
    );
    let mut half = start[ELF_AT..].to_vec();
    half.resize(end as usize - ELF_AT, 0);
    f.read_exact(&mut half[4..])
        .with_context(|| path.display().to_string())?;
    Ok(Some(half))
}
/// The types of the functions in a file's part of the table, place by place.  It reads only the
/// sections that say so, which come before the code.
pub fn types(path: &Path) -> Result<Vec<wasmparser::FuncType>> {
    use std::io::{Seek, SeekFrom};
    use wasmparser as wp;
    let mut f = std::io::BufReader::new(std::fs::File::open(path)?);
    f.seek(SeekFrom::Start(8))?;
    let mut short = HEAD.to_vec();
    let mut byte = [0];
    while f.read(&mut byte)? == 1 {
        let (id, at) = (byte[0], short.len());
        short.push(id);
        let (mut size, mut shift) = (0, 0);
        loop {
            f.read_exact(&mut byte)?;
            short.push(byte[0]);
            size |= ((byte[0] & 127) as u64) << shift;
            shift += 7;
            if byte[0] & 128 == 0 {
                break;
            }
        }
        if matches!(id, 1 | 2 | 3 | 9) {
            let n = short.len();
            short.resize(n + size as usize, 0);
            f.read_exact(&mut short[n..])?
        } else {
            short.truncate(at);
            f.seek_relative(size as i64)?
        }
        if id == 9 {
            break;
        }
    }
    let (mut types, mut functions, mut table) = (vec![], vec![], vec![]);
    for part in wp::Parser::new(0).parse_all(&short) {
        match part {
            // (That it ends early is no error here.)
            Ok(wp::Payload::TypeSection(r)) => {
                for t in r.into_iter_err_on_gc_types() {
                    types.push(t?)
                }
            }
            Ok(wp::Payload::FunctionSection(r)) => {
                for t in r {
                    functions.push(t?)
                }
            }
            Ok(wp::Payload::ImportSection(r)) => {
                for i in r.into_imports() {
                    if let wp::TypeRef::Func(t) = i?.ty {
                        functions.push(t)
                    }
                }
            }
            Ok(wp::Payload::ElementSection(r)) => {
                for e in r {
                    if let wp::ElementItems::Functions(l) = e?.items {
                        for f in l {
                            table.push(
                                functions
                                    .get(f? as usize)
                                    .and_then(|t| types.get(*t as usize))
                                    .context("a function without a type")?
                                    .clone(),
                            )
                        }
                    }
                }
            }
            Err(_) => break,
            _ => {}
        }
    }
    Ok(table)
}
/// The three parts of a file: the ELF file, the module, the second module.
pub fn take_apart(bytes: &[u8]) -> Result<(&[u8], Vec<u8>, Option<&[u8]>)> {
    ensure!(is(bytes), "no file of this world");
    let end = elf_end(bytes);
    let mut resume = None;
    let mut last = bytes.len();
    for part in wasmparser::Parser::new(0).parse_all(bytes) {
        if let wasmparser::Payload::CustomSection(c) = part? {
            if c.name().as_bytes() == RESUME {
                resume = Some(c.data());
                last = head_of(bytes, c.range().start)
            }
        }
    }
    Ok((
        &bytes[ELF_AT..end],
        [HEAD, &bytes[end..last]].concat(),
        resume,
    ))
}
/// Where a section begins whose contents begin at AT: its number and its size stand before them.
fn head_of(bytes: &[u8], at: usize) -> usize {
    let mut i = at - 2;
    while bytes[i] & 128 != 0 {
        i -= 1
    }
    i
}
pub fn put_together(elf: &[u8], module: &[u8], resume: Option<&[u8]>) -> Vec<u8> {
    let mut out = HEAD.to_vec();
    let size = 1 + NAME.len() + elf.len();
    out.push(0);
    out.extend((0..5).map(|i| (size >> (7 * i)) as u8 & 127 | if i < 4 { 128 } else { 0 }));
    out.push(NAME.len() as u8);
    out.extend(NAME);
    assert_eq!(out.len(), ELF_AT);
    out.extend(elf);
    out.extend(&module[8..]);
    if let Some(r) = resume {
        use wasm_encoder::Section;
        wasm_encoder::CustomSection {
            name: "resume".into(),
            data: r.into(),
        }
        .append_to(&mut out)
    }
    out
}
/// Writes a finished file: in place of an old one and not into it, whole or not at all, with the
/// rights that the user's mask leaves.  What is no ordinary file, /dev/null, is written to where it
/// is.
pub fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let name = path.display();
    if std::fs::metadata(path).is_ok_and(|m| !m.is_file()) {
        return std::fs::write(path, bytes).with_context(|| name.to_string());
    }
    let new = format!("{name}.{}", std::process::id());
    let done = std::fs::File::options()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o777)
        .open(&new)
        .and_then(|mut f| f.write_all(bytes))
        .and_then(|()| std::fs::rename(&new, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    done.with_context(|| name.to_string())
}
