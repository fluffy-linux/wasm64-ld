//! nm, readelf, objdump, strip and objcopy: by these names, also behind a prefix, the linker is
//! these tools for finished files, and hands all others on to LLVM's.
use crate::bench::*;

fn some(b: &Bench) {
    b.cc("l", &format!("{C} int data = 1; __attribute__((visibility(\"hidden\"), noinline)) int inside(int a) {{ return a + data; }} int f(void) {{ return inside(1); }} int other(void); int g(void) {{ return other(); }}")).write("map", "V1 { global: *; };");
    b.lib("libl.so", &["l.o", "--version-script=map", "-O0"]);
}

#[test]
fn nm() {
    let b = bench();
    some(&b);
    let names = |s: String| {
        s.lines()
            .map(|l| {
                l.split_whitespace()
                    .skip_while(|w| w.len() == 16)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
    };
    let all = ["D data@@V1", "T f@@V1", "T g@@V1", "U other"];
    assert_eq!(names(b.tool("nm", &["-D", "libl.so"]).good()), all);
    assert_eq!(
        names(
            b.tool(
                "wasm64-unknown-linux-gnu-nm",
                &["-D", "--defined-only", "libl.so"]
            )
            .good()
        ),
        all[..3]
    );
    assert_eq!(
        names(b.tool("nm", &["-D", "-u", "libl.so"]).good()),
        all[3..]
    );
    // Several, with their own names; one of ours beside another object; what isn't there.
    let out = b.tool("nm", &["-D", "libl.so", "./libl.so"]).good();
    assert!(
        out.contains("\nlibl.so:\n") && out.contains("\n./libl.so:\n"),
        "{out}"
    );
    assert!(b.tool("nm", &["l.o"]).good().contains(" T f"));
    assert!(b
        .tool("nm", &["-A", "-D", "libl.so"])
        .good()
        .lines()
        .all(|l| l.starts_with("libl.so: ")));
    b.tool("nm", &["-D", "nothing.so"]).bad(&["nothing.so"]);
    let d = b.tool("nm", &["-D", "libl.so", "nothing.so"]);
    assert!(
        d.status == Some(1) && d.err.contains("nothing.so") && d.out.contains("T f@@V1"),
        "{d:?}"
    );
}
/// Such a file has no other names than those that -D shows: so nm shows them without it, too.
#[test]
fn nm_without_an_option() {
    let b = bench();
    some(&b);
    let d = b.tool("nm", &["libl.so"]);
    assert_eq!((d.status, d.err.as_str()), (Some(0), ""));
    assert!(
        d.out.contains(" T f@@V1") && d.out.contains(" U other"),
        "{d:?}"
    );
}

#[test]
fn readelf() {
    let b = bench();
    some(&b);
    let d = b.tool("readelf", &["-d", "libl.so"]).good();
    assert!(d.contains("(SONAME)") && d.contains("[libl.so]"));
    let h = b.tool("readelf", &["-h", "libl.so"]).good();
    assert!(h.contains("DYN") && h.contains("AArch64"));
    let s = b.tool("readelf", &["-S", "-W", "libl.so"]).good();
    assert!(s.contains(".dynsym") && s.contains(".functions") && !s.contains(".answers"));
    assert!(b
        .tool("readelf", &["-sW", "libl.so"])
        .good()
        .contains("FUNC"));
    assert!(b
        .tool("readelf", &["-r", "libl.so"])
        .good()
        .contains("R_AARCH64_JUMP_SLOT"));
    assert!(b.tool("readelf", &["-V", "libl.so"]).good().contains("V1"));
}

#[test]
fn objdump() {
    let b = bench();
    some(&b);
    for d in ["-d", "-D", "--disassemble"] {
        let o = b.tool("objdump", &[d, "libl.so"]).good();
        assert!(
            o.contains("libl.so:") && o.contains("<g>:") && o.contains("call_indirect"),
            "{o}"
        );
    }
    assert!(b
        .tool("objdump", &["-T", "libl.so"])
        .good()
        .contains("other"));
    let p = b.tool("objdump", &["-p", "libl.so"]).good();
    assert!(p.contains("SONAME") && p.contains("libl.so"));
    assert!(b.tool("objdump", &["-d", "l.o"]).good().contains("<f>:"));
}

/// strip takes the functions' names away, and nothing else.
#[test]
fn strip() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let b = bench();
    some(&b);
    let before = b.look("libl.so");
    assert!(before.module.has("inside") && !before.resume.functions.is_empty());
    let same = |name: &str, names: bool| {
        let f = b.look(name);
        assert_eq!(
            (f.module.has("inside"), f.resume.has("resume.f")),
            (names, names),
            "{name}"
        );
        assert_eq!(f.elf.bytes, before.elf.bytes);
        assert_eq!(
            f.module
                .functions
                .iter()
                .map(|f| &f.ops)
                .collect::<Vec<_>>(),
            before
                .module
                .functions
                .iter()
                .map(|f| &f.ops)
                .collect::<Vec<_>>()
        );
        assert_eq!(f.module.hints, before.module.hints);
    };
    let original = b.read("libl.so");
    for args in [
        &[][..],
        &["-s"],
        &["--strip-unneeded"],
        &["--strip-all"],
        &["-p", "-v", "-x"],
        &["-R", ".comment", "-N", "x"],
        &["--remove-section=.x", "--keep-symbol=y"],
    ] {
        b.write("copy.so", &original);
        b.tool("strip", &[args, &["copy.so"]].concat()).good();
        same("copy.so", false);
    }
    for args in ["-g", "-S", "-d", "--strip-debug"] {
        b.write("copy.so", &original);
        b.tool("strip", &[args, "copy.so"]).good();
        assert_eq!(b.read("copy.so"), original, "{args}");
        b.write("z.o", b.read("l.o"));
        b.tool("strip", &[args, "z.o", "copy.so"]).good();
        assert!(b.tool("nm", &["z.o"]).good().contains(" T f"));
    }
    // To another file; several at once; twice; one of ours beside an object.
    b.tool("strip", &["-o", "out.so", "libl.so"]).good();
    same("out.so", false);
    assert_eq!(b.read("libl.so"), original);
    b.write("x.so", &original).write("y.so", &original);
    b.write("z.o", b.read("l.o"));
    b.tool("strip", &["x.so", "z.o", "y.so"]).good();
    same("x.so", false);
    same("y.so", false);
    let once = b.read("x.so");
    b.tool("strip", &["x.so"]).good();
    assert_eq!(b.read("x.so"), once);
    // With its rights, in place of the old file and not into it: a program that runs goes on.
    b.write("p.so", &original);
    let p = b.path("p.so");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o750)).unwrap();
    let old = std::fs::metadata(&p).unwrap();
    b.tool("strip", &["p.so"]).good();
    let new = std::fs::metadata(&p).unwrap();
    assert_eq!(new.mode() & 0o777, 0o750);
    assert_ne!(new.ino(), old.ino());
    assert_eq!(
        std::fs::read_dir(&b.dir)
            .unwrap()
            .filter(|e| e
                .as_ref()
                .unwrap()
                .file_name()
                .to_str()
                .unwrap()
                .starts_with("p.so"))
            .count(),
        1
    );
    b.tool("strip", &["nothing.so", "libl.so"])
        .bad(&["nothing.so"]);
    b.write("copy.so", &original);
    b.tool("strip", &["--only-keep-debug", "copy.so"])
        .bad(&["--only-keep-debug"]);
    assert_eq!(b.read("copy.so"), original);
    b.tool("strip", &["-o"]).bad(&[]);
    b.tool("strip", &["-g", "l.o"]).good();
    b.write("wrong.o", "\0asm\u{1}\0\0\0\u{7f}");
    assert_ne!(b.tool("strip", &["wrong.o", "copy.so"]).status, Some(0));
    b.tool("size", &["libl.so"]).bad(&["not a tool"]);
}
/// No file at all, or only the name of a section that is called like one.
#[test]
fn no_file() {
    let b = bench();
    some(&b);
    for (tool, args) in [
        ("objcopy", &["-j", "libl.so"][..]),
        ("strip", &["-R", "libl.so"]),
        ("objcopy", &[]),
        ("nm", &["--no-such-option", "libl.so"]),
    ] {
        b.tool(tool, args).bad(&[]);
    }
}
/// Through a link the file that it names is stripped, and the link stays one: a library's names are
/// links.
#[test]
fn strip_through_a_link() {
    let b = bench();
    some(&b);
    let original = b.read("libl.so");
    b.write("d/libl.so.1.2", &original);
    std::os::unix::fs::symlink("libl.so.1.2", b.path("d/libl.so")).unwrap();
    b.tool("strip", &["d/libl.so"]).good();
    assert!(std::fs::symlink_metadata(b.path("d/libl.so"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(b.read("d/libl.so.1.2").len() < original.len());
}
/// -p: with the time of the old file, of ours and of others.
#[test]
fn strip_and_the_time() {
    let b = bench();
    some(&b);
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let time = |n: &str| std::fs::metadata(b.path(n)).unwrap().modified().unwrap();
    for (tool, args) in [
        ("strip", &["-p", "libl.so"][..]),
        ("strip", &["--preserve-dates", "-o", "new.so", "libl.so"]),
        ("objcopy", &["-p", "libl.so", "newer.so"]),
        ("strip", &["-p", "l.o"]),
    ] {
        for f in ["libl.so", "l.o"] {
            std::fs::File::open(b.path(f))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        b.tool(tool, args).good();
        assert_eq!(time(args.last().unwrap()), old, "{tool} {args:?}");
        if args.contains(&"new.so") {
            assert_eq!(time("new.so"), old)
        }
    }
}

#[test]
fn objcopy() {
    let b = bench();
    some(&b);
    let original = b.read("libl.so");
    b.tool("objcopy", &["libl.so", "copy.so"]).good();
    assert_eq!(b.read("copy.so"), original);
    b.tool("objcopy", &["--strip-all", "libl.so", "small.so"])
        .good();
    assert!(!b.look("small.so").module.has("inside"));
    b.tool("objcopy", &["-S", "copy.so"]).good();
    assert!(b.is("copy.so"));
    // A section of the ELF half, as libcap asks for the interpreter's name.
    b.cc("m", "void _start(void) {}");
    b.program("m", &["m.o"]);
    for args in [
        &["--dump-section", ".interp=name"][..],
        &["--dump-section=.interp=name"],
    ] {
        let _ = std::fs::remove_file(b.path("name"));
        b.tool("objcopy", &[args, &["m", "/dev/null"]].concat())
            .good();
        assert_eq!(b.read("name"), [LOADER.as_bytes(), b"\0"].concat());
    }
    b.tool(
        "objcopy",
        &["--dump-section", ".nothing=name", "m", "/dev/null"],
    )
    .bad(&[".nothing"]);
    b.tool("objcopy", &["l.o", "same.o"]).good();
    assert!(b.tool("nm", &["same.o"]).good().contains(" T f"));
    b.tool("objcopy", &["-O", "binary", "libl.so", "x"])
        .bad(&["-O"]);
}
