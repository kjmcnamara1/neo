# neo Editing Extras Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax.

**Goal:** Helix's selection-manipulation and text-transform commands that
Plan 2 deferred to "a later editing plan":

- `s` select regex matches inside the selections
- `S` split selections on a regex
- `K` / `alt-K` keep / remove selections that match a regex
- `alt-s` split selections into lines
- `J` join lines
- `~`, `` ` ``, `` alt-` `` switch / lower / upper case
- `_` trim whitespace from selections
- `R` replace selections with a register's contents

**Architecture:**
- The selection functions are pure, over `(Rope, Selection)`, in a new
  `core/select.rs`, next to `edit.rs`'s text changes. Each returns a new
  selection, or a `ChangeSet` plus a selection.
- The regex commands share one prompt kind (`PromptKind::Regex(RegexOp)`)
  whose submit applies `Action::SelectRegex { op, pattern }`.
- Everything goes through `Action`. Lua and keymaps get them by name
  (`select_regex`, `split_selection`, `keep_selections`,
  `remove_selections`, `split_selection_on_newline`, `join_selections`,
  `switch_case`, `switch_to_lowercase`, `switch_to_uppercase`,
  `trim_selections`, `replace_with_yanked`, as Helix names them).

## Context & Decisions (Helix behaviour, adapted to neo)

- **Regex prompts:** `s` shows `select:`, `S` `split:`, `K` `keep:`,
  `alt-K` `remove:`.
  - An empty pattern reuses the `/` register, as `n` does.
  - A bad regex shows its error. The selection is unchanged on error or
    when nothing matches (`no matches`).
- **`s`:** every non-empty match inside each selection becomes a
  selection. The primary is the first match inside the old primary (else
  the first).
- **`S`:** each selection is split on the matches; the **non-empty**
  pieces between them become selections. The matched separators aren't
  selected. (Helix keeps empty pieces, but neo has no empty range in
  Normal mode.)
- **`K` / `alt-K`:** keep / drop whole selections whose text matches
  (anywhere). Removing every selection is refused (`no selections
  left`).
- **`alt-s`:** each selection is split at its line breaks. Each piece is
  one line's part, without its line break. An empty piece (an empty
  line) becomes a one-char point on the line break.
- **`J`:** for every selection, the lines it covers (at least the
  cursor's line and the next) are joined. Each line break, plus the next
  line's leading whitespace, becomes one space (no space before a `)` or
  `]` or at an empty line). One undo step. The selection becomes the
  joined region.
- **`~`, `` ` ``, `` alt-` ``:** `char::to_lowercase` / `to_uppercase`
  (multi-char results such as `ß` → `SS` are kept). One undo step; the
  selections cover the changed text.
- **`_`:** each selection shrinks to exclude leading and trailing
  whitespace (line breaks included). An all-whitespace selection becomes
  a point at its start.
- **`R`:** each selection's text is replaced by the register's value (the
  i-th value for the i-th selection, the last value reused when there
  are fewer). `"` by default, or `"<r>R`. An empty register is an error,
  as with `p`.

## Tasks

### Task 1: Regex select, split, keep, remove
- [ ] `core/select.rs`: `select_matches`, `split_on_matches`,
      `keep_matching(keep: bool)`, all `Result<Selection, String>`, with
      unit tests (multibyte text, CRLF, empty pieces, primary choice).
- [ ] `PromptKind::Regex(RegexOp)` with the labels above;
      `Action::SelectRegex { op, pattern }`; keys `s`, `S`, `K`,
      `alt-K`; action names.
- [ ] **Session tests** through keys: `s` `\w+` `Enter`, an empty pattern
      reusing `/`, a bad regex, no matches.
- [ ] Commit `feat: select, split, keep and remove selections by regex`.

### Task 2: Lines, join, case, trim, replace
- [ ] `split_lines`, `join_lines`, `change_case`, `trim`,
      `replace_with` in `select.rs`/`edit.rs`, with unit tests.
- [ ] Actions, keys (`alt-s`, `J`, `~`, `` ` ``, `` alt-` ``, `_`, `R`)
      and names.
- [ ] **Session tests:** `J` across three lines and one undo, `R` with two
      cursors and one value.
- [ ] Commit `feat: split lines, join, case, trim and replace with yanked`.

### Task 3: Docs
- [ ] README keys, action names; Limitations (macros and marks remain).
- [ ] Commit.

## Known omissions

- ~~Macros~~ (added afterwards: `Q` records into `@` or `"<r>`, `q`
  replays). Still missing: marks, `alt-J` (join and select the spaces),
  `&` (align), `alt-(`/`alt-)` (rotate contents), and `.` repeat.
