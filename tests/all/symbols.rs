//! Whose a name is: weak, hidden and missing ones, archives, shared libraries, and what is said
//! about them on the command line.
use crate::bench::*;
use crate::look::*;

/// A program that prints one number.
fn prints(b: &Bench, what: &str) {
    b.cc(
        "main",
        &format!("{C} {what} void _start(void) {{ number(value()); leave(0); }}"),
    );
}

#[test]
fn what_a_library_gives() {
    let b = bench();
    b.cc("l", "int data = 1; char zero[12]; const int fixed = 2; __attribute__((weak)) int weak = 3; __attribute__((visibility(\"hidden\"))) int hidden = 4; static int own = 5; _Thread_local int thread = 6;
        int f(void) { return data + own; } __attribute__((weak)) int g(void) { return hidden; } __attribute__((visibility(\"hidden\"), noinline)) int h(int a) { return a + own; } int user(void) { return h(2) + ++own + ++hidden; } int (*pointer)(int) = h;");
    let f = b.lib("libl.so", &["l.o"]);
    let e = &f.elf;
    assert_eq!(
        e.gives(),
        ["data", "f", "fixed", "g", "pointer", "thread", "user", "weak", "zero"]
    );
    assert!(e.wants().iter().all(|n| n == "__tls_get_addr"));
    for (name, kind, bind, size) in [
        ("data", 1, 1, 4),
        ("zero", 1, 1, 12),
        ("fixed", 1, 1, 4),
        ("weak", 1, 2, 4),
        ("thread", 6, 1, 4),
        ("f", 2, 1, 2),
        ("g", 2, 2, 2),
    ] {
        let s = e.symbol(name);
        assert_eq!(
            (s.kind, s.bind, s.size, s.other),
            (kind, bind, size, 0),
            "{name}"
        );
    }
    assert_eq!(
        (
            e.int(e.symbol("data").value),
            e.int(e.symbol("fixed").value),
            e.int(e.symbol("weak").value),
            e.word(e.symbol("zero").value)
        ),
        (1, 2, 3, 0)
    );
    // A function that others can name has two places: the entry of the one type, then the function
    // itself.  One whose address alone is taken has one.
    let at = |name: &str| e.symbol(name).value - FUNCTIONS;
    let one = f.module.at(at("f"));
    assert_eq!(
        (
            one.name.as_str(),
            one.ty.params().len(),
            one.ty.results().len()
        ),
        ("f.entry", 16, 1)
    );
    assert_eq!(f.module.at(at("f") + 1).name, "f");
    assert_eq!(f.module.table.len(), 2 * 3 + 1);
}

/// What is nobody's: an error that says the name, and who wants it, but for a weak one, whose
/// address is 0.
#[test]
fn undefined_names() {
    let b = bench();
    prints(&b, "__attribute__((weak)) int maybe(void); extern __attribute__((weak)) int perhaps; int (*volatile p)(void) = maybe; __attribute__((noinline)) long value(void) { return (maybe ? maybe() : 10) + (&perhaps ? perhaps : 20) + (p ? 1 : 30); }");
    let f = b.program("main", &["main.o"]);
    assert_eq!(b.go(&["main"]).0, "60 ");
    assert!(f.elf.wants().is_empty());
    prints(&b, "extern __attribute__((weak, visibility(\"hidden\"))) int data[4]; extern __attribute__((weak, visibility(\"hidden\"))) int function(void); long value(void) { return (long)(data + 1) * 10 + (function ? 1 : 2); }");
    b.program("main", &["main.o"]);
    assert_eq!(b.go(&["main"]).0, "42 ");
    b.cc("wrong", &format!("{C} int nowhere(void); extern int missing; __attribute__((noinline)) int user(void) {{ return nowhere() + missing; }} void _start(void) {{ say(\"before \"); user(); }}"));
    b.ld(&["-o", "wrong", "wrong.o"]).bad(&[
        "undefined symbol: nowhere",
        "undefined symbol: missing",
        "user",
    ]);
    assert!(!b.is("wrong"), "no half a program");
    // A library may leave it to others, until somebody says no; a program may, if somebody says so.
    assert_eq!(
        b.lib("libw.so", &["wrong.o"]).elf.wants(),
        ["missing", "nowhere"]
    );
    for no in [&["--no-undefined"][..], &["-z", "defs"], &["-zdefs"]] {
        b.ld(&[&["-shared", "-o", "libx.so", "wrong.o"], no].concat())
            .bad(&["undefined symbol: nowhere"]);
    }
    for any in [&["--unresolved-symbols=ignore-all"][..], &["-z", "undefs"]] {
        b.program("wrong", &[&["wrong.o"], any].concat());
        assert_eq!(b.go(&["wrong"]).1, 128, "a call of nobody is a trap");
    }
    // A library that a library needs.
    b.cc("user", "int user(void); void _start(void) { user(); }");
    b.ld(&["-o", "user", "user.o", "libw.so"])
        .bad(&["undefined reference", "nowhere", "libw.so"]);
    b.program("user", &["user.o", "libw.so", "--allow-shlib-undefined"]);
}

#[test]
fn a_name_that_two_have() {
    let b = bench();
    b.cc("one", "int twice(void) { return 1; }")
        .cc(
            "two",
            "int twice(void) { return 2; } int more(void) { return 0; }",
        )
        .cc(
            "weak",
            "__attribute__((weak)) int twice(void) { return 3; }",
        );
    prints(&b, "int twice(void); int value(void) { return twice(); }");
    b.ld(&["-o", "main", "main.o", "one.o", "two.o"]).bad(&[
        "duplicate symbol: twice",
        "one.o",
        "two.o",
    ]);
    for any in [&["--allow-multiple-definition"][..], &["-z", "muldefs"]] {
        b.program("main", &[&["main.o", "one.o", "two.o"], any].concat());
        assert_eq!(b.go(&["main"]).0, "1 ");
    }
    // A strong one is meant, wherever the weak one stands.
    for files in [["weak.o", "two.o"], ["two.o", "weak.o"]] {
        b.program("main", &["main.o", files[0], files[1]]);
        assert_eq!(b.go(&["main"]).0, "2 ");
    }
    // (There are no common ones: LLVM has none for WebAssembly.)
}

#[test]
fn archives() {
    let b = bench();
    b.cc("one", "int two(void); int one(void) { return two() + 1; }")
        .cc("two", "int two(void) { return 2; }")
        .cc(
            "three",
            "int three(void) { return 3; } int nowhere(void); int four(void) { return nowhere(); }",
        );
    prints(&b, "int one(void); int value(void) { return one(); }");
    b.ar("liball.a", &["one.o", "two.o", "three.o"])
        .ar("lib1.a", &["one.o"])
        .ar("lib2.a", &["two.o"]);
    std::fs::create_dir(b.path("d")).unwrap();
    std::fs::rename(b.path("liball.a"), b.path("d/liball.a")).unwrap();
    // Only what somebody wants is fetched, whatever the order, with a group or without.
    for args in [
        &["main.o", "d/liball.a"][..],
        &["d/liball.a", "main.o"],
        &["main.o", "lib1.a", "lib2.a"],
        &["main.o", "lib2.a", "lib1.a"],
        &["--start-group", "lib2.a", "lib1.a", "--end-group", "main.o"],
        &["-(", "lib2.a", "lib1.a", "-)", "main.o"],
        &["main.o", "-L", "d", "-lall"],
        &["-lall", "main.o", "-Ld"],
        &["main.o", "--library-path=d", "--library=all"],
        &["main.o", "-L.", "-l:lib1.a", "-l:lib2.a"],
        &[
            "main.o",
            "--start-lib",
            "one.o",
            "two.o",
            "three.o",
            "--end-lib",
        ],
    ] {
        let f = b.program("main", args);
        assert_eq!(b.go(&["main"]).0, "3 ", "{args:?}");
        assert!(!f.module.has("three"));
    }
    // All of it, for a library; and only for those between the two words.
    assert_eq!(
        b.lib(
            "libs.so",
            &[
                "--whole-archive",
                "d/liball.a",
                "--no-whole-archive",
                "main.o"
            ]
        )
        .elf
        .gives(),
        ["_start", "four", "one", "three", "two", "value"]
    );
    assert_eq!(
        b.lib(
            "libs.so",
            &[
                "--whole-archive",
                "lib1.a",
                "--no-whole-archive",
                "lib2.a",
                "d/liball.a"
            ]
        )
        .elf
        .gives(),
        ["one", "two"]
    );
    assert_eq!(
        b.lib(
            "libs.so",
            &[
                "--push-state",
                "--whole-archive",
                "lib1.a",
                "--pop-state",
                "lib2.a",
                "d/liball.a"
            ]
        )
        .elf
        .gives(),
        ["one", "two"]
    );
    assert_eq!(
        b.lib(
            "libs.so",
            &[
                "--whole-archive",
                "--push-state",
                "--no-whole-archive",
                "lib2.a",
                "--pop-state",
                "lib1.a"
            ]
        )
        .elf
        .gives(),
        ["one", "two"]
    );
    assert_eq!(
        b.lib(
            "libs.so",
            &[
                "--whole-archive",
                "--push-state",
                "--no-whole-archive",
                "d/liball.a",
                "--pop-state",
                "lib2.a"
            ]
        )
        .elf
        .gives(),
        ["two"]
    );
    // A name that is asked for by itself.
    assert_eq!(
        b.lib("libs.so", &["-u", "two", "d/liball.a"]).elf.gives(),
        ["two"]
    );
    assert_eq!(
        b.lib("libs.so", &["--undefined=two", "-uone", "d/liball.a"])
            .elf
            .gives(),
        ["one", "two"]
    );
    assert_eq!(
        b.lib("libs.so", &["--require-defined=three", "d/liball.a"])
            .elf
            .gives(),
        ["four", "three"]
    );
    // Names that an archive's members have are not for others, if somebody says so.
    for libs in ["ALL", "lib1.a:liball.a", "x.a,liball.a"] {
        assert_eq!(
            b.lib("libs.so", &["main.o", "d/liball.a", "--exclude-libs", libs])
                .elf
                .gives(),
            ["_start", "value"],
            "{libs}"
        );
    }
}

/// An archive that has only its members' names, as meson makes them.
#[test]
fn thin_archives() {
    let b = bench();
    b.cc("one", "int one(void) { return 1; }");
    prints(&b, "int one(void); int value(void) { return one(); }");
    std::fs::create_dir(b.path("d")).unwrap();
    b.run("llvm-ar", &["rcsT", "d/libt.a", "one.o"]).good();
    assert!(b.read("d/libt.a").starts_with(b"!<thin>\n"));
    assert_eq!(
        b.lib("libs.so", &["main.o", "d/libt.a"]).elf.gives(),
        ["_start", "one", "value"]
    );
    for more in [&[][..], &["--whole-archive"], &["-u", "one"]] {
        assert_eq!(
            b.lib(
                "libs.so",
                &[&["main.o", "d/libt.a", "--exclude-libs", "ALL"], more].concat()
            )
            .elf
            .gives(),
            ["_start", "value"],
            "{more:?}"
        );
    }
}

/// Of two that give a name the first one counts, the program before its libraries; and all of them
/// mean the same.
#[test]
fn one_name_for_all() {
    let b = bench();
    let lib = "int data = 1; __attribute__((noinline)) int f(void) { return 10; } int call(void) { return f() + data; } int *data_at(void) { return &data; } typedef int F(void); F *f_at(void) { return f; }";
    b.cc_with("l", &["-fPIC", "-fsemantic-interposition"], lib);
    prints(&b, "int call(void), f(void); extern int data; int *data_at(void); typedef int F(void); F *f_at(void); int value(void) { return call() + (data_at() == &data) * 100 + (f_at() == f) * 200; }");
    b.lib("libl.so", &["l.o"]);
    let f = b.program("main", &["main.o", "libl.so"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "311 ");
    assert_eq!(
        (f.elf.wants(), f.elf.gives().len()),
        (
            vec![
                "call".into(),
                "data".into(),
                "data_at".into(),
                "f".into(),
                "f_at".into()
            ],
            0
        )
    );
    // A list of the names to keep is about the debugger's, not about what a library gives (libtool
    // passes one for C++).
    b.write("names", "f\n");
    assert_eq!(
        b.lib("libl.so", &["l.o", "-retain-symbols-file", "names"])
            .elf
            .gives(),
        ["call", "data", "data_at", "f", "f_at"]
    );
    // The program's own take the library's place, in the library too: it gives them because the
    // library names them.
    b.cc("own", "int data = 5; int f(void) { return 50; }");
    let f = b.program("main", &["main.o", "own.o", "libl.so"]);
    assert_eq!(f.elf.gives(), ["data", "f"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "355 ");
    // But not where the library has been told to mean its own: for all, for functions, for what is
    // hidden.
    let g = b.lib("libl.so", &["l.o", "-Bsymbolic"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "11 ");
    assert!(g.elf.relocs().is_empty());
    b.lib("libl.so", &["l.o", "-Bsymbolic-functions"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "115 ");
    b.write("some.list", "{ data; };");
    b.lib("libl.so", &["l.o", "--dynamic-list=some.list"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "115 ");
}

/// Visibility "protected": others see it, but the library means its own.
#[test]
#[ignore = "LLVM's objects for WebAssembly have a mark for hidden names, and none for protected ones: the linker can't know"]
fn protected_names() {
    let b = bench();
    b.cc_with("l", &["-fPIC", "-fsemantic-interposition"], "__attribute__((visibility(\"protected\"))) int data = 1; __attribute__((visibility(\"protected\"), noinline)) int f(void) { return 10; } int call(void) { return f() + data; }");
    prints(&b, "int call(void); int data = 5; int f(void) { return 50; } int value(void) { return call(); }");
    let f = b.lib("libl.so", &["l.o"]);
    assert_eq!(f.elf.gives(), ["call", "data", "f"]);
    b.program("main", &["main.o", "libl.so"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "11 ");
}

#[test]
fn what_a_program_gives() {
    let b = bench();
    b.cc("l", "int wanted(void); int l(void) { return wanted(); }");
    b.lib("libl.so", &["l.o"]);
    prints(&b, "int l(void); int wanted(void) { return 4; } int other(void) { return 5; } int third = 6; __attribute__((visibility(\"hidden\"))) int no; int value(void) { return l() + no; }");
    let gives = |args: &[&str]| {
        b.program("main", &[&["main.o", "libl.so"], args].concat())
            .elf
            .gives()
    };
    assert_eq!(gives(&[]), ["wanted"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "4 ");
    let all = ["_start", "other", "third", "value", "wanted"];
    assert_eq!(gives(&["-E"]), all);
    assert_eq!(gives(&["--export-dynamic"]), all);
    assert_eq!(gives(&["-export-dynamic"]), all);
    assert_eq!(gives(&["-E", "--no-export-dynamic"]), ["wanted"]);
    assert_eq!(
        gives(&["--export-dynamic-symbol=oth*"]),
        ["other", "wanted"]
    );
    b.write("list", "{ third; };");
    assert_eq!(gives(&["--dynamic-list", "list"]), ["third", "wanted"]);
    b.write("glob", "{ oth*; extern \"C\" { value; }; };");
    assert_eq!(
        gives(&["--export-dynamic-symbol-list=glob"]),
        ["other", "value", "wanted"]
    );
    // As rustc says it, to wasm-ld.
    assert_eq!(
        gives(&["--export", "other", "--export=third"]),
        ["other", "third", "wanted"]
    );
    assert_eq!(
        b.lib("libm.so", &["main.o", "--export=other", "--export=third"])
            .elf
            .gives(),
        ["other", "third"]
    );
}

/// Which libraries a file says it needs: by its own order, by their sonames, once each, and only
/// those that give something where somebody has asked for that.
#[test]
fn needed_libraries() {
    let b = bench();
    std::fs::create_dir(b.path("d")).unwrap();
    for (n, so) in [
        ("one", "-soname=libone.so.1"),
        ("two", "-soname=libtwo.so"),
        ("bare", ""),
    ] {
        b.cc(n, &format!("int {n}(void) {{ return 1; }}"));
        let mut args = vec!["-shared", so, "-o"];
        args.retain(|a| !a.is_empty());
        let (out, o) = (format!("d/lib{n}.so"), format!("{n}.o"));
        args.extend([out.as_str(), o.as_str()]);
        b.ld(&args).good();
    }
    prints(&b, "int one(void); int value(void) { return one(); }");
    let needs = |args: &[&str]| {
        b.program("main", &[&["main.o", "-Ld"], args].concat())
            .elf
            .named(NEEDED)
    };
    assert_eq!(needs(&["-ltwo", "-lone"]), ["libtwo.so", "libone.so.1"]);
    assert_eq!(needs(&["-lone", "-lone", "d/libone.so"]), ["libone.so.1"]);
    assert_eq!(needs(&["--as-needed", "-ltwo", "-lone"]), ["libone.so.1"]);
    assert_eq!(
        needs(&["--as-needed", "-ltwo", "--no-as-needed", "-lone", "-lbare"]),
        ["libone.so.1", "libbare.so"]
    );
    assert_eq!(
        needs(&[
            "--push-state",
            "--as-needed",
            "-ltwo",
            "--pop-state",
            "-lbare",
            "-lone"
        ]),
        ["libbare.so", "libone.so.1"]
    );
    // Without a soname: by the path that it was given by, or by its name if -l has found it.
    assert_eq!(
        needs(&["-lone", "d/libbare.so"]),
        ["libone.so.1", "d/libbare.so"]
    );
    assert_eq!(needs(&["-lone", "./d/libbare.so"])[1], "./d/libbare.so");
    assert_eq!(needs(&["-lone", "-l:libbare.so"])[1], "libbare.so");
    // -l takes the shared library before the archive, in each directory; where only archives are
    // allowed, those.
    b.ar("d/libone.a", &["one.o"]);
    assert_eq!(needs(&["-lone"]), ["libone.so.1"]);
    for only in [
        ["-Bstatic", "-lone"],
        ["-dn", "-lone"],
        ["-static", "-lone"],
        ["-non_shared", "-lone"],
    ] {
        assert!(needs(&only).is_empty(), "{only:?}");
    }
    assert_eq!(
        needs(&["-Bstatic", "-lone", "-Bdynamic", "-ltwo"]),
        ["libtwo.so"]
    );
    assert_eq!(
        needs(&["-push-state", "-Bstatic", "-pop-state", "-lone"]),
        ["libone.so.1"]
    );
    std::fs::create_dir(b.path("e")).unwrap();
    std::fs::copy(b.path("d/libone.a"), b.path("e/libone.a")).unwrap();
    assert!(
        needs(&["-lone"]).len() == 1
            && b.program("main", &["main.o", "-Le", "-Ld", "-lone"])
                .elf
                .named(NEEDED)
                .is_empty()
    );
    b.ld(&["-o", "no", "main.o", "-Ld", "-lnone"]).bad(&[
        "cannot find -lnone",
        "libnone.so",
        "libnone.a",
        " d",
    ]);
    b.ld(&["-o", "no", "main.o", "-Bstatic", "-Ld", "-ltwo"])
        .bad(&["cannot find -ltwo", "libtwo.a"]);
    b.ld(&["-o", "no", "main.o", "-Bstatic", "-Ld", "-l:libone.so"])
        .bad(&["libone.so is a shared library"]);
}

/// Another name for something, given on the command line; and calls that go to a wrapper.
#[test]
fn other_names() {
    let b = bench();
    b.cc("one", "int one(void) { return 1; } int data = 40;");
    prints(
        &b,
        "int second(void); extern int again; int value(void) { return second() + again; }",
    );
    b.program(
        "main",
        &[
            "main.o",
            "one.o",
            "--defsym=second=one",
            "--defsym",
            "again=data",
        ],
    );
    assert_eq!(b.go(&["main"]).0, "41 ");
    b.lib(
        "libone.so",
        &["one.o", "--defsym=second=one", "--defsym=again=data"],
    );
    b.program("main", &["main.o", "libone.so"]);
    assert_eq!(b.go(&["main", "libone.so"]).0, "41 ");
}
#[test]
fn wrapped_names() {
    let b = bench();
    b.cc("one", "int one(void) { return 1; }").cc(
        "wrap",
        "int __real_one(void); int __wrap_one(void) { return __real_one() + 10; }",
    );
    prints(&b, "int one(void); int value(void) { return one(); }");
    for w in [&["--wrap=one"][..], &["--wrap", "one"], &["-wrap", "one"]] {
        b.program("main", &[&["main.o", "one.o", "wrap.o"], w].concat());
        assert_eq!(b.go(&["main"]).0, "11 ", "{w:?}");
    }
    b.lib("libone.so", &["one.o"]);
    b.program("main", &["main.o", "wrap.o", "libone.so", "--wrap=one"]);
    assert_eq!(b.go(&["main", "libone.so"]).0, "11 ");
}
