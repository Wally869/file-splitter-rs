# file_splitter_rs

CLI tool to split large `.rs` files into submodules with semantically clustered subfiles.

## Codemap

```
src/
  main.rs              — CLI entry (clap): scan, report, split subcommands
  scan.rs              — `scan <path> --threshold N`: find .rs files exceeding N lines
  report.rs            — `report <file>`: list all functions/methods with line spans
  split/
    mod.rs             — `split <file> --budget N`: orchestrates parse → cluster → emit
    parse/             — syn-based parsing, item classification (root vs movable), source spans
      mod.rs           — entry, item and comment spans
      fn_source.rs     — source text of moved functions, dedent
      impls.rs         — impl headers and members (inherent split, trait impls whole)
      inline_module.rs — inline `mod x { }` blocks
    cluster.rs         — BM25 name similarity + agglomerative clustering, budget is a max per file,
                         tests and helpers clustered apart
    names.rs           — part names from item words (filler words skipped, else the largest
                         item's whole name), identifiers that clash with a module, names that
                         modules below the root reach through super:: or crate::<path>:: (test
                         code apart)
    relocate.rs        — paths that follow moved code: include!/include_str!/include_bytes!
                         paths, the root's `mod x;` files (#[path] file moved or path fixed)
    emit.rs            — file layout (mod.rs, crate roots, test targets), root imports and
                         re-exports (also for child modules and tests below the root, cfg(test)
                         when only tests need them), `use super::*;` when needed, token-aware
                         super:: rewrite (skips quote!-like input)
tests/
  split_cli/           — integration tests (main.rs root, helpers.rs, items, source_text, headers,
                         layout, moved)
  fixtures/            — split_crate/ (must compile after a split, with -D unused-imports;
                         tests/flow.rs is a test target, tests/shared.rs a module of suite.rs),
                         moved_crate/ (include paths, #[path] modules, existing children that
                         use super:: or crate::sheet::, a test target with mod common;, a mod.rs
                         beside access.rs with an inline tests module that has a child file;
                         its tests must pass after a split), mixed.rs
```

Open defects and fix history: `ISSUES.md`.

## Build & Run

```sh
cargo check
cargo build
cargo run -- scan <path> --threshold 300
cargo run -- report <file>
cargo run -- split <file> --budget 300
```
