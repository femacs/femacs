# emacs/src/emacsgtkfixed.h (60 lines)

# ----------------------------------------------------------------------
## Subrs (DEFUN) — 0

## Functions defined — 0

## Macros defined — 1
- [x] EMACSGTKFIXED_H  (line 22, body da39a3ee5e6b)

## Types and their fields — 2
- [x] _EmacsFixed: GtkFixed container, EmacsFixedPrivate* priv
- [x] _EmacsFixedClass: GtkFixedClass parent_class

## File-scope objects — 0

## Decisions

- **Nothing in this header is compiled on this target.**  `HAVE_PGTK` is undefined (the frozen
  table records it `undef`), so C 30-33's type macros (both records' guards) and C 52-54's
  `emacs_fixed_get_type` are dead text; `src/emacsgtkfixed.c` is not in the frozen build's source
  list, so `src/emacsgtkfixed.rs` is the empty-shape note that names the exclusion; and
  C 24's `<gtk/gtk.h>` has no mirror here - the platform target's own headers own those names
  (PORTING.md 0.1-9).  The mirror carries the header's live text anyway, because the header's
  *text* is what a mirror mirrors (the `src/w32select.h` precedent, status 3.158).
- **Two records are deferred rather than invented, and the ledger's boxes stay unchecked.**
  `struct _EmacsFixed` (C 39-45) and `struct _EmacsFixedClass` (C 47-50) each hold a GTK record
  **by value** (`GtkFixed container`, `GtkFixedClass parent_class`), and no compiler on this
  target has `<gtk/gtk.h>` to measure those records with.  The two options that would make the
  checklist green are both lies: a zero-sized stand-in (no `sizeof`) and a byte array (a size
  nobody measured) - the same reading `include-w32heap.md` records for `struct file_data` and
  `include-haikuterm.md` recorded for `haikufont_info` before `struct font` landed (status 3.154,
  3.164).  The extractor names the deferral on stderr instead, and the box is the signal.
- **`struct frame *` and `GtkWidget *` are P-55/P-72 pointers.**  C 26/35's `struct frame;` is a
  forward declaration this header does not define, and `GtkWidget` belongs to GTK, so the one live
  declaration (`emacs_fixed_new`, C 56) keeps C's arity and both pointer positions untyped with
  C's prototype in a `/// C:` line.
- **`--check` asks for less than fidelity does.**  The extractor's item list is the guard macro
  plus the two deferred records; the prototype at C 56 is a declaration, not a definition
  (`## Functions defined — 0`), so it is carried for fidelity rather than because an item asks
  for it.

## Evidence

- `python3 tools/extract-abi.py --check emacs/src/emacsgtkfixed.h src/include/emacsgtkfixed.rs`
  -> `missing type deferred: src/emacsgtkfixed.h _EmacsFixed/_EmacsFixedClass (the ledger has
  unchecked boxes)` on stderr and `OK emacs/src/emacsgtkfixed.h -> src/include/emacsgtkfixed.rs`
  (no `- ` problem lines) - i.e. the two deferrals are visible, not silent.
- `python3 tools/check-cond-eval.py src/emacsgtkfixed.h` -> `3 conditions, 0 unknown to the
  evaluator, 0 disagreements`.
- `python3 tools/extract-abi.py emacs/src/emacsgtkfixed.h` -> this ledger: 0 subrs, 0 functions
  defined, 1 macro (the guard), 2 types (both deferred), 0 file-scope objects.
- **No unit includes this mirror** (`rg -n 'include/emacsgtkfixed' femacs` -> no hits); it is
  compiled by `femacs-build layout-check`'s single crate like every other `src/include` mirror.
- Gates on the same worktree: `check-declarations` 13 sites (0 forbidden, 13 allowed literals) / 0
  failures; `check-mirror-dupes` 1 duplicate declaration(s) / 1 ratchet row(s) / 0 failures;
  `check-globals` 283 units / 0; `check-verbatim` 6 trees / 4607 files / 0 failures.

## Decisions (stale-box sweep: **not stale**, 2026-10-04)

The 2 box(es) this sweep tentatively ticked are **real pending work, not stale bookkeeping**,
and the tick was reverted.  Measured: while the ledger has unchecked boxes,
`python3 tools/extract-abi.py --check emacs/src/emacsgtkfixed.h src/include/emacsgtkfixed.rs` prints `0` `- ` lines **because the tool
defers this file's missing items to stderr** (`missing type deferred: src/emacsgtkfixed.h <name> (the ledger has
unchecked boxes)`); with the boxes ticked the deferral lifts and the same command prints

    - missing type _EmacsFixed/_EmacsFixedClass

i.e. the type is genuinely absent from src/include/emacsgtkfixed.rs.  So: src/emacsgtkfixed.h's `_EmacsFixed`/`_EmacsFixedClass` are the GTK records; dead-platform text on this target (`HAVE_GTK`-class arms), P-51/3.9 shape.

## Decisions / Evidence (the eight true gaps, 2026-10-04)

`_EmacsFixed` (C 39-44) and `_EmacsFixedClass` (C 46-50) landed as dead platform text under the header's own `HAVE_PGTK` name (no GTK on the frozen target, P-51/3.9); C's `priv` is `r#priv` in Rust.  The other boxes this ledger lists were already satisfied and were ticked in the same
pass (they had been left unchecked, and the earlier sweep had un-ticked some of them by
position rather than by name - corrected here).

    $ python3 tools/extract-abi.py --check emacs/src/emacsgtkfixed.h src/include/emacsgtkfixed.rs
    OK emacs/src/emacsgtkfixed.h -> src/include/emacsgtkfixed.rs                     # `- ` lines: 0, no `missing type deferred`
    $ cargo run -q -p femacs-build -- layout-check
    layout-check passed (see build/femacs/layout_asserts.rs)

(**before** this pass: 2 unchecked box(es); **after**: 0)

### status 3.496 (the mirror round this file took part in)

- The edge/declaration changes are recorded in `docs/status.md` 3.496: `include/dispextern.rs`'s
  `include!("xlib.rs")` edge lost its `#[cfg]` (the `femacs-build` dedupe gives the first edge the slot),
  `include/xlib.rs` widened `XRectangle`/`Window`/`XrmDatabase`/`XID` to
  `any (have_x_windows, have_pgtk)`, `include/pgtkterm.rs` fixed a dangling `///` (a syntax error
  that made every `have_pgtk` TU unparsable), its `pgtk_im_set_cursor_location` prototype and its
  two bare `atimer` tags, `include/font.rs` gained the `harfbuzz` arm of the `font_driver` size
  assertion (clang-measured 208/224), `include/xterm.rs`'s three INLINE bodies became `unsafe fn`,
  `include/gtk.rs` gained `GtkWidgetClass.get_preferred_height`, and `include/emacsgtkfixed.rs`
  moved `emacs_fixed_new` into a `_decls` module.  The two arm flips that were blocked now read
  **exit 0**: `src/pgtkim.rs` (`have_pgtk` + `have_gtk3`, 14,083,208-byte rlib) and
  `src/hbfont.rs` (`harfbuzz`, 14,580,952-byte rlib); `layout-check` passes and
  `tools/check-all-units.sh` is **83/0 + 83/0**.
