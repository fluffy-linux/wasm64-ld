//! What goes wrong: a message that names what is wrong, a status that isn't 0, no panic, and no half of a file.
use crate::bench::*;

#[test]
fn files_that_arent_there() {
    let b = bench(); b.cc("m", "void _start(void) {}"); b.ld(&["m.o", "-o", "out", "nothing.o"]).bad(&["nothing.o", "No such file"]); b.ld(&["-o", "out"]).bad(&["no input files"]); b.ld(&[]).bad(&["no input files"]); b.ld(&["-o", "out", "-L."]).bad(&["no input files"]); assert!(!b.is("out") && !b.is("a.out"));
    b.ld(&["m.o", "-o", "no/such/out"]).bad(&["no/such/out"]); std::fs::create_dir(b.path("d")).unwrap(); b.ld(&["m.o", "-o", "d"]).bad(&["d"]); b.ld(&["m.o", "d", "-o", "out"]).bad(&["d", "directory"]); b.ld(&["m.o", "@nothing", "-o", "out"]).bad(&["@nothing"]);
    for last in ["-o", "-L", "-l", "-z", "-e", "-u", "-soname", "-T", "--sysroot", "-m", "-rpath", "-y"] { b.ld(&["m.o", last]).bad(&[last]); }
}

#[test]
fn options_that_nobody_knows() {
    let b = bench(); b.cc("m", "void _start(void) {}"); for o in ["--no-such-option", "-no-such-option", "--no-such=1", "-z nosuch", "-znosuch=1", "-T script", "-Tscript", "--script=x", "-init f", "--fini=f", "-m elf_x86_64", "-melf_i386", "--pop-state", "-Q", "--emit-relocs", "-b binary", "--oformat=binary"] {
        let words: Vec<&str> = o.split(' ').collect(); b.ld(&[&["m.o", "-o", "out"], &words[..]].concat()).bad(&[words[0]]); assert!(!b.is("out"), "{o}"); }
}

/// Files that are something else, or cut off, or damaged.  A message, whatever is wrong with them.
#[test]
fn wrong_files() {
    let b = bench(); b.cc("m", "int f(void); void _start(void) { f(); }").cc("l", "_Thread_local int t = 1; extern int e; int d = 5; int f(void) { return d + t + e; }"); b.lib("libl.so", &["l.o", "--unresolved-symbols=ignore-all"]); b.write("text.o", "What is this?\n").write("empty.o", "").write("elf.o", b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0").write("elf.so", b"\x7fELF\x02\x01\x01");
    b.ld(&["-o", "out", "m.o", "text.o"]).bad(&["text.o"]); b.ld(&["-o", "out", "m.o", "empty.o"]).bad(&["empty.o"]); b.ld(&["-o", "out", "m.o", "elf.o"]).bad(&["elf.o", "another machine"]); b.write("list", "SECTIONS { }"); b.ld(&["-o", "out", "m.o", "list"]).bad(&["list", "script"]); b.write("list", "INPUT(l.o) SECTIONS { }"); b.ld(&["-o", "out", "m.o", "list"]).bad(&["list", "SECTIONS"]); b.write("list", "\u{ff}\u{0}GROUP"); b.write("bytes", b"\xff\xfe\0GROUP"); b.ld(&["-o", "out", "m.o", "bytes"]).bad(&["bytes"]);
}
