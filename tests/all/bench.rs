//! What every test needs: a directory of its own, the compiler, and the linker.
use crate::look::File;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;

/// The linker under test, as cargo has built it.
pub const LD: &str = env!("CARGO_BIN_EXE_ld");
/// The dynamic linker's path, as a program names it.
pub const LOADER: &str = "/sw/glibc/lib/ld-linux-wasm64.so.1";
/// What the tests' programs in C begin with: a system call, and what writes with it.  Compiled for
/// this PC, the same call is the C library's.
pub const C: &str = r#"
#ifdef __wasm__
__attribute__((import_module("linux"), import_name("syscall"))) long linux_syscall(long, long, long, long, long, long, long);
#else
long syscall(long, ...);
static long linux_syscall(long nr, long a, long b, long c, long d, long e, long f) { return syscall(nr == 64 ? 1 : nr == 94 ? 231 : 39, a, b, c, d, e, f); }
#endif
__attribute__((unused)) static void say(const char *s) { long n = 0; while (s[n]) n++; linux_syscall(64, 1, (long)s, n, 0, 0, 0); }
__attribute__((unused)) static void number(long n) { char b[24]; int i = 23, m = n < 0; b[i] = 0; if (m) n = -n; do b[--i] = '0' + n % 10; while (n /= 10); if (m) b[--i] = '-'; say(b + i); say(" "); }
__attribute__((unused, noreturn)) static void leave(int n) { linux_syscall(94, n, 0, 0, 0, 0, 0); __builtin_unreachable(); }
"#;

/// What a program that we ran has said, and how it ended.
#[derive(Debug, PartialEq)]
pub struct Done {
    pub status: Option<i32>,
    pub out: String,
    pub err: String,
}
impl Done {
    /// It went well, and said nothing on its standard error.
    #[track_caller]
    pub fn good(self) -> String {
        assert!(self.status == Some(0) && self.err.is_empty(), "{self:?}");
        self.out
    }
    /// It failed as a program should: with a status that says so, a message that has all of these
    /// words, and no panic.
    #[track_caller]
    pub fn bad(self, words: &[&str]) {
        assert!(matches!(self.status, Some(1..=100)), "{self:?}");
        assert!(
            !self.err.contains("panicked") && !self.err.contains("PLEASE submit a bug report"),
            "{self:?}"
        );
        for w in words {
            assert!(self.err.contains(w), "no {w:?} in {self:?}")
        }
    }
}

/// A test's directory, which has the test's name.  Every program runs in it, so files have short
/// names, the same in every checkout.
pub struct Bench {
    pub dir: PathBuf,
}
pub fn bench() -> Bench {
    static ONCE: Once = Once::new();
    ONCE.call_once(helpers);
    let name = std::thread::current().name().unwrap().replace("::", ".");
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Bench { dir }
}
/// The programs that the linker runs, in ../libexec from where cargo has put it.  They come from
/// PATH, whose entries may be of the kind /sw/*/bin.
fn helpers() {
    let libexec = Path::new(LD)
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("libexec");
    std::fs::create_dir_all(&libexec).unwrap();
    for name in [
        "ld.lld",
        "llvm-nm",
        "llvm-objcopy",
        "llvm-objdump",
        "llvm-readelf",
        "llvm-strip",
        "wasm-ld",
        "wasm-opt",
    ] {
        let link = libexec.join(name);
        if link.exists() {
            continue;
        }
        let program = which(name).unwrap_or_else(|| panic!("no {name} in PATH"));
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(program, link).unwrap();
    }
}
fn which(name: &str) -> Option<PathBuf> {
    std::env::var("PATH")
        .unwrap()
        .split(':')
        .flat_map(|d| match d.split_once('*') {
            Some((before, after)) => std::fs::read_dir(before)
                .into_iter()
                .flatten()
                .map(|e| format!("{}{after}", e.unwrap().path().display()))
                .collect(),
            None => vec![d.to_string()],
        })
        .map(|d| Path::new(&d).join(name))
        .find(|p| p.exists())
}

impl Bench {
    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
    pub fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> &Self {
        let p = self.path(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
        self
    }
    pub fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.path(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }
    pub fn is(&self, name: &str) -> bool {
        self.path(name).exists()
    }
    pub fn run(&self, program: impl AsRef<std::ffi::OsStr>, args: &[&str]) -> Done {
        self.run_with(program, args, &[])
    }
    pub fn run_with(
        &self,
        program: impl AsRef<std::ffi::OsStr>,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Done {
        let o = Command::new(&program)
            .args(args)
            .current_dir(&self.dir)
            .env_remove("LD_KEEP")
            .envs(env.iter().copied())
            .output()
            .unwrap_or_else(|e| panic!("{:?}: {e}", program.as_ref()));
        Done {
            status: o.status.code(),
            out: String::from_utf8_lossy(&o.stdout).into(),
            err: String::from_utf8_lossy(&o.stderr).into(),
        }
    }

    /// Compiles: NAME.o out of C, or, if the name says so (x.s, x.ll, x.cc), out of assembly,
    /// LLVM's IR or C++.  As packages are compiled, and for a library.
    #[track_caller]
    pub fn cc(&self, name: &str, text: &str) -> &Self {
        self.cc_with(name, &["-fPIC"], text)
    }
    #[track_caller]
    pub fn cc_with(&self, name: &str, flags: &[&str], text: &str) -> &Self {
        let (stem, source) = match name.rsplit_once('.') {
            Some((s, _)) => (s, name.to_string()),
            None => (name, format!("{name}.c")),
        };
        self.write(&source, text);
        let object = format!("{stem}.o");
        let (own, flags): (&[&str], &[&str]) = if source.ends_with(".s") {
            (&["-mexception-handling"], &[])
        } else {
            (
                &[
                    "-O2",
                    "-ffreestanding",
                    "-fno-builtin",
                    "-Wno-override-module",
                ],
                flags,
            )
        };
        let done = self.run(
            "clang",
            &[
                &[
                    "--target=wasm64-unknown-linux-gnu",
                    "-c",
                    "-o",
                    object.as_str(),
                    source.as_str(),
                ],
                own,
                flags,
            ]
            .concat(),
        );
        assert!(done.status == Some(0), "{source}: {}", done.err);
        self
    }
    #[track_caller]
    pub fn ar(&self, name: &str, members: &[&str]) -> &Self {
        let _ = std::fs::remove_file(self.path(name));
        self.run("llvm-ar", &[&["rcs", name], members].concat())
            .good();
        self
    }
    /// The linker, as it is called.
    pub fn ld(&self, args: &[&str]) -> Done {
        self.run(LD, args)
    }
    /// A link that goes well: OUT, with a look inside.
    #[track_caller]
    pub fn link(&self, out: &str, args: &[&str]) -> File {
        let done = self.ld(&[&["-o", out], args].concat());
        assert!(
            done.status == Some(0) && done.err.is_empty(),
            "{out}: {done:?}"
        );
        self.look(out)
    }
    /// A shared library with its name as the soname; a program that names the dynamic linker.
    #[track_caller]
    pub fn lib(&self, out: &str, args: &[&str]) -> File {
        self.link(out, &[&["-shared", "-soname", out], args].concat())
    }
    #[track_caller]
    pub fn program(&self, out: &str, args: &[&str]) -> File {
        self.link(out, &[&["-dynamic-linker", LOADER], args].concat())
    }
    #[track_caller]
    pub fn look(&self, name: &str) -> File {
        File::read(self.read(name))
    }
    /// One of the names nm, readelf, objdump, strip and objcopy, by which the linker is these
    /// tools.
    pub fn tool(&self, name: &str, args: &[&str]) -> Done {
        let link = self.path("tools").join(name);
        if !link.exists() {
            std::fs::create_dir_all(self.path("tools")).unwrap();
            std::os::unix::fs::symlink(LD, &link).unwrap();
        }
        self.run(link, args)
    }
    /// Runs programs that need no C library, in Node: run.mjs says how.  The first file is the
    /// program, the others are its libraries.  It runs in every way that run.mjs knows, with the
    /// same result, which is its output and its status.
    #[track_caller]
    pub fn go(&self, files: &[&str]) -> (String, i32) {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/all/run.mjs");
        let done = self.run(
            "node",
            &[&["--no-warnings", "--stack-size=4000", script], files].concat(),
        );
        assert!(done.status == Some(0), "{done:?}");
        let (status, out) = done.out.split_once('\n').unwrap();
        (out.to_string(), status.parse().unwrap())
    }
}
