//! ld: the linker for Fluffy's WebAssembly files: programs, shared libraries, and ld.so itself.
//!
//! Such a file is two files in one: a WebAssembly module, which has the code, and an ELF file,
//! which has all the rest: data, names, versions, relocations.  This program makes it from ordinary
//! objects, and does everything between them and the finished file, so that whoever calls it sees
//! an ordinary linker:
//!
//!   1. `wasm-ld -r` joins the objects, and what they need from archives, into one.  Names, types
//!      and relocations are all still there.
//!   2. `ld.lld`, the ELF linker, says whose each name is, and lays out everything but the code
//!      (place.rs).
//!   3. Now every address is known, and the code is written (code.rs).  A call to a function that
//!      another file gives, or may give, loads a word of our own data, its slot, and calls through
//!      the table.  ld.so fills the slots: they have ordinary relocations.  All functions in the
//!      table get one type.
//!   4. `wasm-opt` lowers the module to a memory of 32 bits, and tidies up.
//!   5. Looks at the clock go into loops (park/tick.rs), and the functions learn to leave the
//!      engine's stack in the middle of a system call (park).  What goes on later is a second
//!      module.
//!   6. The ELF file goes before all that as the first section, "linux.elf", and the second module
//!      behind it as the last, "resume" (file.rs).
//!
//! With -r only step 1 is done.  The programs that this one runs lie in ../libexec beside it.
//! Environment: LD_KEEP: a directory for the files in between, which then stay. Under the names nm,
//! readelf, objdump, strip and objcopy it is these tools for such files: tools.rs.
use anyhow::{bail, ensure, Context, Result};
use object::{Kind, Symbol};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use wasmparser::{RelocationType as R, SymbolFlags};

mod code;
mod elf;
mod file;
mod gc;
mod object;
mod options;
mod park;
mod place;
mod tools;

fn main() -> std::process::ExitCode {
    let mut args = std::env::args();
    let name = args.next().unwrap_or_default();
    let name = name.rsplit('/').next().unwrap_or("ld").to_string();
    let args: Vec<String> = args.collect();
    let tool = name.rsplit('-').next().unwrap();
    let done = if tool == "ld" {
        ld(args)
    } else {
        tools::run(tool, args)
    };
    match done {
        Ok(code) => std::process::ExitCode::from(code),
        Err(e) => {
            eprintln!("{tool}: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
/// A program beside this one.
pub fn helper(name: &str) -> Result<PathBuf> {
    Ok(std::env::current_exe()?
        .parent()
        .and_then(Path::parent)
        .context("no directory")?
        .join("libexec")
        .join(name))
}
/// Runs it, and gives its exit status.  It has said itself what is wrong.
pub fn status(program: &str, args: &[String]) -> Result<u8> {
    let p = helper(program)?;
    Ok(Command::new(&p)
        .args(args)
        .status()
        .with_context(|| p.display().to_string())?
        .code()
        .unwrap_or(128) as u8)
}

/// A new directory for the files in between, which goes with this value.  Never one that is there
/// already: that would be somebody else's.
pub struct Between(pub PathBuf);
impl Between {
    pub fn new(name: &str) -> Result<Between> {
        let mut n = 0;
        loop {
            let dir = std::env::temp_dir().join(format!("{name}.{}.{n}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Between(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(e).with_context(|| dir.display().to_string()),
            }
        }
    }
}
impl Drop for Between {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ld(args: Vec<String>) -> Result<u8> {
    // Who are you, and what can you do?  Whoever asks that wants no link, even if clang's driver
    // has added files that aren't there.  libtool and meson look for "GNU" and for "supported
    // targets: elf" in the answer, which is ld.lld's.
    if let Some(a) = args
        .iter()
        .find(|a| matches!(a.as_str(), "--version" | "--help" | "-help" | "-version"))
    {
        return status("ld.lld", std::slice::from_ref(a));
    }
    let keep = std::env::var_os("LD_KEEP").map(PathBuf::from);
    if let Some(k) = &keep {
        std::fs::create_dir_all(k).with_context(|| k.display().to_string())?
    }
    let own = if keep.is_none() {
        Some(Between::new("ld")?)
    } else {
        None
    };
    let dir = keep.or(own.as_ref().map(|d| d.0.clone())).unwrap();
    options::parse(args, &dir).and_then(|o| {
        if o.version {
            let s = status("ld.lld", &["--version".into()])?;
            if o.objects.is_empty() {
                return Ok(s);
            }
        }
        if o.relocatable {
            return status(
                "wasm-ld",
                &[
                    vec![
                        "-m".into(),
                        "wasm64".into(),
                        "-r".into(),
                        "-o".into(),
                        o.out.clone(),
                    ],
                    o.objects.clone(),
                ]
                .concat(),
            );
        }
        link(&o, &dir)
    })
}

/// The final link.  The result is an exit status: not 0 if a program that we ran has complained.
fn link(o: &options::Options, dir: &Path) -> Result<u8> {
    let file = |name: &str| dir.join(name).display().to_string();
    // (What finds thread-local data may lie in an archive, a static program's libc.a, and nobody
    // names it before step 3.)
    let s = status(
        "wasm-ld",
        &[
            [
                "-m",
                "wasm64",
                "-r",
                "--strip-debug",
                "--export-if-defined=__tls_get_addr",
                "-o",
                &file("joined.o"),
            ]
            .map(String::from)
            .to_vec(),
            o.objects.clone(),
        ]
        .concat(),
    )?;
    if s != 0 {
        return Ok(s);
    }
    let joined = std::fs::read(file("joined.o"))?;
    let mut object = object::read(&joined)?;
    for n in &o.required {
        ensure!(
            object.symbols.iter().any(|s| s.name == n && s.defined()),
            "undefined symbol: {n}, which --require-defined asks for"
        )
    }
    // --exclude-libs: what comes from these archives is not for other files.
    let mut inside = HashSet::new();
    for x in o.objects.iter().filter(|x| {
        !x.starts_with('-')
            && o.exclude.iter().any(|n| {
                n == "ALL" || Some(n.as_str()) == Path::new(x).file_name().and_then(|f| f.to_str())
            })
    }) {
        inside.extend(object::archive_names(Path::new(x)).with_context(|| x.clone())?)
    }
    for s in object
        .symbols
        .iter_mut()
        .filter(|s| s.defined() && inside.contains(s.name))
    {
        s.flags |= SymbolFlags::VISIBILITY_HIDDEN
    }

    // ld.lld is asked twice; if it has complained the link has failed.
    let failed = std::cell::Cell::new(0);
    std::fs::write(
        file("script"),
        place::script(o.interpreter || object.segments.iter().any(|s| s.name == ".interp")),
    )?;
    let names: Vec<String> = if o.shared {
        vec![]
    } else {
        vec!["-pie".into()]
    }
    .into_iter()
    .chain(o.names.iter().cloned())
    .collect();
    let lld = |object: &str, bytes: Vec<u8>, out: &str| -> Result<elf::File> {
        std::fs::write(file(object), bytes)?;
        let own = [
            "-m",
            "aarch64linux",
            "-T",
            &file("script"),
            "-z",
            "max-page-size=64",
            "-z",
            "norelro",
            "--hash-style=gnu",
            "-z",
            "pack-relative-relocs",
            "--no-gc-sections",
            "--undefined-version",
            "-o",
            &file(out),
            &file(object),
        ]
        .map(String::from);
        let s = status("ld.lld", &[own.to_vec(), names.clone()].concat())?;
        if s != 0 {
            failed.set(s);
            bail!("ld.lld has failed")
        }
        elf::File::read(std::fs::read(file(out))?)
    };
    if o.gc {
        match place::given(&object, &o.entry, &lld) {
            Ok(given) => gc::collect(&mut object, given),
            Err(_) if failed.get() != 0 => return Ok(failed.get()),
            Err(e) => return Err(e),
        }
    }
    // Another file's thread-local data, and a library's own, are found by ELF's __tls_get_addr.
    let tls = object
        .code
        .iter()
        .filter(|e| e.ty == R::GlobalIndexLeb)
        .map(|e| &object.symbols[e.index as usize])
        .any(|s| {
            s.tls() && (o.shared || !s.defined())
                || o.shared
                    && matches!(s.name, "__tls_base" | "__tls_static_base")
                    && matches!(s.kind, Kind::Global(_))
        });
    let get_addr = tls.then(|| {
        object
            .symbols
            .iter()
            .position(|s| s.name == "__tls_get_addr")
            .unwrap_or_else(|| {
                object.symbols.push(Symbol {
                    name: "__tls_get_addr",
                    flags: SymbolFlags::UNDEFINED,
                    kind: Kind::Function(u32::MAX),
                });
                object.symbols.len() - 1
            })
    });
    let placed = place::names(&object, get_addr, &lld).and_then(|names| {
        // A function's second name is a symbol of that function.
        for (s, f) in &names.others {
            let s = &mut object.symbols[*s];
            s.kind = Kind::Function(*f);
            s.flags.remove(SymbolFlags::UNDEFINED)
        }
        let (mut places, half) = place::file_of(&object, &names, o, get_addr, &lld)?;
        places.nobodys = names.nobodys;
        Ok((places, half))
    });
    let (places, half) = match placed {
        Ok(p) => p,
        Err(_) if failed.get() != 0 => return Ok(failed.get()),
        Err(e) => return Err(e),
    };

    std::fs::write(
        file("code64.wasm"),
        code::module(&object, &places, !o.strip)?,
    )?;
    // (Without garbage-collected types, which would add passes for them, and C has none.)
    let mut opt = vec![
        "--all-features",
        "--disable-gc",
        "--disable-strings",
        "--disable-compact-imports",
        "--memory64-lowering",
        "--table64-lowering",
    ];
    // -O2 optimizes each function, and again each that then loses an argument or gets another one
    // inlined.  LLVM has optimized them all before, so the inlining can come first, and once is
    // enough: half the time, for files that are 0.7 % larger.
    if o.optimize {
        opt.extend([
            "--duplicate-function-elimination",
            "--remove-unused-module-elements",
            "--dae",
            "--inlining",
            "-O2",
            "--skip-pass=dae-optimizing",
            "--skip-pass=inlining-optimizing",
        ])
    }
    if !o.strip {
        opt.push("-g")
    }
    let s = status(
        "wasm-opt",
        &opt.into_iter()
            .map(String::from)
            .chain([file("code64.wasm"), "-o".into(), file("code.wasm")])
            .collect::<Vec<_>>(),
    )?;
    if s != 0 {
        return Ok(s);
    }
    let (module, resume) = park::prepare(&std::fs::read(file("code.wasm"))?)?;

    file::write(
        Path::new(&o.out),
        &file::put_together(&half, &module, Some(&resume)),
    )?;
    if let Some(d) = &o.depfile {
        let list: Vec<String> = o
            .read
            .iter()
            .map(|p| p.display().to_string().replace(' ', "\\ "))
            .collect();
        std::fs::write(
            d,
            format!(
                "{}: \\\n  {}\n\n{}:\n",
                o.out,
                list.join(" \\\n  "),
                list.join(":\n\n")
            ),
        )?
    }
    Ok(0)
}
