//! The linker, called as a compiler calls it, on small inputs; and what comes out, looked at field
//! by field, and run.
mod bench;
mod code;
mod collected;
mod joining;
mod leaving;
#[allow(dead_code)] // (a reader of a whole format, of which the tests don't ask for every field)
mod look;
mod options;
mod same;
mod start;
mod symbols;
mod thread_local;
mod tools;
mod versions;
mod wrong;
