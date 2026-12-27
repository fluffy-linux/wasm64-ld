//! The command line: GNU ld's, as gcc, clang, libtool, meson and CMake write it.
//!
//! Each option goes to the program that it concerns: objects, archives and how they are joined to
//! wasm-ld; shared libraries and everything about names to ld.lld.  What means nothing here is
//! passed over (KNOWN says why).  What would mean something that we can't keep is an error, and so
//! is what nobody knows: configure asks that way what a linker can do.
use crate::{elf, file};
use anyhow::{bail, ensure, Context, Result};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Options {
    pub out: String,
    pub relocatable: bool,
    pub shared: bool,
    pub strip: bool,
    pub optimize: bool,
    pub version: bool, // say who you are, too
    pub entry: String,
    pub objects: Vec<String>,  // for wasm-ld
    pub names: Vec<String>,    // for ld.lld
    pub exclude: Vec<String>,  // archives whose names are not for other files; ALL
    pub interpreter: bool,     // the program names its dynamic linker
    pub gc: bool,              // --gc-sections
    exports: Vec<String>, // what is for other files, one by one: rustc says it so, as to wasm-ld
    pub required: Vec<String>, // --require-defined
    pub read: Vec<PathBuf>,
    pub depfile: Option<String>, // what was read, for --dependency-file
    sysroot: String,
    dirs: Vec<String>,
    dynamic: bool,
    whole: bool,
    states: Vec<(bool, bool)>,
    libraries: usize,
    pub given: HashMap<String, Option<wasmparser::FuncType>>,
    wanted: BTreeSet<String>, // by the shared libraries: what the first one that has the name gives, with the type if it is a function
}

/// What becomes of an option.
#[derive(Clone, Copy, PartialEq)]
enum To {
    Nothing,
    Names,
    Objects,
}
use To::*;
/// Options without a value, and options with one (the rest of the word after "=", or the next
/// word).  Long ones may have one dash or two.  Those with a branch of their own in `parse` aren't
/// here.
const KNOWN: &[(To, &[&str])] = &[
    // There is one kind of file, and it can always be moved; it has no sections to collect, no
    // unwinding tables, no debugging information, no pages, no procedure linkage table.
    (
        Nothing,
        &[
            "pie",
            "no-pie",
            "nopie",
            "pic-executable",
            "eh-frame-hdr",
            "no-eh-frame-hdr",
            "print-gc-sections",
            "no-print-gc-sections",
            "build-id",
            "relax",
            "no-relax",
            "sort-common",
            "strip-debug",
            "S",
            "discard-all",
            "x",
            "discard-locals",
            "X",
            "discard-none",
            "no-omit-frame-pointer",
            "no-ld-generated-unwind-info",
            "compress-debug-sections",
        ],
    ),
    // wasm-ld looks into every archive as often as it has to.
    (
        Nothing,
        &[
            "start-group",
            "end-group",
            "(",
            ")",
            "warn-backrefs",
            "no-warn-backrefs",
        ],
    ),
    // Which libraries of other libraries are linked too: ours always say themselves what they need.
    (
        Nothing,
        &[
            "copy-dt-needed-entries",
            "no-copy-dt-needed-entries",
            "add-needed",
            "no-add-needed",
        ],
    ),
    // How the linker works, and what it says.
    (
        Nothing,
        &[
            "no-keep-memory",
            "reduce-memory-overheads",
            "no-reduce-memory-overheads",
            "demangle",
            "no-demangle",
            "color-diagnostics",
            "no-color-diagnostics",
            "warn-common",
            "no-warn-common",
            "warn-once",
            "warn-execstack",
            "no-warn-execstack",
            "warn-rwx-segments",
            "no-warn-rwx-segments",
            "warn-symbol-ordering",
            "no-warn-symbol-ordering",
            "warn-section-align",
            "warn-textrel",
            "warn-shared-textrel",
            "warn-alternate-em",
            "warn-unresolved-symbols",
            "fatal-warnings",
            "no-fatal-warnings",
            "stats",
            "threads",
            "no-threads",
            "qmagic",
            "Qy",
        ],
    ),
    (
        Names,
        &[
            "shared",
            "Bshareable",
            "Bsymbolic",
            "Bsymbolic-functions",
            "Bsymbolic-non-weak",
            "Bsymbolic-non-weak-functions",
            "Bno-symbolic",
            "export-dynamic",
            "no-export-dynamic",
            "as-needed",
            "no-as-needed",
            "no-undefined",
            "allow-shlib-undefined",
            "no-allow-shlib-undefined",
            "undefined-version",
            "no-undefined-version",
            "enable-new-dtags",
            "disable-new-dtags",
            "no-dynamic-linker",
        ],
    ),
    (
        Objects,
        &[
            "start-lib",
            "end-lib",
            "trace",
            "t",
            "allow-multiple-definition",
            "print-map",
            "M",
            "verbose",
            "save-temps",
        ],
    ),
];
const WITH_VALUE: &[(To, &[&str])] = &[
    (
        Nothing,
        &[
            "hash-style",
            "sort-section",
            "rpath-link",
            "plugin",
            "plugin-opt",
            "icf",
            "thread-count",
            "cref",
            "color-diagnostics",
            "build-id",
            "threads",
            "compress-debug-sections",
            "a",
            "retain-symbols-file",
        ],
    ),
    (
        Names,
        &[
            "soname",
            "rpath",
            "version-script",
            "dynamic-list",
            "defsym",
            "export-dynamic-symbol",
            "export-dynamic-symbol-list",
            "unresolved-symbols",
            "filter",
            "auxiliary",
        ],
    ),
    (Objects, &["wrap", "trace-symbol", "Map", "mllvm"]),
];
/// Values of -z: for ld.lld those that say something about names or that ld.so reads.
const Z_NAMES: &[&str] = &[
    "defs",
    "undefs",
    "nodelete",
    "nodlopen",
    "initfirst",
    "interpose",
    "origin",
    "global",
    "now",
    "nodefaultlib",
    "dynamic-undefined-weak",
    "nodynamic-undefined-weak",
];
const Z_NOTHING: &[&str] = &[
    "lazy",
    "relro",
    "norelro",
    "execstack",
    "noexecstack",
    "text",
    "notext",
    "textoff",
    "separate-code",
    "noseparate-code",
    "separate-loadable-segments",
    "combreloc",
    "nocombreloc",
    "copyreloc",
    "nocopyreloc",
    "pack-relative-relocs",
    "nopack-relative-relocs",
    "keep-text-section-prefix",
    "nokeep-text-section-prefix",
];

/// @FILE stands for the words in the file.
fn expand(args: Vec<String>, depth: u32) -> Result<Vec<String>> {
    let mut all = vec![];
    for a in args {
        match a.strip_prefix('@').filter(|f| Path::new(f).is_file()) {
            Some(f) => {
                ensure!(depth < 10, "{a}: files of options that name each other");
                all.extend(expand(
                    words(&std::fs::read_to_string(f).context(a.clone())?),
                    depth + 1,
                )?)
            }
            None => all.push(a),
        }
    }
    Ok(all)
}
/// Words as a shell would see them: between blanks, with quotes and backslashes.
fn words(text: &str) -> Vec<String> {
    let (mut all, mut word, mut quote, mut escaped) = (vec![], None::<String>, None, false);
    for c in text.chars() {
        if escaped {
            escaped = false;
            word.get_or_insert_default().push(c)
        } else if c == '\\' && quote != Some('\'') {
            escaped = true
        } else if quote == Some(c) {
            quote = None
        } else if quote.is_some() {
            word.get_or_insert_default().push(c)
        } else if c == '"' || c == '\'' {
            quote = Some(c);
            word.get_or_insert_default();
        } else if c.is_whitespace() {
            all.extend(word.take())
        } else {
            word.get_or_insert_default().push(c)
        }
    }
    all.extend(word);
    all
}

/// The options from the command line.  In DIR go the ELF halves of the shared libraries: ld.lld
/// reads those.
pub fn parse(args: Vec<String>, dir: &Path) -> Result<Options> {
    let mut args: VecDeque<String> = expand(args, 0)?.into();
    let mut o = Options {
        out: "a.out".into(),
        entry: "_start".into(),
        optimize: true,
        dynamic: true,
        ..Options::default()
    };
    // -L and --sysroot count for every -l, also for those before them.
    let mut i = args.iter().peekable();
    while let Some(a) = i.next() {
        let mut value = |long: &str| {
            if a == long {
                i.peek().map(|v| v.to_string())
            } else {
                Some(a.strip_prefix(long)?.strip_prefix('=')?.to_string())
            }
        };
        if let Some(s) = value("--sysroot") {
            o.sysroot = s.trim_end_matches('/').into()
        } else if let Some(d) = value("--library-path") {
            o.dirs.push(d)
        } else if let Some(d) = a.strip_prefix("-L") {
            o.dirs.push(if d.is_empty() {
                i.peek().context("-L without a directory")?.to_string()
            } else {
                d.into()
            })
        }
    }
    for d in &mut o.dirs {
        if let Some(rest) = d.strip_prefix('=').or(d.strip_prefix("$SYSROOT")) {
            *d = format!("{}{rest}", o.sysroot)
        }
    }
    while let Some(a) = args.pop_front() {
        o.option(&a, &mut args, dir).with_context(|| a.clone())?
    }
    // --export: a shared library gives these and nothing else, as a version script says it to
    // ld.lld; a program gives them, too.
    if o.shared && !o.exports.is_empty() {
        let list: String = o.exports.iter().map(|n| format!("\"{n}\";\n")).collect();
        let f = dir.join("exports");
        std::fs::write(&f, format!("{{ global:\n{list}local: *; }};\n"))?;
        o.names.push(format!("--version-script={}", f.display()))
    } else {
        o.names.extend(
            o.exports
                .iter()
                .map(|n| format!("--export-dynamic-symbol={n}")),
        )
    }
    // What a shared library wants and no other gives may be in an archive.
    o.objects.extend(
        o.wanted
            .iter()
            .filter(|n| !o.given.contains_key(*n))
            .map(|n| format!("--export-if-defined={n}")),
    );
    if !o.relocatable && !o.version {
        ensure!(
            !o.objects.iter().all(|x| x.starts_with('-')),
            "no input files"
        )
    }
    Ok(o)
}

/// A library for another machine, which the search passes over: a file that begins as ELF's do, or
/// an archive whose first member (behind the list of names) does.
fn foreign(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut b = [0; 8];
    if f.read_exact(&mut b).is_err() {
        return false;
    }
    if b.starts_with(b"\x7fELF") {
        return true;
    }
    if b != *b"!<arch>\n" {
        return false;
    }
    loop {
        let mut head = [0; 60];
        if f.read_exact(&mut head).is_err() {
            return false;
        }
        let size: u64 = std::str::from_utf8(&head[48..58])
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        if head[0] == b'/' && !head[1].is_ascii_digit() {
            if f.seek(SeekFrom::Current(size.next_multiple_of(2) as i64))
                .is_err()
            {
                return false;
            }
            continue;
        }
        return f.read_exact(&mut b).is_ok() && b.starts_with(b"\x7fELF");
    }
}

impl Options {
    fn option(&mut self, a: &str, rest: &mut VecDeque<String>, dir: &Path) -> Result<()> {
        if !a.starts_with('-') || a == "-" {
            return self.input(Path::new(a), dir, false);
        }
        let word = a.strip_prefix("--").unwrap_or(&a[1..]);
        let (name, joined) = word
            .split_once('=')
            .map_or((word, None), |(n, v)| (n, Some(v.to_string())));
        let mut next = || {
            joined
                .clone()
                .or_else(|| rest.pop_front())
                .context("the value is missing")
        };
        let find = |list: &[(To, &[&str])]| {
            list.iter()
                .find(|(_, names)| names.contains(&name))
                .map(|(to, _)| *to)
        };
        match name {
            "o" | "output" => { self.out = next()?; return Ok(()) } "r" | "relocatable" | "i" => { self.relocatable = true; return Ok(()) } "s" | "strip-all" => { self.strip = true; return Ok(()) }
            "v" | "V" => { self.version = true; return Ok(()) } "E" => { self.names.push("--export-dynamic".into()); return Ok(()) }
            "Bstatic" | "dn" | "non_shared" | "static" => { self.dynamic = false; return Ok(()) } "Bdynamic" | "dy" | "call_shared" => { self.dynamic = true; return Ok(()) }
            "whole-archive" | "no-whole-archive" => { self.whole = name == "whole-archive"; self.objects.push(format!("--{name}")); return Ok(()) }
            "push-state" => { self.states.push((self.dynamic, self.whole)); self.names.push("--push-state".into()); return Ok(()) }
            "pop-state" => { let (d, w) = self.states.pop().context("no --push-state before it")?; self.dynamic = d; if w != self.whole { self.objects.push(if w { "--whole-archive" } else { "--no-whole-archive" }.into()) } self.whole = w; self.names.push("--pop-state".into()); return Ok(()) }
            "e" | "entry" => { self.entry = next()?; self.names.push(format!("--entry={}", self.entry)); return Ok(()) }
            "dynamic-linker" | "I" => { let l = next()?; self.interpreter = !l.is_empty(); self.names.push(format!("--dynamic-linker={l}")); return Ok(()) }
            "gc-sections" | "no-gc-sections" => { self.gc = name == "gc-sections"; return Ok(()) }
            "export" => { let v = next()?; self.objects.push(format!("--export-if-defined={v}")); self.exports.push(v); return Ok(()) }
            "exclude-libs" => { self.exclude.extend(next()?.split([',', ':']).map(String::from)); return Ok(()) }
            // (wasm-ld takes no --undefined together with -r.  This does the same: it fetches the
            // archive's member that defines the name.)
            "u" | "undefined" | "require-defined" => { let v = next()?; if name == "require-defined" { self.required.push(v.clone()) } self.objects.push(format!("--export-if-defined={v}")); return Ok(()) }
            "dependency-file" => { self.depfile = Some(next()?); return Ok(()) } "R" => { let d = next()?; self.names.push(format!("-rpath={d}")); return Ok(()) }
            "sysroot" | "library-path" => { next()?; return Ok(()) } "library" => { let n = next()?; return self.library(&n, dir) }
            "m" => { let m = next()?; ensure!(m == "wasm64", "for another machine than wasm64"); return Ok(()) } "z" => { let z = next()?; return self.z(&z) }
            "T" | "script" => bail!("a linker script: this linker has one layout, and can't follow another"),
            "init" | "fini" => bail!("there is no such function here: __attribute__ ((constructor)) or ((destructor)) says the same"),
            _ => {} }
        if let (Some(to), None) = (find(KNOWN), &joined) {
            let shared = matches!(name, "shared" | "Bshareable");
            self.shared |= shared;
            self.give(
                to,
                if name.len() == 1 {
                    a.into()
                } else {
                    format!("--{}", if shared { "shared" } else { name })
                },
            );
            return Ok(());
        }
        // (Only "=" joins a value to these: --build-id alone is one of the above.)
        if let Some(to) = find(WITH_VALUE) {
            let v = next()?;
            self.give(to, format!("--{name}={v}"));
            return Ok(());
        }
        if name.starts_with("lto-") || name.starts_with("thinlto-") {
            self.objects.push(a.into());
            return Ok(());
        }
        // Short options, whose value may follow without a blank.
        if !a.starts_with("--") {
            let (short, v) = a.split_at(2);
            let mut value = || {
                if v.is_empty() {
                    rest.pop_front().context("the value is missing")
                } else {
                    Ok(v.to_string())
                }
            };
            match short {
                "-l" => {
                    let n = value()?;
                    return self.library(&n, dir);
                }
                "-L" => {
                    value()?;
                    return Ok(());
                }
                "-o" => {
                    self.out = value()?;
                    return Ok(());
                }
                "-z" => {
                    let z = value()?;
                    return self.z(&z);
                }
                "-O" => {
                    self.optimize = v != "0";
                    return Ok(());
                }
                "-u" => {
                    let v = value()?;
                    self.objects.push(format!("--export-if-defined={v}"));
                    return Ok(());
                }
                "-h" => {
                    let v = value()?;
                    self.names.push(format!("--soname={v}"));
                    return Ok(());
                }
                "-e" => {
                    self.entry = value()?;
                    self.names.push(format!("--entry={}", self.entry));
                    return Ok(());
                }
                "-y" => {
                    let v = value()?;
                    self.objects.push(format!("--trace-symbol={v}"));
                    return Ok(());
                }
                "-R" => {
                    let v = value()?;
                    self.names.push(format!("-rpath={v}"));
                    return Ok(());
                }
                "-F" => {
                    let v = value()?;
                    self.names.push(format!("--filter={v}"));
                    return Ok(());
                }
                "-f" => {
                    let v = value()?;
                    self.names.push(format!("--auxiliary={v}"));
                    return Ok(());
                }
                "-m" => {
                    ensure!(v == "wasm64", "for another machine than wasm64");
                    return Ok(());
                }
                _ => {}
            }
        }
        bail!("this linker doesn't know the option")
    }
    fn give(&mut self, to: To, option: String) {
        match to {
            Nothing => {}
            Names => self.names.push(option),
            Objects => self.objects.push(option),
        }
    }
    fn z(&mut self, z: &str) -> Result<()> {
        let name = z.split('=').next().unwrap();
        if z == "muldefs" {
            self.objects.push("--allow-multiple-definition".into())
        } else if Z_NAMES.contains(&z) || name == "stack-size" {
            self.names.extend(["-z".into(), z.into()])
        } else {
            ensure!(
                Z_NOTHING.contains(&z)
                    || matches!(
                        name,
                        "max-page-size" | "common-page-size" | "start-stop-visibility"
                    ),
                "this linker doesn't know -z {z}"
            )
        }
        Ok(())
    }
    /// -lNAME: in each directory first the shared library, then the archive.
    fn library(&mut self, n: &str, dir: &Path) -> Result<()> {
        let names = match n.strip_prefix(':') {
            Some(n) => vec![n.to_string()],
            None if self.dynamic => vec![format!("lib{n}.so"), format!("lib{n}.a")],
            None => vec![format!("lib{n}.a")],
        };
        let path = self
            .dirs
            .iter()
            .flat_map(|d| names.iter().map(move |n| Path::new(d).join(n)))
            .find(|p| p.exists() && !foreign(p))
            .with_context(|| {
                format!(
                    "cannot find -l{n}: no {} in {}",
                    names.join(" or "),
                    self.dirs.join(" ")
                )
            })?;
        self.input(&path, dir, true)
    }
    /// A file: an object or an archive, a shared library, or a list of files.
    fn input(&mut self, path: &Path, dir: &Path, by_name: bool) -> Result<()> {
        let name = path.display().to_string();
        let mut start = [0; 8];
        use std::io::Read;
        let n = std::fs::File::open(path)
            .and_then(|mut f| f.read(&mut start))
            .with_context(|| format!("cannot open {name}"))?;
        self.read.push(path.into());
        if start.starts_with(b"\0asm") {
            file::whole(path).with_context(|| name.clone())?
        }
        if let Some(half) = file::elf_half(path).with_context(|| name.clone())? {
            ensure!(
                !self.relocatable,
                "{name} is a shared library, which can't be joined"
            );
            ensure!(self.dynamic || !by_name, "{name} is a shared library");
            // As -l:NAME: so a library without a soname is needed by its name, and not by the path
            // that it has here; or, given by a path, by that one, as ELF's linkers have it. (An
            // exported function has two places in the table: the entry of the one type, and the
            // function itself.  A name with several versions counts only if they agree.)
            let types = file::types(path).with_context(|| name.clone())?;
            let mut own = HashMap::new();
            for (n, value, here) in elf::File::read(half.clone())
                .with_context(|| name.clone())?
                .dynsym()
            {
                if here {
                    let t = value
                        .checked_sub(elf::FUNCTIONS)
                        .and_then(|k| types.get(k as usize + 1))
                        .cloned();
                    own.entry(n)
                        .and_modify(|x: &mut Option<_>| {
                            if *x != t {
                                *x = None
                            }
                        })
                        .or_insert(t);
                } else {
                    self.wanted.insert(n);
                }
            }
            for (n, t) in own {
                self.given.entry(n).or_insert(t);
            }
            self.libraries += 1;
            let to = dir.join(self.libraries.to_string());
            std::fs::create_dir_all(&to)?;
            let base = path.file_name().unwrap();
            std::fs::write(
                to.join(base),
                if by_name {
                    half
                } else {
                    elf::File::read(half)?.named(&name)
                },
            )?;
            self.names.extend([
                format!("-L{}", to.display()),
                format!("-l:{}", base.to_string_lossy()),
            ]);
            return Ok(());
        }
        let start = &start[..n];
        if start.starts_with(b"\0asm")
            || start.starts_with(b"!<arch>")
            || start.starts_with(b"!<thin>")
            || start.starts_with(b"BC\xc0\xde")
            || n == 0
        {
            self.objects.push(name);
            return Ok(());
        }
        ensure!(
            !start.starts_with(b"\x7fELF"),
            "{name} is for another machine"
        );
        // A list, as glibc's libc.so is one: GROUP ( /sw/glibc/lib/libc.so.6
        // /sw/glibc/lib/libc_nonshared.a AS_NEEDED ( /sw/glibc/lib/ld-linux-wasm64.so.1 ) ).
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("{name}: not a file that this linker knows"))?;
        let text: String = text
            .split("/*")
            .enumerate()
            .map(|(i, t)| {
                if i == 0 {
                    t
                } else {
                    t.split_once("*/").map_or("", |x| x.1)
                }
            })
            .collect();
        ensure!(
            ["GROUP", "INPUT", "OUTPUT_FORMAT", "SEARCH_DIR"]
                .iter()
                .any(|w| text.contains(w)),
            "{name}: a linker script, and more than a list of files"
        );
        let text = text
            .replace('(', " ( ")
            .replace(')', " ) ")
            .replace([',', ';'], " ");
        let (mut open, mut last) = (vec![], "");
        for w in text.split_whitespace() {
            match w {
                "(" => {
                    open.push(last);
                    if last == "AS_NEEDED" {
                        self.names
                            .extend(["--push-state".into(), "--as-needed".into()])
                    }
                }
                ")" => {
                    if open.pop() == Some("AS_NEEDED") {
                        self.names.push("--pop-state".into())
                    }
                }
                _ if matches!(open.last(), Some(&"GROUP" | &"INPUT" | &"AS_NEEDED")) => {
                    if w == "AS_NEEDED" {
                    } else if let Some(l) = w.strip_prefix("-l") {
                        self.library(l, dir)?
                    } else {
                        // A path in a list that lies in the sysroot counts from there; a bare name
                        // is looked for beside the list and in the directories.
                        let inside = !self.sysroot.is_empty() && path.starts_with(&self.sysroot);
                        let beside = path.parent().unwrap().join(w);
                        let p = if w.starts_with('/') {
                            if inside {
                                PathBuf::from(format!("{}{w}", self.sysroot))
                            } else {
                                w.into()
                            }
                        } else if beside.exists() {
                            beside
                        } else {
                            self.dirs
                                .iter()
                                .map(|d| Path::new(d).join(w))
                                .find(|p| p.exists())
                                .unwrap_or(w.into())
                        };
                        self.input(&p, dir, false)?
                    }
                }
                _ => ensure!(
                    !open.is_empty()
                        || matches!(w, "GROUP" | "INPUT" | "OUTPUT_FORMAT" | "SEARCH_DIR"),
                    "{name}: {w}: a linker script, and more than a list of files"
                ),
            }
            last = w
        }
        Ok(())
    }
}
