# wasm64-ld

The linker of Fluffy's WebAssembly world, `wasm64-unknown-linux-gnu`. It is called as GNU's `ld` is, and makes programs and shared libraries out of ordinary WebAssembly objects.

Such a file is two files in one: a WebAssembly module, which has the code, and an ELF file, which has all the rest (data, names, versions, relocations). `src/main.rs` says how one is made.

It is one program, `ld`. By the names `nm`, `readelf`, `objdump`, `strip` and `objcopy`, also behind a prefix (`wasm64-unknown-linux-gnu-nm`), it is these tools for finished files; all other files it leaves to LLVM's.

It runs LLVM's `wasm-ld`, `ld.lld`, `llvm-nm`, `llvm-readelf`, `llvm-objdump`, `llvm-strip` and `llvm-objcopy`, and Binaryen's `wasm-opt`, and looks for them in `../libexec` from where it lies.

    cargo build --release --frozen      # vendor/ has the crates of Cargo.lock

`LD_KEEP=DIR` keeps the files in between, in DIR.

    cargo test --release --frozen       # the tests; they need clang, LLVM's and Binaryen's programs, gcc and Node in PATH

`tests/all` links small inputs as a compiler would, looks at every part of what comes out, and runs it: `run.mjs` is a small machine for Node, which also has the programs leave their stack at each system call and go on (`src/park`). A test that begins and ends with Linux itself (signals, threads, `dlopen`) is not here, but in the packages' own.

## License

Apache License 2.0 with LLVM Exceptions (`LICENSE`), as LLVM's own linker is. The linker writes pieces of itself into every file it makes, and the exception lets those go anywhere without conditions. Copyright 2026 Toushun. The crates in `vendor/` keep their own licenses.
