//! sigmaos-alpm — pacman-core primitives CLI.
//!
//! Usage:
//!   sigmaos-alpm vercmp <a> <b>                Compare two versions (-1|0|1)
//!   sigmaos-alpm dep <spec>                   Parse a dep spec (name[op ver])
//!   sigmaos-alpm check <spec> <version>       Is version satisfied by spec?
//!   sigmaos-alpm desc <file>                  Parse repo `desc` metadata
//!   sigmaos-alpm pkginfo <file>               Parse installed `.PKGINFO`
//!   sigmaos-alpm sync add <repo> <desc-file>  Add desc file to sync db
//!   sigmaos-alpm sync list [repo]             List sync db packages
//!   sigmaos-alpm sync search <name>           Find providers/candidates
//!   sigmaos-alpm db save|load <file>          Persist sync db as JSON
//!   sigmaos-alpm plan <db-file> <pkg>...      Dependency-ordered install plan
//!
//! The sync db lives at $SIGMAOS_ALPM_DB or XDG state sigmaos-alpm/syncdb.json;
//! `plan` reads the db via `db load` file or the default store.

use sigmaos_alpm::{vercmp, DepSpec, PackageMeta, SyncDb, TransactionOp};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

fn db_path() -> PathBuf {
    if let Ok(p) = std::env::var("SIGMAOS_ALPM_DB") {
        return PathBuf::from(p);
    }
    let base = std::env::var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|_| std::env::var("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|_| PathBuf::from("/tmp"));
    base.join("sigmaos-alpm").join("syncdb.json")
}

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-alpm: {msg}");
    ExitCode::FAILURE
}

fn usage() -> ! {
    eprintln!("usage: sigmaos-alpm vercmp|dep|check|desc|pkginfo|sync|db|plan ...");
    std::process::exit(2);
}

fn load_db() -> SyncDb {
    let p = db_path();
    SyncDb::load_from(&p).unwrap_or_default()
}

fn save_db(db: &SyncDb) -> Result<(), String> {
    let p = db_path();
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    db.save_to(&p)
        .map_err(|e| format!("save {}: {e}", p.display()))
}

fn print_meta(m: &PackageMeta, repo: Option<&str>) {
    let repo_s = repo.map(|r| format!("[{r}] ")).unwrap_or_default();
    println!("{}{}-{}", repo_s, m.pkgname, m.pkgver);
    if let Some(d) = &m.pkgdesc {
        println!("    {d}");
    }
    if !m.depend.is_empty() {
        println!("    depends: {}", m.depend.join(", "));
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else { usage() };
    let rest = &args[1..];

    match cmd.as_str() {
        "vercmp" => {
            let (Some(a), Some(b)) = (rest.first(), rest.get(1)) else {
                usage()
            };
            let c = vercmp(a, b);
            println!(
                "{}",
                if c < 0 {
                    -1
                } else if c > 0 {
                    1
                } else {
                    0
                }
            );
            ExitCode::SUCCESS
        }
        "dep" => {
            let Some(spec) = rest.first() else { usage() };
            match DepSpec::parse(spec) {
                Ok(d) => {
                    println!("name: {}", d.name);
                    println!("op: {:?}", d.op);
                    println!("version: {:?}", d.version);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "check" => {
            let (Some(spec), Some(ver)) = (rest.first(), rest.get(1)) else {
                usage()
            };
            match DepSpec::parse(spec) {
                Ok(d) => {
                    println!("{}", if d.satisfied_by(ver) { "yes" } else { "no" });
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "desc" | "pkginfo" => {
            let Some(file) = rest.first() else { usage() };
            let text = match std::fs::read_to_string(file) {
                Ok(t) => t,
                Err(e) => return fail(format!("{file}: {e}")),
            };
            let parsed = if cmd == "desc" {
                PackageMeta::parse_desc(&text)
            } else {
                PackageMeta::parse_pkginfo(&text)
            };
            match parsed {
                Ok(m) => {
                    print_meta(&m, None);
                    println!("    arch: {:?}", m.arch);
                    println!("    license: {}", m.license.join(", "));
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "sync" => match rest.first().map(String::as_str) {
            Some("add") => {
                let (Some(repo), Some(file)) = (rest.get(1), rest.get(2)) else {
                    usage()
                };
                let text = match std::fs::read_to_string(file) {
                    Ok(t) => t,
                    Err(e) => return fail(format!("{file}: {e}")),
                };
                // desc files may hold multiple %PKGNAME% stanzas; parse
                // the whole file as one meta for the common single-package
                // case, else split on stanza boundaries.
                let metas = split_desc_stanzas(&text);
                let mut db = load_db();
                let mut n = 0;
                for stanza in metas {
                    match PackageMeta::parse_desc(&stanza) {
                        Ok(m) => {
                            db.add(repo, m);
                            n += 1;
                        }
                        Err(e) => eprintln!("sigmaos-alpm: skipping stanza: {e}"),
                    }
                }
                match save_db(&db) {
                    Ok(()) => {
                        println!("added {n} package(s) to repo '{repo}'");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                }
            }
            Some("list") => {
                let db = load_db();
                let mut count = 0;
                for (repo, pkgs) in &db.repos {
                    if let Some(filter) = rest.get(1) {
                        if filter != repo {
                            continue;
                        }
                    }
                    let mut names: Vec<&String> = pkgs.keys().collect();
                    names.sort();
                    for name in names {
                        for m in &pkgs[name] {
                            print_meta(m, Some(repo));
                            count += 1;
                        }
                    }
                }
                eprintln!("({count} packages)");
                ExitCode::SUCCESS
            }
            Some("search") => {
                let Some(q) = rest.get(1) else { usage() };
                let db = load_db();
                let q = q.to_lowercase();
                let mut found = 0;
                for (repo, pkgs) in &db.repos {
                    for (name, metas) in pkgs {
                        if !name.to_lowercase().contains(&q) {
                            continue;
                        }
                        for m in metas {
                            print_meta(m, Some(repo));
                            found += 1;
                        }
                    }
                }
                eprintln!("({found} matches)");
                ExitCode::SUCCESS
            }
            _ => usage(),
        },
        "db" => match rest.first().map(String::as_str) {
            Some("save") => match save_db(&load_db()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            },
            Some("load") => {
                let Some(file) = rest.get(1) else { usage() };
                match SyncDb::load_from(std::path::Path::new(file)) {
                    Ok(db) => {
                        let n: usize = db.repos.values().map(|r| r.len()).sum();
                        println!("loaded {n} packages from {file}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                }
            }
            _ => usage(),
        },
        "plan" => {
            // plan <target...> — uses the default sync db; installed set
            // is empty unless --installed <file> of pkginfo paths given.
            let targets: Vec<String> = rest.to_vec();
            if targets.is_empty() {
                usage();
            }
            let db = load_db();
            let installed: BTreeMap<String, PackageMeta> = BTreeMap::new();
            match sigmaos_alpm::plan_install(&db, &installed, &targets) {
                Ok(txn) => {
                    for op in &txn.ops {
                        match op {
                            TransactionOp::Install { repo, meta } => {
                                println!("install {}-{} ({repo})", meta.pkgname, meta.pkgver)
                            }
                            TransactionOp::Remove { meta } => {
                                println!("remove {}-{}", meta.pkgname, meta.pkgver)
                            }
                        }
                    }
                    eprintln!("{} operation(s)", txn.ops.len());
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        _ => usage(),
    }
}

/// Split a multi-package `desc` file into per-package stanzas.
/// Stanza boundary: a `%PKGNAME%` header line following a completed
/// stanza (i.e. when we've already seen PKGNAME and hit another one).
fn split_desc_stanzas(text: &str) -> Vec<String> {
    let mut stanzas = Vec::new();
    let mut cur = String::new();
    let mut seen_pkgname = false;
    for line in text.lines() {
        if line == "%PKGNAME%" && seen_pkgname {
            stanzas.push(std::mem::take(&mut cur));
            seen_pkgname = false;
        }
        if line == "%PKGNAME%" {
            seen_pkgname = true;
        }
        cur.push_str(line);
        cur.push('\n');
    }
    if !cur.trim().is_empty() {
        stanzas.push(cur);
    }
    stanzas
}
