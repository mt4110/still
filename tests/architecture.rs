use std::{collections::BTreeMap, path::Path};
use syn::visit::{self, Visit};
use syn::{ItemMod, ItemUse, UseTree};

const RULES: &[(&str, &[&str])] = &[
    ("stale/criteria.rs", &["std::time", "std::io::Result"]),
    (
        "stale/application.rs",
        &[
            "super::criteria",
            "std::cmp",
            "std::collections",
            "std::path",
            "std::sync",
            "std::time",
        ],
    ),
    (
        "stale/filesystem.rs",
        &[
            "super::criteria",
            "crate::review::artifacts",
            "crate::review::inventory",
            "anyhow",
            "ignore",
            "std",
        ],
    ),
    (
        "stale/mod.rs",
        &[
            "super::bytes",
            "super::inventory",
            "crate::cli",
            "criteria",
            "application",
            "filesystem",
            "anyhow",
            "serde",
            "chrono",
            "directories",
            "std",
        ],
    ),
    (
        "file_trash/mod.rs",
        &[
            "super::artifacts",
            "super::inventory",
            "super::keep",
            "macos",
            "anyhow",
            "std::collections",
            "std::path",
            "std::io::ErrorKind",
        ],
    ),
    (
        "file_trash/macos.rs",
        &[
            "anyhow",
            "objc2",
            "objc2_foundation",
            "rustix",
            "std",
            "uuid",
        ],
    ),
];

#[derive(Default)]
struct References {
    imports: Vec<String>,
    paths: Vec<String>,
    aliases: BTreeMap<String, String>,
}

impl References {
    fn import(&mut self, parent: &str, node: &UseTree) {
        let path = |name| {
            if parent.is_empty() {
                format!("{name}")
            } else {
                format!("{parent}::{name}")
            }
        };
        match node {
            UseTree::Path(branch) => self.import(&path(&branch.ident), &branch.tree),
            UseTree::Name(name) if name.ident == "self" => {
                let name = parent.rsplit("::").next().unwrap();
                self.binding(name.into(), parent.to_owned());
            }
            UseTree::Name(name) => self.binding(name.ident.to_string(), path(&name.ident)),
            UseTree::Rename(rename) => self.binding(rename.rename.to_string(), path(&rename.ident)),
            UseTree::Glob(_) => self.imports.push(format!("{parent}::*")),
            UseTree::Group(group) => group
                .items
                .iter()
                .for_each(|item| self.import(parent, item)),
        }
    }

    fn binding(&mut self, local: String, imported: String) {
        self.imports.push(imported.clone());
        self.aliases.insert(local, imported);
    }
}

impl<'ast> Visit<'ast> for References {
    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        if !item.attrs.iter().any(|attr| {
            attr.path().is_ident("cfg")
                && attr
                    .parse_args::<syn::Ident>()
                    .is_ok_and(|value| value == "test")
        }) {
            visit::visit_item_mod(self, item);
        }
    }

    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        self.import("", &item.tree);
    }

    fn visit_visibility(&mut self, _: &'ast syn::Visibility) {}

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if path.segments.len() > 1 {
            let segments: Vec<_> = path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect();
            // Multi-segment paths rooted at a local type conventionally start uppercase.
            if segments[0].starts_with(|ch: char| ch.is_ascii_lowercase()) && segments[0] != "u64" {
                self.paths.push(segments.join("::"));
            }
        }
        visit::visit_path(self, path);
    }
}

fn violations(source: &str, allowed: &[&str]) -> Vec<String> {
    let mut refs = References::default();
    refs.visit_file(&syn::parse_file(source).expect("Rust source parses"));
    refs.imports.extend(refs.paths.into_iter().map(|path| {
        let (first, tail) = path.split_once("::").unwrap();
        refs.aliases
            .get(first)
            .map_or(path.clone(), |target| format!("{target}::{tail}"))
    }));
    refs.imports.retain(|path| {
        path.ends_with("::*")
            || !allowed.iter().any(|prefix| {
                path == prefix
                    || path
                        .strip_prefix(prefix)
                        .is_some_and(|tail| tail.starts_with("::"))
            })
    });
    refs.imports.sort_unstable();
    refs.imports.dedup();
    refs.imports
}

#[test]
fn feature_layers_only_use_declared_dependencies() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/review");
    let mut failures = Vec::new();
    for (file, allowed) in RULES {
        let source = std::fs::read_to_string(root.join(file)).expect("feature source exists");
        let violations = violations(&source, allowed);
        if !violations.is_empty() {
            failures.push(format!("{file}: {}", violations.join(", ")));
        }
    }
    for feature in ["stale", "file_trash"] {
        for entry in std::fs::read_dir(root.join(feature))
            .unwrap()
            .map(Result::unwrap)
        {
            let path = entry.path();
            if path.is_dir() || path.extension().is_some_and(|ext| ext == "rs") {
                let relative = path.strip_prefix(&root).unwrap();
                if !RULES.iter().any(|(file, _)| relative == Path::new(file)) {
                    failures.push(format!("{} has no declared layer", relative.display()));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "Architecture violations:\n{}",
        failures.join("\n")
    );
}

#[test]
fn policy_rejects_grouped_imports_reexports_and_full_paths() {
    let bad = r#"
        use crate::review::{desktop::App as Ui, file_trash::Selected};
        pub use super::filesystem::scan_root;
        fn read() { std::fs::read("fixture"); }
    "#;
    assert_eq!(
        violations(bad, &["std::time"]),
        [
            "crate::review::desktop::App",
            "crate::review::file_trash::Selected",
            "std::fs::read",
            "super::filesystem::scan_root"
        ]
    );
}
