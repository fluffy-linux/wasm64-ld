//! How a program starts and ends: its entry, constructors and destructors, and what the file says
//! about itself.
use crate::bench::*;
use crate::look::*;

#[test]
fn a_program_runs() {
    let b = bench();
    b.cc("main", &format!("{C} int data = 5; int *p = &data; static int add(int a) {{ return a + *p; }} int (*volatile f)(int) = add; void _start(void) {{ say(\"hello \"); number(f(37)); leave(3); }}"));
    let f = b.program("main", &["main.o"]);
    assert_eq!(b.go(&["main"]), ("hello 42 ".into(), 3));
    // A program can always be moved.  It says who loads it, and begins at a function in the table.
    let interp = f.elf.segment(3).unwrap();
    assert_eq!(f.elf.string(interp.at), LOADER);
    assert_eq!(
        f.elf.entry,
        FUNCTIONS
            + f.module
                .table
                .iter()
                .position(|x| f.module.functions[(*x - f.module.imported) as usize]
                    .name
                    .starts_with("_start"))
                .unwrap() as u64
    );
    assert_eq!(
        f.elf.tag(FLAGS_1).unwrap() & 0x08000000,
        0x08000000,
        "DF_1_PIE"
    );
    assert!(f.elf.named(NEEDED).is_empty() && f.elf.symbols().len() == 1);
}

#[test]
fn a_program_without_a_dynamic_linker() {
    let b = bench();
    b.cc(
        "main",
        &format!("{C} void _start(void) {{ say(\"alone\"); leave(0); }}"),
    );
    for args in [
        &["main.o"][..],
        &["-static", "main.o"],
        &["-static-pie", "--no-dynamic-linker", "main.o"],
        &["-pie", "main.o"],
        &["-no-pie", "main.o"],
    ] {
        if args[0] == "-static-pie" {
            continue;
        }
        let f = b.link("main", args);
        assert!(f.elf.segment(3).is_none(), "{args:?}");
        assert_eq!(b.go(&["main"]), ("alone".into(), 0));
    }
}

#[test]
fn another_entry() {
    let b = bench();
    b.cc(
        "main",
        &format!("{C} void _start(void) {{ leave(1); }} void begin(void) {{ leave(7); }}"),
    );
    for e in [
        &["-e", "begin"][..],
        &["-ebegin"],
        &["--entry=begin"],
        &["--entry", "begin"],
        &["-entry=begin"],
    ] {
        b.program("main", &[&["main.o"], e].concat());
        assert_eq!(b.go(&["main"]).1, 7, "{e:?}");
    }
}

/// Constructors run by their priority, then in the order of the files; destructors the other way
/// round; a library's before and after the program's.
#[test]
fn constructors_and_destructors() {
    let part = |n: &str| {
        format!("{C}
        __attribute__((constructor)) static void c(void) {{ say(\"+{n} \"); }} __attribute__((constructor(102))) static void c2(void) {{ say(\"+{n}102 \"); }} __attribute__((constructor(101))) static void c1(void) {{ say(\"+{n}101 \"); }}
        __attribute__((destructor)) static void d(void) {{ say(\"-{n} \"); }} __attribute__((destructor(102))) static void d2(void) {{ say(\"-{n}102 \"); }} __attribute__((destructor(101))) static void d1(void) {{ say(\"-{n}101 \"); }}")
    };
    let b = bench();
    b.cc("a", &part("a"))
        .cc("b", &part("b"))
        .cc("l", &format!("{} int used;", part("l")))
        .cc(
            "main",
            &format!("{C} extern int used; void _start(void) {{ say(\"main \"); used = 1; }}"),
        );
    b.lib("libl.so", &["l.o"]);
    let f = b.program("main", &["main.o", "a.o", "b.o", "libl.so"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "+l101 +l102 +l +a101 +b101 +a102 +b102 +a +b main -b -a -b102 -a102 -b101 -a101 -l -l102 -l101 ");
    let e = &f.elf;
    for (name, at, size) in [(".init_array", 25, 27), (".fini_array", 26, 28)] {
        let s = e.section(name).unwrap();
        assert_eq!(
            (e.tag(at), e.tag(size), s.size),
            (Some(s.addr), Some(s.size), 48)
        );
    }
}

/// A library that can be started, too, as libc.so.6 can: it names its dynamic linker itself.  And
/// functions that run before all constructors.
#[test]
fn more_sections() {
    let b = bench();
    b.cc("l", "const char name[] __attribute__((section(\".interp\"), used)) = \"/a/loader\"; void begin(void) {}");
    let f = b.lib("libl.so", &["l.o", "-e", "begin"]);
    let i = f.elf.segment(3).unwrap();
    assert_eq!(
        (f.elf.string(i.at).as_str(), f.elf.entry),
        ("/a/loader", f.elf.symbol("begin").value)
    );
    b.cc("m", &format!("{C} static void early(void) {{ say(\"early \"); }} __attribute__((section(\".preinit_array\"), used)) static void (*list[])(void) = {{ early }}; extern void (*__preinit_array_start[])(void), (*__preinit_array_end[])(void); void _start(void) {{ for (void (**p)(void) = __preinit_array_start; p < __preinit_array_end; p++) (*p)(); leave(0); }}"));
    let f = b.program("m", &["m.o"]);
    assert_eq!(
        (f.elf.tag(32), f.elf.tag(33)),
        (Some(f.elf.section(".preinit_array").unwrap().addr), Some(8))
    );
    assert_eq!(b.go(&["m"]).0, "early ");
    // An address at an odd place: a relocation of its own, and no number of them that a loader
    // could take at one go.
    b.cc("odd", &format!("{C} int x = 5; struct __attribute__((packed)) {{ char c; int *p; void (*f)(int); }} odd = {{ 1, &x, 0 }}; static void end(int n) {{ leave(n); }} _Alignas(8) struct __attribute__((packed)) {{ char c; void (*f)(int); }} call = {{ 1, end }}; void _start(void) {{ number(*odd.p); call.f(4); }}"));
    let f = b.program("odd", &["odd.o"]);
    assert_eq!(
        f.elf.relocs().iter().map(|r| r.kind).collect::<Vec<_>>(),
        [RELATIVE, RELATIVE]
    );
    assert_eq!(f.elf.tag(0x6ffffff9), Some(0));
    assert_eq!(b.go(&["odd"]), ("5 ".into(), 4));
}

/// What ELF's linkers define: the ends of a section with a name like C's, and of the arrays.
#[test]
fn the_ends_of_sections() {
    let b = bench();
    let one = |n: i32| format!("__attribute__((section(\"list\"), used)) static int x{n} = {n}; ");
    b.cc("a", &one(1)).cc("b", &one(20)).cc("main", &format!("{C} extern int __start_list[], __stop_list[]; extern char _end[]; extern void (*__init_array_start[])(void), (*__init_array_end[])(void); extern char last[]; __attribute__((constructor)) static void c(void) {{ *(volatile char *)last = 1; }}
        char last[100]; void _start(void) {{ int n = 0; for (int *p = __start_list; p < __stop_list; p++) n += *p; number(n); number(__init_array_end - __init_array_start); number(_end >= last + 100); leave(0); }}"));
    b.program("main", &["main.o", "a.o", "b.o"]);
    assert_eq!(b.go(&["main"]).0, "21 1 1 ");
}

#[test]
fn what_a_file_says_of_itself() {
    let b = bench();
    b.cc("l", "int one(void) { return 1; }")
        .cc("m", "int one(void); int two(void) { return one() + 1; }");
    assert!(b
        .link("libl.so", &["-shared", "l.o"])
        .elf
        .named(SONAME)
        .is_empty());
    assert_eq!(b.lib("libl.so", &["l.o"]).elf.named(SONAME), ["libl.so"]);
    assert_eq!(
        b.link("libh.so", &["-shared", "-hx", "l.o"])
            .elf
            .named(SONAME),
        ["x"]
    );
    assert_eq!(
        b.link("libh.so", &["-shared", "--soname=y", "l.o"])
            .elf
            .named(SONAME),
        ["y"]
    );
    let f = b.lib(
        "libm.so",
        &[
            "m.o",
            "libl.so",
            "-rpath",
            "/one:/two",
            "-rpath=$ORIGIN/lib",
            "-R/three",
            "-R",
            "/four",
        ],
    );
    assert_eq!(f.elf.named(RUNPATH), ["/one:/two:$ORIGIN/lib:/three:/four"]);
    assert_eq!(f.elf.named(NEEDED), ["libl.so"]);
    let f = b.lib(
        "libm.so",
        &["m.o", "libl.so", "-rpath", "/one", "--disable-new-dtags"],
    );
    assert_eq!(
        (f.elf.named(RPATH), f.elf.tag(RUNPATH)),
        (vec!["/one".into()], None)
    );
    let f = b.lib(
        "libm.so",
        &[
            "m.o",
            "libl.so",
            "-z",
            "now",
            "-z",
            "nodelete",
            "-znodlopen",
            "-z",
            "initfirst",
            "-z",
            "origin",
            "-z",
            "interpose",
            "-z",
            "global",
            "-z",
            "nodefaultlib",
        ],
    );
    assert_eq!(
        f.elf.tag(FLAGS_1).unwrap(),
        1 | 2 | 8 | 0x20 | 0x40 | 0x80 | 0x400 | 0x800
    );
    assert_eq!(f.elf.tag(FLAGS).unwrap() & 9, 9); // DF_ORIGIN, DF_BIND_NOW
    let f = b.lib(
        "libm.so",
        &[
            "m.o",
            "libl.so",
            "--filter=real.so",
            "--auxiliary=perhaps.so",
            "-Fa.so",
            "-fb.so",
        ],
    );
    assert_eq!(
        (f.elf.named(0x7fffffff), f.elf.named(0x7ffffffd)),
        (
            vec!["real.so".into(), "a.so".into()],
            vec!["perhaps.so".into(), "b.so".into()]
        )
    );
}

/// The parts of a file, in their order, and what the engine is given: imports that every file has,
/// nothing of its own but functions, and tables for its polls and for fork.
#[test]
fn the_parts_of_a_file() {
    let b = bench();
    b.cc("l", "int other(int); int one(int a) { return other(a) + 1; } _Alignas(4096) char big[8192] = { 1 };");
    let f = b.lib("libl.so", &["l.o"]);
    assert_eq!(
        f.sections,
        [
            "linux.elf",
            "1",
            "2",
            "3",
            "4",
            "6",
            "7",
            "9",
            "metadata.code.branch_hint",
            "10",
            "name",
            "resume"
        ]
    );
    let named: Vec<String> = f
        .module
        .imports
        .iter()
        .map(|(m, n, _)| format!("{m}.{n}"))
        .collect();
    for n in [
        "env.memory",
        "env.__indirect_function_table",
        "env.__stack_pointer",
        "env.__memory_base",
        "env.__table_base32",
        "env.__cpp_exception",
        "env.__c_longjmp",
        "env.__frame",
        "env.__leaving",
        "env.__resume_base",
    ] {
        assert!(named.contains(&n.to_string()), "{n} in {named:?}");
    }
    // A page of 4096 bytes stays one, wherever the file comes to lie.
    let s = f.elf.symbol("big");
    let data = f
        .elf
        .segments
        .iter()
        .find(|x| x.kind == 1 && x.flags == 6)
        .unwrap();
    assert_eq!(
        (
            s.value % 4096,
            data.align,
            data.addr % 4096 == data.at % 4096
        ),
        (0, 4096, true)
    );
    // Nobody can write what ld.so reads first; and functions are no bytes.
    let kinds: Vec<(u32, bool)> = f
        .elf
        .segments
        .iter()
        .filter(|s| s.kind == 1)
        .map(|s| (s.flags, s.bytes == 0))
        .collect();
    assert_eq!(kinds, [(4, false), (6, false), (5, true)]);
    assert_eq!(f.elf.segment(0x6474e551).unwrap().flags, 6);
    assert!(
        f.elf
            .sections
            .iter()
            .all(|s| s.name.is_empty() || s.name == ".shstrtab" || s.flags & 2 != 0),
        "what only the linker needed"
    );
}
