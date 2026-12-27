//! What prepares fork (src/park): a program leaves the engine's stack at any system call and any
//! poll, and goes on in new instances, with everything as it was.  Bench::go runs each program as
//! it is, and with saves at each of these places: a value that a frame forgets gives another
//! output.
use crate::bench::*;

/// Runs a program in C, alone, and gives its output.
#[track_caller]
fn runs(text: &str) -> String {
    let b = bench();
    b.cc("main", &format!("{C} static __attribute__((noinline)) long ask(long x) {{ say(\"\"); return x; }} {text}"));
    b.program("main", &["main.o"]);
    b.go(&["main"]).0
}

/// Values of every type over a call: in locals, and as operands that lie below the call's.
#[test]
fn values_of_every_type() {
    assert_eq!(runs("typedef int V __attribute__((vector_size(16))); static __attribute__((noinline)) long f(int i, long l, float g, double d, V v, char *p) { long r = ask(1); r += i * ask(2) + l * ask(3) + (long)(g * ask(4)) + (long)(d * ask(5)) + v[1] * ask(6) + v[3]; ask(0); return r + *p + i + l + (long)g + (long)d + v[0]; }
        void _start(void) { char c = 9; number(f(1, 1L << 40, 2.5f, 1e10, (V){10, 20, 30, 40}, &c)); leave(0); }"), "4458046511306 ".replace("4458046511306", &((1 + 2 + 3 * (1i64 << 40) + 10 + 50_000_000_000 + 120 + 40) + 9 + 1 + (1 << 40) + 2 + 10_000_000_000 + 10).to_string()));
}

/// What a function gives, and has to give while it leaves, though nobody looks at it: every type.
#[test]
fn results_of_every_type() {
    assert_eq!(runs("typedef long V __attribute__((vector_size(16))); __attribute__((noinline)) V v(long a) { long b = ask(a); return (V){a, b * 2}; } __attribute__((noinline)) float f(float a) { return a * ask(3); } __attribute__((noinline)) double d(double a) { return a / ask(4); } __attribute__((noinline)) int i(int a) { return a - ask(5); }
        void _start(void) { V x = v(ask(7)) + v(1); number(x[0]); number(x[1]); number((long)(f(1.5f) * 100)); number((long)(d(1) * 100)); number(i(2)); leave(0); }"), "8 16 450 25 -3 ");
}

/// Loops in loops, with a way out of two at once, and back.
#[test]
fn loops() {
    assert_eq!(runs("void _start(void) { long n = 0; for (long i = 0; i < 6; i++) { for (long j = ask(0); j < 5; j++) { if (ask(j) == 3 && i & 1) goto next; if (i == 5) goto out; n = n * 3 % 100003 + ask(i) * j; } n += ask(100); next: n++; } out: number(n); do n -= ask(17); while (n > ask(0)); number(n); leave(0); }"), {
        let mut n = 0i64; 'out: for i in 0..6 { let mut left = false; for j in 0..5 { if j == 3 && i & 1 == 1 { left = true; break } if i == 5 { break 'out } n = n * 3 % 100003 + i * j; } if !left { n += 100 } n += 1; } let a = n; loop { n -= 17; if n <= 0 { break } } format!("{a} {n} ") });
}

/// Branches: both arms of an if, a switch with calls in its cases, what falls through; conditions
/// that call.
#[test]
fn branches() {
    assert_eq!(runs("static __attribute__((noinline)) long f(long x) { long r = 1; switch (ask(x)) { case 0: r = ask(5); break; case 1: r += ask(7); case 2: r *= ask(3); break; case 3: if (ask(1)) { r = 11; ask(0); } else { r = 12; ask(0); r++; } break; case 4: if (!ask(1)) r = 13; else { ask(0); r = 14; } r += ask(1) ? ask(20) : ask(30); break; case 7: return ask(70); default: r = -ask(1); } return r * 2 + (ask(x) > 2 && ask(0) == 0) + (ask(x) < 2 || ask(1)); }
        void _start(void) { for (long i = 0; i < 9; i++) number(f(i)); leave(0); }"), "11 49 7 24 70 0 0 70 0 ");
}

/// A stack of many calls, saved at its deepest place: each has a frame of its own.
#[test]
fn deep_recursion() {
    assert_eq!(runs("static __attribute__((noinline)) long down(long n, long a) { if (!n) return ask(a); long r = down(n - 1, a + n); return r + (n & 1) * a; } static long odd(long); static __attribute__((noinline)) long even(long n) { return n ? odd(n - 1) + 1 : ask(0); } static __attribute__((noinline)) long odd(long n) { return n ? even(n - 1) + 2 : 0; }
        void _start(void) { number(down(3000, 0)); number(even(501)); leave(0); }"), { fn down(n: i64, a: i64) -> i64 { if n == 0 { return a } down(n - 1, a + n) + (n & 1) * a } format!("{} 751 ", down(3000, 0)) });
}

/// Through the table: a function that calls one that calls ... in three files, by both their
/// places.
#[test]
fn calls_between_files() {
    let b = bench();
    b.cc("one", &format!("{C} int two(int, int (*)(int)); int one(int a, int (*back)(int)) {{ int x = a * 2; say(\"1 \"); int r = two(a + 1, back); say(\"4 \"); return r + x; }}")).cc("two", &format!("{C} int two(int a, int (*back)(int)) {{ int y = a * 100; say(\"2 \"); y += back(a); say(\"3 \"); return y; }}"))
        .cc("main", &format!("{C} int one(int, int (*)(int)); static int factor = 1000; static int back(int a) {{ say(\"back \"); return a * factor; }} void _start(void) {{ int k = 7; number(one(3, back)); number(one(k, back)); leave(k); }}"));
    b.lib("libtwo.so", &["two.o"]);
    b.lib("libone.so", &["one.o", "libtwo.so"]);
    b.program("main", &["main.o", "libone.so", "libtwo.so"]);
    assert_eq!(
        b.go(&["main", "libone.so", "libtwo.so"]),
        ("1 2 back 3 4 4406 1 2 back 3 4 8814 ".into(), 7)
    );
}

/// fork: the child goes on where the parent called, with its own copy of everything, and so does
/// the parent.
#[test]
fn fork() {
    assert_eq!(runs("static int all = 5; static __attribute__((noinline)) long split(int depth, int *own) { if (depth) { int mine = depth; long r = split(depth - 1, &mine); return r * 10 + mine; } long child = !linux_syscall(1000, 0, 0, 0, 0, 0, 0); all += child; *own += child * 7; return child; }
        void _start(void) { int x = 0; long r = split(3, &x); number(r); number(all); leave(r > 200); }"), "1823 6 [child: 1]123 5 ");
}

/// What throws, catches, cleans up, and holds an exception while it calls.
const EXCEPTIONS: &str = r#"
	.functype	ask (i64) -> (i64)
	.functype	catches (i64) -> (i64)
	.functype	throws (i64) -> (i64)
	.functype	cleans (i64) -> (i64)
	.functype	jumps (i64) -> (i64)
	.functype	keeps (i64) -> (i64)
	.tagtype	__cpp_exception i64
	.tagtype	__c_longjmp i64
	.section	.text.throws,"",@
	.globl	throws, catches, cleans, jumps, keeps
	.type	keeps,@function
keeps:
	.functype	keeps (i64) -> (i64)
	.local	exnref, i64
	block
	block
	block () -> (i64, exnref)
	try_table (catch_ref __cpp_exception 0)
	local.get 0
	call throws
	drop
	end_try_table
	br 2
	end_block
	local.set 1
	local.set 2
	try_table (catch_all 0)
	i64.const 6
	call ask
	drop
	local.get 1
	throw_ref
	end_try_table
	unreachable
	end_block
	local.get 2
	call ask
	i64.const 2
	i64.mul
	return
	end_block
	i64.const 1
	call ask
	end_function
	.type	throws,@function
	.type	catches,@function
	.type	cleans,@function
	.type	jumps,@function
throws:
	.functype	throws (i64) -> (i64)
	local.get 0
	i64.const 100
	i64.ge_s
	if
	local.get 0
	call ask
	throw __cpp_exception
	end_if
	local.get 0
	call ask
	i64.const 1
	i64.add
	end_function
cleans:
	.functype	cleans (i64) -> (i64)
	.local	exnref, i64
	block exnref
	try_table (catch_all_ref 0)
	local.get 0
	call throws
	local.set 2
	end_try_table
	local.get 2
	return
	end_block
	local.set 1
	i64.const 5
	call ask
	drop
	local.get 1
	throw_ref
	end_function
catches:
	.functype	catches (i64) -> (i64)
	.local	i64
	local.get 0
	i64.const 1000
	i64.mul
	local.set 1
	block i64
	block i64
	try_table (catch __cpp_exception 0) (catch __c_longjmp 1)
	local.get 0
	call cleans
	local.get 1
	i64.add
	return
	end_try_table
	unreachable
	end_block
	call ask
	local.get 1
	i64.add
	return
	end_block
	i64.const -1
	i64.mul
	call ask
	end_function
jumps:
	.functype	jumps (i64) -> (i64)
	block i64
	try_table (catch __c_longjmp 0)
	local.get 0
	call ask
	throw __c_longjmp
	end_try_table
	unreachable
	end_block
	call ask
	i64.const 3
	i64.add
	end_function
"#;

/// Exceptions: what throws, catches and cleans up, with calls before, within and after; a handler
/// that holds an exception over a call, and throws it on.  In assembly: C++'s library is made with
/// this linker.
#[test]
fn exceptions() {
    let b = bench();
    b.cc("t.s", EXCEPTIONS);
    b.cc("main", &format!("{C} long ask(long x) {{ say(\".\"); return x; }} long catches(long), jumps(long); void _start(void) {{ number(catches(1)); number(catches(200)); number(jumps(4)); number(catches(3)); leave(0); }}"));
    b.program("main", &["main.o", "t.o"]);
    assert_eq!(b.go(&["main"]).0, ".1002 ...200200 ..7 .3004 ");
    // One of another file's, that nobody here has a name for; and a file that makes neither has
    // both tags all the same.
    b.lib("libt.so", &["t.o"]);
    let f = b.program("main", &["main.o", "libt.so"]);
    assert_eq!(b.go(&["main", "libt.so"]).0, ".1002 ...200200 ..7 .3004 ");
    for tag in ["__cpp_exception", "__c_longjmp"] {
        assert!(f.module.imports.iter().any(|i| i.1 == tag));
    }
}

/// Exceptions that hold, are caught by all, and are looked into; and the old way to write them,
/// which no engine has to know any more.
#[test]
fn more_exceptions() {
    let b = bench();
    b.cc("t.s", EXCEPTIONS);
    b.cc("main", &format!("{C} long ask(long x) {{ say(\".\"); return x; }} long keeps(long); void _start(void) {{ number(keeps(2)); number(keeps(150)); leave(0); }}"));
    b.program("main", &["main.o", "t.o"]);
    assert_eq!(b.go(&["main"]).0, "..1 ...300 ");
    // An object may say what the tag is: it is still the one that all files share.
    b.cc(
        "tag.s",
        ".tagtype __cpp_exception i64\n.globl __cpp_exception\n__cpp_exception:\n",
    );
    let f = b.program("main", &["main.o", "t.o", "tag.o"]);
    assert_eq!(b.go(&["main"]).0, "..1 ...300 ");
    assert_eq!(
        f.module
            .imports
            .iter()
            .filter(|i| i.1 == "__cpp_exception")
            .count(),
        1
    );
    b.cc("old.s", ".tagtype __cpp_exception i64\n.functype f () -> ()\n.functype g () -> ()\n.section .text.f,\"\",@\n.globl f\n.type f,@function\nf:\n.functype f () -> ()\ntry\ncall g\ncatch __cpp_exception\ndrop\nend_try\nend_function\n");
    b.ld(&["-shared", "-o", "old.so", "old.o"])
        .bad(&["f", "old encoding of exceptions"]);
}

/// Shapes that a compiler seldom makes: blocks with parameters and several results, ifs with
/// parameters, a table of branches into them, operands below them.
#[test]
fn shapes() {
    let b = bench();
    b.cc(
        "t.s",
        r#"
	.functype	ask (i64) -> (i64)
	.section	.text.shapes,"",@
	.globl	shapes, table, below
	.type	shapes,@function
	.type	table,@function
	.type	below,@function
shapes:
	.functype	shapes (i64) -> (i64)
	i64.const 7
	call ask
	local.get 0
	block (i64, i64) -> (i64, i64)
	call ask
	i64.add
	i64.const 3
	call ask
	end_block
	i64.mul
	local.get 0
	i64.eqz
	if (i64) -> (i64)
	i64.const 1
	i64.add
	call ask
	else
	call ask
	i64.const 2
	i64.mul
	call ask
	end_if
	end_function
table:
	.functype	table (i64) -> (i64)
	i64.const 1000
	block i64
	block i64
	block i64
	local.get 0
	call ask
	local.get 0
	i32.wrap_i64
	br_table {0, 1, 2, 0}
	end_block
	i64.const 10
	i64.add
	call ask
	end_block
	i64.const 20
	i64.add
	call ask
	end_block
	i64.add
	end_function
below:
	.functype	below (i64) -> (i64)
	.local	i64
	i64.const 1
	i32.const 2
	f64.const 3.5
	loop
	local.get 1
	call ask
	i64.const 1
	i64.add
	local.tee 1
	local.get 0
	i64.lt_s
	br_if 0
	end_loop
	local.get 1
	call ask
	f64.convert_i64_s
	f64.mul
	i32.trunc_f64_s
	i32.add
	i64.extend_i32_s
	i64.sub
	end_function
"#,
    );
    b.cc("main", &format!("{C} long ask(long x) {{ say(\"\"); return x; }} long shapes(long), table(long), below(long); void _start(void) {{ number(shapes(0)); number(shapes(5)); for (int i = 0; i < 5; i++) number(table(i)); number(below(4)); leave(0); }}"));
    b.program("main", &["main.o", "t.o"]);
    assert_eq!(
        b.go(&["main"]).0,
        format!("22 72 1030 1021 1002 1033 1034 {} ", 1 - (2 + 14))
    );
}

/// What can't be put into memory over a system call is an error that says where; what the linker
/// doesn't know, too.
#[test]
fn what_cant_be_saved() {
    let head = "\t.functype ask (i64) -> (i64)\n\t.functype gives () -> (funcref)\n\t.functype takes (funcref) -> ()\n\t.functype f () -> ()\n\t.section .text.f,\"\",@\n\t.globl f\n\t.type f,@function\nf:\n\t.functype f () -> ()\n";
    let b = bench();
    b.cc("a.s", &format!("{head}\t.local funcref\n\tcall gives\n\tlocal.set 0\n\ti64.const 1\n\tcall ask\n\tdrop\n\tlocal.get 0\n\tcall takes\n\tend_function\n"));
    b.ld(&["-shared", "-o", "a.so", "a.o"])
        .bad(&["f", "funcref", "can't be put into the memory"]);
}

/// Polls: a look at the clock at the start of every loop, and in every circle of calls; none in a
/// function that has neither.
#[test]
fn polls() {
    let b = bench();
    b.cc("l", "int leaf(int a) { return a + 1; } int loop(volatile int *p) { int n = 0; while (*p) n++; return n; } int nested(volatile int *p) { int n = 0; for (int i = 0; i < *p; i++) { for (int j = 0; j < *p; j++) n += *p; } return n; } __attribute__((noinline)) int self(int n) { return n < 2 ? n : self(n - 1) / (self(n - 2) + 1); }
        int a(int), c(int); int ab(int n) { return n ? c(n - 1) + 1 : 0; } __attribute__((visibility(\"hidden\"), noinline)) int d(int n); __attribute__((visibility(\"hidden\"), noinline)) int e(int n) { return n > 3 ? d(n / 2) + 1 : n; } int d(int n) { return n ? e(n - 1) * 2 : 1; } int pointer(int (*f)(int)) { return f(1) + 1; }");
    let f = b.lib("libl.so", &["l.o", "-O0"]);
    let looks = |n: &str| {
        f.module
            .function(n)
            .ops
            .windows(4)
            .filter(|w| {
                w[0] == "I32Const { value: 0 }"
                    && w[1].starts_with("I32Load")
                    && w[1].contains("offset: 16")
                    && w[2].starts_with("If")
                    && w[3] == "I32Const { value: 0 }"
            })
            .count()
    };
    assert_eq!(
        (looks("leaf"), looks("loop"), looks("nested"), looks("self")),
        (0, 1, 2, 1)
    );
    assert_eq!(looks("d") + looks("e"), 1, "one look breaks the circle");
    assert_eq!(
        (looks("ab"), looks("pointer")),
        (1, 1),
        "a call through the table may come back"
    );
    assert!(f.module.exports.contains(&"kw_prog:refuel".into()));
    assert!(f.module.hints.len() >= 5);
    // A program that only computes is asked as often as it goes round, once somebody wants it;
    // before that never.
    assert_eq!(runs("void _start(void) { volatile int n = 0; long before = linux_syscall(1002, 1, 0, 0, 0, 0, 0); while (n < 50) n = n + 1; long after = linux_syscall(1002, 0, 0, 0, 0, 0, 0); number(after - before >= 50); leave(0); }"), "1 ");
}

/// A function that calls nobody may keep things below the stack pointer.  A poll in its loop must
/// not write over them.
#[test]
fn below_the_stack_pointer() {
    assert_eq!(runs("static __attribute__((noinline)) int leaf(int n) { volatile int a[24]; for (int i = 0; i < 24; i++) a[i] = i * n; int s = 0; for (int i = 0; i < 24; i++) s += a[i]; return s; } void _start(void) { number(leaf(3)); leave(0); }"), "828 ");
}

/// Programs that nobody has thought of: C made by chance, with the same result as when clang
/// compiles them for this PC, however often they leave their stack.  A fault here can be repeated:
/// the seeds are fixed.
#[test]
fn programs_by_chance() {
    std::thread::scope(|s| {
        for part in 0..2u64 {
            std::thread::Builder::new()
                .name(format!("leaving::programs_by_chance.{part}"))
                .spawn_scoped(s, move || {
                    for n in 0..12 {
                        chance(part * 100 + n)
                    }
                })
                .unwrap();
        }
    });
}
fn chance(seed: u64) {
    let text = Chance {
        seed: seed.wrapping_mul(0x9e3779b97f4a7c15) | 1,
        depth: 0,
        loops: 0,
    }
    .program();
    let b = bench();
    b.write("native.c", &text);
    for (program, args) in [
        (
            "clang",
            &[
                "-O1",
                "-w",
                "-ffreestanding",
                "-fno-builtin",
                "-fwrapv",
                "-fPIE",
                "-c",
                "native.c",
            ][..],
        ),
        ("gcc", &["-nostartfiles", "-o", "native", "native.o"]),
    ] {
        let done = b.run(program, args);
        assert!(done.status == Some(0), "{}", done.err)
    }
    let right = b.run(b.path("native"), &[]);
    b.cc_with("main", &["-fPIC", "-w", "-fwrapv"], &text);
    b.program("main", &["main.o"]);
    assert_eq!(
        b.go(&["main"]),
        (right.out, right.status.unwrap()),
        "seed {seed}"
    );
}
struct Chance {
    seed: u64,
    depth: u32,
    loops: u32,
}
impl Chance {
    fn below(&mut self, n: u64) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 11) % n
    }
    fn of<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len() as u64) as usize]
    }
    fn variable(&mut self) -> String {
        format!("{}{}", self.of(&["i", "l", "u", "d", "f"]), self.below(3))
    }
    fn value(&mut self, deep: u32) -> String {
        if deep == 0 || self.below(3) == 0 {
            return if self.below(3) == 0 {
                format!("{}", self.below(200) as i64 - 60)
            } else {
                format!("w({})", self.variable())
            };
        }
        let (a, b) = (self.value(deep - 1), self.value(deep - 1));
        match self.below(9) {
            0 => format!("ask({a})"),
            1 => format!("({a} ? {b} : ask({a}))"),
            2 => format!("({a} && ask({b}))"),
            3 => format!("p[w({a}) & 3]({b})"),
            4 => format!("({a} < {b})"),
            5 => format!("g({a}, (float)({b} % 1000), (double)({a} % 1000), {b})"),
            _ => format!("({a} {} {b})", self.of(&["+", "-", "*", "^", "&"])),
        }
    }
    fn block(&mut self) -> String {
        let n = 1 + self.below(4);
        (0..n).map(|_| self.statement()).collect()
    }
    fn statement(&mut self) -> String {
        self.depth += 1;
        let deep = self.depth > 4;
        let s = match self.below(if deep { 5 } else { 11 }) {
            0..=3 => {
                let v = self.variable();
                let e = self.value(3);
                if v.starts_with(['d', 'f']) {
                    format!("{v} = ({e}) % 4096;")
                } else {
                    format!("{v} = {e};")
                }
            }
            4 => format!("ask({});", self.value(1)),
            5 | 6 => format!("if ({}) {{ {} }}", self.value(2), self.block()),
            7 => format!(
                "if ({}) {{ {} }} else {{ {} }}",
                self.value(1),
                self.block(),
                self.block()
            ),
            8 | 9 => {
                let l = self.loops;
                self.loops += 1;
                let stop = if self.below(2) == 0 {
                    format!(
                        "if ({} & 4) {};",
                        self.value(1),
                        self.of(&["break", "continue"])
                    )
                } else {
                    String::new()
                };
                format!(
                    "for (int k{l} = 0; k{l} < {}; k{l}++) {{ {} {stop} {} }}",
                    1 + self.below(3),
                    self.block(),
                    self.statement()
                )
            }
            _ => {
                let cases: String = (0..3)
                    .map(|n| {
                        format!(
                            "case {n}: {} {}",
                            self.block(),
                            if n != 1 { "break;" } else { "" }
                        )
                    })
                    .collect();
                format!(
                    "switch ({} & 3) {{ {cases} default: {} }}",
                    self.value(1),
                    self.statement()
                )
            }
        };
        self.depth -= 1;
        s + "\n"
    }
    /// Three functions that call each other and those below them, and print what they come to.
    fn program(&mut self) -> String {
        let declared = (0..3).map(|n| format!("int i{n} = {n}; long l{n} = x + {n}; unsigned u{n} = {n}; double d{n} = {n}; float f{n} = {n};")).collect::<String>();
        let sum = (0..3)
            .map(|n| format!("+ i{n} * 3 + l{n} * 5 + u{n} * 7 + w(d{n}) * 11 + w(f{n}) * 13"))
            .collect::<String>();
        let bodies: String = ["a", "b", "c"].iter().map(|f| format!("static __attribute__((noinline)) long {f}(long x) {{ if (fuel-- < 0) return x; {declared} {} return h(x {sum}); }}\n", self.block())).collect();
        format!("{C}\n#define w(x) ((long)(x))\nstatic int fuel = 60; static __attribute__((noinline)) long h(long x) {{ return (x ^ x >> 21) & 0xffffffffffL; }} static __attribute__((noinline)) long ask(long x) {{ say(\"\"); return x; }} static __attribute__((noinline)) long g(long a, float b, double c, long d) {{ return h(a + w(b * 2) - w(c * 4) + ask(d)); }}\n
            typedef long F(long); static F a, b, c; static F *volatile p[4] = {{ a, b, c, ask }};\n{bodies} void _start(void) {{ for (int i = 0; i < 4; i++) {{ fuel = 60; number(a(i)); number(b(i * 7)); number(c(-i)); }} leave(fuel & 63); }}")
    }
}
