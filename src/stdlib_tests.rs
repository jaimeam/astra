//! The stdlib is listed in three places: the `stdlib/*.astra` files, the
//! embedded table in `stdlib.rs`, and the type checker's module list. A
//! module missing from either list is unusable from an installed binary
//! (`std.datetime` and `std.path` once were), so keep them identical, and
//! make sure every module the docs mention exists.

use super::*;
use crate::typechecker::KNOWN_STDLIB_MODULES;
use std::collections::BTreeSet;
use std::path::Path;

fn stdlib_files() -> BTreeSet<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("stdlib");
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| {
            let path = e.unwrap().path();
            (path.extension()? == "astra").then(|| path.file_stem()?.to_str().map(String::from))?
        })
        .collect()
}

#[test]
fn every_stdlib_file_is_embedded_and_known_to_the_checker() {
    let files = stdlib_files();
    let known: BTreeSet<String> = KNOWN_STDLIB_MODULES.iter().map(|m| m.to_string()).collect();
    assert_eq!(
        known, files,
        "KNOWN_STDLIB_MODULES must match stdlib/*.astra"
    );
    for name in &files {
        let disk = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("stdlib/{name}.astra")),
        )
        .unwrap();
        assert_eq!(
            embedded_source(name),
            Some(disk.as_str()),
            "std.{name} is not embedded"
        );
    }
    assert_eq!(embedded_source("nonexistent"), None);
}

#[test]
fn every_embedded_module_parses() {
    for name in KNOWN_STDLIB_MODULES {
        let src = embedded_source(name).unwrap();
        let file =
            crate::parser::SourceFile::new(format!("stdlib/{name}.astra").into(), src.into());
        let mut parser = crate::parser::Parser::new(crate::parser::Lexer::new(&file), file.clone());
        assert!(parser.parse_module().is_ok(), "std.{name} does not parse");
    }
}

#[test]
fn every_documented_std_module_exists() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut docs = vec![root.join("README.md")];
    for entry in std::fs::read_dir(root.join("docs")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "md") {
            docs.push(path);
        }
    }
    for doc in docs {
        let text = std::fs::read_to_string(&doc).unwrap();
        for (i, _) in text.match_indices("std.") {
            let name: String = text[i + 4..]
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '_')
                .collect();
            // `std.` alone is prose; `std.nonexistent` is the E0011 example.
            if name.is_empty() || name == "nonexistent" {
                continue;
            }
            assert!(
                embedded_source(&name).is_some(),
                "{} mentions std.{name}, which the binary does not ship",
                doc.display()
            );
        }
    }
}
