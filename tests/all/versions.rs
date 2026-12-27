//! Names with versions: scripts, the assembler's .symver, and what a program then asks for.
use crate::bench::*;
use crate::look::*;

#[test]
fn a_version_script() {
    let b = bench();
    b.cc("l", "int one(void) { return 1; } int two(void) { return 2; } int three(void) { return 3; } int data = 4; int inner(void) { return 5; }").write("map", "V1 { global: one; data; }; # the first\nV2 { global: t*; local: *; } V1; /* the second */");
    for how in [
        &["--version-script=map"][..],
        &["--version-script", "map"],
        &["-version-script", "map"],
    ] {
        let f = b.lib("libl.so", &[&["l.o"], how].concat());
        assert_eq!(
            f.elf.gives(),
            ["data@@V1", "one@@V1", "three@@V2", "two@@V2"]
        );
    }
    let f = b.look("libl.so");
    let (d, n) = (
        f.elf.tag(0x6ffffffc).unwrap(),
        f.elf.tag(0x6ffffffd).unwrap(),
    );
    assert_eq!((d, n), (f.elf.section(".gnu.version_d").unwrap().addr, 3));
    assert!(!f.module.has("inner.entry"), "nobody else can call it");
    b.cc("main", &format!("{C} int one(void), two(void); void _start(void) {{ number(one() + two() * 10); leave(0); }}"));
    let f = b.program("main", &["main.o", "libl.so"]);
    assert_eq!(f.elf.wants(), ["one@V1", "two@V2"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "21 ");
    // A script without a name says only who can see what.
    b.write("anonymous", "{ global: one; local: *; };");
    assert_eq!(
        b.lib("libl.so", &["l.o", "--version-script=anonymous"])
            .elf
            .gives(),
        ["one"]
    );
    // A name in the script that nobody has is no error, but where somebody asks for one.
    b.write("more", "V1 { global: one; nowhere; local: *; };");
    assert_eq!(
        b.lib("libl.so", &["l.o", "--version-script=more"])
            .elf
            .gives(),
        ["one@@V1"]
    );
    b.ld(&[
        "-shared",
        "-o",
        "no.so",
        "l.o",
        "--version-script=more",
        "--no-undefined-version",
    ])
    .bad(&["nowhere"]);
    b.write("wrong", "V1 { global one; };");
    b.ld(&["-shared", "-o", "no.so", "l.o", "--version-script=wrong"])
        .bad(&["wrong:1"]);
    b.ld(&["-shared", "-o", "no.so", "l.o", "--version-script=none"])
        .bad(&["none"]);
}

/// One name in two versions, as glibc has them: the old one for old programs, the new one for who
/// names none.
#[test]
fn two_versions_of_a_name() {
    let b = bench();
    b.cc("l", "int f_old(void) { return 1; } int f_new(void) { return 2; } __asm__(\".symver f_old, f@V1\"); __asm__(\".symver f_new, f@@V2\"); int here(void) { extern int f(void); return f(); }").write("map", "V1 { global: f; here; local: *; }; V2 { global: f; } V1;");
    let f = b.lib("libl.so", &["l.o", "--version-script=map"]);
    assert_eq!(f.elf.gives(), ["f@@V2", "f@V1", "here@@V1"]);
    let old = f
        .elf
        .symbols()
        .into_iter()
        .find(|s| s.version == "@V1" && s.name == "f")
        .unwrap();
    let new = f
        .elf
        .symbols()
        .into_iter()
        .find(|s| s.version == "@@V2" && s.name == "f")
        .unwrap();
    assert_eq!(
        (
            f.module.at(old.value - FUNCTIONS + 1).name.as_str(),
            f.module.at(new.value - FUNCTIONS + 1).name.as_str()
        ),
        ("f_old", "f_new")
    );
    b.cc("main", &format!("{C} int f(void), here(void); void _start(void) {{ number(f() + here() * 10); leave(0); }}"));
    let f = b.program("main", &["main.o", "libl.so"]);
    assert_eq!(f.elf.wants(), ["f@V2", "here@V1"]);
    // A program that asks for the old one gets it.
    b.cc(
        "asks.ll",
        "declare i32 @\"f@V1\"()\ndefine i32 @two() { %r = call i32 @\"f@V1\"() ret i32 %r }\n",
    );
    assert_eq!(
        b.lib("liba.so", &["asks.o", "libl.so"]).elf.wants(),
        ["f@V1"]
    );
}
/// A function that keeps its own name beside the one with the version, a constructor among them;
/// and two versions with different types: who calls either gets what it asks for.
#[test]
fn a_version_and_the_name_itself() {
    let b = bench();
    b.cc("l", &format!("{C} __attribute__((noinline)) int f(int a) {{ return a + 1; }} __asm__(\".symver f, f@@V2\"); int call(void) {{ return f(1); }} __attribute__((constructor)) void begin(void) {{ say(\"+\"); }} __asm__(\".symver begin, begin@@V2\"); int g_1(int a) {{ return a; }} long g_2(long a, long b) {{ return a * b; }} __asm__(\".symver g_1, g@V1\"); __asm__(\".symver g_2, g@@V2\");")).write("map", "V1 { global: g; local: *; }; V2 { global: f; call; begin; g; } V1;");
    let f = b.lib("libl.so", &["l.o", "--version-script=map"]);
    assert_eq!(
        f.elf.gives(),
        ["begin@@V2", "call@@V2", "f@@V2", "g@@V2", "g@V1"]
    );
    b.cc("main", &format!("{C} int f(int), call(void); long g(long, long); void _start(void) {{ number(f(5)); number(call()); number(g(6, 7)); leave(0); }}"));
    b.program("main", &["main.o", "libl.so"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "+6 2 42 ");
}
#[test]
fn a_function_and_data_of_a_version() {
    let b = bench();
    b.cc("l", "int d_1 = 1, d_2 = 2; __asm__(\".symver d_1, d@V1\"); __asm__(\".symver d_2, d@@V2\"); int *at(void) { return &d_2; }").write("map", "V1 { global: d; at; local: *; }; V2 { global: d; } V1;");
    let f = b.lib("libl.so", &["l.o", "--version-script=map"]);
    assert_eq!(f.elf.gives(), ["at@@V1", "d@@V2", "d@V1"]);
    let values: Vec<i32> = f
        .elf
        .symbols()
        .iter()
        .filter(|s| s.name == "d")
        .map(|s| f.elf.int(s.value))
        .collect();
    assert_eq!(values.iter().sum::<i32>(), 3);
}
