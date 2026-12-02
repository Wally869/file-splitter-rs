//! Paths read from the folder of a file. The split moves code one folder or more deeper
//! (`x.rs` to `x/mod.rs` and `x/<part>.rs`, an inline module to `x/<name>/mod.rs`), so a
//! relative path of an include macro or of a `mod` declaration must follow it.

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use syn::{Expr, ExprLit, Item, ItemMod, Lit, LitStr, Meta};

use super::emit::is_output_code;
use super::names::is_cfg_test;

/// Macros that read a file at a path relative to the folder of the file that calls them.
const INCLUDE_MACROS: &[&str] = &["include", "include_bytes", "include_str"];

/// The folders `path` is below `base`, or 0 when it is not below it.
pub fn depth_below(dir: &Path, base: &Path) -> usize {
    dir.strip_prefix(base)
        .map_or(0, |rest| rest.components().count())
}

/// `text` with `../` added `depth` times to the relative path of each `include!`,
/// `include_bytes!` and `include_str!` call: the text moves `depth` folders deeper. The input
/// of `quote!`-like macros keeps its text.
pub fn include_paths(text: &str, depth: usize) -> Result<String> {
    if depth == 0 || !text.contains("include") {
        return Ok(text.to_string());
    }
    let tokens: TokenStream = text
        .parse()
        .map_err(|e| anyhow::anyhow!("moved text does not tokenize: {e}"))?;
    let mut inserts = Vec::new();
    include_literals(tokens, text, &mut inserts);
    inserts.sort_unstable();
    let prefix = "../".repeat(depth);
    let mut out = String::with_capacity(text.len() + inserts.len() * prefix.len());
    let mut at = 0;
    for insert in inserts {
        out.push_str(&text[at..insert]);
        out.push_str(&prefix);
        at = insert;
    }
    out.push_str(&text[at..]);
    Ok(out)
}

/// The offsets in `text` just after the opening quote of the relative path of each include
/// macro call in `tokens`.
fn include_literals(tokens: TokenStream, text: &str, out: &mut Vec<usize>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    for (at, tree) in trees.iter().enumerate() {
        let TokenTree::Group(group) = tree else {
            continue;
        };
        if is_output_code(&trees, at) {
            continue;
        }
        let include = at >= 2
            && matches!(&trees[at - 1], TokenTree::Punct(bang) if bang.as_char() == '!')
            && matches!(&trees[at - 2], TokenTree::Ident(name)
                if INCLUDE_MACROS.iter().any(|m| name == m));
        if !include {
            include_literals(group.stream(), text, out);
            continue;
        }
        if let Some(TokenTree::Literal(literal)) = group.stream().into_iter().next() {
            out.extend(relative_path_start(text, literal.span().byte_range()));
        }
    }
}

/// The offset just after the opening quote of the string literal at `range` of `text`, when
/// the path it holds is relative.
fn relative_path_start(text: &str, range: Range<usize>) -> Option<usize> {
    let source = text.get(range.clone())?;
    let value = syn::parse_str::<LitStr>(source).ok()?.value();
    let absolute = value.starts_with(['/', '\\']) || value.get(1..2) == Some(":");
    if absolute {
        return None;
    }
    Some(range.start + source.find('"')? + 1)
}

/// Where the root of a split goes.
pub struct RootMove<'a> {
    /// The split file.
    pub original: &'a Path,
    /// The folder of the new root.
    pub module_dir: &'a Path,
    /// The split file reads the file of a `mod x;` beside it: a `mod.rs` or a crate root.
    pub mod_rs: bool,
}

/// A file the split moves into the new folder.
pub struct Moved {
    pub from: PathBuf,
    pub to: PathBuf,
    pub content: String,
}

/// The out-of-line modules of the root, fixed for its new place.
pub struct Modules {
    /// The root's items, with their `mod x;` declarations fixed.
    pub mod_items: Vec<String>,
    /// The `#[path]` module files that move into the new folder.
    pub moved: Vec<Moved>,
    /// The files of the root's out-of-line modules, where they are before the split.
    pub child_files: Vec<ChildFile>,
}

/// The file of an out-of-line module of the root.
pub struct ChildFile {
    pub path: PathBuf,
    /// The module is declared `#[cfg(test)]`.
    pub test: bool,
}

/// An out-of-line `mod x;` of the root, with its `#[path = ".."]` literal.
struct Declaration {
    item: ItemMod,
    path: Option<LitStr>,
}

fn declaration(text: &str) -> Option<Declaration> {
    let Ok(Item::Mod(item)) = syn::parse_str::<Item>(text) else {
        return None;
    };
    if item.content.is_some() {
        return None;
    }
    let path = item.attrs.iter().find_map(|attr| match &attr.meta {
        Meta::NameValue(pair) if pair.path.is_ident("path") => match &pair.value {
            Expr::Lit(ExprLit {
                lit: Lit::Str(literal),
                ..
            }) => Some(literal.clone()),
            _ => None,
        },
        _ => None,
    });
    Some(Declaration { item, path })
}

/// The file of an out-of-line module before the split: the `#[path]` file from the folder of
/// the split file, else `<name>.rs` or `<name>/mod.rs` in the folder of its modules.
fn module_file(root: &RootMove, declaration: &Declaration) -> Option<PathBuf> {
    let dir = root.original.parent()?;
    if let Some(path) = &declaration.path {
        return Some(dir.join(path.value()));
    }
    let name = declaration.item.ident.to_string();
    let modules = if root.mod_rs {
        dir.to_path_buf()
    } else {
        dir.join(root.original.file_stem()?)
    };
    [format!("{name}.rs"), format!("{name}/mod.rs")]
        .into_iter()
        .map(|file| modules.join(file))
        .find(|file| file.is_file())
}

/// The root's `mod x;` declarations, fixed so that the new root still finds their files.
/// When the root moves one folder deeper (`x.rs` to `x/mod.rs`, `tests/x.rs` to
/// `tests/x/main.rs`):
/// - a `#[path = "f.rs"]` module whose file is beside the split file, declares no module of
///   its own and is named by no other file, moves to `x/<name>.rs` and loses its `#[path]`;
/// - any other `#[path]` module keeps its file, and its path gets `../`;
/// - in a crate root, a `mod x;` keeps its file (other targets may share it) and gets a
///   `#[path = "../x.rs"]`.
///
/// `crate_files` are the `.rs` files of the crate, to find the files that name a module file.
pub fn root_modules(
    root: &RootMove,
    mod_items: &[String],
    crate_files: &[PathBuf],
) -> Result<Modules> {
    let dir = root.original.parent().context("File has no parent directory")?;
    let depth = depth_below(root.module_dir, dir);
    let declarations: Vec<Option<Declaration>> =
        mod_items.iter().map(|text| declaration(text)).collect();
    let mut modules = Modules {
        mod_items: Vec::new(),
        moved: Vec::new(),
        child_files: Vec::new(),
    };
    for (text, declaration) in mod_items.iter().zip(&declarations) {
        let Some(declaration) = declaration else {
            modules.mod_items.push(text.clone());
            continue;
        };
        let file = module_file(root, declaration);
        let test = declaration
            .item
            .attrs
            .iter()
            .any(|attr| is_cfg_test(&attr.meta.to_token_stream()));
        modules.child_files.extend(file.clone().map(|path| ChildFile { path, test }));
        let fixed = match (&declaration.path, file) {
            _ if depth == 0 => text.clone(),
            (Some(path), Some(file)) => {
                let name = declaration.item.ident.to_string();
                let declared_once = declarations
                    .iter()
                    .flatten()
                    .filter(|other| other.item.ident == name)
                    .count()
                    == 1;
                match movable(root, &file, path, &name, declared_once, crate_files)? {
                    Some(moved) => {
                        modules.moved.push(moved);
                        without_path(text, declaration)
                    }
                    None => {
                        let range = path.span().byte_range();
                        match relative_path_start(text, range) {
                            Some(at) => format!("{}{}{}", &text[..at], "../".repeat(depth), &text[at..]),
                            None => text.clone(),
                        }
                    }
                }
            }
            (None, Some(file)) if root.mod_rs => {
                let relative = file
                    .strip_prefix(dir)
                    .context("a module file is below the folder of the split file")?
                    .to_string_lossy()
                    .replace('\\', "/");
                with_path(text, declaration, &format!("{}{relative}", "../".repeat(depth)))
            }
            _ => text.clone(),
        };
        modules.mod_items.push(fixed);
    }
    Ok(modules)
}

/// The move of a `#[path]` module file to `<module dir>/<name>.rs`, or `None` when it must
/// stay: its path has a folder, it is a `mod.rs`, the name is declared more than once (cfg
/// variants), the new place is taken, it declares a module of its own (whose file it reads
/// beside it), or another file of the crate names it.
fn movable(
    root: &RootMove,
    file: &Path,
    path: &LitStr,
    name: &str,
    declared_once: bool,
    crate_files: &[PathBuf],
) -> Result<Option<Moved>> {
    let value = path.value();
    let to = root.module_dir.join(format!("{name}.rs"));
    if value.contains(['/', '\\'])
        || value == "mod.rs"
        || !declared_once
        || !file.is_file()
        || to.exists()
        || root.module_dir.join(name).exists()
    {
        return Ok(None);
    }
    let content = fs::read_to_string(file)
        .with_context(|| format!("Failed to read {}", file.display()))?;
    let tokens: TokenStream = content
        .parse()
        .map_err(|e| anyhow::anyhow!("{} does not tokenize: {e}", file.display()))?;
    if declares_module_file(tokens) {
        return Ok(None);
    }
    for other in crate_files {
        if other.as_path() == file || other.as_path() == root.original {
            continue;
        }
        if fs::read_to_string(other).is_ok_and(|text| text.contains(value.as_str())) {
            return Ok(None);
        }
    }
    Ok(Some(Moved {
        from: file.to_path_buf(),
        to,
        content,
    }))
}

/// `tokens` declare an out-of-line module (`mod x;`) at any depth.
fn declares_module_file(tokens: TokenStream) -> bool {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    trees.iter().enumerate().any(|(at, tree)| match tree {
        TokenTree::Group(group) => declares_module_file(group.stream()),
        TokenTree::Ident(kw) if kw == "mod" => matches!(
            (trees.get(at + 1), trees.get(at + 2)),
            (Some(TokenTree::Ident(_)), Some(TokenTree::Punct(semi))) if semi.as_char() == ';'
        ),
        _ => false,
    })
}

/// `text` without the `#[path = ".."]` attribute of `declaration`, and without the blanks
/// and line break after it.
fn without_path(text: &str, declaration: &Declaration) -> String {
    let Some(attr) = declaration
        .item
        .attrs
        .iter()
        .find(|attr| matches!(&attr.meta, Meta::NameValue(pair) if pair.path.is_ident("path")))
    else {
        return text.to_string();
    };
    let start = attr.pound_token.span.byte_range().start;
    let end = attr.bracket_token.span.close().byte_range().end;
    let rest = &text[end..];
    let blanks = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    let line_break = ["\r\n", "\n"]
        .into_iter()
        .find(|brk| rest[blanks..].starts_with(brk))
        .map_or(0, str::len);
    format!("{}{}", &text[..start], &text[end + blanks + line_break..])
}

/// `text` with a `#[path = "<path>"]` attribute before the visibility or `mod` keyword of
/// `declaration`.
fn with_path(text: &str, declaration: &Declaration, path: &str) -> String {
    let item = &declaration.item;
    let span = match &item.vis {
        syn::Visibility::Inherited => item.mod_token.span,
        syn::Visibility::Public(token) => token.span,
        syn::Visibility::Restricted(restricted) => restricted.pub_token.span,
    };
    let at = span.byte_range().start;
    let line_start = text[..at].trim_end_matches([' ', '\t']);
    let separator = if line_start.is_empty() || line_start.ends_with('\n') {
        "\n"
    } else {
        " "
    };
    format!("{}#[path = \"{path}\"]{separator}{}", &text[..at], &text[at..])
}
