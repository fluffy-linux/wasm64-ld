//! The linker, called as a compiler calls it, on small inputs; and what comes out, looked at field by field, and run.
mod bench;
#[allow(dead_code)] // (a reader of a whole format, of which the tests don't ask for every field)
mod look;
mod start;
mod symbols;
mod versions;
mod thread_local;
mod joining;
mod code;
mod collected;
mod leaving;
mod tools;
mod wrong;
mod same;
mod options;
