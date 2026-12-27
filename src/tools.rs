//! nm, readelf, objdump, strip and objcopy for finished files.  LLVM's tools know WebAssembly's
//! objects and ELF's files, but not a file that is both.  For such a file nm, readelf and objdump
//! get its ELF half, which has the names, versions and relocations; for its code objdump -d gets
//! the module.  strip takes the functions' names away: nothing else is there that a program doesn't
//! need.  All other files are left to LLVM's tools.
use crate::{file, status, Between};
use anyhow::{bail, ensure, Context, Result};
use std::path::Path;
use wasm_encoder::Section;

pub fn run(tool: &str, args: Vec<String>) -> Result<u8> {
    let llvm = format!("llvm-{tool}");
    let ours =
        |a: &str| !a.starts_with('-') && file::elf_half(Path::new(a)).is_ok_and(|h| h.is_some());
    if !args.iter().any(|a| ours(a)) {
        return status(&llvm, &args);
    }
    match tool {
        "nm" | "readelf" | "objdump" => half(tool, &llvm, args),
        "strip" | "objcopy" => stripped(tool, &llvm, args),
        _ => bail!("not a tool that this program knows"),
    }
}

/// The tool on a part of each file.  The part has the file's name, in a directory of our own: so
/// the messages look right.
fn half(tool: &str, llvm: &str, args: Vec<String>) -> Result<u8> {
    // The names of a finished file are all for others: nm shows them without -D, too, and not "no
    // symbols".
    let args = if tool == "nm"
        && !args.iter().any(|a| {
            a == "--dynamic" || a.starts_with('-') && !a.starts_with("--") && a.contains('D')
        }) {
        [vec!["-D".to_string()], args].concat()
    } else {
        args
    };
    let between = Between::new(tool)?;
    let dir = &between.0;
    let code = tool == "objdump"
        && args.iter().any(|a| {
            matches!(
                a.as_str(),
                "-d" | "-D" | "--disassemble" | "--disassemble-all"
            )
        });
    let mut n = 0;
    let given: Result<Vec<String>> = args
        .iter()
        .map(|a| {
            let p = Path::new(a);
            if a.starts_with('-') {
                return Ok(a.clone());
            }
            let Ok(Some(half)) = file::elf_half(p) else {
                return Ok(a.clone());
            };
            n += 1;
            let to = dir.join(n.to_string());
            std::fs::create_dir_all(&to)?;
            let to = to.join(p.file_name().context("no name")?);
            std::fs::write(
                &to,
                if code {
                    file::take_apart(&std::fs::read(p)?)?.1
                } else {
                    half
                },
            )?;
            Ok(to.display().to_string())
        })
        .collect();
    let given = given?;
    let p = crate::helper(llvm)?;
    let out = std::process::Command::new(&p)
        .args(&given)
        .output()
        .with_context(|| p.display().to_string())?;
    let back = |bytes: Vec<u8>| {
        let mut s = String::from_utf8_lossy(&bytes).into_owned();
        for (a, g) in args.iter().zip(&given) {
            if a != g {
                s = s.replace(g.as_str(), a)
            }
        }
        s
    };
    print!("{}", back(out.stdout));
    eprint!("{}", back(out.stderr));
    Ok(out.status.code().unwrap_or(1) as u8)
}

/// strip [OPTION...] FILE..., strip -o OUT FILE; objcopy [OPTION...] IN [OUT].  Of the options only
/// those that say what goes, and --dump-section, which writes a section of the ELF half to a file
/// (libcap finds a program's interpreter that way).
fn stripped(tool: &str, llvm: &str, args: Vec<String>) -> Result<u8> {
    let (mut files, mut out, mut names, mut others, mut dumps, mut time) =
        (vec![], None, tool == "strip", vec![], vec![], false);
    let mut rest = args.into_iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "-o" => out = Some(rest.next().context("-o without a name")?),
            "-s" | "--strip-all" | "--strip-unneeded" | "--strip-all-gnu" => names = true,
            "-g" | "-S" | "-d" | "--strip-debug" => names = false,
            "-p" | "--preserve-dates" => {
                time = true;
                others.push(a)
            }
            "-D"
            | "--enable-deterministic-archives"
            | "-U"
            | "-v"
            | "--verbose"
            | "-x"
            | "-X"
            | "--discard-all"
            | "--discard-locals" => {}
            "--dump-section" => dumps.push(rest.next().context("a value is missing")?),
            _ if a.starts_with("--dump-section=") => dumps.push(a[15..].into()),
            "-R" | "-K" | "-N" | "-j" => {
                others.push(a);
                others.push(rest.next().context("a value is missing")?)
            }
            _ if a.starts_with("--remove-section=") || a.starts_with("--keep-symbol=") => {
                others.push(a)
            }
            _ if a.starts_with('-') => {
                bail!("{a}: a file of this world has nothing that this option could mean")
            }
            _ => files.push(a),
        }
    }
    ensure!(!files.is_empty(), "no input files");
    if tool == "objcopy" {
        let to = files.split_off(1);
        out = to.into_iter().next().or(out)
    }
    for f in &files {
        let bytes = std::fs::read(f).with_context(|| f.clone())?;
        let to = out.as_ref().unwrap_or(f);
        if !dumps.is_empty() && file::is(&bytes) {
            let between = Between::new(tool)?;
            let half = between.0.join("half");
            std::fs::write(&half, file::take_apart(&bytes)?.0)?;
            let s = status(
                llvm,
                &[
                    dumps
                        .iter()
                        .map(|d| format!("--dump-section={d}"))
                        .collect(),
                    vec![half.display().to_string(), "/dev/null".into()],
                ]
                .concat(),
            )?;
            if s != 0 {
                return Ok(s);
            }
        }
        if to == "/dev/null" {
            continue;
        }
        if !file::is(&bytes) {
            let s = status(
                llvm,
                &[
                    others.clone(),
                    vec![
                        if names {
                            "--strip-all"
                        } else {
                            "--strip-debug"
                        }
                        .into(),
                        f.clone(),
                        "-o".into(),
                        to.clone(),
                    ],
                ]
                .concat(),
            )?;
            if s != 0 {
                return Ok(s);
            }
            continue;
        }
        let done = if names {
            let (elf, module, resume) = file::take_apart(&bytes)?;
            let resume = resume.map(nameless).transpose()?;
            file::put_together(elf, &nameless(&module)?, resume.as_deref())
        } else {
            bytes
        };
        // Written anew under its name, with its rights: it may be open, or have other names.
        // Through a link: the file that it names.
        let to = std::fs::canonicalize(to).map_or(to.clone(), |p| p.display().to_string());
        let old = std::fs::metadata(f)?;
        let new = format!("{to}.{}", std::process::id());
        std::fs::write(&new, done)?;
        if time {
            std::fs::File::options()
                .write(true)
                .open(&new)?
                .set_modified(old.modified()?)?
        }
        std::fs::set_permissions(&new, old.permissions())?;
        std::fs::rename(&new, &to)?;
    }
    Ok(0)
}
/// A module without its functions' names.
fn nameless(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut out = bytes[..8].to_vec();
    for part in wasmparser::Parser::new(0).parse_all(bytes) {
        let part = part?;
        if matches!(&part, wasmparser::Payload::CustomSection(c) if c.name() == "name") {
            continue;
        }
        if let Some((id, range)) = part.as_section() {
            wasm_encoder::RawSection {
                id,
                data: &bytes[range],
            }
            .append_to(&mut out)
        }
    }
    Ok(out)
}
