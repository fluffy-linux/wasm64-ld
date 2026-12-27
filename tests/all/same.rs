//! The same input gives the same bytes: again, in another place, and with other numbers of threads.
use crate::bench::*;

#[test]
fn the_same_bytes() {
    let b = bench();
    let many: String = (0..60).map(|i| format!("int d{i} = {i}; __attribute__((noinline)) int f{i}(int a) {{ return a > 0 ? f{}(a - d{i}) + e{}(a) : d{i}; }} int *p{i} = &d{i}; ", (i + 7) % 60, i % 5)).collect();
    let declared: String = (0..60)
        .map(|i| format!("int f{i}(int);"))
        .chain((0..5).map(|i| format!("int e{i}(int);")))
        .collect();
    for place in ["here/", "another/place/"] {
        b.cc(&format!("{place}a"), &format!("{declared} {many}")).cc(&format!("{place}b"), "int e0(int a) { return a; } int e1(int a) { return a; } _Thread_local int t; int e2(int a) { return t + a; }");
    }
    let link = |place: &str, out: &str, env: &[(&str, &str)], more: &[&str]| {
        let (x, y) = (format!("{place}a.o"), format!("{place}b.o"));
        let d = b.run_with(
            LD,
            &[&["-shared", "-soname", "libx.so", "-o", out, &x, &y], more].concat(),
            env,
        );
        assert_eq!(d.status, Some(0), "{d:?}");
        b.read(out)
    };
    let first = link("here/", "one.so", &[], &[]);
    for i in 0..4 {
        assert!(first == link("here/", "again.so", &[], &[]), "{i}");
    }
    assert!(first == link("another/place/", "two.so", &[("TMPDIR", "another")], &[]));
    for n in ["1", "4"] {
        assert!(
            first == link("here/", "again.so", &[("BINARYEN_CORES", n)], &[]),
            "{n}"
        );
    }
    assert!(
        first
            == link(
                "here/",
                "again.so",
                &[("LD_KEEP", b.path("keep").to_str().unwrap())],
                &["-O2"]
            )
    );
}
