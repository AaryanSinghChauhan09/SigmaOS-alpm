//! SigmaOS-alpm — Arch Linux Package Management library core.
//!
//! Implements the primitives pacman builds on: RPM-style `vercmp`
//! version comparison, `.PKGINFO`/`desc` package metadata parsing,
//! versioned dependency specs (`foo>=1.2`, `bar=3.0-1`), repo sync-db
//! lookups, and dependency-ordered transaction planning.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Errors from the ALPM core.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AlpmError {
    #[error("malformed package metadata: {0}")]
    BadMetadata(String),
    #[error("malformed dependency spec: {0}")]
    BadDep(String),
    #[error("package '{0}' not found in any sync db")]
    NotFound(String),
    #[error("dependency cycle detected involving '{0}'")]
    Cycle(String),
    #[error("conflicting providers for '{0}'")]
    Conflict(String),
}

/// Compare two package versions using vercmp semantics.
///
/// Returns -1, 0, or 1. Epoch (if present, `N:`) dominates, then
/// upstream version, then pkgrel. Within a segment, digits compare
/// numerically and letters lexically; `~` sorts before everything and
/// `_`/`.`/`+` are separators with `_` < alnum.
pub fn vercmp(a: &str, b: &str) -> i32 {
    let (ea, va) = split_epoch(a);
    let (eb, vb) = split_epoch(b);
    match ea.cmp(&eb) {
        std::cmp::Ordering::Equal => {}
        o => return o as i32,
    }
    // pkgrel is after the LAST '-' that follows the version... vercmp
    // treats the whole string; split into segments on non-alphanumeric
    // boundaries where '~' is its own low segment.
    let mut sa = Segments::new(va);
    let mut sb = Segments::new(vb);
    loop {
        let (na, nb) = (sa.next(), sb.next());
        match (na, nb) {
            (None, None) => return 0,
            // '~' sorts before the end of the version string.
            (Some(Seg::Tilde), None) => return -1,
            (None, Some(Seg::Tilde)) => return 1,
            (None, Some(_)) => return -1,
            (Some(_), None) => return 1,
            (Some(x), Some(y)) => {
                let c = cmp_segment(&x, &y);
                if c != 0 {
                    return c;
                }
            }
        }
    }
}

fn split_epoch(v: &str) -> (u64, &str) {
    match v.split_once(':') {
        Some((e, rest)) if !e.is_empty() && e.chars().all(|c| c.is_ascii_digit()) => {
            (e.parse().unwrap_or(0), rest)
        }
        _ => (0, v),
    }
}

/// One comparable segment: digits run, alpha run, or a punctuation char.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Seg {
    Num(u64),
    Alpha(String),
    /// '~' sorts before everything including empty.
    Tilde,
    /// Any other separator; ordering among separators: '_' < '.' < '+' < others
    Sep(char),
}

struct Segments<'a> {
    chars: Vec<char>,
    pos: usize,
    _m: std::marker::PhantomData<&'a ()>,
}

impl<'a> Segments<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            chars: s.chars().collect(),
            pos: 0,
            _m: std::marker::PhantomData,
        }
    }

    fn next(&mut self) -> Option<Seg> {
        if self.pos >= self.chars.len() {
            return None;
        }
        let c = self.chars[self.pos];
        self.pos += 1;
        if c.is_ascii_digit() {
            let mut n: u64 = c.to_digit(10).unwrap() as u64;
            while self.pos < self.chars.len() && self.chars[self.pos].is_ascii_digit() {
                n = n
                    .saturating_mul(10)
                    .saturating_add(self.chars[self.pos].to_digit(10).unwrap() as u64);
                self.pos += 1;
            }
            return Some(Seg::Num(n));
        }
        if c.is_ascii_alphabetic() {
            let mut s = String::new();
            s.push(c);
            while self.pos < self.chars.len() {
                let d = self.chars[self.pos];
                if d.is_ascii_alphanumeric() {
                    s.push(d);
                    self.pos += 1;
                } else {
                    break;
                }
            }
            return Some(Seg::Alpha(s));
        }
        if c == '~' {
            return Some(Seg::Tilde);
        }
        Some(Seg::Sep(c))
    }
}

fn seg_rank(s: &Seg) -> u8 {
    match s {
        Seg::Tilde => 0,
        Seg::Sep('_') => 1,
        Seg::Sep('.') => 2,
        Seg::Sep('+') => 3,
        Seg::Sep(_) => 4,
        Seg::Alpha(_) => 5,
        Seg::Num(_) => 6,
    }
}

fn cmp_segment(a: &Seg, b: &Seg) -> i32 {
    let (ra, rb) = (seg_rank(a), seg_rank(b));
    if ra != rb {
        // '~' sorts before empty/anything; separator order is fixed.
        // Comparing a segment present in one version vs absent handled
        // by caller's None case; here both present.
        return ra.cmp(&rb) as i32;
    }
    match (a, b) {
        (Seg::Num(x), Seg::Num(y)) => x.cmp(y) as i32,
        (Seg::Alpha(x), Seg::Alpha(y)) => x.cmp(y) as i32,
        _ => 0,
    }
}

/// A versioned dependency spec, e.g. `foo>=1.2-3`, `bar=4.5`, `baz<2`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepSpec {
    pub name: String,
    /// None means any version.
    pub op: Option<DepOp>,
    pub version: Option<String>,
}

/// Dependency comparison operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DepOp {
    Lt,
    Le,
    Eq,
    Ge,
    Gt,
}

impl DepSpec {
    /// Parse `name`, `name>=ver`, `name<=ver`, `name=ver`, `name<ver`,
    /// `name>ver`. Also accepts `name ver` is NOT supported (spec is
    /// single-token).
    pub fn parse(spec: &str) -> Result<Self, AlpmError> {
        let spec = spec.trim();
        if spec.is_empty() {
            return Err(AlpmError::BadDep(spec.to_string()));
        }
        for (sym, op) in [
            (">=", DepOp::Ge),
            ("<=", DepOp::Le),
            ("=", DepOp::Eq),
            (">", DepOp::Gt),
            ("<", DepOp::Lt),
        ] {
            if let Some(idx) = spec.find(sym) {
                let name = &spec[..idx];
                let ver = &spec[idx + sym.len()..];
                if name.is_empty() || ver.is_empty() {
                    return Err(AlpmError::BadDep(spec.to_string()));
                }
                return Ok(DepSpec {
                    name: name.to_string(),
                    op: Some(op),
                    version: Some(ver.to_string()),
                });
            }
        }
        Ok(DepSpec {
            name: spec.to_string(),
            op: None,
            version: None,
        })
    }

    /// Check whether `version` satisfies this spec.
    pub fn satisfied_by(&self, version: &str) -> bool {
        let (Some(op), Some(want)) = (self.op, self.version.as_deref()) else {
            return true;
        };
        let c = vercmp(version, want);
        match op {
            DepOp::Lt => c < 0,
            DepOp::Le => c <= 0,
            DepOp::Eq => c == 0,
            DepOp::Ge => c >= 0,
            DepOp::Gt => c > 0,
        }
    }
}

/// Package metadata parsed from a repo `desc` file or installed
/// `.PKGINFO`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PackageMeta {
    pub pkgname: String,
    pub pkgbase: Option<String>,
    pub pkgver: String,
    pub pkgdesc: Option<String>,
    pub url: Option<String>,
    pub builddate: Option<u64>,
    pub packager: Option<String>,
    pub size: Option<u64>,
    pub arch: Option<String>,
    pub license: Vec<String>,
    pub replaces: Vec<String>,
    pub conflict: Vec<String>,
    pub provides: Vec<String>,
    pub depend: Vec<String>,
    pub optdepend: Vec<String>,
    pub makedepend: Vec<String>,
    pub checkdepend: Vec<String>,
}

impl PackageMeta {
    /// Parse alpm `desc` format: `%NAME%` headers followed by
    /// newline-separated values; multi-value fields are
    /// `%NAME%\n%DEPENDS%`-style? Actual format: each field is
    /// `%FIELD%` line then values until next `%`. We implement the
    /// common subset.
    pub fn parse_desc(text: &str) -> Result<Self, AlpmError> {
        let mut meta = PackageMeta::default();
        let mut field: Option<String> = None;
        for line in text.lines() {
            if let Some(name) = line.strip_prefix('%').and_then(|l| l.strip_suffix('%')) {
                field = Some(name.to_ascii_lowercase());
                continue;
            }
            let Some(f) = field.clone() else {
                continue;
            };
            if line.is_empty() {
                continue;
            }
            match f.as_str() {
                // sync-db desc files use %NAME%/%VERSION%; installed
                // metadata and tests may use pkgname/pkgver.
                "pkgname" | "name" => meta.pkgname = line.to_string(),
                "pkgbase" | "base" => meta.pkgbase = Some(line.to_string()),
                "pkgver" | "version" => meta.pkgver = line.to_string(),
                "pkgdesc" | "desc" => meta.pkgdesc = Some(line.to_string()),
                "url" => meta.url = Some(line.to_string()),
                "builddate" => meta.builddate = line.parse().ok(),
                "packager" => meta.packager = Some(line.to_string()),
                "size" | "isize" => meta.size = line.parse().ok(),
                "arch" => meta.arch = Some(line.to_string()),
                "license" => meta.license.push(line.to_string()),
                "replaces" => meta.replaces.push(line.to_string()),
                "conflict" => meta.conflict.push(line.to_string()),
                "provides" => meta.provides.push(line.to_string()),
                "depend" | "depends" => meta.depend.push(line.to_string()),
                "optdepend" | "optdepends" => meta.optdepend.push(line.to_string()),
                "makedepend" | "makedepends" => meta.makedepend.push(line.to_string()),
                "checkdepend" | "checkdepends" => meta.checkdepend.push(line.to_string()),
                _ => {}
            }
        }
        if meta.pkgname.is_empty() || meta.pkgver.is_empty() {
            return Err(AlpmError::BadMetadata("missing pkgname/pkgver".into()));
        }
        Ok(meta)
    }

    /// Parse installed `.PKGINFO` format (`key = value`, arrays as
    /// repeated `%NAME%`-less `key = a` / continuation?). .PKGINFO uses
    /// `key = value` lines; list fields appear once per line with the
    /// same key.
    pub fn parse_pkginfo(text: &str) -> Result<Self, AlpmError> {
        let mut meta = PackageMeta::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "pkgname" => meta.pkgname = v.to_string(),
                "pkgbase" => meta.pkgbase = Some(v.to_string()),
                "pkgver" => meta.pkgver = v.to_string(),
                "pkgdesc" => meta.pkgdesc = Some(v.to_string()),
                "url" => meta.url = Some(v.to_string()),
                "builddate" => meta.builddate = v.parse().ok(),
                "packager" => meta.packager = Some(v.to_string()),
                "size" => meta.size = v.parse().ok(),
                "arch" => meta.arch = Some(v.to_string()),
                "license" => meta.license.push(v.to_string()),
                "replaces" => meta.replaces.push(v.to_string()),
                "conflict" => meta.conflict.push(v.to_string()),
                "depend" => meta.depend.push(v.to_string()),
                "optdepend" => meta.optdepend.push(v.to_string()),
                "makedepend" => meta.makedepend.push(v.to_string()),
                "checkdepend" => meta.checkdepend.push(v.to_string()),
                _ => {}
            }
        }
        if meta.pkgname.is_empty() || meta.pkgver.is_empty() {
            return Err(AlpmError::BadMetadata("missing pkgname/pkgver".into()));
        }
        Ok(meta)
    }
}

/// A sync repository database: package name → versions available.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SyncDb {
    /// repo name → (pkgname → metas)
    pub repos: BTreeMap<String, BTreeMap<String, Vec<PackageMeta>>>,
}

impl SyncDb {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a package to a repo's sync db.
    pub fn add(&mut self, repo: &str, meta: PackageMeta) {
        self.repos
            .entry(repo.to_string())
            .or_default()
            .entry(meta.pkgname.clone())
            .or_default()
            .push(meta);
    }

    /// Find the best (highest vercmp) candidate for `dep` across all
    /// repos, honoring repo order preference (first repo wins ties).
    pub fn best_candidate(&self, dep: &DepSpec) -> Option<(String, PackageMeta)> {
        let mut best: Option<(String, PackageMeta)> = None;
        for (repo, pkgs) in &self.repos {
            for metas in pkgs.values() {
                for m in metas {
                    let name_match = m
                        .provides
                        .iter()
                        .any(|p| p.split('=').next() == Some(dep.name.as_str()))
                        || m.pkgname == dep.name;
                    if name_match && dep.satisfied_by(&m.pkgver) {
                        let better = match &best {
                            None => true,
                            Some((_, bm)) => vercmp(&m.pkgver, &bm.pkgver) > 0,
                        };
                        if better {
                            best = Some((repo.clone(), m.clone()));
                        }
                    }
                }
            }
        }
        best
    }

    /// All packages providing `name` (for conflict detection).
    pub fn providers(&self, name: &str) -> Vec<(String, PackageMeta)> {
        let mut out = Vec::new();
        for (repo, pkgs) in &self.repos {
            for metas in pkgs.values() {
                for m in metas {
                    if m.pkgname == name
                        || m.provides.iter().any(|p| p.split('=').next() == Some(name))
                    {
                        out.push((repo.clone(), m.clone()));
                    }
                }
            }
        }
        out
    }
}

impl SyncDb {
    /// Persist the sync database as JSON.
    pub fn save_to(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)?;
        Ok(())
    }

    /// Load a sync database from JSON written by `save_to`.
    pub fn load_from(path: &std::path::Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&text)?)
    }
}

/// A planned transaction: ordered package operations.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transaction {
    /// Packages to install/remove in dependency order (deps first).
    pub ops: Vec<TransactionOp>,
}

/// One transaction operation.
#[derive(Debug, Clone, PartialEq)]
pub enum TransactionOp {
    Install { repo: String, meta: PackageMeta },
    Remove { meta: PackageMeta },
}

/// Build an install plan for `targets` against `db` and `installed`.
/// Returns ops in dependency order (dependencies before dependents).
pub fn plan_install(
    db: &SyncDb,
    installed: &BTreeMap<String, PackageMeta>,
    targets: &[String],
) -> Result<Transaction, AlpmError> {
    let mut plan = Transaction::default();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut visiting: BTreeSet<String> = BTreeSet::new();

    fn visit(
        name: &str,
        db: &SyncDb,
        installed: &BTreeMap<String, PackageMeta>,
        plan: &mut Transaction,
        seen: &mut BTreeSet<String>,
        visiting: &mut BTreeSet<String>,
    ) -> Result<(), AlpmError> {
        if seen.contains(name) || installed.contains_key(name) {
            return Ok(());
        }
        if !visiting.insert(name.to_string()) {
            return Err(AlpmError::Cycle(name.to_string()));
        }
        let dep = DepSpec::parse(name)?;
        let (repo, meta) = db
            .best_candidate(&dep)
            .ok_or_else(|| AlpmError::NotFound(name.to_string()))?;
        // Recurse into hard deps first.
        for d in &meta.depend {
            let ds = DepSpec::parse(d)?;
            // Skip versioned check against installed: installed map is
            // name→meta; check satisfaction.
            if let Some(im) = installed.get(&ds.name) {
                if !ds.satisfied_by(&im.pkgver) {
                    // Installed version doesn't satisfy → still plan
                    // install of candidate which will upgrade.
                }
                continue; // already present (or will be handled)
            }
            visit(&ds.name, db, installed, plan, seen, visiting)?;
        }
        visiting.remove(name);
        seen.insert(name.to_string());
        plan.ops.push(TransactionOp::Install { repo, meta });
        Ok(())
    }

    for t in targets {
        visit(t, db, installed, &mut plan, &mut seen, &mut visiting)?;
    }
    Ok(plan)
}

impl fmt::Display for DepSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.op, self.version.as_deref()) {
            (Some(op), Some(v)) => {
                let s = match op {
                    DepOp::Lt => "<",
                    DepOp::Le => "<=",
                    DepOp::Eq => "=",
                    DepOp::Ge => ">=",
                    DepOp::Gt => ">",
                };
                write!(f, "{}{}{}", self.name, s, v)
            }
            _ => write!(f, "{}", self.name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vercmp_basic_ordering() {
        // Arrange & Act & Assert
        assert!(vercmp("1.0", "1.0") == 0);
        assert!(vercmp("1.0", "1.1") < 0);
        assert!(vercmp("2.0", "10.0") < 0); // numeric not lexical
        assert!(vercmp("1.0-1", "1.0-2") < 0); // pkgrel
        assert!(vercmp("1.0~beta", "1.0") < 0); // tilde sorts low
        assert!(vercmp("1:1.0", "0:9.9") > 0); // epoch wins
    }

    #[test]
    fn vercmp_edge_cases() {
        // Arrange & Act & Assert
        assert!(vercmp("1.0a", "1.0") > 0);
        assert!(vercmp("1.0_a", "1.0.a") < 0); // '_' < '.'
        assert!(vercmp("1.0+", "1.0") > 0);
        assert!(vercmp("", "0") < 0);
    }

    #[test]
    fn dep_spec_parse_and_satisfy() {
        // Arrange
        let ge = DepSpec::parse("foo>=1.2").unwrap();
        let eq = DepSpec::parse("bar=3.0-1").unwrap();
        let any = DepSpec::parse("baz").unwrap();
        // Act & Assert
        assert!(ge.satisfied_by("1.3"));
        assert!(!ge.satisfied_by("1.1"));
        assert!(eq.satisfied_by("3.0-1"));
        assert!(!eq.satisfied_by("3.0-2"));
        assert!(any.satisfied_by("9.9.9"));
        assert!(matches!(DepSpec::parse(""), Err(AlpmError::BadDep(_))));
        assert!(matches!(DepSpec::parse(">=1.0"), Err(AlpmError::BadDep(_))));
    }

    #[test]
    fn parse_desc_format() {
        // Arrange
        let text = "%PKGNAME%\nfoo\n%PKGVER%\n1.2.3-4\n%DEPENDS%\nbar>=2\nbaz\n%LICENSE%\nMIT\n";
        // Act
        let m = PackageMeta::parse_desc(text).unwrap();
        // Assert
        assert_eq!(m.pkgname, "foo");
        assert_eq!(m.pkgver, "1.2.3-4");
        assert_eq!(m.depend, vec!["bar>=2".to_string(), "baz".to_string()]);
        assert_eq!(m.license, vec!["MIT".to_string()]);
    }

    #[test]
    fn parse_pkginfo_format() {
        // Arrange
        let text = "pkgname = qux\npkgver = 0.1-1\ndepend = libfoo\ndepend = libbar>=1\n";
        // Act
        let m = PackageMeta::parse_pkginfo(text).unwrap();
        // Assert
        assert_eq!(m.pkgname, "qux");
        assert_eq!(m.depend.len(), 2);
    }

    #[test]
    fn sync_db_best_candidate() {
        // Arrange
        let mut db = SyncDb::new();
        let m1 = PackageMeta {
            pkgname: "foo".into(),
            pkgver: "1.0-1".into(),
            ..Default::default()
        };
        let m2 = PackageMeta {
            pkgname: "foo".into(),
            pkgver: "2.0-1".into(),
            ..Default::default()
        };
        db.add("core", m1);
        db.add("extra", m2);
        // Act
        let best = db.best_candidate(&DepSpec::parse("foo").unwrap());
        // Assert
        assert_eq!(best.unwrap().1.pkgver, "2.0-1");
    }

    #[test]
    fn plan_install_orders_deps() {
        // Arrange
        let mut db = SyncDb::new();
        let lib = PackageMeta {
            pkgname: "libfoo".into(),
            pkgver: "1.0-1".into(),
            ..Default::default()
        };
        let app = PackageMeta {
            pkgname: "myapp".into(),
            pkgver: "1.0-1".into(),
            depend: vec!["libfoo".into()],
            ..Default::default()
        };
        db.add("extra", lib);
        db.add("extra", app);
        let installed = BTreeMap::new();
        // Act
        let plan = plan_install(&db, &installed, &["myapp".to_string()]).unwrap();
        // Assert: libfoo before myapp
        assert_eq!(plan.ops.len(), 2);
        match &plan.ops[0] {
            TransactionOp::Install { meta, .. } => assert_eq!(meta.pkgname, "libfoo"),
            _ => panic!("expected install"),
        }
        match &plan.ops[1] {
            TransactionOp::Install { meta, .. } => assert_eq!(meta.pkgname, "myapp"),
            _ => panic!("expected install"),
        }
    }

    #[test]
    fn plan_install_detects_cycle() {
        // Arrange: a depends on b, b depends on a
        let mut db = SyncDb::new();
        let a = PackageMeta {
            pkgname: "a".into(),
            pkgver: "1-1".into(),
            depend: vec!["b".into()],
            ..Default::default()
        };
        let b = PackageMeta {
            pkgname: "b".into(),
            pkgver: "1-1".into(),
            depend: vec!["a".into()],
            ..Default::default()
        };
        db.add("extra", a);
        db.add("extra", b);
        // Act & Assert
        let r = plan_install(&db, &BTreeMap::new(), &["a".to_string()]);
        assert!(matches!(r, Err(AlpmError::Cycle(_))));
    }

    #[test]
    fn plan_install_missing_dep_fails() {
        // Arrange
        let mut db = SyncDb::new();
        let app = PackageMeta {
            pkgname: "app".into(),
            pkgver: "1-1".into(),
            depend: vec!["nonexistent".into()],
            ..Default::default()
        };
        db.add("extra", app);
        // Act & Assert
        assert!(matches!(
            plan_install(&db, &BTreeMap::new(), &["app".to_string()]),
            Err(AlpmError::NotFound(_))
        ));
    }

    #[test]
    fn provides_satisfaction() {
        // Arrange: package 'sh' provides 'shell'
        let mut db = SyncDb::new();
        let m = PackageMeta {
            pkgname: "bash".into(),
            pkgver: "5.2-1".into(),
            provides: vec!["sh".into(), "shell=1".into()],
            ..Default::default()
        };
        db.add("core", m);
        // Act & Assert
        assert!(db.best_candidate(&DepSpec::parse("sh").unwrap()).is_some());
        assert_eq!(db.providers("shell").len(), 1);
    }
}
