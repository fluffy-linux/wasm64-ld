//! What goes wrong: a message that names what is wrong, a status that isn't 0, no panic, and no
//! half of a file.
use crate::bench::*;

#[test]
fn files_that_arent_there() {
    let b = bench();
    b.cc("m", "void _start(void) {}");
    b.ld(&["m.o", "-o", "out", "nothing.o"])
        .bad(&["nothing.o", "No such file"]);
    b.ld(&["-o", "out"]).bad(&["no input files"]);
    b.ld(&[]).bad(&["no input files"]);
    b.ld(&["-o", "out", "-L."]).bad(&["no input files"]);
    assert!(!b.is("out") && !b.is("a.out"));
    b.ld(&["m.o", "-o", "no/such/out"]).bad(&["no/such/out"]);
    std::fs::create_dir(b.path("d")).unwrap();
    b.ld(&["m.o", "-o", "d"]).bad(&["d"]);
    b.ld(&["m.o", "d", "-o", "out"]).bad(&["d", "directory"]);
    b.ld(&["m.o", "@nothing", "-o", "out"]).bad(&["@nothing"]);
    for last in [
        "-o",
        "-L",
        "-l",
        "-z",
        "-e",
        "-u",
        "-soname",
        "-T",
        "--sysroot",
        "-m",
        "-rpath",
        "-y",
    ] {
        b.ld(&["m.o", last]).bad(&[last]);
    }
}

#[test]
fn options_that_nobody_knows() {
    let b = bench();
    b.cc("m", "void _start(void) {}");
    for o in [
        "--no-such-option",
        "-no-such-option",
        "--no-such=1",
        "-z nosuch",
        "-znosuch=1",
        "-T script",
        "-Tscript",
        "--script=x",
        "-init f",
        "--fini=f",
        "-m elf_x86_64",
        "-melf_i386",
        "--pop-state",
        "-Q",
        "--emit-relocs",
        "-b binary",
        "--oformat=binary",
    ] {
        let words: Vec<&str> = o.split(' ').collect();
        b.ld(&[&["m.o", "-o", "out"], &words[..]].concat())
            .bad(&[words[0]]);
        assert!(!b.is("out"), "{o}");
    }
}

/// Files that are something else, or cut off, or damaged.  A message, whatever is wrong with them.
#[test]
fn wrong_files() {
    let b = bench();
    b.cc("m", "int f(void); void _start(void) { f(); }").cc(
        "l",
        "_Thread_local int t = 1; extern int e; int d = 5; int f(void) { return d + t + e; }",
    );
    b.lib("libl.so", &["l.o", "--unresolved-symbols=ignore-all"]);
    b.write("text.o", "What is this?\n")
        .write("empty.o", "")
        .write("elf.o", b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0")
        .write("elf.so", b"\x7fELF\x02\x01\x01");
    b.ld(&["-o", "out", "m.o", "text.o"]).bad(&["text.o"]);
    b.ld(&["-o", "out", "m.o", "empty.o"]).bad(&["empty.o"]);
    b.ld(&["-o", "out", "m.o", "elf.o"])
        .bad(&["elf.o", "another machine"]);
    b.write("list", "SECTIONS { }");
    b.ld(&["-o", "out", "m.o", "list"]).bad(&["list", "script"]);
    b.write("list", "INPUT(l.o) SECTIONS { }");
    b.ld(&["-o", "out", "m.o", "list"])
        .bad(&["list", "SECTIONS"]);
    b.write("list", "\u{ff}\u{0}GROUP");
    b.write("bytes", b"\xff\xfe\0GROUP");
    b.ld(&["-o", "out", "m.o", "bytes"]).bad(&["bytes"]);
}
/// Of an object or a shared library only a part, as a full disk leaves it.
#[test]
fn files_that_are_cut_off() {
    let b = bench();
    b.cc("m", "int f(void); void _start(void) { f(); }").cc(
        "l",
        "_Thread_local int t = 1; extern int e; int d = 5; int f(void) { return d + t + e; }",
    );
    b.lib("libl.so", &["l.o"]);
    for name in ["libl.so", "l.o"] {
        let whole = b.read(name);
        let cut = format!("cut.{name}");
        for n in [1, 4, 7, 8, 9, 14, 23, 24, 25, 28, 64, 88, 100]
            .into_iter()
            .chain((1..20).map(|i| whole.len() * i / 20))
            .chain([whole.len() - 1])
            .filter(|n| *n < whole.len())
        {
            b.write(&cut, &whole[..n]);
            b.ld(&["-o", "out", "m.o", &cut, "--unresolved-symbols=ignore-all"])
                .bad(&[&cut]);
            assert!(!b.is("out"), "{name} up to {n}");
        }
    }
}
/// A shared library with a wrong byte somewhere: an error, or a link, but nothing else.
/// (src/elf.rs tries every byte.)
#[test]
fn damaged_libraries() {
    let b = bench();
    b.cc("m", "int f(void); void _start(void) { f(); }").cc(
        "l",
        "_Thread_local int t = 1; int d = 5; int f(void) { return d + t; }",
    );
    b.lib("libl.so", &["l.o"]);
    let whole = b.read("libl.so");
    let end = whole.windows(6).rposition(|w| w == b"resume").unwrap();
    for (n, at) in (0..90).chain((90..end).step_by(41)).enumerate() {
        let mut wrong = whole.clone();
        wrong[at] = [0xff, 0x80, 0][n % 3];
        if wrong == whole {
            continue;
        }
        b.write("wrong.so", &wrong);
        let done = b.ld(&["-O0", "-o", "out", "m.o", "wrong.so"]);
        assert!(
            matches!(done.status, Some(0..=100)) && !done.err.contains("panicked"),
            "byte {at}: {done:?}"
        );
        if done.status == Some(0) {
            std::fs::remove_file(b.path("out")).unwrap()
        } else {
            assert!(
                done.err.contains("wrong.so") || done.err.contains("undefined symbol: f"),
                "byte {at}: {done:?}"
            );
            assert!(!b.is("out"));
        }
    }
}

/// The output's place: /dev/null is not taken away (configure and kbuild link there), an old file
/// is replaced and not written into, and a failed link leaves none.
#[test]
fn where_the_output_goes() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let b = bench();
    b.cc("m", "void _start(void) {}");
    b.ld(&["-o", "/dev/null", "m.o"]).good();
    assert!(std::path::Path::new("/dev/null").exists());
    b.write("out", "old");
    std::fs::hard_link(b.path("out"), b.path("also")).unwrap();
    b.link("out", &["m.o"]);
    assert_eq!(b.read("also"), b"old");
    let mask = b.run("sh", &["-c", "umask 077; exec \"$0\" -o mine m.o", LD]);
    mask.good();
    assert_eq!(
        std::fs::metadata(b.path("mine"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700,
        "as the umask says"
    );
    assert_eq!(
        std::fs::metadata(b.path("out")).unwrap().mode() & 0o111,
        0o111
    );
    b.ld(&["m.o"]).good();
    assert!(b.is("a.out"));
    let left: Vec<String> = std::fs::read_dir(&b.dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("out") || n.starts_with("mine"))
        .collect();
    assert_eq!(left.len(), 2, "{left:?}");
}

/// The directory for the files in between is the linker's own: one that somebody else has made
/// under the same name stays as it is.  And without room for it there is a message.
#[test]
fn files_in_between() {
    let b = bench();
    b.cc("m", "void _start(void) {}");
    std::fs::create_dir(b.path("tmp")).unwrap();
    b.run_with(LD, &["-o", "out", "m.o"], &[("TMPDIR", "tmp")])
        .good();
    assert_eq!(
        std::fs::read_dir(b.path("tmp")).unwrap().count(),
        0,
        "nothing stays behind"
    );
    b.run_with(LD, &["-o", "out", "m.o", "nothing.o"], &[("TMPDIR", "tmp")])
        .bad(&[]);
    assert_eq!(std::fs::read_dir(b.path("tmp")).unwrap().count(), 0);
    b.run_with(
        "sh",
        &[
            "-c",
            "mkdir tmp/ld.$$.0 && echo mine > tmp/ld.$$.0/names.o && exec \"$0\" -o out m.o",
            LD,
        ],
        &[("TMPDIR", "tmp")],
    )
    .good();
    let left: Vec<std::path::PathBuf> = std::fs::read_dir(b.path("tmp"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(left.len(), 1);
    assert_eq!(std::fs::read(left[0].join("names.o")).unwrap(), b"mine\n");
    b.write("file", "");
    b.run_with(LD, &["-o", "out2", "m.o"], &[("TMPDIR", "file")])
        .bad(&["file"]);
}

/// The next process with the same files may get this one's memory, whose size is the kernel's to
/// change.  (Nor may a program write to the function table; clang has no way to say that for this
/// machine: see the tests of src/park.)
#[test]
fn memory_that_the_kernel_would_not_know() {
    let b = bench();
    b.cc(
        "m",
        "unsigned long had;
void _start(void) { had = __builtin_wasm_memory_grow(0, 1); }",
    );
    b.ld(&["m.o", "-o", "out"])
        .bad(&["MemoryGrow", "only the kernel may"]);
    assert!(!b.is("out"));
}
