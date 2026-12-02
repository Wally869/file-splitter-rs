use std::collections::HashSet;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use regex::Regex;

use super::cluster::{self, Cluster};
use super::names::{self, SuperUses, is_path_sep};
use super::parse::{ClassifiedFile, ImplContext, InlineModule, SplittableItem, indent_rows};
use super::relocate::{self, ChildFile, RootMove};

/// A file the split wrote, with its line count.
pub struct Written {
    pub path: PathBuf,
    pub lines: usize,
}

/// Where the split went and what it wrote.
pub struct Emitted {
    pub dir: PathBuf,
    pub files: Vec<Written>,
}

/// The folder of a crate: the nearest ancestor of `file` with a `Cargo.toml`.
fn crate_dir(file: &Path) -> Option<&Path> {
    file.ancestors()
        .skip(1)
        .find(|dir| dir.join("Cargo.toml").is_file())
}

/// A `.rs` file beside `file` declares `mod <stem>;`: `file` is a module of that file's
/// crate (`tests/suite.rs` with `mod tasks;`), not a crate root of its own.
fn declared_beside(file: &Path, stem: &str) -> bool {
    let Some(dir) = file.parent() else {
        return false;
    };
    let declaration = Regex::new(&format!(r"\bmod\s+{}\s*;", regex::escape(stem)))
        .expect("an escaped identifier is a valid regex");
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        path != file
            && path.extension().is_some_and(|ext| ext == "rs")
            && fs::read_to_string(&path).is_ok_and(|text| declaration.is_match(&text))
    })
}

/// Where the root and the parts of a split go: `(module dir, root path, keep the original)`.
/// - `<dir>/mod.rs`, `src/lib.rs` and `src/main.rs` stay the root; parts go beside them.
/// - A crate root target `tests/foo.rs`, `benches/foo.rs`, `examples/foo.rs` or
///   `src/bin/foo.rs` becomes `<dir>/foo/main.rs`, which cargo still finds as that target.
///   A file of `tests/`, `benches/` or `examples/` that a file beside it declares as a
///   module is not a target: it takes the rule below.
/// - Any other `<dir>/foo.rs` becomes `<dir>/foo/mod.rs`.
fn layout(original_file: &Path) -> Result<(PathBuf, PathBuf, bool)> {
    let parent = original_file
        .parent()
        .context("File has no parent directory")?;
    let name = original_file
        .file_name()
        .and_then(|name| name.to_str())
        .context("File name is not valid UTF-8")?;
    let parent_name = parent.file_name().and_then(|name| name.to_str());
    let grandparent = parent.parent();
    let parent_is_src = parent_name == Some("src")
        && grandparent.is_some_and(|dir| dir.join("Cargo.toml").is_file());
    if name == "mod.rs" || (parent_is_src && (name == "lib.rs" || name == "main.rs")) {
        return Ok((parent.to_path_buf(), original_file.to_path_buf(), true));
    }

    let file_stem = original_file
        .file_stem()
        .context("File has no stem")?
        .to_str()
        .context("File stem is not valid UTF-8")?;
    let module_dir = parent.join(file_stem);
    let target_dir = matches!(parent_name, Some("tests" | "benches" | "examples"))
        && grandparent.is_some_and(|dir| dir.join("Cargo.toml").is_file())
        && !declared_beside(original_file, file_stem);
    let bin_dir = parent_name == Some("bin")
        && grandparent.is_some_and(|dir| {
            dir.file_name().is_some_and(|n| n == "src")
                && dir.parent().is_some_and(|d| d.join("Cargo.toml").is_file())
        });
    let root_name = if target_dir || bin_dir { "main.rs" } else { "mod.rs" };
    let root_path = module_dir.join(root_name);
    Ok((module_dir, root_path, false))
}

/// The module path of `file` in its crate: `src/a/b.rs` and `src/a/b/mod.rs` give `a::b`, a
/// crate root (`src/lib.rs`, `tests/foo.rs`, `src/bin/foo/main.rs`) gives an empty path, and
/// a module of a test crate root beside it (`tests/shared.rs`) gives its name. `None` for
/// any other file.
fn crate_path(file: &Path) -> Option<Vec<String>> {
    let rest = file.strip_prefix(crate_dir(file)?).ok()?;
    let parts: Vec<String> = rest
        .components()
        .map(|part| part.as_os_str().to_str().map(str::to_string))
        .collect::<Option<_>>()?;
    let stem = |name: &str| name.strip_suffix(".rs").map(str::to_string);
    match parts.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["src", "bin", _] | ["src", "bin", _, "main.rs"] => Some(Vec::new()),
        ["src", "bin", ..] => None,
        ["src", "lib.rs" | "main.rs"] => Some(Vec::new()),
        ["src", modules @ ..] => {
            let (last, folders) = modules.split_last()?;
            let mut path: Vec<String> = folders.iter().map(|s| s.to_string()).collect();
            if *last != "mod.rs" {
                path.push(stem(last)?);
            }
            Some(path)
        }
        ["tests" | "benches" | "examples", name] => {
            let name = stem(name)?;
            Some(if declared_beside(file, &name) { vec![name] } else { Vec::new() })
        }
        ["tests" | "benches" | "examples", _, "main.rs"] => Some(Vec::new()),
        _ => None,
    }
}

/// The `.rs` files of the crate of `file`, without the `target` and `.git` folders.
fn crate_files(file: &Path) -> Vec<PathBuf> {
    let Some(dir) = crate_dir(file) else {
        return Vec::new();
    };
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_entry(|entry| entry.file_name() != "target" && entry.file_name() != ".git")
        .flatten()
        .map(|entry| entry.into_path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs") && path.is_file())
        .collect()
}

/// The tokens of a `.rs` file, or `None` when it cannot be read or does not tokenize.
fn file_tokens(path: &Path) -> Option<TokenStream> {
    fs::read_to_string(path).ok()?.parse().ok()
}

/// The identifiers the other files of a crate name, in code that is always compiled and in
/// test code.
#[derive(Default)]
struct CrateIdents {
    always: HashSet<String>,
    test: HashSet<String>,
}

/// The tokens start with a `#[cfg(test)]` attribute, before or among other outer attributes.
fn cfg_test_item(tokens: TokenStream) -> bool {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut at = 0;
    while let (Some(TokenTree::Punct(pound)), Some(TokenTree::Group(attr))) =
        (trees.get(at), trees.get(at + 1))
    {
        if pound.as_char() != '#' || attr.delimiter() != Delimiter::Bracket {
            break;
        }
        if names::is_cfg_test(&attr.stream()) {
            return true;
        }
        at += 2;
    }
    false
}

/// The identifiers of `items`, each in `always` or, for a `#[cfg(test)]` item or with
/// `test`, in `test`. An inline module is read item by item.
fn item_idents(items: &[syn::Item], test: bool, out: &mut CrateIdents) {
    for item in items {
        let tokens = quote::ToTokens::to_token_stream(item);
        let test = test || cfg_test_item(tokens.clone());
        match item {
            syn::Item::Mod(module) if module.content.is_some() => {
                if let Some((_, inner)) = &module.content {
                    item_idents(inner, test, out);
                }
            }
            _ => names::idents(tokens, if test { &mut out.test } else { &mut out.always }),
        }
    }
}

/// The files and folders of the `#[cfg(test)] mod x;` modules that `files` declare: `x.rs`
/// or `x/mod.rs` beside the declaring file or in its module folder, or the `#[path]` file,
/// and the module folder of each.
fn test_module_paths(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for file in files {
        let Some(parsed) = fs::read_to_string(file)
            .ok()
            .and_then(|text| syn::parse_file(&text).ok())
        else {
            continue;
        };
        let (Some(dir), Some(stem)) = (file.parent(), file.file_stem()) else {
            continue;
        };
        for item in &parsed.items {
            let syn::Item::Mod(module) = item else {
                continue;
            };
            let tokens = quote::ToTokens::to_token_stream(module);
            if module.content.is_some() || !cfg_test_item(tokens) {
                continue;
            }
            let name = module.ident.to_string();
            let declared_path = module.attrs.iter().find_map(|attr| match &attr.meta {
                syn::Meta::NameValue(pair) if pair.path.is_ident("path") => match &pair.value {
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(literal),
                        ..
                    }) => Some(dir.join(literal.value())),
                    _ => None,
                },
                _ => None,
            });
            let candidates = match declared_path {
                Some(path) => vec![path],
                None => [dir.to_path_buf(), dir.join(stem)]
                    .iter()
                    .flat_map(|base| [base.join(format!("{name}.rs")), base.join(&name).join("mod.rs")])
                    .collect(),
            };
            for candidate in candidates.into_iter().filter(|path| path.is_file()) {
                if candidate.ends_with("mod.rs") {
                    paths.extend(candidate.parent().map(Path::to_path_buf));
                } else {
                    paths.push(candidate.with_extension(""));
                }
                paths.push(candidate);
            }
        }
    }
    paths
}

/// The identifiers of the files of the crate that see the items of `file`, except `file`
/// itself. A file of `src/` (not `src/bin/`) is in the library: the files of the other
/// targets (`tests/`, `benches/`, `examples/`, `src/bin/`) do not count. A file of a
/// `#[cfg(test)]` module is test code.
fn crate_idents(file: &Path, files: &[PathBuf]) -> CrateIdents {
    let library = crate_dir(file)
        .map(|dir| dir.join("src"))
        .filter(|src| file.starts_with(src) && !file.starts_with(src.join("bin")));
    let scoped: Vec<PathBuf> = files
        .iter()
        .filter(|path| {
            library
                .as_ref()
                .is_none_or(|src| path.starts_with(src) && !path.starts_with(src.join("bin")))
        })
        .cloned()
        .collect();
    let test_paths = test_module_paths(&scoped);
    let mut found = CrateIdents::default();
    for path in scoped.iter().filter(|path| path.as_path() != file) {
        let test = test_paths.iter().any(|test_path| path.starts_with(test_path));
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        match syn::parse_file(&text) {
            Ok(parsed) => item_idents(&parsed.items, test, &mut found),
            Err(_) => {
                if let Ok(tokens) = text.parse::<TokenStream>() {
                    names::idents(tokens, if test { &mut found.test } else { &mut found.always });
                }
            }
        }
    }
    found
}

/// The names the modules below a split module reach in it through `super` or `crate` (see
/// [`names::super_names`]): the files of its out-of-line modules (`child_files`) and every
/// other file below `module_dir`, at their module depth, except the split file itself. A file
/// in the module folder of a `#[cfg(test)]` child is test code. `crate_path` is the module
/// path of the split module.
fn descendant_uses(
    original_file: &Path,
    module_dir: &Path,
    child_files: &[ChildFile],
    files: &[PathBuf],
    crate_path: Option<&[String]>,
    uses: &mut SuperUses,
) {
    for child in child_files {
        if let Some(tokens) = file_tokens(&child.path) {
            names::super_names(tokens, 1, child.test, crate_path, uses);
        }
    }
    // The folder of a child's own modules: `x/` for `x.rs` and for `x/mod.rs`.
    let module_folder = |child: &ChildFile| {
        if child.path.ends_with("mod.rs") {
            child.path.parent().map(Path::to_path_buf)
        } else {
            Some(child.path.with_extension(""))
        }
    };
    let below = files.iter().filter(|path| {
        path.starts_with(module_dir)
            && path.as_path() != original_file
            && !child_files.iter().any(|child| child.path == **path)
    });
    for path in below {
        let mod_rs = path.file_name().is_some_and(|name| name == "mod.rs");
        let depth = relocate::depth_below(path, module_dir).saturating_sub(usize::from(mod_rs));
        let test = child_files.iter().any(|child| {
            child.test && module_folder(child).is_some_and(|folder| path.starts_with(folder))
        });
        if let Some(tokens) = file_tokens(path) {
            names::super_names(tokens, depth, test, crate_path, uses);
        }
    }
}

/// Emit the split files. See [`layout`] for where they go; a moved source file is deleted.
/// `source` is the token stream of the split file.
pub fn emit(
    original_file: &Path,
    classified: &ClassifiedFile,
    kept: &[SplittableItem],
    clusters: &[Cluster],
    budget: usize,
    source_idents: &HashSet<String>,
    source: TokenStream,
) -> Result<Emitted> {
    let (module_dir, root_path, keep_original) = layout(original_file)?;
    let files = crate_files(original_file);
    let context = NameContext {
        source_idents,
        crate_idents: crate_idents(original_file, &files),
        crate_path: crate_path(original_file),
        files,
        original_file,
    };
    let files = &context.files;
    let crate_path = context.crate_path.as_deref();

    let root_move = RootMove {
        original: original_file,
        module_dir: &module_dir,
        mod_rs: keep_original || root_path.ends_with("main.rs"),
    };
    let mod_items: Vec<String> = classified
        .mod_items
        .iter()
        .map(|item| item.source_text.clone())
        .collect();
    let modules = relocate::root_modules(&root_move, &mod_items, files)?;
    // The inline modules of the source (`mod tests { use super::*; .. }`), then the files
    // below the root.
    let mut outside = SuperUses::default();
    names::super_names(source, 0, false, crate_path, &mut outside);
    descendant_uses(
        original_file,
        &module_dir,
        &modules.child_files,
        files,
        crate_path,
        &mut outside,
    );

    let mut head = Vec::new();
    if !classified.preamble.trim().is_empty() {
        head.push(classified.preamble.trim_end().to_string());
    }
    head.extend(modules.mod_items);
    head.extend(kept.iter().map(|item| item.source_text.clone()));

    let mut tail = Vec::new();
    for inline_mod in &classified.inline_modules {
        tail.push(inline_mod.declaration.clone());
    }
    if let Some(epilogue) = &classified.epilogue {
        if !tail.is_empty() {
            tail.push(String::new());
        }
        tail.push(epilogue.clone());
    }

    let mut planned = Vec::new();
    let names = plan_module(
        &module_dir,
        root_path.clone(),
        &head,
        clusters,
        &tail,
        &context,
        None,
        &outside,
        &mut planned,
    )?;
    let outer_head = head.join("\n\n");
    for (name, c) in names.iter().zip(clusters) {
        let items: Vec<&str> = c.items.iter().map(|item| item.name.as_str()).collect();
        println!(
            "  {name}: {} items, {} lines — {:?}",
            c.items.len(),
            c.total_lines,
            items
        );
    }
    for inline_mod in &classified.inline_modules {
        plan_inline_module(
            &module_dir,
            inline_mod,
            budget,
            &context,
            &outer_head,
            &mut planned,
        )?;
        // `<name>.rs` beside `<name>/mod.rs` makes the module ambiguous.
        let sibling = module_dir.join(format!("{}.rs", inline_mod.name));
        if sibling.exists() && sibling != original_file {
            anyhow::bail!(
                "{} already exists beside the module folder of inline module `{}`; nothing was written",
                sibling.display(),
                inline_mod.name
            );
        }
    }
    for moved in &modules.moved {
        planned.push((moved.to.clone(), moved.content.clone()));
    }

    for (path, _) in &planned {
        if *path != root_path && path.exists() {
            anyhow::bail!("{} already exists; nothing was written", path.display());
        }
    }

    // Every planned text comes from the folder of the split file: its include paths follow
    // it to the folder it goes to.
    let source_dir = original_file
        .parent()
        .context("File has no parent directory")?;
    let mut relocated = Vec::new();
    for (path, content) in planned {
        let dir = path.parent().context("A planned file has no parent directory")?;
        let content = relocate::include_paths(&content, relocate::depth_below(dir, source_dir))
            .with_context(|| format!("Failed to fix the include paths of {}", path.display()))?;
        relocated.push((path, content));
    }

    let mut files = Vec::new();
    for (path, content) in relocated {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)
                .with_context(|| format!("Failed to create directory {}", dir.display()))?;
        }
        fs::write(&path, &content)
            .with_context(|| format!("Failed to write {}", path.display()))?;
        files.push(Written {
            path,
            lines: content.lines().count(),
        });
    }

    if !keep_original {
        fs::remove_file(original_file)
            .with_context(|| format!("Failed to delete {}", original_file.display()))?;
    }
    for moved in &modules.moved {
        fs::remove_file(&moved.from)
            .with_context(|| format!("Failed to delete {}", moved.from.display()))?;
    }

    Ok(Emitted {
        dir: module_dir,
        files,
    })
}

/// What part names and root imports are checked against.
struct NameContext<'a> {
    /// The names of the split file that a part module would clash with.
    source_idents: &'a HashSet<String>,
    /// The identifiers of the other files of its crate.
    crate_idents: CrateIdents,
    /// The module path of the split file in its crate, when known.
    crate_path: Option<Vec<String>>,
    /// The `.rs` files of its crate.
    files: Vec<PathBuf>,
    original_file: &'a Path,
}

/// Plan an inline module (e.g. `#[cfg(test)] mod tests { ... }`) as a subdirectory with its
/// own mod.rs and part files. It stays a child of the same module, so its own `use`
/// lines and items keep their paths.
fn plan_inline_module(
    parent_dir: &Path,
    inline_mod: &InlineModule,
    budget: usize,
    context: &NameContext,
    outer_head: &str,
    planned: &mut Vec<(PathBuf, String)>,
) -> Result<()> {
    let mod_dir = parent_dir.join(&inline_mod.name);
    let clusters = cluster::cluster_items(&inline_mod.splittable_items, budget);

    let mut head: Vec<String> = inline_mod.body_top.iter().cloned().collect();
    head.extend(inline_mod.use_statements.iter().cloned());
    head.extend(
        inline_mod
            .mod_items
            .iter()
            .map(|item| item.source_text.clone()),
    );
    let tail: Vec<String> = inline_mod.epilogue.iter().cloned().collect();
    let root_path = mod_dir.join("mod.rs");

    // The modules below the inline module: its own inline modules, and the files of its
    // `mod x;` modules, which are already in its folder.
    let crate_path = context.crate_path.as_ref().map(|path| {
        let mut path = path.clone();
        path.push(inline_mod.name.clone());
        path
    });
    let mut outside = SuperUses::default();
    if let Ok(tokens) = head.join("\n").parse::<TokenStream>() {
        names::super_names(tokens, 0, false, crate_path.as_deref(), &mut outside);
    }
    descendant_uses(
        context.original_file,
        &mod_dir,
        &[],
        &context.files,
        crate_path.as_deref(),
        &mut outside,
    );

    let names = plan_module(
        &mod_dir,
        root_path,
        &head,
        &clusters,
        &tail,
        context,
        Some(outer_head),
        &outside,
        planned,
    )?;

    println!(
        "  Inline module '{}': {} clusters",
        inline_mod.name,
        clusters.len()
    );
    for (name, c) in names.iter().zip(&clusters) {
        let items: Vec<&str> = c.items.iter().map(|item| item.name.as_str()).collect();
        println!("    {name}: {} items — {:?}", c.items.len(), items);
    }
    Ok(())
}

/// Plan a module root and its parts, and return the part names. The root is `head`, the
/// part declarations with the imports of moved free functions, then `tail`. `outside` are
/// the names the modules below the root reach in it through `super`.
fn plan_module(
    dir: &Path,
    root_path: PathBuf,
    head: &[String],
    clusters: &[Cluster],
    tail: &[String],
    context: &NameContext,
    outer_head: Option<&str>,
    outside: &SuperUses,
    planned: &mut Vec<(PathBuf, String)>,
) -> Result<Vec<String>> {
    let bodies: Vec<String> = clusters.iter().map(render_part).collect::<Result<_>>()?;
    let names = names::part_names(clusters, dir, context.source_idents);
    let head_text = head.join("\n\n");
    let imports = part_imports(
        &head_text,
        clusters,
        &bodies,
        &names,
        &context.crate_idents,
        outside,
    );

    // What `use super::*;` brings into a part: the root's own text with its new imports,
    // and for an inline module the text of the module around it (its `use super::*;`).
    let own_text = format!("{head_text}\n{}\n{}", imports.join("\n"), tail.join("\n"));
    let mut parent_text = own_text.clone();
    if let Some(outer) = outer_head {
        parent_text.push('\n');
        parent_text.push_str(outer);
    }
    let parts: Vec<String> = bodies
        .into_iter()
        .map(|body| {
            let glob = super_glob(&body, &own_text, &parent_text, &names);
            format!("{glob}{body}")
        })
        .collect();

    let mut lines = Vec::new();
    if !head.is_empty() {
        lines.push(head_text.clone());
        lines.push(String::new());
    }
    for name in &names {
        lines.push(format!("mod {name};"));
    }
    if !clusters.is_empty() {
        lines.push(String::new());
    }
    if !imports.is_empty() {
        lines.extend(imports);
        lines.push(String::new());
    }
    for line in tail {
        lines.push(line.clone());
    }
    if !tail.is_empty() {
        lines.push(String::new());
    }

    planned.push((root_path, lines.join("\n")));
    for (name, content) in names.iter().zip(parts) {
        planned.push((dir.join(format!("{name}.rs")), content));
    }
    Ok(names)
}

/// Names a part never gets from its parent: keywords, primitive types, the roots of the
/// standard library, the names of the standard prelude and the standard macros.
const NOT_FROM_PARENT: &[&str] = &[
    "self", "Self", "super", "crate", "std", "core", "alloc", "bool", "char", "str", "u8",
    "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32",
    "f64", "Option", "Some", "None", "Result", "Ok", "Err", "Vec", "String", "Box", "ToString",
    "ToOwned", "Clone", "Copy", "Default", "Debug", "Drop", "Eq", "PartialEq", "Ord",
    "PartialOrd", "Hash", "Iterator", "IntoIterator", "Extend", "FromIterator", "From", "Into",
    "TryFrom", "TryInto", "AsRef", "AsMut", "Fn", "FnMut", "FnOnce", "Send", "Sync", "Sized",
    "Unpin", "derive", "test", "cfg", "allow", "doc", "inline", "must_use", "let", "mut", "fn",
    "pub", "impl", "for", "in", "if", "else", "match", "return", "where", "as", "ref", "true",
    "false", "while", "loop", "break", "continue", "const", "static", "struct", "enum", "type",
    "use", "mod", "trait", "unsafe", "move", "dyn", "async", "await", "include", "include_str",
    "include_bytes", "concat", "env", "option_env", "format", "format_args", "vec", "print",
    "println", "eprint", "eprintln", "write", "writeln", "panic", "assert", "assert_eq",
    "assert_ne", "debug_assert", "debug_assert_eq", "debug_assert_ne", "matches", "todo",
    "unimplemented", "unreachable", "stringify", "line", "file", "column", "module_path",
    "compile_error", "dbg",
];

/// The first line of a part:
/// - `use super::*;` when the part names something its parent declares or imports;
/// - `#[allow(unused_imports)] use super::*;` when it names nothing the parent text shows,
///   but may still need the parent: the parent has a glob import (its names are unknown),
///   or the part calls a method and the parent imports or declares a trait;
/// - nothing in the other cases.
///
/// `part_mods` are the part modules of the parent: a part never reaches a sibling part by
/// its module name (the parent imports what it needs), so a local variable of that name
/// does not count.
fn super_glob(body: &str, own_text: &str, parent_text: &str, part_mods: &[String]) -> &'static str {
    // Every identifier of the parent: a part may need any of them. Text that does not
    // tokenize keeps the line.
    let mut parent_names = HashSet::new();
    // A prelude name counts when the parent declares its own (`type Result<T> = ..`).
    let mut declared = HashSet::new();
    let Ok(tokens) = parent_text.parse::<TokenStream>() else {
        return "use super::*;\n\n";
    };
    names::idents(tokens.clone(), &mut parent_names);
    let mut values = HashSet::new();
    names::value_declarations(tokens.clone(), &mut values);
    for part in part_mods {
        if !values.contains(part) {
            parent_names.remove(part);
        }
    }
    names::module_clashes(tokens.clone(), &mut declared);
    declared.extend(values);
    // A `macro_rules!` macro reaches the parts by its place in the text, not by the glob.
    for name in names::macro_rules_names(tokens) {
        if !declared.contains(&name) {
            parent_names.remove(&name);
        }
    }
    for root in ["std", "core", "alloc", "crate", "self", "super", "Self"] {
        declared.remove(root);
    }
    // A local of the part (`let count = ..`) is not the parent's `count`, unless the part also
    // calls it or uses it as a path or macro.
    let bindings = local_bindings(body);
    let called = called_names(body);
    let names_parent = used_names(body, true).iter().any(|name| {
        parent_names.contains(name)
            && (!NOT_FROM_PARENT.contains(&name.as_str()) || declared.contains(name))
            && (!bindings.contains(name) || called.contains(name))
    });
    let glob = Regex::new(r"(?m)^\s*(pub(\([^)]*\))?\s+)?use\s[^;]*\*")
        .expect("a valid regex")
        .is_match(own_text);
    // A method call may need a trait the parent imports or declares, with no name of it in
    // the part.
    let trait_scope = Regex::new(r"(?m)^\s*(pub(\([^)]*\))?\s+)?(use|trait|unsafe\s+trait)\s")
        .expect("a valid regex")
        .is_match(parent_text);
    let method_call = calls_method(body);
    if names_parent {
        "use super::*;\n\n"
    } else if glob || (trait_scope && method_call) {
        "#[allow(unused_imports)]\nuse super::*;\n\n"
    } else {
        ""
    }
}

/// The names `text` uses as paths or calls: identifier tokens, except those after `.` (a
/// method or a field of another value), after `fn` (a definition), and path segments that
/// are not the item (`std::path::Path` uses `Path`, not `std` or `path`); with `roots`, the
/// first segment of a path counts (`Engine::new` uses `Engine`). Comments and
/// literals do not count. Text that does not tokenize counts every word.
fn used_names(text: &str, roots: bool) -> HashSet<String> {
    fn walk(tokens: TokenStream, roots: bool, out: &mut HashSet<String>) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        for (at, tree) in trees.iter().enumerate() {
            match tree {
                TokenTree::Group(group) => walk(group.stream(), roots, out),
                TokenTree::Ident(ident) => {
                    let after_dot = at > 0
                        && matches!(&trees[at - 1], TokenTree::Punct(p) if p.as_char() == '.');
                    let after_fn =
                        at > 0 && matches!(&trees[at - 1], TokenTree::Ident(i) if i == "fn");
                    // `std::path::Path`: `path` is a module of another path, not the item.
                    let inner_segment = at >= 3
                        && is_path_sep(&trees, at - 2)
                        && !matches!(&trees[at - 3], TokenTree::Ident(i) if i == "self");
                    let module_segment = !roots
                        && is_path_sep(&trees, at + 1)
                        && !matches!(trees.get(at + 3), Some(TokenTree::Punct(p)) if p.as_char() == '<');
                    if !after_dot && !after_fn && !inner_segment && !module_segment {
                        out.insert(ident.to_string().trim_start_matches("r#").to_string());
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = HashSet::new();
    match text.parse::<TokenStream>() {
        Ok(tokens) => walk(tokens, roots, &mut out),
        Err(_) => {
            let word = Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").expect("a valid regex");
            out.extend(word.find_iter(text).map(|m| m.as_str().to_string()));
        }
    }
    out
}

/// The lowercase names `text` binds as locals: `let`, `for`, `match` and `if let` patterns,
/// fn and closure parameters. A pattern name in uppercase may be a const or a unit struct of
/// the parent, so it does not count. Empty when `text` does not parse.
fn local_bindings(text: &str) -> HashSet<String> {
    struct Bindings(HashSet<String>);
    impl<'ast> syn::visit::Visit<'ast> for Bindings {
        fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
            let name = pat.ident.to_string();
            if name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') {
                self.0.insert(name);
            }
            syn::visit::visit_pat_ident(self, pat);
        }
    }
    let mut bindings = Bindings(HashSet::new());
    if let Ok(file) = syn::parse_file(text) {
        syn::visit::Visit::visit_file(&mut bindings, &file);
    }
    bindings.0
}

/// `text` has a method call (`.name(` or `.name::<T>(`) in its tokens, not in its comments
/// or literals. Text that does not tokenize counts as a call.
fn calls_method(text: &str) -> bool {
    fn walk(tokens: TokenStream) -> bool {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        trees.iter().enumerate().any(|(at, tree)| match tree {
            TokenTree::Group(group) => walk(group.stream()),
            TokenTree::Punct(dot) if dot.as_char() == '.' => {
                let range = at > 0 && matches!(&trees[at - 1], TokenTree::Punct(p) if p.as_char() == '.');
                let method = matches!(trees.get(at + 1), Some(TokenTree::Ident(_)));
                let call = match trees.get(at + 2) {
                    Some(TokenTree::Group(group)) => group.delimiter() == Delimiter::Parenthesis,
                    _ => is_path_sep(&trees, at + 2),
                };
                !range && method && call
            }
            _ => false,
        })
    }
    text.parse::<TokenStream>().map_or(true, walk)
}

/// The names `text` calls (`name(`), uses as a path root (`name::`) or as a macro (`name!`).
fn called_names(text: &str) -> HashSet<String> {
    fn walk(tokens: TokenStream, out: &mut HashSet<String>) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        for (at, tree) in trees.iter().enumerate() {
            match tree {
                TokenTree::Group(group) => walk(group.stream(), out),
                TokenTree::Ident(ident) => {
                    let called = match trees.get(at + 1) {
                        Some(TokenTree::Group(group)) => group.delimiter() == Delimiter::Parenthesis,
                        Some(TokenTree::Punct(p)) => p.as_char() == '!' || is_path_sep(&trees, at + 1),
                        _ => false,
                    };
                    if called {
                        out.insert(ident.to_string().trim_start_matches("r#").to_string());
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = HashSet::new();
    if let Ok(tokens) = text.parse::<TokenStream>() {
        walk(tokens, &mut out);
    }
    out
}

/// The root's `use` lines for moved free functions. A `pub` item keeps its visibility as a
/// re-export. A `pub(crate)`, `pub(super)` or `pub(in ..)` item is re-exported only when
/// code of another file of the crate names it, or with `#[cfg(test)]` when only test code
/// does; else it is handled as a private item. A private item is imported when the root,
/// another part or a module below the root (`outside`, through `super` or `crate`) names it,
/// so they reach it through `use super::*;` or a path; the import is `#[cfg(test)]` when only
/// test modules below the root name it. No import is written that nothing uses.
fn part_imports(
    head_text: &str,
    clusters: &[Cluster],
    parts: &[String],
    names: &[String],
    crate_idents: &CrateIdents,
    outside: &SuperUses,
) -> Vec<String> {
    let head_names = used_names(head_text, false);
    let part_names: Vec<HashSet<String>> = parts.iter().map(|part| used_names(part, false)).collect();
    let mut imports = Vec::new();
    for ((i, cluster), part) in clusters.iter().enumerate().zip(names) {
        for item in cluster
            .items
            .iter()
            .filter(|item| item.impl_context.is_none() && !item.trait_impl)
        {
            let name = &item.name;
            let restricted = !item.root_vis.is_empty();
            let used_in_crate = item.root_vis == "pub" || crate_idents.always.contains(name);
            if restricted && used_in_crate {
                imports.push(format!("{} use {part}::{name};", item.root_vis));
                continue;
            }
            // Test code of another file names it: the import keeps its visibility.
            let crate_test = restricted && crate_idents.test.contains(name);
            let vis = if crate_test {
                format!("{} ", item.root_vis)
            } else {
                String::new()
            };
            let named_outside = head_names.contains(name)
                || outside.always.contains(name)
                || part_names
                    .iter()
                    .enumerate()
                    .any(|(j, used)| j != i && used.contains(name));
            if named_outside {
                imports.push(format!("{vis}use {part}::{name};"));
            } else if crate_test || outside.test.contains(name) {
                imports.push(format!("#[cfg(test)]\n{vis}use {part}::{name};"));
            }
        }
    }
    imports
}

fn is_super(trees: &[TokenTree], at: usize) -> bool {
    matches!(trees.get(at), Some(TokenTree::Ident(ident)) if ident == "super")
}

/// `(super)` or `(in super)` after `pub`.
fn is_super_restriction(trees: &[TokenTree], at: usize) -> bool {
    let Some(TokenTree::Group(group)) = trees.get(at) else {
        return false;
    };
    let after_pub = at > 0 && matches!(&trees[at - 1], TokenTree::Ident(ident) if ident == "pub");
    let inner: Vec<TokenTree> = group.stream().into_iter().collect();
    let restriction = match inner.as_slice() {
        [TokenTree::Ident(only)] => only == "super",
        [TokenTree::Ident(word), TokenTree::Ident(only)] => word == "in" && only == "super",
        _ => false,
    };
    after_pub && group.delimiter() == Delimiter::Parenthesis && restriction
}

/// Macros whose input is code they output, not code of the module that calls them: a path
/// inside them is resolved where the output goes.
const OUTPUT_CODE_MACROS: &[&str] = &[
    "quote",
    "quote_spanned",
    "parse_quote",
    "parse_quote_spanned",
];

/// The group at `at` is the input of an `OUTPUT_CODE_MACROS` call: `quote!(..)`.
pub(super) fn is_output_code(trees: &[TokenTree], at: usize) -> bool {
    at >= 2
        && matches!(&trees[at - 1], TokenTree::Punct(bang) if bang.as_char() == '!')
        && matches!(&trees[at - 2], TokenTree::Ident(name)
            if OUTPUT_CODE_MACROS.iter().any(|m| name == m))
}

/// The edits that fix `super` paths of moved code: it moved one level deeper (into a part
/// file), so every `super::` chain and every `pub(super)` needs one extra `super`. Only
/// tokens are edited; literals, comments and the input of `quote!`-like macros keep their
/// text.
fn super_edits(tokens: TokenStream, edits: &mut Vec<(Range<usize>, &'static str)>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    for (at, tree) in trees.iter().enumerate() {
        match tree {
            TokenTree::Group(_) if is_super_restriction(&trees, at) => {
                edits.push((tree.span().byte_range(), "(in super::super)"));
            }
            TokenTree::Group(_) if is_output_code(&trees, at) => {}
            TokenTree::Group(group) => super_edits(group.stream(), edits),
            TokenTree::Ident(_) if is_super(&trees, at) && is_path_sep(&trees, at + 1) => {
                let chain_start =
                    !(at >= 3 && is_path_sep(&trees, at - 2) && is_super(&trees, at - 3));
                if chain_start {
                    let start = tree.span().byte_range().start;
                    edits.push((start..start, "super::"));
                }
            }
            _ => {}
        }
    }
}

/// The source of an item as it reads in a part.
fn moved_source(item: &SplittableItem) -> Result<String> {
    let text = &item.source_text;
    let tokens: TokenStream = text
        .parse()
        .map_err(|e| anyhow::anyhow!("moved item `{}` does not tokenize: {e}", item.name))?;
    let mut edits = Vec::new();
    super_edits(tokens, &mut edits);
    if let Some(fix) = &item.vis_fix {
        edits.push((fix.range.clone(), fix.replacement));
    }
    edits.sort_by_key(|(range, _)| range.start);

    let mut moved = String::new();
    let mut at = 0;
    for (range, replacement) in edits {
        if range.start < at {
            anyhow::bail!("overlapping edits in moved item `{}`", item.name);
        }
        moved.push_str(&text[at..range.start]);
        moved.push_str(replacement);
        at = range.end;
    }
    moved.push_str(&text[at..]);
    Ok(moved)
}

/// Render the body of a part: its free functions, then its methods grouped by impl header
/// in order of first appearance. [`super_glob`] gives the line that goes before it.
fn render_part(cluster: &Cluster) -> Result<String> {
    let mut lines = Vec::new();

    let mut impl_groups: Vec<(&ImplContext, Vec<&SplittableItem>)> = Vec::new();
    for item in &cluster.items {
        let Some(ctx) = &item.impl_context else {
            lines.push(moved_source(item)?);
            lines.push(String::new());
            continue;
        };
        match impl_groups
            .iter_mut()
            .find(|(group, _)| group.header == ctx.header && group.body_top == ctx.body_top)
        {
            Some((_, methods)) => methods.push(item),
            None => impl_groups.push((ctx, vec![item])),
        }
    }

    for (ctx, methods) in impl_groups {
        lines.push(format!("{}{{", ctx.header));
        if let Some(top) = &ctx.body_top {
            lines.push(indent_rows(top, &[]));
            lines.push(String::new());
        }
        for item in methods {
            lines.push(indent_rows(&moved_source(item)?, &item.literal_rows));
            lines.push(String::new());
        }
        lines.push("}".to_string());
        lines.push(String::new());
    }

    Ok(lines.join("\n"))
}
