// run.mjs PROGRAM [LIBRARY...]: runs a program that needs no C library: a small ld.so, and a kernel of a few system calls.  Prints the exit status, a newline, and what the program has written.
//
// It runs in several ways, and has to do the same in each: as it is; with a save at every system call, or two; and at every poll, too.  With a save the program puts its stack into its memory
// and leaves, and goes on in new instances with new globals: so nothing can be right by chance that wasn't saved.  (Of very many only some are answered so.)
import { readFileSync } from "node:fs";
import v8 from "node:v8";

v8.setFlagsFromString("--experimental-wasm-exnref");
const SAVE = -(1n << 63n), SAVE_POLL = -(2 ** 31), FUNCTIONS = 1n << 32n, STACK = 4 << 20, WORD = 16;
// Linux's calls (arm64), and three of our own: fork, the address of a module's thread-local data, and whether it is time for a poll.
const WRITE = 64n, EXIT = 94n, RESTART = 128n, FORK = 1000n, TLS = 1001n, CLOCK = 1002n;
const global = (value, type, mutable = false) => new WebAssembly.Global({ value: type, mutable }, value);

/** What Node can't make itself: a function for a table, and a trap, which no handler of a program can catch. */
const own = (poll) => new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array([
	0, 97, 115, 109, 1, 0, 0, 0, 1, 8, 2, 96, 0, 1, 127, 96, 0, 0, 2, 7, 1, 1, 101, 1, 102, 0, 0, 3, 2, 1, 1,
	7, 15, 2, 4, 112, 111, 108, 108, 0, 0, 4, 116, 114, 97, 112, 0, 1, 10, 5, 1, 3, 0, 0, 11])), { e: { f: poll } }).exports;

/** A file: its module, its second module, and what its ELF half says. */
function open(path) {
	const bytes = readFileSync(path), module = new WebAssembly.Module(bytes), [elf] = WebAssembly.Module.customSections(module, "linux.elf"), [resume] = WebAssembly.Module.customSections(module, "resume");
	const v = new DataView(elf), n = (at) => Number(v.getBigUint64(at, true)), text = (at) => { const b = new Uint8Array(elf, at); return Buffer.from(b.subarray(0, b.indexOf(0))).toString(); };
	const heads = Array.from({ length: v.getUint16(56, true) }, (_, i) => n(32) + i * 56).map((o) => ({ kind: v.getUint32(o, true), at: n(o + 8), addr: n(o + 16), bytes: n(o + 32), size: n(o + 40), align: n(o + 48) }));
	const sections = Array.from({ length: v.getUint16(60, true) }, (_, i) => n(40) + i * 64).map((o) => ({ name: v.getUint32(o, true), kind: v.getUint32(o + 4, true), addr: n(o + 16), at: n(o + 24), size: n(o + 32) })), names = sections[v.getUint16(62, true)].at;
	const section = (name) => sections.find((s) => text(names + s.name) === name), words = (name, each) => { const s = section(name); return s ? Array.from({ length: s.size / (each * 8) }, (_, i) => s.at + i * each * 8) : []; };
	const versions = section(".gnu.version")?.at;	// (a name in an old version is not for who names none)
	const symbols = words(".dynsym", 3).map((o, i) => ({ name: text(section(".dynstr").at + v.getUint32(o, true)), weak: v.getUint8(o + 4) >> 4 === 2, here: v.getUint16(o + 6, true) !== 0 && !(versions && v.getUint16(versions + i * 2, true) >> 15), value: v.getBigUint64(o + 8, true) }));
	const relocs = words(".rela.dyn", 3).map((o) => ({ at: n(o), kind: v.getUint32(o + 8, true), symbol: symbols[v.getUint32(o + 12, true)], addend: v.getBigInt64(o + 16, true) })), relative = []; let next = 0;
	for (const o of words(".relr.dyn", 1)) { const w = v.getBigUint64(o, true); if (w & 1n) { for (let b = 0; b < 63; b++) if (w >> BigInt(b + 1) & 1n) relative.push(next + b * 8); next += 63 * 8; } else { relative.push(Number(w)); next = Number(w) + 8; } }
	return { path, module, second: new WebAssembly.Module(resume), elf, heads, symbols, relocs, relative, entry: v.getBigUint64(24, true), init: section(".init_array"), fini: section(".fini_array"), tls: heads.find((h) => h.kind === 7 && h.size), functions: section(".functions").size };
}

class Machine {
	constructor(paths, way) {
		this.way = way; this.out = ""; this.status = null; this.saves = 0; const files = this.files = paths.map(open);
		// Where everything lies: the C stack, then the files, each as aligned as it wants, then their thread-local data.
		let at = STACK, table = 1, tls = 1; for (const f of files) {
			const most = Math.max(64, ...f.heads.map((h) => h.align)); f.base = at = Math.ceil(at / most) * most; at += Math.max(...f.heads.filter((h) => h.kind === 1 && h.addr < 2 ** 32).map((h) => h.addr + h.size)); f.table = table; table += f.functions; f.id = tls++; }
		for (const f of files) if (f.tls) { at = Math.ceil(at / f.tls.align) * f.tls.align; f.block = at; at += f.tls.size; }
		this.places = table; this.pointer = files.find((f) => f.tls)?.block ?? 0; this.sp = STACK - 64; this.memory = new WebAssembly.Memory({ initial: (at >> 16) + 1, maximum: 65536, shared: true });
		this.poll = own(() => { this.polls = (this.polls ?? 0) + 1; if (!this.way.poll || this.waits === "poll" || this.polls > 200 && this.polls % 9973) { this.waits = null; return 0; } this.waits = "poll"; this.saves++; return SAVE_POLL; });
		this.load(); this.places2 = files.map((f) => this.first(f, 0).exports["resume.places"].value); this.instances();
	}
	/** What the kernel and ld.so do before the program runs. */
	load() {
		const m = new Uint8Array(this.memory.buffer), v = new DataView(this.memory.buffer); for (const f of this.files) for (const h of f.heads) if (h.kind === 1 && h.addr < 2 ** 32) m.set(new Uint8Array(f.elf, h.at, h.bytes), f.base + h.addr);
		const place = (f, x) => x >= FUNCTIONS ? BigInt(f.table) + x - FUNCTIONS : BigInt(f.base) + x;
		for (const f of this.files) {
			for (const at of f.relative) v.setBigUint64(f.base + at, place(f, v.getBigUint64(f.base + at, true)), true);
			for (const { at, kind, symbol, addend } of f.relocs) {
				let g = f, s = symbol; if (s.name) { g = this.files.find((g) => (s = g.symbols.find((x) => x.here && x.name === symbol.name))); if (!g && !symbol.weak) throw new Error(`${f.path}: nobody has ${symbol.name}`); }
				const value = { 257: () => g ? place(g, s.value) + addend : 0n, 1027: () => place(f, addend), 1028: () => BigInt(g.id), 1029: () => s.value + addend, 1030: () => BigInt(g.block - this.pointer) + s.value + addend }; value[1025] = value[1026] = value[257];
				v.setBigInt64(f.base + at, value[kind](), true); } }
		for (const f of this.files) if (f.tls) m.set(m.slice(f.base + f.tls.addr, f.base + f.tls.addr + f.tls.bytes), f.block);
	}
	first(f, base) {
		return new WebAssembly.Instance(f.module, { linux: { syscall: (...a) => this.call(...a) }, env: { memory: this.memory, __indirect_function_table: this.table ?? new WebAssembly.Table({ element: "anyfunc", initial: this.places }), __stack_pointer: this.stack ?? global(0n, "i64", true),
			__thread_pointer: this.thread ?? global(0n, "i64", true), __memory_base: global(BigInt(f.base), "i64"), __table_base: global(BigInt(f.table), "i64"), __table_base32: global(f.table, "i32"), __cpp_exception: this.cpp ??= new WebAssembly.Tag({ parameters: ["i64"] }), __c_longjmp: this.jump ??= new WebAssembly.Tag({ parameters: ["i64"] }),
			__frame: this.frame ?? global(0, "i32", true), __leaving: this.leaving ?? global(0, "i32", true), __resume_base: global(base, "i32") } });
	}
	/** All files once more, with everything new but the memory. */
	instances() {
		this.table = new WebAssembly.Table({ element: "anyfunc", initial: this.places }); this.stack = global(BigInt(this.sp), "i64", true); this.thread = global(BigInt(this.pointer), "i64", true); this.frame = global(0, "i32", true); this.leaving = global(0, "i32", true);
		const all = new WebAssembly.Table({ element: "anyfunc", initial: this.places2.reduce((a, b) => a + b) }); let base = 0; this.resume = null; const again = [];
		this.files.forEach((f, i) => { const { exports } = this.first(f, base), b = base; exports["kw_prog:refuel"].set(0, this.poll.poll); again.push(() => new WebAssembly.Instance(f.second, { env: { memory: this.memory, __resume_base: global(b, "i32"), __resume_table: all }, program: exports }).exports.__resume); base += this.places2[i]; });
		this.go = (frame) => { const r = again.map((make) => make()); r[r.length - 1](BigInt(frame)); };
		new DataView(this.memory.buffer).setInt32(WORD, this.way.poll || this.time ? 1 : 0, true);
	}
	/** A function of the program, by its address, up to its end; with all the saves on the way. */
	enter(address, ...args) {
		const f = this.table.get(address); f(...Array.from({ length: 16 }, (_, i) => BigInt(args[i] ?? 0)));
		while (this.leaving.value) { const frame = this.frame.value >>> 0; if (this.waits?.[0] === FORK && !this.waits.child) { this.child(frame); this.waits.child = 1n; } this.instances(); this.go(frame); }
	}
	/** The child runs first, on a copy of the memory, to its end. */
	child(frame) {
		const mine = this.memory; this.memory = new WebAssembly.Memory({ initial: mine.buffer.byteLength >> 16, maximum: 65536, shared: true }); new Uint8Array(this.memory.buffer).set(new Uint8Array(mine.buffer)); const waits = this.waits; this.waits = Object.assign([...waits], { child: 0n });
		this.instances(); this.finish(() => { this.go(frame); while (this.leaving.value) { const frame = this.frame.value >>> 0; this.instances(); this.go(frame); } }); this.out += `[child: ${this.status}]`; this.status = null; this.memory = mine; this.waits = waits;
	}
	finish(run) { try { run(); } catch (e) { if (this.status === null) { this.status = e instanceof WebAssembly.RuntimeError ? 128 : e instanceof WebAssembly.Exception ? 134 : NaN; this.out += `[${e.message}]`; if (Number.isNaN(this.status)) throw e; } } this.status ??= 0; }
	/** A system call. */
	call(nr, ...a) {
		if (nr !== RESTART) { this.calls = (this.calls ?? 0) + 1; const times = this.calls > 200 && this.calls % 97 ? 0 : this.way.save ?? 0; if (!times && nr !== FORK) return this.answer(nr, a); this.waits = Object.assign([nr, a], { left: Math.max(times, 1) }); }
		if (this.waits.left-- > 0) { this.saves++; return SAVE; } const [n, b] = this.waits, { child } = this.waits; this.waits = null; return n === FORK ? child : this.answer(n, b);
	}
	answer(nr, [a, b, c]) {
		switch (nr) {
		case WRITE: this.out += Buffer.from(new Uint8Array(this.memory.buffer, Number(b), Number(c)).slice()).toString("latin1"); return c;
		case EXIT: this.status = Number(a & 255n); this.poll.trap();
		case TLS: return BigInt(this.files.find((f) => f.id === Number(a)).block) + b;
		case CLOCK: this.time = a !== 0n; new DataView(this.memory.buffer).setInt32(WORD, this.time || this.way.poll ? 1 : 0, true); return BigInt(this.polls ?? 0);
		default: return -38n; }
	}
	run() {
		const [main, ...libraries] = this.files, words = (f, s) => s ? Array.from({ length: s.size / 8 }, (_, i) => Number(new DataView(this.memory.buffer).getBigUint64(f.base + s.addr + i * 8, true))) : [];
		this.finish(() => { for (const f of [...libraries.toReversed(), main]) for (const w of words(f, f.init)) this.enter(w); this.enter(main.table + Number(main.entry - FUNCTIONS), this.sp); for (const f of this.files) for (const w of words(f, f.fini).reverse()) this.enter(w); });
		return { status: this.status, out: this.out, saves: this.saves };
	}
}

const paths = process.argv.slice(2); let right = null;
for (const way of [{}, { save: 1 }, { save: 2 }, { poll: 1 }, { poll: 1, save: 1 }]) {
	const { status, out, saves } = new Machine(paths, way).run(); right ??= { status, out }; if (way.save && !saves) { console.error("nothing was saved"); process.exit(1); }
	if (status !== right.status || out !== right.out) { console.error(`${JSON.stringify(way)}: status ${status}, not ${right.status}, and it writes\n${out}\nin place of\n${right.out}`); process.exit(1); }
}
process.stdout.write(`${right.status}\n${right.out}`);
