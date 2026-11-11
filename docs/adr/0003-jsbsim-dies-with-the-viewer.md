# ADR 0003 — The JSBSim child dies with the viewer (`PR_SET_PDEATHSIG`)

- Status: **accepted**
- Date: 2026-11-10
- Deciders: FGFS new/ (Rust renderer)
- Related: C126 (interleaved streams), C127 (labelled instances)

## Context

The physics runs in a child process (`--jsbsim`, ADR 0002). Two failures follow
from that whenever the viewer dies **without running its destructors** — a
`SIGKILL`, a `SIGTERM` from a shell or a window manager, a crashing compositor:

1. the child keeps the UDP/TCP ports, so the next viewer fails with
   "port already in use" or, worse, silently falls back to another control port;
2. the child keeps sending its CSV property stream to the **same UDP stream
   ports**, so the next viewer receives datagrams interleaved from two different
   simulations. Animated values then jump between two states (C126: "the starter
   cover opens instantly instead of slowly"), and no filter on our side can fix a
   value that flips.

`Drop for Jsbsim` covers a clean exit only, and `kill_stale_jsbsim()` is a
*cleanup on the next start*: it cannot fix a stream that is already polluted while
both processes are alive, and it does nothing if the user never starts another
viewer.

## Decision

Every JSBSim child asks the **kernel** to be terminated when its parent dies:

```rust
command.pre_exec(|| {
    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
    if libc::getppid() == 1 { libc::_exit(0); }   // parent died before prctl
    Ok(())
});
```

set from `CommandExt::pre_exec`, i.e. in the child between `fork` and `exec`, so it
applies to the exec'd JSBSim and survives the `execve`. Linux only: elsewhere
`die_with_parent()` is a no-op and the C126 cleanup on the next start stays the
only defence.

Each run is also **labelled**: the scratch root is
`<cache>/fg-renderer/jsbsim/<aircraft>-p<pid>-<fdm>-<ctrl>`, so `ps` shows the
owning viewer's pid, and roots whose owner is gone are pruned.

## Why `unsafe` is acceptable here

`pre_exec` is the only way to set a per-child attribute before `exec`, and every
`prctl` binding is `unsafe`. The block is 12 lines, has no state, and the
invariants are:

- the closure runs after `fork` in the child: only async-signal-safe calls, no
  allocation, no locks, no destructors (`_exit`, not `exit`);
- `prctl(PR_SET_PDEATHSIG, SIGTERM)` and `getppid()` are plain syscalls; the
  `SIGTERM` handler is the default action (terminate);
- the `getppid() == 1` check closes the race where the parent dies between `fork`
  and `prctl`, in which case the signal would never be delivered;
- nothing of the parent's memory is read or written, so no aliasing question.

It is confined to one function in `fg-sim`; no other crate gains `unsafe`.

## Consequences

- A viewer killed with any signal leaves **no** JSBSim behind: no port fight, no
  interleaved stream, no "frozen aircraft" on the next start.
- `SIGTERM` to the child is a normal termination: JSBSim's log ends cleanly and
  the exit status is visible in `Drop`'s `wait()` when the exit is clean.
- `kill_stale_jsbsim()` stays as a safety net for FDMs started by **older**
  binaries, and for the "two viewers of the same aircraft" case (the second one
  reaps the first one's FDM, because the streams would collide anyway).
- Cross-platform builds keep compiling (`#[cfg(not(target_os = "linux"))]` no-op);
  a Windows/macOS port would need an equivalent (job object / `proc_pidinfo`
  watcher) and is out of scope.

## Verification

```
viewer + --jsbsim          -> "FDM: istanza G91-R1B-p<N>-5510-5511 (il processo figlio muore con il renderer)"
kill -9 <viewer>           -> within a second: no JSBSim left (`pgrep -c bin/JSBSim` = 0)
next viewer + --jsbsim     -> 1 JSBSim, no "stale" warning the first time
kill -TERM <viewer>        -> same; the root of the dead owner is pruned on start
```
