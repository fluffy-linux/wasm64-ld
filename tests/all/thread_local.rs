//! Thread-local data: a program's own, a library's, and another file's.
use crate::bench::*;
use crate::look::*;

/// ELF's function that finds a file's thread-local data; in the tests the kernel knows.
const ASK: &str =
    "long __tls_get_addr(long *what) { return linux_syscall(1001, what[0], what[1], 0, 0, 0, 0); }";

/// A program's own lie where the thread pointer points: no question, no relocation.
#[test]
fn a_programs_own() {
    let b = bench();
    b.cc("main", &format!("{C} _Thread_local int a = 3; _Thread_local long zero; static _Thread_local char own[3] = \"xy\"; _Alignas(64) _Thread_local int wide = 9; _Thread_local int *p; void _start(void) {{ a += 4; zero--; number(a); number(zero); say(own); number(wide); number((long)&wide % 64); p = &a; number(*p); leave(0); }}"));
    let f = b.program("main", &["main.o"]);
    assert_eq!(b.go(&["main"]).0, "7 -1 xy9 0 7 ");
    assert!(f.elf.wants().is_empty() && f.elf.relocs().is_empty());
    let t = f.elf.segment(7).unwrap();
    assert_eq!(t.align, 64);
    assert!(f.module.imports.iter().any(|i| i.1 == "__thread_pointer"));
    assert_eq!((t.addr % 64, t.size % 8), (0, 0));
}

/// A library finds its own by __tls_get_addr, with two words that ld.so fills: its number, and 0;
/// for a name that others may take the place of, the number of whose it is, and where.
#[test]
fn a_librarys_own() {
    let b = bench();
    b.cc("l", "static _Thread_local int own = 1; __attribute__((visibility(\"hidden\"))) _Thread_local int hidden = 20; _Thread_local int shown = 300; int l(void) { return own++ + hidden++ + shown++; }").cc("main", &format!("{C} {ASK} int l(void); extern _Thread_local int shown; _Thread_local int before = 5; void _start(void) {{ number(l()); shown += 1000; number(l()); number(before); leave(0); }}"));
    let l = b.lib("libl.so", &["l.o"]);
    let kinds: Vec<(u32, String)> = l
        .elf
        .relocs()
        .iter()
        .map(|r| (r.kind, r.symbol.clone()))
        .collect();
    assert!(
        kinds.contains(&(DTPMOD64, "shown".into()))
            && kinds.contains(&(DTPREL64, "shown".into()))
            && kinds.contains(&(DTPMOD64, "".into())),
        "{kinds:?}"
    );
    assert_eq!(l.elf.wants(), ["__tls_get_addr"]);
    assert_eq!(l.elf.symbol("shown").kind, 6);
    let f = b.program("main", &["main.o", "libl.so"]);
    assert_eq!(f.elf.wants(), ["l", "shown"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "321 1324 5 ");
    assert_eq!(f.elf.gives(), ["__tls_get_addr"]);
    // Where the linker can see who gives __tls_get_addr, it is called by its own type.
    b.cc("ask", &format!("{C} {ASK}"));
    b.lib("libask.so", &["ask.o"]);
    let l = b.lib("libl.so", &["l.o", "libask.so"]);
    let r: Vec<Reloc> = l
        .elf
        .relocs()
        .into_iter()
        .filter(|r| r.symbol == "__tls_get_addr")
        .collect();
    assert_eq!((r.len(), r[0].kind, r[0].addend), (1, JUMP_SLOT, 1));
    b.program("main", &["main.o", "libl.so"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "321 1324 5 ");
}

/// Data that have to be there when the program starts: at a distance from the thread pointer that
/// ld.so writes into a word (ELF's "initial exec").
#[test]
fn at_a_distance() {
    let b = bench();
    b.cc("l", "__attribute__((tls_model(\"initial-exec\"), visibility(\"hidden\"))) _Thread_local int own = 7; __attribute__((tls_model(\"initial-exec\"))) static _Thread_local int more = 8; int l(void) { return own++ * 10 + more++; }").cc("main", &format!("{C} {ASK} int l(void); _Thread_local long mine = 1; void _start(void) {{ number(l()); number(l()); number(mine); leave(0); }}"));
    let l = b.lib("libl.so", &["l.o"]);
    assert!(
        l.elf
            .relocs()
            .iter()
            .any(|r| (r.kind, r.symbol.as_str()) == (TPREL64, ""))
            && !l.elf.relocs().iter().any(|r| r.kind == DTPMOD64)
    );
    b.program("main", &["main.o", "libl.so"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "78 89 1 ");
    // Beside others that are asked for.
    b.cc("l", "__attribute__((tls_model(\"initial-exec\"))) static _Thread_local int early = 7; static _Thread_local int late = 8; int l(void) { return early++ * 10 + late++; }");
    let l = b.lib("libl.so", &["l.o"]);
    for kind in [TPREL64, DTPMOD64] {
        assert!(l
            .elf
            .relocs()
            .iter()
            .any(|r| (r.kind, r.symbol.as_str()) == (kind, "")));
    }
    b.program("main", &["main.o", "libl.so"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "78 89 1 ");
}

/// Two libraries and the program, each with some; all four models that the compiler knows.
#[test]
fn every_model() {
    for model in ["global-dynamic", "local-dynamic", "local-exec"] {
        let b = bench();
        let text = |n: &str, v: i32| {
            format!("_Thread_local int {n} = {v}; static _Thread_local int s{n} = {v}; int get_{n}(void) {{ return {n}++ + s{n}--; }}")
        };
        let flag = format!("-ftls-model={model}");
        let pic: &[&str] = if model == "local-exec" {
            &["-fPIE"]
        } else {
            &["-fPIC"]
        };
        b.cc_with("main", &[pic, &[&flag]].concat(), &format!("{C} {ASK} {} int get_a(void), get_b(void); void _start(void) {{ for (int i = 0; i < 2; i++) {{ number(get_m()); number(get_a()); number(get_b()); }} leave(0); }}", text("m", 1)));
        let flag = if model == "local-exec" {
            "-ftls-model=global-dynamic".to_string()
        } else {
            flag
        };
        b.cc_with("a", &["-fPIC", &flag], &text("a", 10)).cc_with(
            "b",
            &["-fPIC", &flag],
            &text("b", 100),
        );
        b.lib("liba.so", &["a.o"]);
        b.lib("libb.so", &["b.o"]);
        b.program("main", &["main.o", "liba.so", "libb.so"]);
        assert_eq!(
            b.go(&["main", "liba.so", "libb.so"]).0,
            "2 20 200 2 20 200 ",
            "{model}"
        );
    }
}

/// A library's that others see, and that are there from the start: the compiler has said that they
/// are the library's own, as Mesa does with its current context.
#[test]
fn shown_and_there_from_the_start() {
    let b = bench();
    b.cc_with("l", &["-fPIC", "-ftls-model=initial-exec"], "_Thread_local int shown = 3; int l(void) { return shown++; }").cc("main", &format!("{C} {ASK} int l(void); extern _Thread_local int shown; void _start(void) {{ number(l()); shown += 10; number(l()); leave(0); }}"));
    b.lib("libl.so", &["l.o"]);
    b.program("main", &["main.o", "libl.so"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "3 14 ");
}

/// Between the objects of one file.
#[test]
fn of_another_object() {
    let b = bench();
    b.cc("one", "_Thread_local int a = 1; _Thread_local int zero; extern _Thread_local int c; int one(void) { return a + c; }").cc("two", "extern _Thread_local int a, zero; _Thread_local int c = 30; _Thread_local char d = 4; int two(void) { zero += 2; return a + c + d + zero; }");
    b.cc("main", &format!("{C} {ASK} int one(void), two(void); void _start(void) {{ number(one()); number(two()); leave(0); }}"));
    b.program("main", &["main.o", "one.o", "two.o"]);
    assert_eq!(b.go(&["main"]).0, "31 37 ");
    b.lib("libt.so", &["one.o", "two.o"]);
    b.program("main", &["main.o", "libt.so"]);
    assert_eq!(b.go(&["main", "libt.so"]).0, "31 37 ");
}
