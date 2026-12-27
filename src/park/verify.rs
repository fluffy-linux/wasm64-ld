//! A look at the finished code, written apart from what makes it.  Two things are certain after it
//! for every changed function:
//!   - without what was added it is the original, instruction for instruction: nothing is lost,
//!     changed or moved where the program doesn't leave the stack;
//!   - after every call that can lead to a SAVE it looks at `leaving`, or returns at once.
//! Whether a pad keeps the right values, and whether the resume functions are right, it can't say:
//! for that there are the tests with saves at every system call.
use super::*;

/// F: the function's number; NEW: its new body; PADS: how many it has at its end; SYSCALL, POLL:
/// our functions in front of linux.syscall and of the poll.
pub fn function(
    w: &World,
    f: u32,
    old: &wp::FunctionBody,
    new: &[u8],
    pads: usize,
    (syscall, poll): (u32, u32),
) -> Result<()> {
    let new = wp::FunctionBody::new(wp::BinaryReader::new(new, 0))
        .get_operators_reader()?
        .into_iter()
        .collect::<Result<Vec<Op>, _>>()?;
    let mut locals = w.types[w.funcs[f as usize] as usize].params().len() as u32;
    for l in old.get_locals_reader()? {
        locals += l?.0;
    }
    let mut i = 0;
    for _ in 0..=pads {
        ensure!(
            matches!(new[i], Op::Block { .. }),
            "a pad's label is missing"
        );
        i += 1;
    }
    let mut dead = None; // in code that can't be reached, which was dropped: how many blocks deep
    for op in old.get_operators_reader()? {
        let op = op?;
        if let Some(depth) = &mut dead {
            match op {
                Op::Block { .. } | Op::Loop { .. } | Op::If { .. } | Op::TryTable { .. } => {
                    *depth += 1;
                    continue;
                }
                Op::End if *depth > 0 => {
                    *depth -= 1;
                    continue;
                }
                Op::End | Op::Else if *depth == 0 => dead = None,
                _ => continue,
            }
        }
        i = operands(&new, i, locals, &op)?;
        let want = match op {
            Op::Call { function_index } if function_index == w.syscall => Op::Call {
                function_index: syscall,
            },
            _ if w.is_poll(&op) => Op::Call {
                function_index: poll,
            },
            _ => op.clone(),
        };
        ensure!(
            new[i] == want,
            "{:?} stands where the original has {want:?}",
            new[i]
        );
        i += 1;
        if w.is_site(&op) {
            match look(w, &new, i) {
                Some(after) => i = after,
                None => ensure!(returns(&new, i), "nobody looks at `leaving` after {op:?}"),
            }
        }
        if matches!(
            op,
            Op::Br { .. }
                | Op::BrTable { .. }
                | Op::Return
                | Op::Unreachable
                | Op::Throw { .. }
                | Op::ThrowRef
                | Op::ReturnCall { .. }
                | Op::ReturnCallIndirect { .. }
        ) {
            dead = Some(0)
        }
    }
    ensure!(new[i] == Op::Return, "the pads begin without a return");
    ensure!(
        new[i + 1..]
            .iter()
            .filter(|op| matches!(op, Op::Return))
            .count()
            == pads
            && new[i + 1..].iter().all(|op| matches!(
                op,
                Op::End
                    | Op::Return
                    | Op::Call { .. }
                    | Op::LocalGet { .. }
                    | Op::RefNull { .. }
                    | Op::I32Const { .. }
                    | Op::I64Const { .. }
                    | Op::F32Const { .. }
                    | Op::F64Const { .. }
                    | Op::V128Const { .. }
            )),
        "a pad does more than to save"
    );
    Ok(())
}
/// Passes over what puts operands into locals of ours and back, up to an instruction of the
/// original.
fn operands(new: &[Op], mut i: usize, locals: u32, want: &Op) -> Result<usize> {
    loop {
        match new[i] {
            Op::LocalTee { local_index: l } if l >= locals => i += 1,
            Op::LocalSet { local_index: l } if l >= locals => {
                let from = i;
                while matches!(new[i], Op::LocalSet { local_index: l } if l >= locals) {
                    i += 1
                }
                for k in (from..i).rev() {
                    let Op::LocalSet { local_index } = new[k] else {
                        unreachable!()
                    };
                    ensure!(
                        new[i] == Op::LocalGet { local_index },
                        "operands in another order"
                    );
                    i += 1;
                }
            }
            Op::RefAsNonNull if *want != Op::RefAsNonNull => i += 1,
            _ => return Ok(i),
        }
    }
}
/// [i32.const the site's number]  global.get leaving  br_if a pad  [drop]
fn look(w: &World, new: &[Op], mut i: usize) -> Option<usize> {
    let shared = matches!(new[i], Op::I32Const { .. });
    if shared {
        i += 1
    }
    if new[i]
        != (Op::GlobalGet {
            global_index: w.leaving(false),
        })
        || !matches!(new[i + 1], Op::BrIf { .. })
        || shared && new[i + 2] != Op::Drop
    {
        return None;
    }
    Some(i + 2 + shared as usize)
}
/// Does the function return from here without doing anything else?
fn returns(new: &[Op], mut i: usize) -> bool {
    loop {
        match new[i] {
            Op::Return => return true,
            Op::End => i += 1,
            Op::Else => {
                let mut depth = 0;
                loop {
                    i += 1;
                    match new[i] {
                        Op::Block { .. }
                        | Op::Loop { .. }
                        | Op::If { .. }
                        | Op::TryTable { .. } => depth += 1,
                        Op::End if depth == 0 => break,
                        Op::End => depth -= 1,
                        _ => {}
                    }
                }
            }
            _ => return false,
        }
    }
}
