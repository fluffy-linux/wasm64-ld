//! Looks at the clock: a program can be interrupted while it computes, for next to nothing.
//!
//! A program that computes makes no system calls.  The kernel can't run a signal's handler then,
//! let another program go on, or save the machine.  So a thread that has time looks at the clock
//! for it: the page's own, or a worker.  When it is time, it sets a word in the program's memory.
//! The program looks at this word at the start of every loop, and once in every circle of calls. If
//! the word is set, the program polls: a call through a table of one slot, which the file exports
//! as "kw_prog:refuel" and the kernel fills.  The kernel sets the word back.
use super::*;

/// Where the word is.  The first 4096 bytes are nobody's.
const WORD: u32 = 16;
/// The sections in the order that a file has them in; those of our own making have no place in it.
const ORDER: [u8; 13] = [1, 2, 3, 4, 5, 13, 6, 7, 8, 9, 12, 10, 11];
const HINTS: &str = "metadata.code.branch_hint";

pub fn looks(bytes: &[u8]) -> Result<Vec<u8>> {
    let p = read(bytes)?;
    ensure!(p.polls().is_none(), "it has polls already");
    let circles = circles(&p)?;
    let (poll, table) = (p.types.len() as u32, p.all_tables.len() as u32);
    // A plain load is enough.  The loop around it contains the poll's call, and a call may change
    // the whole memory: so no compiler takes the load out of the loop.  An atomic load would leave
    // no doubt, but costs two to three times as much.
    let look = |new: &mut we::Function, hints: &mut Vec<we::BranchHint>| {
        new.instruction(&I::I32Const(0))
            .instruction(&I::I32Load(at(WORD)));
        hints.push(we::BranchHint {
            branch_func_offset: new.byte_len() as u32,
            branch_hint_value: 0,
        });
        for i in [
            I::If(we::BlockType::Empty),
            I::I32Const(0),
            I::CallIndirect {
                type_index: poll,
                table_index: table,
            },
            I::Drop,
            I::End,
        ] {
            new.instruction(&i);
        }
    };
    let (mut code, mut hints, mut n) = (we::CodeSection::new(), we::BranchHints::new(), 0);
    for (i, b) in p.bodies.iter().enumerate() {
        let f = p.imported + i as u32;
        let mut new = Same.new_function_with_parsed_locals(b)?;
        let mut h = vec![];
        if circles.contains(&f) {
            look(&mut new, &mut h);
            n += 1
        }
        for op in b.get_operators_reader()?.into_iter_with_offsets() {
            let (op, at) = op?;
            let starts = matches!(op, Op::Loop { .. });
            if let Some(taken) = p.hints.get(&at) {
                h.push(we::BranchHint {
                    branch_func_offset: new.byte_len() as u32,
                    branch_hint_value: *taken as u32,
                })
            }
            new.instruction(&Same.instruction(op)?);
            if starts {
                look(&mut new, &mut h);
                n += 1
            }
        }
        if !h.is_empty() {
            hints.function_hints(f, h);
        }
        code.function(&new);
    }
    // The file again.  What we don't change stays as it is, byte for byte.
    let mut all: Vec<(u8, Vec<u8>)> = vec![];
    let mut end = 8;
    for part in wp::Parser::new(0).parse_all(bytes) {
        let part = part?;
        if let Some((id, range)) = part.as_section() {
            if !matches!(&part, wp::Payload::CustomSection(c) if c.name() == HINTS) {
                all.push((id, bytes[end..range.end].to_vec()));
            }
            end = range.end;
        }
    }
    let rank = |id: u8| ORDER.iter().position(|x| *x == id);
    let mut put = |id: u8, new: &dyn Fn(&mut Vec<u8>)| {
        let i = all.iter().position(|s| s.0 == id).unwrap_or_else(|| {
            let i = all
                .iter()
                .position(|s| rank(s.0) > rank(id))
                .unwrap_or(all.len());
            all.insert(i, (id, vec![]));
            i
        });
        all[i].1.clear();
        new(&mut all[i].1);
    };
    let mut s = we::TypeSection::new();
    for t in &p.types {
        s.ty().function(
            t.params().iter().map(|t| value(*t)),
            t.results().iter().map(|t| value(*t)),
        );
    }
    s.ty().function([], [we::ValType::I32]);
    put(1, &|to| we::Section::append_to(&s, to));
    let mut s = we::TableSection::new();
    for t in &p.tables {
        Same.parse_table(&mut s, t.clone())?;
    }
    s.table(we::TableType {
        element_type: we::RefType::FUNCREF,
        table64: false,
        minimum: 1,
        maximum: Some(1),
        shared: false,
    });
    put(4, &|to| we::Section::append_to(&s, to));
    let mut s = we::ExportSection::new();
    for e in &p.exports {
        Same.parse_export(&mut s, *e)?;
    }
    s.export(POLLS, we::ExportKind::Table, table);
    put(7, &|to| we::Section::append_to(&s, to));
    put(10, &|to| {
        if !hints.is_empty() {
            we::Section::append_to(&hints, to)
        }
        we::Section::append_to(&code, to)
    });
    say(format!(
        "park: {n} looks at the clock, {} of them at a function's start",
        circles.len()
    ));
    Ok(all
        .into_iter()
        .fold(bytes[..8].to_vec(), |mut out, (_, s)| {
            out.extend(s);
            out
        }))
}

/// The functions in which a look breaks every circle of calls: without that a program could compute
/// for hours and pass no loop.  We walk along the calls, deep first.  A call of somebody who is
/// still on our way closes a circle, and every circle has such a call; the called function gets the
/// look.  A call through the table can lead, through other files too, to every function whose
/// address is taken.  Between the two stands the table (number N here), as if it were a function;
/// there the caller gets the look.
fn circles(p: &Input) -> Result<HashSet<u32>> {
    let n = p.funcs.len();
    let mut calls: Vec<Vec<usize>> = vec![vec![]; n + 1];
    calls[n] = p.taken()?.into_iter().map(|f| f as usize).collect();
    for (i, b) in p.bodies.iter().enumerate() {
        let calls = &mut calls[p.imported as usize + i];
        for op in b.get_operators_reader()? {
            match op? {
                Op::Call { function_index: f } | Op::ReturnCall { function_index: f } => {
                    calls.push(f as usize)
                }
                Op::CallIndirect { .. } | Op::ReturnCallIndirect { .. } => calls.push(n),
                _ => {}
            }
        }
    }
    #[derive(Clone, PartialEq)]
    enum Is {
        New,
        OnTheWay,
        Done,
    }
    let mut is = vec![Is::New; calls.len()];
    let mut looks = HashSet::new();
    for start in 0..calls.len() {
        if is[start] != Is::New {
            continue;
        }
        is[start] = Is::OnTheWay;
        let mut way = vec![(start, 0)];
        while let Some((from, i)) = way.last_mut() {
            let from = *from;
            let Some(&to) = calls[from].get(*i) else {
                is[from] = Is::Done;
                way.pop();
                continue;
            };
            *i += 1;
            match is[to] {
                Is::New => {
                    is[to] = Is::OnTheWay;
                    way.push((to, 0))
                }
                Is::OnTheWay => {
                    looks.insert(if to < n { to } else { from } as u32);
                }
                Is::Done => {}
            }
        }
    }
    Ok(looks)
}
