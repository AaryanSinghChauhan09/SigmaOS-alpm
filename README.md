# SigmaOS-alpm

pacman-core primitives for SigmaOS — Arch-style version comparison,
dependency-spec parsing, repo `desc`/installed `.PKGINFO` metadata
parsing, a JSON sync database, and dependency-ordered install plans.
No actual package fetching or installation; this is the library-grade
core that a real pacman frontend (SigmaOS-pacman) sits on.

- **Category:** Package management
- **Language:** Rust
- **Provides:** `alpm`, `package-db`, `dep-solver`

## CLI

```
sigmaos-alpm vercmp <a> <b>                # compare versions → -1|0|1
sigmaos-alpm dep <spec>                    # parse dep spec (name[op ver])
sigmaos-alpm check <spec> <version>        # is version satisfied?
sigmaos-alpm desc <file>                   # parse repo `desc` metadata
sigmaos-alpm pkginfo <file>                # parse installed .PKGINFO
sigmaos-alpm sync add <repo> <desc-file>   # add desc to sync db
sigmaos-alpm sync list [repo]              # list sync db packages
sigmaos-alpm sync search <name>            # find providers/candidates
sigmaos-alpm db save|load <file>           # persist sync db as JSON
sigmaos-alpm plan <db-file> <pkg>...       # dependency-ordered install plan
```

The sync db lives at `$SIGMAOS_ALPM_DB`, else
`$XDG_STATE_HOME/sigmaos-alpm/syncdb.json`.

## Key types

- `vercmp(a, b) -> i32` — rpm-style version comparison
- `DepSpec { name, op, version }` with `DepOp` and `satisfied_by()`
- `PackageMeta` — parsed `desc`/`.PKGINFO` fields (pkgname, pkgver,
  depend, …)
- `AlpmError` — fail-fast error enum

## Build & Test

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

Part of the SigmaOS multi-repository component ecosystem.

## What's next

- Harden edge cases, extend differential tests against the reference behavior, and wire the component into the ISO image / dependent suites.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

## See Also

- [SigmaOS-pacman](https://github.com/AaryanSinghChauhan09/SigmaOS-pacman) — pacman-compatible frontend
- [SigmaOS-apt](https://github.com/AaryanSinghChauhan09/SigmaOS-apt) — Debian-track package tools
- [SigmaOS-ISO](https://github.com/AaryanSinghChauhan09/SigmaOS-ISO) — bootable images + installers
