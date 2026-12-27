//! The command line: as gcc, clang, libtool, meson, CMake, rustc and kbuild write it.
use crate::bench::*;
use crate::look::*;

/// Every option that the linker passes over or hands on: none of them changes what the program
/// does.
fn taken(all: &[&[&str]]) {
    let b = bench();
    b.cc(
        "m",
        &format!("{C} void _start(void) {{ say(\"good\"); leave(0); }}"),
    )
    .write("keep", "main\n");
    for args in all {
        let d = b.ld(&[&["-o", "m", "m.o"], *args].concat());
        assert_eq!(d.status, Some(0), "{args:?}: {}", d.err);
        let _ = b.look("m");
    }
}
fn long_ones(names: &[&str]) {
    let all: Vec<String> = names
        .iter()
        .flat_map(|n| [format!("--{n}"), format!("-{n}")])
        .filter(|o| o.starts_with("--") || !o.contains("lto"))
        .collect();
    let all: Vec<[&str; 1]> = all.iter().map(|o| [o.as_str()]).collect();
    taken(&all.iter().map(|o| &o[..]).collect::<Vec<_>>());
}
#[test]
fn long_ones_that_are_taken() {
    long_ones(&[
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
        "discard-all",
        "discard-locals",
        "discard-none",
        "no-omit-frame-pointer",
        "no-ld-generated-unwind-info",
        "compress-debug-sections",
        "start-group",
        "end-group",
        "warn-backrefs",
        "no-warn-backrefs",
        "copy-dt-needed-entries",
        "no-copy-dt-needed-entries",
        "add-needed",
        "no-add-needed",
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
    ]);
}
#[test]
fn more_long_ones_that_are_taken() {
    long_ones(&[
        "warn-shared-textrel",
        "warn-alternate-em",
        "warn-unresolved-symbols",
        "fatal-warnings",
        "no-fatal-warnings",
        "stats",
        "threads",
        "no-threads",
        "qmagic",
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
        "start-lib",
        "allow-multiple-definition",
        "gc-sections",
        "no-gc-sections",
        "m=wasm64",
        "hash-style=gnu",
        "sort-section=name",
        "rpath-link=/x",
        "plugin=/x",
        "plugin-opt=x",
        "icf=all",
        "thread-count=2",
        "cref=x",
        "color-diagnostics=auto",
        "build-id=sha1",
        "threads=2",
        "compress-debug-sections=zlib",
        "retain-symbols-file=keep",
        "lto-O2",
        "thinlto-jobs=1",
    ]);
}
#[test]
fn short_ones_that_are_taken() {
    let one: Vec<[&str; 1]> = [
        "-mwasm64",
        "-om",
        "-hx",
        "-S",
        "-x",
        "-X",
        "-(",
        "-)",
        "-Qy",
        "-E",
        "-O2",
        "-O",
        "-Bdynamic",
        "-Bstatic",
        "-dn",
        "-dy",
        "-call_shared",
        "-non_shared",
        "-static",
    ]
    .map(|o| [o])
    .to_vec();
    let mut all: Vec<&[&str]> = one.iter().map(|o| &o[..]).collect();
    all.extend([
        &["-hash-style", "both"][..],
        &["-a", "shared"],
        &["-plugin", "x"],
        &["--build-id"],
    ]);
    taken(&all);
}
#[test]
fn what_z_takes() {
    let joined: Vec<String> = Z.iter().map(|z| format!("-z{z}")).collect();
    let two: Vec<[&str; 2]> = Z.iter().map(|z| ["-z", z]).collect();
    let one: Vec<[&str; 1]> = joined.iter().map(|z| [z.as_str()]).collect();
    taken(
        &two.iter()
            .map(|o| &o[..])
            .chain(one.iter().map(|o| &o[..]))
            .collect::<Vec<_>>(),
    );
}
const Z: &[&str] = &[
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
    "max-page-size=65536",
    "common-page-size=4096",
    "start-stop-visibility=hidden",
    "stack-size=65536",
    "muldefs",
    "dynamic-undefined-weak",
    "nodynamic-undefined-weak",
];

/// What tells something: who the linker is, what it reads, where it puts it.
#[test]
fn what_it_says() {
    let b = bench();
    b.cc("m", "int f(void); void _start(void) { f(); }")
        .cc("f", "int f(void) { return 1; }");
    b.ar("libf.a", &["f.o"]);
    for v in ["--version", "-v", "-V", "-version"] {
        let d = b.ld(&[v]);
        assert!(
            d.status == Some(0) && d.out.contains("LLD") && d.out.contains("GNU"),
            "{d:?}"
        );
    }
    let h = b.ld(&["--help", "nothing.o"]).good();
    assert!(h.contains("supported targets") && h.contains("elf"));
    let d = b.ld(&["-v", "-o", "m", "m.o", "libf.a"]);
    assert!(d.status == Some(0) && d.out.contains("LLD") && b.is("m"));
    let t = b.ld(&["--trace", "-o", "m", "m.o", "libf.a"]);
    assert!(
        t.status == Some(0) && t.out.contains("m.o") && t.out.contains("libf.a(f.o)"),
        "{t:?}"
    );
    for y in [
        &["-yf"][..],
        &["--trace-symbol=f"],
        &["--trace-symbol", "f"],
    ] {
        let t = b.ld(&[&["-o", "m", "m.o", "libf.a"], y].concat());
        assert!(
            t.status == Some(0) && t.out.contains("definition of f"),
            "{y:?} {t:?}"
        );
    }
    for map in [&["-Map", "map"][..], &["-Map=map"], &["--Map", "map"]] {
        let _ = std::fs::remove_file(b.path("map"));
        b.ld(&[&["-o", "m", "m.o", "libf.a"], map].concat()).good();
        assert!(
            String::from_utf8(b.read("map"))
                .unwrap()
                .contains("libf.a(f.o)"),
            "{map:?}"
        );
    }
    std::fs::create_dir(b.path("a dir")).unwrap();
    std::fs::copy(b.path("libf.a"), b.path("a dir/libg.a")).unwrap();
    b.ld(&["-o", "m", "--dependency-file=m.d", "m.o", "-La dir", "-lg"])
        .good();
    assert_eq!(
        String::from_utf8(b.read("m.d")).unwrap(),
        "m: \\\n  m.o \\\n  a\\ dir/libg.a\n\nm.o:\n\na\\ dir/libg.a:\n"
    );
}

/// Words from a file, with quotes and backslashes; files that name others; and that name each
/// other.
#[test]
fn options_from_a_file() {
    let b = bench();
    b.cc("a file", "int f(void) { return 1; }")
        .write("one", "-shared 'a file.o'\n  @two")
        .write("two", "-soname \"my lib\" -rpath a\\ b\t")
        .write("round", "@round");
    let f = b.link("l.so", &["@one"]);
    assert_eq!(
        (f.elf.named(SONAME), f.elf.named(RUNPATH)),
        (vec!["my lib".into()], vec!["a b".into()])
    );
    b.ld(&["@round"]).bad(&["@round"]);
}

/// Where libraries are looked for: in a sysroot, beside a list, in the directories in their order;
/// one for another machine is passed over.
#[test]
fn where_libraries_are_looked_for() {
    let b = bench();
    b.cc("m", "int f(void); void _start(void) { f(); }")
        .cc("f", "int f(void) { return 1; }")
        .cc("g", "int g(void) { return 1; }");
    for d in ["root/usr/lib", "root/lib", "other"] {
        std::fs::create_dir_all(b.path(d)).unwrap();
    }
    b.link(
        "root/lib/libf.so.1",
        &["-shared", "-soname", "libf.so.1", "f.o"],
    );
    b.link("other/libg.so", &["-shared", "-soname", "libg.so", "g.o"]);
    b.write("root/usr/lib/libf.so", "/* GNU ld script */ OUTPUT_FORMAT(elf64) GROUP ( /lib/libf.so.1 AS_NEEDED ( -lg ) ) /* the end");
    let root = b.path("root");
    let root = root.to_str().unwrap();
    let equals = format!("--sysroot={root}");
    let needs = |args: &[&str]| b.program("m", &[&["m.o"], args].concat()).elf.named(NEEDED);
    for args in [
        &[&equals, "-L=/usr/lib", "-Lother", "-lf"][..],
        &["-lf", "-L$SYSROOT/usr/lib", "-L", "other", &equals],
        &[
            &equals,
            "--library-path==/usr/lib",
            "--library-path=other",
            "-lf",
        ],
        &[&equals, "-L", "=/usr/lib", "-Lother", "--library", "f"],
    ] {
        assert_eq!(needs(args), ["libf.so.1"], "{args:?}");
    }
    b.write("beside.so", "INPUT(root/lib/libf.so.1, f.o)");
    assert_eq!(needs(&["./beside.so"]), ["libf.so.1"]);
    b.write("other/named.so", "GROUP(libf.so.1)");
    assert_eq!(needs(&["other/named.so", "-Lroot/lib"]), ["libf.so.1"]);
    b.write("none.so", "GROUP(libnone.so)");
    b.ld(&["-o", "x", "m.o", "none.so"]).bad(&["libnone.so"]);
    b.write("other/beside.so", "GROUP(named.so)");
    assert_eq!(needs(&["other/beside.so", "-Lroot/lib"]), ["libf.so.1"]);
    // Another machine's: a shared library, and an archive.
    std::fs::create_dir(b.path("pc")).unwrap();
    b.write("pc.c", "int f(void) { return 2; }");
    b.run("gcc", &["-c", "-o", "pc/f.o", "pc.c"]).good();
    b.run("ar", &["rcs", "pc/libf.a", "pc/f.o"]).good();
    b.write("pc/libf.so", b"\x7fELF\x02\x01\x01\0\0\0\0\0");
    assert_eq!(
        needs(&["-Lpc", "-Lroot/lib", "-l:libf.so.1"]),
        ["libf.so.1"]
    );
    b.ar("other/libf.a", &["f.o"]);
    assert!(needs(&["-Lpc", "-Lother", "-lf"]).is_empty());
    b.write("pc/libf.a", "!<arch>\n");
    b.write("pc/libf.so", "x");
    b.ld(&["-o", "x", "m.o", "-Lpc", "-lf"])
        .bad(&["pc/libf.so"]);
    std::fs::remove_file(b.path("pc/libf.so")).unwrap();
    b.ld(&["-o", "x", "m.o", "-Lpc", "-lf"])
        .bad(&["undefined symbol: f"]);
    b.write("pc/libf.a", "!<arch>\n/ ");
    b.ld(&["-o", "x", "m.o", "-Lpc", "-lf"]).bad(&["pc/libf.a"]);
}

/// Short names of options that have long ones.
#[test]
fn short_names() {
    let b = bench();
    b.cc("m", "int f(void); void _start(void) { f(); }")
        .cc("f", "int f(void) { return 1; }");
    assert_eq!(
        b.link("libf.so", &["-shared", "-h", "x", "f.o"])
            .elf
            .named(SONAME),
        ["x"]
    );
    for (o, says) in [
        (&["-y", "f"][..], "definition of f"),
        (&["-t"], "f.o"),
        (&["-M"], "f.o"),
    ] {
        let d = b.ld(&[&["-o", "m", "m.o", "f.o"], o].concat());
        assert!(d.status == Some(0) && d.out.contains(says), "{o:?} {d:?}");
    }
}

/// Where to look, said in two words.
#[test]
fn directories_in_the_next_word() {
    let b = bench();
    b.cc("m", "int f(void); void _start(void) { f(); }")
        .cc("f", "int f(void) { return 1; }");
    std::fs::create_dir_all(b.path("root/lib")).unwrap();
    b.lib("root/lib/libf.so", &["f.o"]);
    let root = b.path("root");
    for args in [
        &["-L", "root/lib"][..],
        &["--library-path", "root/lib"],
        &["--sysroot", root.to_str().unwrap(), "-L=/lib"],
    ] {
        assert_eq!(
            b.link("m", &[&["m.o", "-lf"], args].concat())
                .elf
                .named(NEEDED)
                .len(),
            1,
            "{args:?}"
        );
    }
}

/// --require-defined is -u, and an error if nobody has the name.
#[test]
fn a_name_that_has_to_be_there() {
    let b = bench();
    b.cc("m", "void _start(void) {} int f(void) { return 1; }");
    b.program("m", &["m.o", "--require-defined=f", "-u", "nowhere"]);
    b.ld(&["-o", "x", "m.o", "--require-defined=nowhere"])
        .bad(&["nowhere"]);
}

/// As clang calls it, with words of its own.
#[test]
fn called_by_clang() {
    let b = bench();
    std::fs::create_dir(b.path("bin")).unwrap();
    std::os::unix::fs::symlink(LD, b.path("bin/ld")).unwrap();
    let clang = |args: &[&str]| {
        b.run(
            "clang",
            &[
                &[
                    "--target=wasm64-unknown-linux-gnu",
                    "-Bbin",
                    "-O2",
                    "-nostdlib",
                    "-ffreestanding",
                ],
                args,
            ]
            .concat(),
        )
    };
    b.write("l.c", "int f(int a) { return a * 2; }").write(
        "m.c",
        format!("{C} int f(int); void _start(void) {{ number(f(21)); leave(0); }}"),
    );
    for args in [
        &[
            "-fPIC",
            "-shared",
            "-Wl,-soname,libl.so",
            "-o",
            "libl.so",
            "l.c",
        ][..],
        &[
            "-o",
            "m",
            "m.c",
            "-L.",
            "-ll",
            "-Wl,--as-needed",
            "-Wl,-O1",
            "-Wl,--build-id",
        ],
    ] {
        let d = clang(args);
        assert!(d.status == Some(0) && d.err.is_empty(), "{d:?}");
    }
    let f = b.look("m");
    assert_eq!(
        (
            f.elf.string(f.elf.segment(3).unwrap().at).as_str(),
            f.elf.named(NEEDED)
        ),
        (LOADER, vec!["libl.so".into()])
    );
    assert_eq!(b.go(&["m", "libl.so"]).0, "42 ");
    let d = clang(&["-shared", "-o", "no.so", "l.c", "-Wl,--no-such-option"]);
    assert_ne!(d.status, Some(0));
    assert!(d.err.contains("--no-such-option"));
}
