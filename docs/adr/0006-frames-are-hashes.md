# ADR 0006 — A Nasal namespace is a hash (frame views)

- Status: **accepted**, implemented in the same change
- Date: 2026-11-20
- Deciders: FGFS new/ (Rust renderer)
- Related: ADR 0005 (one tree, many clients), `docs/nasal-rust.md` §2.d

## Context

`fgdata`'s Nasal libraries rely on a property of FG's interpreter that we did not
have: **a function's namespace is a hash**.

- `simgear/nasal/lib.c`, `f_caller`: returns
  `[frame->locals, frame->func, <source file>, <line>]`, i.e. the caller's
  namespace **as a hash**;
- `fgdata/Nasal/io.nas:78` uses exactly that to avoid loading a module twice:
  `if (contains(caller()[0], module)) return;` — and `io.include` is how every
  fgdata script pulls in its dependencies;
- the same shape is used by `closure()`, `bind()`, `debug.local`, and by
  aircraft code that pokes a namespace by name.

Our model was `Frame { vars: Vars, slots, locals, parent }` with no way to hand
it out as a value, so `caller()[0]` had to be `nil`, `io.include` stopped, and the
whole `--nasal-core` bootstrap (ADR 0005) could not go past it: 3 load errors
(`io.nas` `contains`, `modules.nas` `foreach` of a non-vector, `view.nas`
`No such member: list` — the last two cascades of the first).

## Decision

`value::Hash` gains a second backing store:

```rust
enum Store {
    Map { order: Vec<Key>, map: HashMap<Key, Value> },  // un hash normale
    Frame(Env),                                        // vista su un namespace
}
```

A `Frame` view answers like a hash over the frame's **own** names (locals and
`vars`, not the parent chain — that is what `frame->locals` means in FG): `get`,
`set`, `iter`, `len`, `remove`. Because `Hash` is behind `Rc<RefCell<…>>`,
`Value` stays 32 bytes and the variant costs nothing.

**The slots stay.** ADR 0005's local-slot resolution is what makes `i += 1` in a
loop an array access instead of a name lookup; the view reads the slot when the
name is a local of that frame (`Frame::lookup_local`), so the two
representations cannot drift: the view is a *projection* of the storage, not a
copy.

`Interp` keeps the caller's namespace per call: `frames` entries now carry
`(caller env, callee func, src, line)`, and `caller()` builds the view from it.

## Consequences

- `io.include` works, so `--nasal-core` gets past its first three errors; the
  remaining ones are then real script issues, not missing features.
- `closure()`, `bind()` and `debug.local` can be made faithful later without a
  new mechanism.
- A frame hash can be written through (`ns[x] = v` writes the frame), which is
  what FG does; that is why the view is not read-only.
- Cost: `Hash::iter/keys/values` now yield **owned** values (a frame view cannot
  hand out references into a `RefCell`), so every consumer collects. Measured on
  `scripts/nasal-bench.sh` after the change: no regression outside noise.
- A frame hash is a *live* view: keeping one after the call returns keeps the
  frame alive (an `Rc` cycle is possible if the frame also stored it — it does
  not).

## Verification

```
cargo test --workspace                 # 227 test (uno nuovo: frame views)
./scripts/nasal-diff.sh                # 16/16 contro l'oracolo C
G91 --nasal-core --fdm-seconds 1       # errori del core: 3 -> 0 (vedi docs)
```
