//! ld -r: objects joined into one, which is linked later.
use crate::bench::*;

/// What is linked from one joined object does the same as what is linked from its parts.
#[test]
fn joined_and_linked() {
    let b = bench();
    b.cc("one", &format!("{C} static int own = 1; int a = 5; int *p = &a; extern int c; int two(int); int w(void); __attribute__((visibility(\"hidden\"))) int h(void) {{ return own; }} int one(void) {{ return two(*p) + c + h() + w(); }} __attribute__((constructor)) static void begin(void) {{ say(\"+one \"); }}"))
        .cc("two", &format!("{C} static int own = 100; int c = 6; int w(void) {{ return 2; }} int two(int x) {{ return x * own; }} __attribute__((constructor(101))) static void begin(void) {{ say(\"+two \"); }} __attribute__((destructor)) static void end(void) {{ say(\"-two \"); }}")).cc("main", &format!("{C} int one(void); void _start(void) {{ number(one()); }}"));
    for r in ["-r", "--relocatable", "-i"] {
        b.ld(&[r, "-o", "both.o", "one.o", "two.o"]).good();
        b.program("main", &["main.o", "both.o"]);
        assert_eq!(b.go(&["main"]).0, "+two +one 509 -two ");
    }
    b.ld(&["-r", "-m", "wasm64", "-o", "all.o", "both.o", "main.o"])
        .good();
    b.program("main", &["all.o"]);
    assert_eq!(b.go(&["main"]).0, "+two +one 509 -two ");
    assert_eq!(
        b.lib("libb.so", &["both.o"]).elf.gives(),
        ["a", "c", "one", "p", "two", "w"]
    );
    b.ar("libtwo.a", &["two.o"]);
    b.ld(&["-r", "-o", "some.o", "one.o", "libtwo.a"]).good();
    assert!(b.tool("nm", &["some.o"]).good().contains(" T two"));
    b.ld(&["-r", "-o", "no.o", "missing.o"]).bad(&["missing.o"]);
    assert!(!b.is("no.o"));
    b.lib("libtwo.so", &["two.o"]);
    b.ld(&["-r", "-o", "no.o", "one.o", "libtwo.so"])
        .bad(&["libtwo.so", "shared library"]);
}

/// A weak function whose place another took is in the joined object still, without a name.
#[test]
fn a_weak_function_that_lost() {
    let b = bench();
    b.cc(
        "one",
        "__attribute__((weak)) int w(void) { return 1; } int one(void) { return w(); }",
    )
    .cc("two", "int w(void) { return 2; }");
    b.cc(
        "main",
        &format!("{C} int one(void); void _start(void) {{ number(one()); leave(0); }}"),
    );
    b.ld(&["-r", "-o", "both.o", "one.o", "two.o"]).good();
    b.program("main", &["main.o", "both.o"]);
    assert_eq!(b.go(&["main"]).0, "2 ");
}

#[test]
fn joined_with_thread_local_data() {
    let b = bench();
    b.cc("one", "_Thread_local int a = 3; _Thread_local int zero; static _Thread_local int own = 40; int one(void) { return a + zero + own++; }").cc("two", "extern _Thread_local int a; _Thread_local int b = 500; int two(void) { zero: return a++ + b; }").cc("main", &format!("{C} int one(void), two(void); _Thread_local char first = 1; void _start(void) {{ number(one()); number(two()); number(one()); number(first); leave(0); }}"));
    b.ld(&["-r", "-o", "both.o", "one.o", "two.o"]).good();
    b.program("main", &["main.o", "both.o"]);
    assert_eq!(b.go(&["main"]).0, "43 503 45 1 ");
    // Another file's, too.
    b.ld(&["-r", "-o", "half.o", "two.o"]).good();
    b.program("main", &["main.o", "half.o", "one.o"]);
    assert_eq!(b.go(&["main"]).0, "43 503 45 1 ");
}
