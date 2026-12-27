//! The code: every way in which it depends on where something lies, and calls by all types.
//! LD_KEEP shows it as the linker writes it, before wasm-opt.
use crate::bench::*;
use crate::look::*;

/// Links with the files in between kept, and gives the code as code.rs has written it.
fn written(b: &Bench, args: &[&str]) -> Module {
    let keep = b.path("keep");
    let done = b.run_with(
        LD,
        &[&["-O0"], args].concat(),
        &[("LD_KEEP", keep.to_str().unwrap())],
    );
    assert_eq!(done.status, Some(0), "{done:?}");
    Module::read(&b.read("keep/code64.wasm"))
}
fn has(m: &Module, f: &str, ops: &[&str]) {
    let all = &m.function(f).ops;
    assert!(
        all.windows(ops.len())
            .any(|w| w.iter().zip(ops).all(|(a, b)| a.starts_with(b))),
        "{f}: no {ops:?} in {all:#?}"
    )
}
const MEMORY: &str = "GlobalGet { global_index: 1 }";
const TABLE: &str = "GlobalGet { global_index: 2 }";

/// The kinds of relocations in code, one function for each.
#[test]
fn relocations_in_code() {
    let b = bench();
    b.cc(
        "a.s",
        r#"
	.functype	other (i32) -> (i32)
	.functype	mine (i32) -> (i32)
	.tagtype	__cpp_exception i64
	.globaltype	__memory_base, i64, immutable
	.globaltype	__table_base, i64, immutable
	.globaltype	__stack_pointer, i64
	.globaltype	__tls_base, i64
	.section	.text.all,"",@
	.globl	calls, data, function, got, got_function, tls, type_and_tag, stack, foreign, mine, none
	.type	none,@function
	.weak	nobody
	.hidden	nobody
	.weak	no_function
	.hidden	no_function
	.functype	no_function () -> ()
none:
	.functype	none () -> (i64)
	i64.const nobody+8@MBREL
	global.get __memory_base
	i64.add
	i64.const no_function@TBREL
	global.get __table_base
	i64.add
	i64.add
	end_function
	.type	calls,@function
	.type	data,@function
	.type	function,@function
	.type	got,@function
	.type	got_function,@function
	.type	tls,@function
	.type	type_and_tag,@function
	.type	stack,@function
	.type	foreign,@function
	.type	mine,@function
	.hidden mine
mine:
	.functype	mine (i32) -> (i32)
	local.get 0
	end_function
calls:
	.functype	calls (i32) -> (i32)
	local.get 0
	call mine
	call other
	end_function
data:
	.functype	data () -> (i64)
	i64.const here+8@MBREL
	global.get __memory_base
	i64.add
	end_function
function:
	.functype	function () -> (i64)
	i64.const mine@TBREL
	global.get __table_base
	i64.add
	end_function
got:
	.functype	got () -> (i64)
	global.get here@GOT
	end_function
got_function:
	.functype	got_function () -> (i64)
	global.get mine@GOT
	end_function
foreign:
	.functype	foreign () -> (i64)
	global.get there@GOT
	global.get other@GOT
	i64.add
	end_function
tls:
	.functype	tls () -> (i64)
	i64.const thread@TLSREL
	global.get __tls_base
	i64.add
	end_function
type_and_tag:
	.functype	type_and_tag (i64) -> (i64)
	block i64
	try_table (catch __cpp_exception 0)
	local.get 0
	throw __cpp_exception
	end_try_table
	unreachable
	end_block
	end_function
stack:
	.functype	stack () -> (i64)
	global.get __stack_pointer
	i64.const 16
	i64.sub
	global.set __stack_pointer
	global.get __stack_pointer
	end_function
	.section	.data.here,"",@
	.globl	here
	.hidden	here
	.p2align	3
here:
	.int64	1
	.int64	2
	.size	here, 16
	.section	.tdata.thread,"T",@
	.p2align	2
thread:
	.int32	5
	.size	thread, 4
	.size	there, 4
	.type	there,@object
	.size	nobody, 4
	.type	nobody,@object
	.section	.custom_section.target_features,"",@
	.int8	2
	.ascii	"+\007atomics"
	.ascii	"+\013bulk-memory"
"#,
    );
    let m = written(&b, &["-shared", "-o", "a.so", "a.o"]);
    let f = b.look("a.so");
    let here = f.elf.section(".data").unwrap().addr;
    has(
        &m,
        "calls",
        &["LocalGet { local_index: 0 }", "Call { function_index: "],
    );
    has(&m, "calls", &["I64Load", "CallIndirect"]);
    has(
        &m,
        "data",
        &[
            &format!("I64Const {{ value: {} }}", here + 8),
            MEMORY,
            "I64Add",
        ],
    );
    has(
        &m,
        "got",
        &[MEMORY, &format!("I64Const {{ value: {here} }}"), "I64Add"],
    );
    let mine = m
        .table
        .iter()
        .position(|x| m.functions[(*x - m.imported) as usize].name == "mine.entry")
        .unwrap();
    has(
        &m,
        "function",
        &[&format!("I64Const {{ value: {mine} }}"), TABLE, "I64Add"],
    );
    has(
        &m,
        "got_function",
        &[TABLE, &format!("I64Const {{ value: {mine} }}"), "I64Add"],
    );
    let slots: Vec<Reloc> = f.elf.relocs();
    let slot = |kind: u32, name: &str| {
        slots
            .iter()
            .find(|r| r.kind == kind && r.symbol == name)
            .unwrap_or_else(|| panic!("{kind} {name}: {slots:?}"))
            .clone()
    };
    has(
        &m,
        "foreign",
        &[&format!(
            "I64Load {{ memarg: MemArg {{ align: 3, max_align: 3, offset: {}, memory: 0 }} }}",
            slot(GLOB_DAT, "there").at
        )],
    );
    // (One slot for both of its uses.  One that is only called through may be filled later.)
    slot(GLOB_DAT, "other");
    assert_eq!(slots.iter().filter(|r| r.symbol == "other").count(), 1);
    slot(JUMP_SLOT, "__tls_get_addr");
    has(
        &m,
        "tls",
        &["I64Const { value: 0 }", "Call { function_index: ", "I64Add"],
    ); // What nobody has is at 0, also where the code is going to add a base.
    has(
        &m,
        "none",
        &[
            "I64Const { value: 8 }",
            "LocalGet",
            "I64Sub",
            "LocalGet",
            "I64Add",
        ],
    );
    has(
        &m,
        "none",
        &["I64Const { value: 0 }", TABLE, "I64Sub", TABLE, "I64Add"],
    );
    has(
        &m,
        "stack",
        &["GlobalGet { global_index: 0 }", "I64Const { value: 16 }"],
    );
    assert!(
        m.function("type_and_tag")
            .ops
            .iter()
            .any(|o| o.starts_with("Throw"))
            && m.functions.len() > 10
    );
}

/// The kinds in data: an address of 64 bits, with something added, of data and of functions, one's
/// own and another's; and a distance.
#[test]
fn relocations_in_data() {
    let b = bench();
    b.cc("a", "extern int there; int other(void); static int own[4] = { 1, 2, 3, 4 }; static int f(void) { return own[1]; } void *list[] = { own, own + 3, f, &there, (char *)&there + 5, other, 0, (void *)7 }; int here = 9; int *mine = &here;")
        .cc("b.s", ".section .rodata.d,\"\",@\n.globl distance\n.p2align 2\ndistance:\n.int32 target-distance\n.int32 7\n.size distance, 8\n.section .data.t,\"\",@\n.p2align 3\ntarget:\n.int64 77\n.size target, 8\n");
    let e = b.lib("a.so", &["a.o", "b.o"]).elf;
    let at = e.symbol("list").value;
    let relative = e.relative();
    let word = |i: u64| at + i * 8;
    assert!(
        relative.contains(&word(0))
            && relative.contains(&word(1))
            && relative.contains(&word(2))
            && !relative.contains(&word(6))
            && !relative.contains(&word(7))
    );
    assert_eq!(e.word(word(1)), e.word(word(0)) + 12);
    assert_eq!(e.int(e.word(word(1))), 4);
    assert!(e.word(word(2)) >= FUNCTIONS);
    assert_eq!((e.word(word(6)), e.word(word(7))), (0, 7));
    let r = |i: u64| {
        let r = e.reloc(word(i));
        (r.kind, r.symbol, r.addend)
    };
    assert_eq!(
        [r(3), r(4), r(5)],
        [
            (ABS64, "there".into(), 0),
            (ABS64, "there".into(), 5),
            (ABS64, "other".into(), 0)
        ]
    );
    let m = e.symbol("mine").value;
    assert_eq!(e.reloc(m).symbol, "here");
    let d = e.symbol("distance").value;
    assert_eq!(e.word((d as i64 + e.int(d) as i64) as u64), 77);
    assert_eq!(e.int(d + 4), 7);
    // An address in 32 bits has no room for what ld.so adds.
    b.cc("c.s", ".section .data.d,\"\",@\n.globl short\nshort:\n.int32 other\n.size short, 4\n.section .data.o,\"\",@\nother:\n.int32 1\n.size other, 4\n");
    b.ld(&["-shared", "-o", "no.so", "c.o"])
        .bad(&["other", "can't be moved"]);
}

/// Code that knows where it lies: only -fPIC gives any other.
#[test]
fn code_that_cant_be_moved() {
    let b = bench();
    b.cc_with(
        "a",
        &["-fno-pic", "-mrelocation-model", "static"].map(|x| x)[..1].as_ref(),
        "extern int there[]; int f(int i) { return there[i]; }",
    );
    let done = b.ld(&["-shared", "-o", "a.so", "a.o"]);
    if done.status != Some(0) {
        done.bad(&["there", "-fPIC", "in f"])
    }
    b.cc("b.s", ".section .text.f,\"\",@\n.globl f\n.type f,@function\nf:\n.functype f () -> (i64)\ni64.const x\nend_function\n.section .data.x,\"\",@\nx:\n.int32 1\n.size x, 4\n");
    b.ld(&["-shared", "-o", "b.so", "b.o"])
        .bad(&["in f", "x", "-fPIC"]);
}

/// By every type of argument and result, within a file, through a pointer, and in another file;
/// also by another type than the function's, as old C does it.
#[test]
fn calls_by_all_types() {
    let b = bench();
    b.cc("l", "double mixed(char a, float b, long c, double d, unsigned char e, void *f, int g, float h) { return a + b * 2 + c + d + e + (f != 0) + g + h; } float small(float a) { return a / 2; } void nothing(int *p, float f) { *p += f; } _Bool yes(int a) { return a == -3; } int minus(int a) { return -a; } unsigned u(unsigned a) { return a / 2; }
        long many(int a, long b, float c, double d, int e, int f, int g, int h, int i, int j, int k, int l, int m, int n, float o, double p, long q, int r, float s) { return a + b * 2 + (long)(c * 3) + (long)(d * 4) + e * 5 + f * 6 + g * 7 + h * 8 + i * 9 + j * 10 + k * 11 + l * 12 + m * 13 + n * 14 + (long)(o * 15) + (long)(p * 16) + q * 17 + r * 18 + (long)(s * 19); }
        long sixteen(long a, long b, long c, long d, long e, long f, long g, long h, long i, long j, long k, long l, long m, long n, long o, long p) { return a - b + c - d + e - f + g - h + i - j + k - l + m - n + o - p * 100; } int two(int a, int b) { return a * 10 + b; } int none(void) { return 9; }");
    let calls = r#"
        number((long)(mixed(1, 2.5f, 3, 4.5, 250, &x, -7, 0.5f) * 100)); number((long)(small(5) * 100)); nothing(&x, 3.9f); number(x); number(yes(-3)); number(yes(3)); number(minus(5)); number(minus(-2147483647)); number(u(4000000000u));
        number(many(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15.5f, 16.25, 1L << 40, -18, 19)); number(sixteen(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16));"#;
    let declared = "double mixed(char, float, long, double, unsigned char, void *, int, float); float small(float); void nothing(int *, float); _Bool yes(int); int minus(int); unsigned u(unsigned); long many(int, long, float, double, int, int, int, int, int, int, int, int, int, int, float, double, long, int, float); long sixteen(long, long, long, long, long, long, long, long, long, long, long, long, long, long, long, long);";
    let pointers = [
        "mixed", "small", "nothing", "yes", "minus", "u", "many", "sixteen",
    ]
    .map(|n| format!("__typeof__({n}) *volatile p_{n} = {n};\n#define {n} p_{n}\n"))
    .concat();
    let many = (1..15).map(|n| n * n).sum::<i64>() + 232 + 260 + 17 * (1 << 40) - 18 * 18 + 19 * 19;
    let right = format!(
        "25800 250 3 1 0 -5 2147483647 2000000000 {many} {} ",
        8 - 1600
    );
    let program = |pointers: &str| {
        format!("{C} {declared} {pointers} int x; void _start(void) {{ {calls} leave(0); }}")
    };
    b.cc("main", &program(""))
        .cc("through", &program(&pointers));
    for m in ["main.o", "through.o"] {
        b.program("one", &[m, "l.o"]);
        let (out, _) = b.go(&["one"]);
        assert_eq!(out, right);
        b.lib("libl.so", &["l.o"]);
        b.program("two", &[m, "libl.so"]);
        assert_eq!(b.go(&["two", "libl.so"]).0, right);
    }
    // By another type: what is missing is 0, what is too much is dropped; the result, if the caller
    // wants one, is there.
    b.cc("other", &format!("{C} int two(int); long none(int, float); void minus(int); long yes(long); int nothing(int *, int); void _start(void) {{ int x = 1; number(two(4)); number(none(1, 2)); minus(1); number(yes(-3)); number(nothing(&x, 2)); leave(0); }}"));
    b.program("one", &["other.o", "l.o"]);
    assert_eq!(b.go(&["one"]).0, "40 9 1 0 ");
    b.program("two", &["other.o", "libl.so"]);
    assert_eq!(b.go(&["two", "libl.so"]).0, "40 9 1 0 ");
    // Not with vectors: these are no numbers that could be made into others.
    b.cc("vector", "typedef int V __attribute__((vector_size(16))); V two(V); void _start(void) { two((V){1}); }");
    b.ld(&["-o", "no", "vector.o", "l.o"])
        .bad(&["two is called by the type", "is of type"]);
}

/// Vectors keep a type of their own.
#[test]
fn vectors() {
    let b = bench();
    let v = "typedef int V __attribute__((vector_size(16))); ";
    b.cc("l", &format!("{v} V add(V a, V b, int c) {{ return a + b * c; }}")).cc("main", &format!("{C} {v} V add(V, V, int); V (*volatile p)(V, V, int) = add; void _start(void) {{ V r = add((V){{1, 2, 3, 4}}, (V){{10, 20, 30, 40}}, 2) + p((V){{0}}, (V){{1, 1, 1, 1}}, 5); number(r[0]); number(r[3]); leave(0); }}"));
    b.lib("libl.so", &["l.o"]);
    b.program("main", &["main.o", "libl.so"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "26 89 ");
    b.program("main", &["main.o", "l.o"]);
    assert_eq!(b.go(&["main"]).0, "26 89 ");
    b.cc_with("tail", &["-fPIC", "-mtail-call"], &format!("{C} {v} typedef V F(V, long); static __attribute__((noinline)) V last(V a, long n) {{ return a + (int)n; }} static F *volatile p = last; __attribute__((noinline)) V first(V a, long n) {{ __attribute__((musttail)) return p(a, n + 1); }} void _start(void) {{ number(first((V){{1, 2, 3, 4}}, 5)[2]); leave(0); }}"));
    b.program("tail", &["tail.o"]);
    assert_eq!(b.go(&["tail"]).0, "9 ");
}

/// A tail call that a program relies on takes no room: a million of them, straight, through a
/// pointer and into a library.  One that can't be one is an error.
#[test]
fn tail_calls() {
    let b = bench();
    let long = "long even(long n), odd(long n); extern long (*volatile step)(long);";
    b.cc_with("l", &["-fPIC", "-mtail-call"], &format!("{long} long odd(long n) {{ if (!n) return 0; __attribute__((musttail)) return even(n - 1); }}")).cc_with("main", &["-fPIC", "-mtail-call"], &format!("{C} {long} long (*volatile step)(long) = odd; long even(long n) {{ if (!n) return 1; if (n & 2) __attribute__((musttail)) return step(n - 1); __attribute__((musttail)) return odd(n - 1); }} void _start(void) {{ number(even(1000000)); number(even(1000001)); leave(0); }}"));
    b.program("one", &["main.o", "l.o"]);
    b.lib("libl.so", &["l.o"]);
    b.program("two", &["main.o", "libl.so"]);
    let script = |files: &[&str]| b.go(files).0;
    assert_eq!(script(&["one"]), "1 0 ");
    assert_eq!(script(&["two", "libl.so"]), "1 0 ");
    // Within a file it can be by another type, if both give the same.
    b.cc("more", "long more(long a, long b) { return a * 10 + b; } __attribute__((visibility(\"hidden\"))) int less(long a) { return a; }").cc_with("by", &["-fPIC", "-mtail-call"], &format!("{C} long more(long); __attribute__((noinline)) long by(long a) {{ __attribute__((musttail)) return more(a + 1); }} void _start(void) {{ number(by(3)); leave(0); }}"));
    b.program("by", &["by.o", "more.o"]);
    assert_eq!(b.go(&["by"]).0, "40 ");
    b.cc_with("no", &["-fPIC", "-mtail-call"], "__attribute__((visibility(\"hidden\"))) long less(long); long by(long a) { __attribute__((musttail)) return less(a); }");
    b.ld(&["-shared", "-o", "no.so", "no.o", "more.o"])
        .bad(&["less", "can't be a tail call"]);
    b.cc_with("int", &["-fPIC", "-mtail-call"], "int next(int); extern int (*volatile p)(int); int f(int n) { __attribute__((musttail)) return p(n - 1); }");
    b.ld(&["-shared", "-o", "no.so", "int.o"])
        .bad(&["in f", "tail call", "64 bits"]);
}

/// Functions with "...", and structures by value: what the compiler makes of them is ordinary
/// memory.
#[test]
fn arguments_in_memory() {
    let b = bench();
    b.cc("l", "struct S { long a[3]; int b; }; long sum(int n, ...) { __builtin_va_list l; __builtin_va_start(l, n); long r = 0; while (n--) r = r * 10 + __builtin_va_arg(l, int); __builtin_va_end(l); return r; } struct S twice(struct S s) { s.a[1] *= 2; s.b *= 2; return s; }")
        .cc("main", &format!("{C} struct S {{ long a[3]; int b; }}; long sum(int, ...); struct S twice(struct S); void _start(void) {{ number(sum(5, 1, 2, 3, 4, 5)); number(sum(0)); struct S s = twice((struct S){{{{1, 2, 3}}, 4}}); number(s.a[0] * 1000 + s.a[1] * 100 + s.a[2] * 10 + s.b); leave(0); }}"));
    b.lib("libl.so", &["l.o"]);
    b.program("main", &["main.o", "libl.so"]);
    assert_eq!(b.go(&["main", "libl.so"]).0, "12345 0 1438 ");
}

/// Globals and tables: those that every file has, the thread pointer, and none of a file's own,
/// which a copy of the program would not have.
#[test]
fn globals_and_tables() {
    let head = |name: &str, more: &str, body: &str| {
        format!("{more}\n.section .text.{name},\"\",@\n.globl {name}\n.type {name},@function\n{name}:\n.functype {name} () -> (i64)\n{body}\nend_function\n")
    };
    let b = bench();
    b.cc(
        "t.s",
        &head(
            "pointer",
            ".globaltype __thread_pointer, i64\n.globaltype __tls_base, i64",
            "global.get __thread_pointer\nglobal.get __tls_base\ni64.add",
        ),
    );
    let m = written(&b, &["-shared", "-o", "t.so", "t.o"]);
    let globals: Vec<&str> = m
        .imports
        .iter()
        .filter(|i| matches!(i.2, wasmparser::TypeRef::Global(_)))
        .map(|i| i.1.as_str())
        .collect();
    assert_eq!(
        globals,
        [
            "__stack_pointer",
            "__memory_base",
            "__table_base",
            "__thread_pointer"
        ]
    );
    has(
        &m,
        "pointer",
        &[
            "GlobalGet { global_index: 3 }",
            "I64Const { value: 0 }",
            "I64Add",
        ],
    );
    b.cc(
        "g.s",
        &format!(
            "{}.section .data.x,\"\",@\nmine:\n",
            head("f", ".globaltype mine, i64\n.globl mine", "global.get mine")
        ),
    );
    b.ld(&["-shared", "-o", "g.so", "g.o"])
        .bad(&["mine", "a global of its own"]);
    b.cc(
        "i.s",
        &head(
            "f",
            ".tabletype other, funcref\n.functype g () -> (i64)",
            "i32.const 0\ncall_indirect other, () -> (i64)",
        ),
    );
    b.ld(&["-shared", "-o", "i.so", "i.o"]).bad(&["in f"]);
}

/// The kernel's function has no address: it is no place in the table.
#[test]
fn the_address_of_a_system_call() {
    let b = bench();
    b.cc(
        "code",
        &format!("{C} void *f(void) {{ return linux_syscall; }}"),
    )
    .cc("data", &format!("{C} void *p = linux_syscall;"));
    for o in ["code.o", "data.o"] {
        b.ld(&["-shared", "-o", "no.so", o])
            .bad(&["address", "linux_syscall"]);
    }
}

/// Without -O2 of wasm-opt it does the same; and -s takes the functions' names away.
#[test]
fn less_work_and_fewer_names() {
    let b = bench();
    b.cc("main", &format!("{C} static __attribute__((noinline)) int f(int n) {{ return n < 2 ? n : f(n - 1) + f(n - 2); }} void _start(void) {{ number(f(12)); leave(0); }}"));
    let named = b.program("main", &["main.o"]);
    for args in [
        &["-O0"][..],
        &["-O1"],
        &["-O3"],
        &["-s"],
        &["--strip-all"],
        &["-S"],
    ] {
        let f = b.program("main", &[&["main.o"], args].concat());
        assert_eq!(b.go(&["main"]).0, "144 ", "{args:?}");
        let no = matches!(args[0], "-s" | "--strip-all");
        assert_eq!(f.module.has("f"), !no, "{args:?}");
        assert_eq!(f.sections.contains(&"name".into()), !no);
    }
    assert!(named.module.has("f") && !named.module.hints.is_empty());
}
