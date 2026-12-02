use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};

use super::cluster::Cluster;
use super::parse::SplittableItem;

/// Rust keywords (strict and reserved, all editions): a part may not take one as its name.
const KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate",
    "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl",
    "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub",
    "ref", "return", "self", "static", "struct", "super", "trait", "true", "try", "type",
    "typeof", "union", "unsafe", "unsized", "use", "virtual", "where", "while", "yield", "main",
    "lib", "tests",
];

/// Words that name no topic (`rename_and_update` gives `and`): a part never takes one.
const FILLER: &[&str] = &[
    "and", "are", "but", "does", "has", "into", "its", "not", "onto", "per", "should", "test",
    "the", "then", "via", "when", "with", "without",
];

/// `::` at `at`.
pub fn is_path_sep(trees: &[TokenTree], at: usize) -> bool {
    matches!(
        (trees.get(at), trees.get(at + 1)),
        (Some(TokenTree::Punct(first)), Some(TokenTree::Punct(second)))
            if first.as_char() == ':' && first.spacing() == Spacing::Joint && second.as_char() == ':'
    )
}

/// The names that modules below the split root reach in it through `super`, from code that
/// is always compiled and from `#[cfg(test)]` code.
#[derive(Default)]
pub struct SuperUses {
    pub always: HashSet<String>,
    pub test: HashSet<String>,
}

/// The body of an attribute is exactly `cfg(test)`.
pub fn is_cfg_test(body: &TokenStream) -> bool {
    body.to_string().replace(' ', "") == "cfg(test)"
}

/// The inline module whose body is the group at `at` (`mod x { .. }`) has `#[cfg(test)]`.
fn test_module(trees: &[TokenTree], at: usize) -> bool {
    // Before the name and `mod`: the visibility, then the outer attributes.
    let mut k = at.checked_sub(3);
    if let Some(i) = k {
        if matches!(&trees[i], TokenTree::Group(g) if g.delimiter() == Delimiter::Parenthesis) {
            k = i.checked_sub(1);
        }
    }
    if let Some(i) = k {
        if matches!(&trees[i], TokenTree::Ident(kw) if kw == "pub") {
            k = i.checked_sub(1);
        }
    }
    while let Some(i) = k {
        let TokenTree::Group(attr) = &trees[i] else {
            return false;
        };
        let pound = i >= 1 && matches!(&trees[i - 1], TokenTree::Punct(p) if p.as_char() == '#');
        if attr.delimiter() != Delimiter::Bracket || !pound {
            return false;
        }
        if is_cfg_test(&attr.stream()) {
            return true;
        }
        k = i.checked_sub(2);
    }
    false
}

/// The names that `tokens`, a module `depth` levels below the split root, reaches in that
/// root through `super` or `crate`: the name after a chain of `depth` `super::` (`super::f`)
/// or after `crate::` and the module path of the root (`crate::sheet::f`, with
/// `crate_path` `["sheet"]`), every name of such a `use ..::{..}` group, and every identifier
/// of a block that imports the root with a glob (`use super::*;`). The body of an inline
/// `mod x { .. }` is one level deeper; with `test`, or in the body of a `#[cfg(test)]` inline
/// module, the names are test uses. `crate_path` is `None` when the root's path is unknown.
pub fn super_names(
    tokens: TokenStream,
    depth: usize,
    test: bool,
    crate_path: Option<&[String]>,
    uses: &mut SuperUses,
) {
    let trees: Vec<TokenTree> = tokens.clone().into_iter().collect();
    let ident_at = |at: usize, word: &str| {
        matches!(trees.get(at), Some(TokenTree::Ident(i)) if i == word)
    };
    let mut found = HashSet::new();
    let mut glob = false;
    let mut at = 0;
    while at < trees.len() {
        if let TokenTree::Group(group) = &trees[at] {
            let module = group.delimiter() == Delimiter::Brace
                && at >= 2
                && matches!(&trees[at - 2], TokenTree::Ident(kw) if kw == "mod");
            let test = test || (module && test_module(&trees, at));
            super_names(group.stream(), depth + usize::from(module), test, crate_path, uses);
            at += 1;
            continue;
        }
        // The token after the path of the root, when a path to the root starts at `at`.
        let mut supers = 0;
        while ident_at(at + 3 * supers, "super") && is_path_sep(&trees, at + 3 * supers + 1) {
            supers += 1;
        }
        let after_root = if supers > 0 {
            (supers == depth).then_some(at + 3 * supers)
        } else if depth > 0 && ident_at(at, "crate") && is_path_sep(&trees, at + 1) {
            crate_path.and_then(|path| {
                let mut next = at + 3;
                for segment in path {
                    if !(ident_at(next, segment) && is_path_sep(&trees, next + 1)) {
                        return None;
                    }
                    next += 3;
                }
                Some(next)
            })
        } else {
            None
        };
        let Some(next) = after_root else {
            at = if supers > 0 { at + 3 * supers } else { at + 1 };
            continue;
        };
        match trees.get(next) {
            Some(TokenTree::Ident(name)) => {
                found.insert(name.to_string().trim_start_matches("r#").to_string());
            }
            Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace => {
                idents(group.stream(), &mut found);
            }
            Some(TokenTree::Punct(star)) if star.as_char() == '*' => glob = true,
            _ => {}
        }
        at = next;
    }
    if glob {
        idents(tokens, &mut found);
    }
    let out = if test { &mut uses.test } else { &mut uses.always };
    out.extend(found);
}

/// Every identifier token of `tokens`, at any depth.
pub fn idents(tokens: TokenStream, out: &mut HashSet<String>) {
    for tree in tokens {
        match tree {
            TokenTree::Ident(ident) => {
                out.insert(ident.to_string().trim_start_matches("r#").to_string());
            }
            TokenTree::Group(group) => idents(group.stream(), out),
            _ => {}
        }
    }
}

/// The identifiers of `tokens` that a module of the same name would clash with: a path root
/// (`name::`), any name in a `use` item, and the name an item keyword declares in the type
/// namespace (`mod`, `struct`, `enum`, `union`, `trait`, `type`, `crate`).
pub fn module_clashes(tokens: TokenStream, out: &mut HashSet<String>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut in_use = false;
    for (at, tree) in trees.iter().enumerate() {
        match tree {
            TokenTree::Group(group) if in_use => idents(group.stream(), out),
            TokenTree::Group(group) => module_clashes(group.stream(), out),
            TokenTree::Punct(p) if p.as_char() == ';' => in_use = false,
            TokenTree::Ident(ident) => {
                let name = ident.to_string().trim_start_matches("r#").to_string();
                if name == "use" {
                    in_use = true;
                    continue;
                }
                let path_root = matches!(
                    (trees.get(at + 1), trees.get(at + 2)),
                    (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b)))
                        if a.as_char() == ':' && b.as_char() == ':'
                );
                let declared = at > 0
                    && matches!(&trees[at - 1], TokenTree::Ident(kw) if matches!(
                        kw.to_string().as_str(),
                        "mod" | "struct" | "enum" | "union" | "trait" | "type" | "crate"
                    ));
                if in_use || path_root || declared {
                    out.insert(name);
                }
            }
            _ => {}
        }
    }
}

/// The names `tokens` declares in the value namespace: after `fn`, `const` and `static`.
pub fn value_declarations(tokens: TokenStream, out: &mut HashSet<String>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    for (at, tree) in trees.iter().enumerate() {
        match tree {
            TokenTree::Group(group) => value_declarations(group.stream(), out),
            TokenTree::Ident(ident) if at > 0 => {
                if matches!(&trees[at - 1], TokenTree::Ident(kw)
                    if matches!(kw.to_string().as_str(), "fn" | "const" | "static"))
                {
                    out.insert(ident.to_string().trim_start_matches("r#").to_string());
                }
            }
            _ => {}
        }
    }
}

/// The names of the `macro_rules!` macros of `tokens`, at its top level.
pub fn macro_rules_names(tokens: TokenStream) -> Vec<String> {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    trees
        .windows(3)
        .filter_map(|window| match window {
            [TokenTree::Ident(kw), TokenTree::Punct(bang), TokenTree::Ident(name)]
                if kw == "macro_rules" && bang.as_char() == '!' =>
            {
                Some(name.to_string())
            }
            _ => None,
        })
        .collect()
}

/// The words of an item name that can name a part: no keyword, no filler, three letters or
/// more (`Shape for Engine` gives `shape`, `engine`).
fn words(name: &str) -> Vec<String> {
    let mut words = split_words(name);
    words.retain(|word| valid_name(word) && !FILLER.contains(&word.as_str()));
    words
}

/// The lowercase words of an item name: split on `_`, spaces, `::` and case changes
/// (`Shape for Engine` gives `shape`, `for`, `engine`), without empty words.
fn split_words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() {
            words.push(std::mem::take(&mut current));
            previous_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && previous_lower {
            words.push(std::mem::take(&mut current));
        }
        previous_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        current.push(c.to_ascii_lowercase());
    }
    words.push(current);
    words.retain(|word| !word.is_empty());
    words
}

/// A part name from the whole name of an item: the words of a fn or method
/// (`parse_sheet`), or of the trait of a trait impl (`StructuralOps for Sheet` gives
/// `structural_ops`), joined by `_`.
fn item_module_name(item: &SplittableItem) -> Option<String> {
    let name = if item.trait_impl {
        let trait_path = item.name.split(" for ").next()?;
        trait_path.rsplit("::").next()?.trim()
    } else {
        item.name.as_str()
    };
    let joined = split_words(name).join("_");
    let valid = joined.starts_with(|c: char| c.is_ascii_lowercase())
        && !KEYWORDS.contains(&joined.as_str())
        && !FILLER.contains(&joined.as_str());
    valid.then_some(joined)
}

/// The whole-name part names of a cluster's items, largest item first.
fn item_names(cluster: &Cluster) -> Vec<String> {
    let mut items: Vec<&SplittableItem> = cluster.items.iter().collect();
    items.sort_by_key(|item| Reverse(item.line_count));
    let mut names = Vec::new();
    for name in items.into_iter().filter_map(item_module_name) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn valid_name(word: &str) -> bool {
    let mut chars = word.chars();
    word.len() >= 3
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && !KEYWORDS.contains(&word)
}

/// The words of a cluster's item names, best first: the word in the most item names, then
/// the one with the most lines, then the one nearest the start of a name (the prefix), then
/// in alphabetical order.
fn ranked_words(cluster: &Cluster) -> Vec<String> {
    let mut score: BTreeMap<String, (usize, usize, Reverse<usize>)> = BTreeMap::new();
    for item in &cluster.items {
        let mut seen = HashSet::new();
        for (position, word) in words(&item.name).into_iter().enumerate() {
            if seen.insert(word.clone()) {
                let entry = score.entry(word).or_insert((0, 0, Reverse(usize::MAX)));
                entry.0 += 1;
                entry.1 += item.line_count;
                entry.2 = entry.2.max(Reverse(position));
            }
        }
    }
    let mut words: Vec<(String, (usize, usize, Reverse<usize>))> = score.into_iter().collect();
    words.sort_by(|(a, sa), (b, sb)| sb.cmp(sa).then_with(|| a.cmp(b)));
    words.into_iter().map(|(word, _)| word).collect()
}

/// A module name for each cluster, from the words of its item names. A name is never a
/// keyword, a filler word, the name of `dir`, a name of the source file a module would clash
/// with (see [`module_clashes`]), a file or folder already in `dir`, or the name of another
/// part. When the words of a cluster are all taken, it takes the whole name of its largest
/// item (`parse_sheet`, `structural_ops`); when those are taken too, its best word gets a
/// number (`wrap_2`); a cluster with no word gets `part_<n>`.
pub fn part_names(clusters: &[Cluster], dir: &Path, source_clashes: &HashSet<String>) -> Vec<String> {
    let mut taken: HashSet<String> = source_clashes.clone();
    if let Some(own) = dir.file_name().and_then(|name| name.to_str()) {
        taken.insert(own.to_string());
    }
    let free = |name: &str, taken: &HashSet<String>| {
        !taken.contains(name)
            && !dir.join(format!("{name}.rs")).exists()
            && !dir.join(name).exists()
    };
    let mut names = Vec::new();
    for (i, cluster) in clusters.iter().enumerate() {
        let words = ranked_words(cluster);
        let chosen = words
            .iter()
            .find(|word| free(word, &taken))
            .cloned()
            .or_else(|| {
                item_names(cluster)
                    .into_iter()
                    .find(|name| free(name, &taken))
            })
            .or_else(|| {
                let base = words
                    .iter()
                    .find(|word| !source_clashes.contains(*word))
                    .or(words.first());
                base.and_then(|word| {
                    (2..10)
                        .map(|n| format!("{word}_{n}"))
                        .find(|name| free(name, &taken))
                })
            })
            .unwrap_or_else(|| {
                (i..)
                    .map(|n| format!("part_{n}"))
                    .find(|name| free(name, &taken))
                    .expect("a free part_<n> name exists")
            });
        taken.insert(chosen.clone());
        names.push(chosen);
    }
    names
}
