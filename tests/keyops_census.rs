//! Recensement des lectures directes de secrets (P0.5, `docs/design/KEYOPS.md`) : le code applicatif ne devrait plus lire
//! les fichiers de clés (`.secret.*`, `secret.NODE`, parts `.ssss`, `.dunikey`) mais demander une opération à l'interface
//! cryptographique (`astro_core::keyops`, `astroportd::keyops`). Ce test est un **cliquet** : il compte ces lectures, fichier
//! par fichier (code de production seulement, avant `#[cfg(test)]`), et échoue si une lecture apparaît ou augmente hors de
//! la table ci-dessous. Une lecture retirée doit l'être aussi de la table (le test le demande), pour qu'elle ne revienne pas.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Motifs d'une lecture directe de secret.
const PATTERNS: [&str; 8] = ["secret.NODE", ".secret.dunikey", "secret.nostr", "secret.june", "Dunikey::parse", "read_secret", ".ssss", "secret.dunikey"];

/// Lectures permises aujourd'hui, par fichier (relevé du 2026-12-15). Objectif de P1 : les faire passer par l'interface.
const ALLOWED: &[(&str, usize)] = &[
    ("crates/astro-crypto/src/keys.rs", 1),
    ("crates/astro-lifecycle/src/discovery.rs", 4),
    ("crates/astro-lifecycle/src/migration.rs", 1),
    ("crates/astro-lifecycle/src/multipass.rs", 2),
    ("crates/astro-lifecycle/src/share.rs", 1),
    ("crates/astro-lifecycle/src/ylevel.rs", 12),
    ("src/account.rs", 6),
    ("src/billet.rs", 2),
    ("src/coop_wallets.rs", 2),
    ("src/funds.rs", 2),
    ("src/hosting_fee.rs", 1),
    ("src/init.rs", 2),
    ("src/island.rs", 1),
    ("src/plane.rs", 1),
    ("src/privacy_watch.rs", 1),
    ("src/secrets_audit.rs", 4),
    ("src/serve/p2p.rs", 1),
    ("src/ui_backend/account.rs", 2),
    ("src/ventilation_api.rs", 2),
    ("src/zen_react.rs", 1),
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if !matches!(p.file_name().and_then(|n| n.to_str()), Some("tests" | "target" | "benches")) {
                rust_files(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Lignes de code de production qui lisent un secret directement (commentaires exclus).
fn reads(text: &str) -> usize {
    text.lines()
        .take_while(|l| !l.trim_start().starts_with("#[cfg(test)]"))
        .filter(|l| {
            let t = l.trim_start();
            !t.starts_with("//") && PATTERNS.iter().any(|p| t.contains(p))
        })
        .count()
}

#[test]
fn direct_secret_reads_only_shrink() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    let crates = std::fs::read_dir(root.join("crates")).map(|d| d.flatten().map(|e| e.path().join("src")).collect::<Vec<_>>()).unwrap_or_default();
    for c in crates {
        rust_files(&c, &mut files);
    }
    let mut found = BTreeMap::new();
    for f in files {
        let n = reads(&std::fs::read_to_string(&f).unwrap_or_default());
        if n > 0 {
            found.insert(f.strip_prefix(root).unwrap_or(&f).to_string_lossy().replace('\\', "/"), n);
        }
    }
    let allowed: BTreeMap<String, usize> = ALLOWED.iter().map(|(f, n)| ((*f).to_owned(), *n)).collect();
    let table = found.iter().map(|(f, n)| format!("    (\"{f}\", {n}),")).collect::<Vec<_>>().join("\n");
    let mut problems = Vec::new();
    for (f, n) in &found {
        match allowed.get(f) {
            None => problems.push(format!("{f} : {n} lecture(s) directe(s) de secret, fichier hors de la table : passez par astroportd::keyops")),
            Some(a) if n > a => problems.push(format!("{f} : {n} lecture(s) directe(s) de secret au lieu de {a} : passez par astroportd::keyops")),
            Some(a) if n < a => problems.push(format!("{f} : {n} lecture(s) au lieu de {a} — bravo, baissez la table")),
            _ => {}
        }
    }
    for f in allowed.keys().filter(|f| !found.contains_key(*f)) {
        problems.push(format!("{f} : plus aucune lecture — retirez-le de la table"));
    }
    let total: usize = found.values().sum();
    assert!(problems.is_empty(), "{}\n\nTable actuelle ({total} lectures) :\n{table}", problems.join("\n"));
}

#[test]
fn the_census_sees_reads_and_skips_comments_and_tests() {
    let src = "let k = read(\"secret.NODE\");\n// secret.NODE dans un commentaire\nlet d = Dunikey::parse(&t);\n#[cfg(test)]\nmod tests { const X: &str = \"secret.june\"; }";
    assert_eq!(reads(src), 2);
}
