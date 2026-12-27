//! --gc-sections: only what somebody can reach.
use crate::bench::*;

#[test]
fn what_nobody_reaches() {
    let b = bench();
    b.cc_with("l", &["-fPIC", "-ffunction-sections", "-fdata-sections"], &format!("{C} static volatile char big[5000] = {{ 1 }}; __attribute__((visibility(\"hidden\"))) int dead(void) {{ return big[3]; }} static int kept = 7; static int deep(void) {{ return kept; }} int (*table[])(void) = {{ deep }}; int shown(void) {{ return table[0](); }}
        __attribute__((visibility(\"hidden\"), used)) int marked(void) {{ return 1; }} __attribute__((constructor)) static void begin(void) {{ say(\"+\"); }} __attribute__((destructor)) static void end(void) {{ say(\"-\"); }} __attribute__((section(\"list\"), used)) static int element = 5; extern int __start_list[]; int first(void) {{ return __start_list[0]; }}"));
    let all = b.lib("liball.so", &["l.o", "-O0"]);
    let f = b.lib("libl.so", &["l.o", "-O0", "--gc-sections"]);
    let gone = |f: &crate::look::File, n: &str| f.module.function(n).ops == ["Unreachable", "End"];
    assert!(!gone(&all, "dead") && gone(&f, "dead"));
    for n in ["shown", "deep", "marked", "begin", "end", "first"] {
        assert!(!gone(&f, n), "{n}");
    }
    assert_eq!(f.elf.gives(), all.elf.gives());
    let size = |f: &crate::look::File| f.elf.section(".data").unwrap().size;
    assert!(
        size(&all) >= 5000 && size(&f) < 1000,
        "{} {}",
        size(&all),
        size(&f)
    );
    assert!(!gone(
        &b.lib(
            "libl.so",
            &["l.o", "-O0", "--gc-sections", "--no-gc-sections"]
        ),
        "dead"
    ));
    b.cc("main", &format!("{C} int shown(void), first(void); void _start(void) {{ number(shown() * 10 + first()); }}"));
    b.program("main", &["main.o", "libl.so", "--gc-sections"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "+75 -");
    b.program("main", &["main.o", "l.o", "--gc-sections"]);
    assert_eq!(b.go(&["main"]).0, "+75 -");
    // A program keeps what its libraries take from it, and what is exported by hand.
    b.cc_with("p", &["-fPIC", "-ffunction-sections"], &format!("{C} int back(void) {{ return 3; }} int unused(void) {{ return 4; }} int by_hand(void) {{ return 5; }} int l(void); void _start(void) {{ number(l()); }}")).cc("k", "int back(void); int l(void) { return back(); }");
    b.lib("libk.so", &["k.o"]);
    let f = b.program(
        "p",
        &[
            "p.o",
            "libk.so",
            "-O0",
            "--gc-sections",
            "--export-dynamic-symbol=by_hand",
        ],
    );
    assert_eq!(b.go(&["p", "libk.so"]).0, "3 ");
    assert_eq!(f.elf.gives(), ["back", "by_hand"]);
    assert!(gone(&f, "unused"));
}
#[test]
fn an_error_while_collecting() {
    let b = bench();
    b.cc("l", "int f(void) { return 1; }")
        .write("map", "V1 { global f; };");
    b.ld(&[
        "-shared",
        "-o",
        "l.so",
        "l.o",
        "--gc-sections",
        "--version-script=map",
    ])
    .bad(&["map:1"]);
}
