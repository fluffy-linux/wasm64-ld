//! --gc-sections: a file gets only what somebody can reach: from the names that it gives to others,
//! its entry, its constructors and destructors, and what the compiler marks as used. Rust depends
//! on it: its standard library is one object, and a program would have all of it.
use crate::object::{within, Kind, Object};
use std::collections::HashMap;
use wasmparser::{RelocationType as R, SegmentFlags, SymbolFlags};

/// Takes everything out of the object that nobody reaches from these symbols.  What goes keeps its
/// number: a function gets a body that does nothing (code.rs), a piece of data becomes empty.
pub fn collect(o: &mut Object, mut todo: Vec<usize>) {
    let mut named: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, s) in o.segments.iter().enumerate() {
        named.entry(s.name).or_default().push(i)
    }
    let mut data: Vec<Vec<usize>> = vec![vec![]; o.segments.len()];
    for (segment, _, e) in &o.data {
        data[*segment].push(e.index as usize)
    }
    let (mut functions, mut segments, mut waiting) = (
        vec![false; o.bodies.len()],
        vec![false; o.segments.len()],
        vec![],
    );
    todo.extend(&o.init);
    todo.extend(
        o.symbols
            .iter()
            .enumerate()
            .filter(|(_, s)| s.flags.contains(SymbolFlags::NO_STRIP) && s.defined())
            .map(|(i, _)| i),
    );
    waiting.extend(
        o.segments
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.flags.bits() & 4 != 0
                    || s.name.starts_with(".fini_array")
                    || s.name.starts_with(".preinit_array")
            })
            .map(|(i, _)| i),
    ); // (4: "retain")
    loop {
        while let Some(s) = waiting.pop() {
            if !std::mem::replace(&mut segments[s], true) {
                todo.extend(&data[s])
            }
        }
        let Some(s) = todo.pop() else { break };
        let symbol = &o.symbols[s];
        match symbol.kind {
            Kind::Function(f) if symbol.defined() && f >= o.imported => {
                let f = (f - o.imported) as usize;
                if !std::mem::replace(&mut functions[f], true) {
                    todo.extend(
                        within(&o.code, o.bodies[f].range())
                            .iter()
                            .filter(|e| e.ty != R::TypeIndexLeb)
                            .map(|e| e.index as usize),
                    )
                }
            }
            Kind::Data { segment, .. } => waiting.push(segment),
            // __start_NAME and __stop_NAME are the ends of all pieces with that name.
            Kind::ForeignData => {
                if let Some(n) = symbol
                    .name
                    .strip_prefix("__start_")
                    .or(symbol.name.strip_prefix("__stop_"))
                {
                    waiting.extend(named.get(n).into_iter().flatten())
                }
            }
            _ => {}
        }
    }
    for s in &mut o.symbols {
        if match s.kind {
            Kind::Function(f) => {
                s.defined() && f >= o.imported && !functions[(f - o.imported) as usize]
            }
            Kind::Data { segment, .. } => !segments[segment],
            _ => false,
        } {
            s.kind = Kind::Other
        }
    }
    let bodies: Vec<_> = o.bodies.iter().map(|b| b.range()).collect();
    o.code.retain(|e| {
        let b = bodies.partition_point(|b| b.end <= e.offset as usize);
        functions.get(b).copied().unwrap_or(true)
    });
    o.data.retain(|(s, ..)| segments[*s]);
    for (s, live) in o.segments.iter_mut().zip(&segments) {
        if !live {
            (s.name, s.bytes, s.align, s.flags) = (".data", &[], 1, SegmentFlags::empty())
        }
    }
    o.dead = functions.iter().map(|f| !f).collect();
}
