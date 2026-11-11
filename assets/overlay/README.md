# Aircraft-data overlays

Some aircraft carry a script bug that makes a mechanism impossible from outside:
the G91 engine start reads `propulsion/engine[0]/n1`, this model only has
`propulsion/engine/n1` (see `patches.txt` for the evidence). The renderer must
reproduce the engine — including the aircraft's own Nasal — so it cannot special
case the aircraft in code, and it must not edit the aircraft either:
`~/fgfs-airplane` (or wherever the aircraft live) is FlightGear's source of
truth and the same files are used by FG.

So a patch list lives here, in the repository, is applied to the **copy** the
renderer loads, and every applied patch is written to the log:

```
overlay: /…/G91-R1B_HD/Nasal/Engine/engine_starter.nas (2 correzioni ai dati dell'aereo)
```

- `patches.txt` — one rule per line: `<aircraft folder>|<path inside it>|<find>|<replace>`;
  `#` starts a comment. Literal text, no regex, no escaping.
- The preferred fix is always **upstream** (the aircraft's own repository): a
  rule here is for the cases where the aircraft cannot be fixed from the
  renderer's side, and it should point to the upstream report.
