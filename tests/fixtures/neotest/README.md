# neotest fixture grammar

A tiny tree-sitter grammar used by neo's tests. We control its node names, so
tests don't depend on any real grammar.

`src/` is generated and committed. Tests compile `src/parser.c` into
`parser/neotest.so` with `cc` at test time (see `src/test_support.rs`); tests
that need it skip with a note when `cc` is missing.

## Regenerate

After editing `grammar.js`, from this directory:

```sh
tree-sitter generate --abi 15
```

`tree-sitter.json` must be present: without it the CLI falls back to ABI 14.
The ABI must stay within the range supported by neo's `tree-sitter` crate
(`MIN_COMPATIBLE_LANGUAGE_VERSION..=LANGUAGE_VERSION`). Generated with
tree-sitter CLI 0.26.9.
