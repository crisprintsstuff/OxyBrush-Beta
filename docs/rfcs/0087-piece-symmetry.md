# RFC 0087 — Per-piece symmetry

- **Status** Implemented
- **Issue** [#322](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/322)

Mirror X, Y, and Z, the radial count, and the radial axis belong to the
active piece. The toolbar, Symmetry inspector, Radial symmetry window,
keyboard commands, and agent commands edit the same settings. Undo and
Redo restore changes to those settings.

New pieces and older projects without saved symmetry settings start with
X mirror enabled and radial symmetry off. Copies and split pieces inherit
the source settings and can be edited independently.

Each piece can write a separate optional `SYMS` section in `.oxb`. It stores
three bytes in order, the X/Y/Z bitmask, radial count from 0 to 64, and axis
with X as 0, Y as 1, and Z as 2. Older readers can skip this section. The
existing `SYMC` section still stores the centre.
