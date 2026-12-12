//! DESIGN §8 (#11): the public tree carries no private bookkeeping.
//!
//! Four gates over `git ls-files`: drive-letter and home-folder paths, internal job and card
//! ids, a local extra list named by `TENDY_SCRUB_EXTRA`, and comments that claim behaviour
//! follows another emulator's code. Every test fails with the full list of `file:line` hits.
//! Binary files, `LICENSE*` and this file are skipped.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A tracked file that reads as UTF-8 and is inside the scrub.
struct Tracked {
    path: String,
    text: String,
}

fn repo_root() -> PathBuf {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .expect("git must be installed: the scrub test lists tracked files");
    assert!(
        out.status.success(),
        "git rev-parse --show-toplevel failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    PathBuf::from(
        String::from_utf8(out.stdout)
            .expect("git prints a UTF-8 toplevel")
            .trim(),
    )
}

/// This file's repo-relative path, so the gate does not flag its own patterns.
fn own_path(root: &Path) -> String {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let package = package
        .canonicalize()
        .unwrap_or_else(|_| package.to_path_buf());
    let rel = package.strip_prefix(&root).unwrap_or(Path::new(""));
    rel.join("tests")
        .join("scrub.rs")
        .to_string_lossy()
        .replace('\\', "/")
}

fn tracked_files() -> Vec<Tracked> {
    let root = repo_root();
    let own = own_path(&root);
    let out = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(&root)
        .output()
        .expect("git ls-files must run: the scrub test needs git");
    assert!(
        out.status.success(),
        "git ls-files failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let mut files = Vec::new();
    for raw in out.stdout.split(|byte| *byte == 0) {
        let Ok(path) = std::str::from_utf8(raw) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        // The suffix check keeps the test from scanning itself when the checkout moved after
        // compilation, which would make `own` stale.
        if path == own || path.ends_with("/tests/scrub.rs") {
            continue;
        }
        if path
            .rsplit('/')
            .next()
            .is_some_and(|name| name.starts_with("LICENSE"))
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(root.join(path)) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        files.push(Tracked {
            path: path.to_string(),
            text,
        });
    }
    files
}

fn hit(file: &Tracked, number: usize, line: &str) -> String {
    format!("  {}:{}: {}", file.path, number, line.trim_end())
}

fn assert_no_hits(what: &str, hits: &[String]) {
    assert!(
        hits.is_empty(),
        "{what}: {} hit(s):\n{}",
        hits.len(),
        hits.join("\n")
    );
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The drive letter must start a token: start of line, whitespace, or an opening delimiter.
/// An apostrophe only starts a token after a space, so a possessive such as `board's:\n` in a
/// format string stays out.
fn starts_a_path(bytes: &[u8], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let previous = bytes[i - 1];
    if previous == b'\'' {
        return i < 2 || !is_word(bytes[i - 2]);
    }
    matches!(
        previous,
        b' ' | b'\t'
            | b'\n'
            | b'\r'
            | b'('
            | b'['
            | b'{'
            | b'`'
            | b'"'
            | b'='
            | b'>'
            | b','
            | b';'
            | b'*'
    )
}

/// `:\n`, `:\t` and friends in a Rust string are escapes, not drive paths. `C:\temp` continues
/// with a word character and is still a path.
fn is_string_escape(bytes: &[u8], at: usize) -> bool {
    let Some(&escape) = bytes.get(at) else {
        return false;
    };
    let quoted = matches!(escape, b'n' | b'r' | b't' | b'0' | b'\\' | b'\'' | b'"');
    quoted && !bytes.get(at + 1).is_some_and(|next| is_word(*next))
}

/// True when `line` holds a drive-letter path (`C:\...`, `D:/...`).
///
/// Two shapes a bare letter-colon-slash match gets wrong are filtered out: a format string
/// ending a sentence (`"...:\n{}"`), and a flag list such as rcheevos's `A:/B:/N:`.
fn has_drive_path(line: &str) -> bool {
    let bytes = line.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        if !bytes[i].is_ascii_alphabetic()
            || bytes[i + 1] != b':'
            || (bytes[i + 2] != b'/' && bytes[i + 2] != b'\\')
        {
            continue;
        }
        if !starts_a_path(bytes, i) {
            continue;
        }
        if bytes[i + 2] == b'\\' && is_string_escape(bytes, i + 3) {
            continue;
        }
        if bytes[i + 2] == b'/'
            && bytes.get(i + 3).is_some_and(u8::is_ascii_alphabetic)
            && bytes.get(i + 4) == Some(&b':')
        {
            continue;
        }
        return true;
    }
    false
}

/// True when `line` holds a home-folder path: `C:\Users\...`, `/home/...` or `/root/...`.
fn has_home_path(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    if lower.contains("users/") || lower.contains("users\\") {
        return true;
    }
    for needle in ["/home/", "/root/"] {
        let mut from = 0;
        while let Some(at) = lower[from..].find(needle) {
            let index = from + at;
            if index == 0 || !is_word(lower.as_bytes()[index - 1]) {
                return true;
            }
            from = index + needle.len();
        }
    }
    false
}

/// True when `line` carries an internal id: `JOB-N`, `PR-N`, `t_` plus eight hex digits, a
/// `jobs/` folder or `REPORT.md`. Issue refs (`#12`) are this repo's own and stay.
fn has_internal_id(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for prefix in ["job-", "pr-"] {
        let mut from = 0;
        while let Some(at) = lower[from..].find(prefix) {
            let index = from + at;
            let after = index + prefix.len();
            let bounded = index == 0 || !is_word(bytes[index - 1]);
            if bounded && bytes.get(after).is_some_and(|byte| byte.is_ascii_digit()) {
                return true;
            }
            from = after;
        }
    }
    for i in 0..bytes.len().saturating_sub(1) {
        if bytes[i] != b't' || bytes[i + 1] != b'_' {
            continue;
        }
        let bounded = i == 0 || !is_word(bytes[i - 1]);
        let card = bytes.get(i + 2..i + 10);
        let tail = bytes.get(i + 10);
        if bounded
            && card.is_some_and(|hex| hex.iter().all(|byte| byte.is_ascii_hexdigit()))
            && !tail.is_some_and(|byte| is_word(*byte))
        {
            return true;
        }
    }
    lower.contains("jobs/") || lower.contains("jobs\\") || lower.contains("report.md")
}

/// One line of the local extra list.
struct ExtraPattern {
    number: usize,
    needle: String,
    ignore_case: bool,
}

impl ExtraPattern {
    fn matches(&self, line: &str) -> bool {
        if self.ignore_case {
            line.to_ascii_lowercase().contains(&self.needle)
        } else {
            line.contains(&self.needle)
        }
    }
}

/// The local list is one pattern per line; `#` lines are comments. The workspace has no regex
/// crate, so this reader understands only a literal substring and a leading `(?i)`. Lines that
/// use other regex syntax are matched as literals and match nothing here; the private grep
/// covers those.
fn extra_patterns() -> Vec<ExtraPattern> {
    let Some(value) = std::env::var_os("TENDY_SCRUB_EXTRA") else {
        return Vec::new();
    };
    let path = PathBuf::from(value);
    if path.as_os_str().is_empty() {
        return Vec::new();
    }
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!("cannot read TENDY_SCRUB_EXTRA {}: {error}", path.display())
    });
    let mut patterns = Vec::new();
    for (number, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (needle, ignore_case) = match line.strip_prefix("(?i)") {
            Some(rest) => (rest, true),
            None => (line, false),
        };
        if needle.is_empty() {
            continue;
        }
        patterns.push(ExtraPattern {
            number: number + 1,
            needle: if ignore_case {
                needle.to_ascii_lowercase()
            } else {
                needle.to_string()
            },
            ignore_case,
        });
    }
    patterns
}

#[test]
fn no_drive_paths_tracked() {
    let mut hits = Vec::new();
    for file in tracked_files() {
        for (number, line) in file.text.lines().enumerate() {
            if has_drive_path(line) || has_home_path(line) {
                hits.push(hit(&file, number + 1, line));
            }
        }
    }
    assert_no_hits("drive-letter or home-folder paths are tracked", &hits);
}

#[test]
fn no_internal_ids_tracked() {
    let mut hits = Vec::new();
    for file in tracked_files() {
        for (number, line) in file.text.lines().enumerate() {
            if has_internal_id(line) {
                hits.push(hit(&file, number + 1, line));
            }
        }
    }
    assert_no_hits("internal job, card or report ids are tracked", &hits);
}

#[test]
fn no_extra_patterns_tracked() {
    let patterns = extra_patterns();
    if patterns.is_empty() {
        return;
    }
    let mut hits = Vec::new();
    for file in tracked_files() {
        for (number, line) in file.text.lines().enumerate() {
            for pattern in &patterns {
                if pattern.matches(line) {
                    // The source line is left out: it carries the private word itself.
                    hits.push(format!(
                        "  {}:{} [extra list line {}]",
                        file.path,
                        number + 1,
                        pattern.number
                    ));
                    break;
                }
            }
        }
    }
    assert_no_hits("patterns from TENDY_SCRUB_EXTRA are tracked", &hits);
}

// ---------------------------------------------------------------------------------------------
// #156: provenance. Naming another emulator is fine for a file format it defines or in a
// comparison; claiming our behaviour follows its code is what this gate stops.
// ---------------------------------------------------------------------------------------------

/// Programs whose code a comment must not cite as the source of our behaviour.
const EMULATORS: &[&str] = &[
    "mGBA",
    "NanoBoyAdvance",
    "higan",
    "Mesen2",
    "Mesen",
    "FCEUX",
    "bsnes",
    "Snes9x",
    "SameBoy",
    "Gambatte",
    "VisualBoyAdvance",
    "puNES",
    "Nestopia",
    "BizHawk",
    "RetroArch",
    "RustyNES",
    "ares",
    "Dolphin",
    "gopher64",
    "mupen64plus",
    "gecko",
    "lazuli",
    "rustcube",
    // M24's census (00-foundation.md §8.2).
    "MAME",
    "NooDS",
    "melonDS",
    "DeSmuME",
    "VirtualFriend",
    "rustual-boy",
    "PokeMini",
    "Red Viper",
    "Azahar",
    "SkyEmu",
];

/// A format whose reader is another program's source, or a plain-language "as" that names a
/// program only to say how a file looks: the kept format lines. The gate scans for the brief's
/// whole pattern, so these are the lines it would otherwise flag.
const PROVENANCE_ALLOWED: &[(&str, &str)] = &[
    ("crates/tendy-nes/src/cheatdb.rs", "cheat_manager.c"),
    ("crates/tendy-nes/src/cheatdb.rs", "not written as a number"),
    (
        "crates/tendy-nes/src/cheatdb.rs",
        "not the same as RetroArch's default",
    ),
    ("crates/tendy-nes/src/cheatdb.rs", "as a bool"),
    ("crates/tendy-nes/src/movie.rs", "as text; BizHawk"),
    ("crates/tendy-nes/tests/it/movie.rs", "as a `.bk2`"),
    (
        "crates/tendy-nes/tests/it/symbols.rs",
        "asm6f's `-n` option",
    ),
    (
        "docs/specs/n64-gc/REVIEW.md",
        "same queries as B2, on Dolphin",
    ),
    ("docs/specs/n64-gc/REVIEW.md", "EXI_DeviceIPL.h"),
    // The M24 census names the files it read for facts; it makes no claim that our behaviour
    // copies them (00-foundation.md §8.1.3).
    ("docs/specs/m24/REVIEW.md", "MAME pokemini.cpp"),
    ("THIRD-PARTY-NOTICES.md", "ares, commit `99a40a48"),
];

/// At most `max` bytes of `s` starting at byte `start`, stopping on a char boundary.
fn window(s: &str, start: usize, max: usize) -> &str {
    let mut end = start;
    for (i, c) in s[start..].char_indices() {
        if i >= max {
            break;
        }
        end = start + i + c.len_utf8();
    }
    &s[start..end]
}

/// `needle` in `haystack`, bounded by non-alphanumerics on both sides.
fn contains_word(haystack: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(at) = haystack[from..].find(needle) {
        let start = from + at;
        let end = start + needle.len();
        let before = haystack[..start].chars().next_back();
        let after = haystack[end..].chars().next();
        let bounded = |c: Option<char>| !matches!(c, Some(c) if c.is_ascii_alphanumeric());
        if bounded(before) && bounded(after) {
            return true;
        }
        from = end;
    }
    false
}

/// Does `window` contain a C source extension (`.c`, `.cpp`, `.h`) as a whole token?
fn has_source_extension(window: &str) -> bool {
    for ext in [".cpp", ".c", ".h"] {
        let mut from = 0;
        while let Some(at) = window[from..].find(ext) {
            let end = from + at + ext.len();
            let after = window[end..].chars().next();
            if !matches!(after, Some(c) if c.is_ascii_alphanumeric() || c == '_') {
                return true;
            }
            from = end;
        }
    }
    false
}

/// `as Mesen does`, `follows FCEUX`, `modelled on mGBA`: a verb of derivation, then a program name
/// within the rest of the clause.
fn claims_borrowed_behaviour(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "as",
        "like",
        "follows",
        "matching",
        "modelled",
        "ported from",
    ]
    .iter()
    .any(|verb| {
        let mut from = 0;
        while let Some(at) = lower[from..].find(verb) {
            let start = from + at;
            let end = start + verb.len();
            let before = lower[..start].chars().next_back();
            let clause = window(&lower, end, 40);
            from = end;
            if matches!(before, Some(c) if c.is_ascii_alphanumeric()) {
                continue;
            }
            if EMULATORS
                .iter()
                .any(|name| contains_word(clause, &name.to_ascii_lowercase()))
            {
                return true;
            }
        }
        false
    })
}

/// `... Mesen2 `NesPpu.cpp``, `... mGBA's `src/gba/bios.c``: a program name and one of its C files.
fn cites_emulator_source(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    EMULATORS.iter().any(|name| {
        let name = name.to_ascii_lowercase();
        let mut from = 0;
        while let Some(at) = lower[from..].find(&name) {
            let end = from + at + name.len();
            let tail = window(&lower, end, 60);
            from = end;
            if has_source_extension(tail) {
                return true;
            }
        }
        false
    })
}

#[test]
fn no_emulator_provenance_claims() {
    // The gate bites: a planted line of each shape is caught, and a format line is not.
    assert!(cites_emulator_source(
        "// follows Mesen2 `Utilities/Patches/IpsPatcher.cpp`"
    ));
    assert!(cites_emulator_source(
        "// the order mGBA's `src/gba/bios.c` uses"
    ));
    assert!(claims_borrowed_behaviour("// the same loop as Mesen2 does"));
    assert!(claims_borrowed_behaviour("// modelled on FCEUX"));
    assert!(claims_borrowed_behaviour("// follows puNES here"));
    assert!(claims_borrowed_behaviour("// follows gopher64"));
    assert!(!claims_borrowed_behaviour(
        "// BizHawk writes its entries in UTF-8"
    ));
    assert!(!cites_emulator_source("// Mesen `hires.txt` tile rules"));
    assert!(!cites_emulator_source(
        "// asm6f writes FCEUX-format `.nl` files"
    ));

    let mut hits = Vec::new();
    let ports = read_ports(&repo_root());
    for file in tracked_files() {
        // 00-foundation.md §8.1.3: a ported or vendored path may cite the file it came from;
        // every other tracked file keeps the rule. The `Ported from` line carries that citation.
        if ports.iter().any(|port| under(&file.path, &port.prefix)) {
            continue;
        }
        for (number, line) in file.text.lines().enumerate() {
            let allowed = PROVENANCE_ALLOWED
                .iter()
                .any(|(path, fragment)| file.path.ends_with(path) && line.contains(fragment));
            if allowed {
                continue;
            }
            if claims_borrowed_behaviour(line) || cites_emulator_source(line) {
                hits.push(hit(&file, number + 1, line));
            }
        }
    }
    assert_no_hits(
        "comments claim behaviour follows another emulator's code",
        &hits,
    );
}

// ---------------------------------------------------------------------------------------------
// #191 (00-foundation.md §8): ports. Copyleft code may be ported now, so the gate changes from
// "no provenance" to attributed provenance: `docs/ports.txt` names every borrowed tree, every
// file under a ported prefix carries the upstream header, a vendored tree carries one README, and
// the sources the census refused stay refused by name.
// ---------------------------------------------------------------------------------------------

/// One row of `docs/ports.txt`.
struct Port {
    /// Repo-relative path that holds the borrowed code.
    prefix: String,
    /// A whole tree copied as-is: one README at its root instead of a header per file.
    vendored: bool,
    project: String,
    /// SPDX identifier, checked against the borrowable list.
    licence: String,
    /// The upstream commit the port started from.
    commit: String,
    /// The upstream directory the files came from.
    upstream: String,
}

/// SPDX identifiers that may ship inside this GPL-3.0-or-later binary. `GPL-2.0-only` cannot
/// combine with v3; a non-commercial or absent licence is not free at all. A port under a new
/// licence is a deliberate edit here, never a silent pass.
const BORROWABLE_LICENCES: &[&str] = &[
    "0BSD",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "GPL-2.0-or-later",
    "GPL-3.0-only",
    "GPL-3.0-or-later",
    "ISC",
    "MIT",
    "MPL-2.0",
    "Unlicense",
    "Zlib",
];

/// Sources the M24 census measured as not borrowable (`00-foundation.md` §8.3 and the legs'
/// licence censuses): no licence, all rights reserved, or non-commercial. A row naming one is
/// refused whatever licence it claims.
const NON_BORROWABLE: &[&str] = &["snes9x", "Red Viper", "No$gba", "lazuli"];

/// `prefix | ported|vendored | project | licence | commit | upstream path`, then the policy:
/// a blank field, a refused licence, a non-borrowable source or a blank commit is an error.
fn parse_port_row(line: &str) -> Result<Port, String> {
    let fields: Vec<&str> = line.split('|').map(str::trim).collect();
    if fields.len() != 6 {
        return Err(format!("{} field(s), want 6", fields.len()));
    }
    let vendored = match fields[1] {
        "ported" => false,
        "vendored" => true,
        other => return Err(format!("kind `{other}` is neither `ported` nor `vendored`")),
    };
    let port = Port {
        prefix: fields[0].to_string(),
        vendored,
        project: fields[2].to_string(),
        licence: fields[3].to_string(),
        commit: fields[4].to_string(),
        upstream: fields[5].to_string(),
    };
    if port.prefix.is_empty() || port.prefix.ends_with('/') {
        return Err("path prefix is blank or ends with `/`".to_string());
    }
    if port.project.is_empty() {
        return Err("project is blank".to_string());
    }
    if NON_BORROWABLE
        .iter()
        .any(|name| name.eq_ignore_ascii_case(&port.project))
    {
        return Err(format!("`{}` is not a borrowable source", port.project));
    }
    if !BORROWABLE_LICENCES.contains(&port.licence.as_str()) {
        return Err(format!(
            "licence `{}` is not a borrowable SPDX identifier",
            port.licence
        ));
    }
    let hex = port.commit.len() == 40 && port.commit.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !hex {
        return Err(format!(
            "commit `{}` is not 40 hex digits; fill it when the port starts",
            port.commit
        ));
    }
    if port.upstream.is_empty() {
        return Err("upstream path is blank".to_string());
    }
    Ok(port)
}

/// The parsed manifest, or a panic naming every bad row: a port cannot land unattributed.
fn read_ports(root: &Path) -> Vec<Port> {
    let path = root.join("docs/ports.txt");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let mut ports = Vec::new();
    let mut problems = Vec::new();
    for (number, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match parse_port_row(line) {
            Ok(port) => ports.push(port),
            Err(problem) => problems.push(format!("  docs/ports.txt:{}: {problem}", number + 1)),
        }
    }
    assert!(
        problems.is_empty(),
        "the ports manifest has {} bad row(s):\n{}",
        problems.len(),
        problems.join("\n")
    );
    ports
}

/// `Ported from <project> (<licence>), commit <40 hex>; upstream path <directory>` — the header
/// every ported file carries and a vendored README repeats. A leading `//`, `#` or `>` is taken
/// so Rust, TOML and Markdown files carry the same line.
fn parse_attribution(line: &str) -> Option<[&str; 4]> {
    let line = line.trim_start();
    let line = line
        .strip_prefix("//")
        .or_else(|| line.strip_prefix('#'))
        .or_else(|| line.strip_prefix('>'))
        .unwrap_or(line)
        .trim_start();
    let rest = line.strip_prefix("Ported from ")?;
    let (project, rest) = rest.split_once(" (")?;
    let (licence, rest) = rest.split_once("), commit ")?;
    let (commit, rest) = rest.split_once("; upstream path ")?;
    let upstream = rest.strip_suffix('.').unwrap_or(rest).trim_end();
    let hex = commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit());
    if project.is_empty() || licence.is_empty() || !hex || upstream.is_empty() {
        return None;
    }
    Some([project, licence, commit, upstream])
}

/// True when one of the first eight lines carries `port`'s four facts.
fn has_attribution(text: &str, port: &Port) -> bool {
    text.lines().take(8).any(|line| {
        parse_attribution(line).is_some_and(|[project, licence, commit, upstream]| {
            project.eq_ignore_ascii_case(&port.project)
                && licence == port.licence
                && commit.eq_ignore_ascii_case(&port.commit)
                && upstream == port.upstream
        })
    })
}

/// True when `path` is `prefix` or sits inside it.
fn under(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The vendored rule: one `README.md` at the tree root carrying the row's facts, and a licence
/// file at that root which the README names.
fn vendored_problem(names: &[String], readme: Option<&str>, port: &Port) -> Option<String> {
    let Some(readme) = readme else {
        return Some("has no README.md at its root".to_string());
    };
    if !has_attribution(readme, port) {
        return Some("README.md does not carry the attribution line".to_string());
    }
    let licence = names.iter().find(|name| {
        let upper = name.to_ascii_uppercase();
        upper.starts_with("LICENSE") || upper.starts_with("COPYING")
    });
    let Some(licence) = licence else {
        return Some("has no LICENSE or COPYING file at its root".to_string());
    };
    if !readme.contains(licence.as_str()) {
        return Some(format!(
            "README.md does not name its licence file `{licence}`"
        ));
    }
    None
}

/// A row that passes every rule, for the planted checks below.
fn planted_port() -> Port {
    Port {
        prefix: "crates/tendy-vb".to_string(),
        vendored: false,
        project: "VirtualFriend".to_string(),
        licence: "MIT".to_string(),
        commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
        upstream: "src/".to_string(),
    }
}

#[test]
fn ported_files_carry_attribution() {
    // The gate bites: each malformed row is refused, the header is only good on the first eight
    // lines, and a file without one is caught by the tree walk below.
    let port = planted_port();
    let good = "crates/tendy-vb | ported | VirtualFriend | MIT | \
                0123456789abcdef0123456789abcdef01234567 | src/";
    assert!(parse_port_row(good).is_ok());
    assert!(
        parse_port_row(
            "crates/tendy-vb | ported | VirtualFriend | GPL-2.0-only | \
         0123456789abcdef0123456789abcdef01234567 | src/"
        )
        .is_err()
    );
    assert!(
        parse_port_row(
            "crates/tendy-vb | ported | Red Viper | MIT | \
         0123456789abcdef0123456789abcdef01234567 | src/"
        )
        .is_err()
    );
    assert!(parse_port_row("crates/tendy-vb | ported | VirtualFriend | MIT |  | src/").is_err());
    assert!(
        parse_port_row(
            "crates/tendy-vb | ported | VirtualFriend | MIT | \
         0123456789abcdef0123456789abcdef0123456 | src/"
        )
        .is_err()
    );
    assert!(
        parse_port_row(
            "crates/tendy-vb | ported | VirtualFriend | MIT | \
         0123456789abcdef0123456789abcdef01234567 |  "
        )
        .is_err()
    );
    assert!(
        parse_port_row(
            "crates/tendy-vb | borrowed | VirtualFriend | MIT | \
         0123456789abcdef0123456789abcdef01234567 | src/"
        )
        .is_err()
    );

    let line = "Ported from VirtualFriend (MIT), commit 0123456789abcdef0123456789abcdef01234567; \
                upstream path src/.";
    assert!(has_attribution(&format!("// {line}\n"), &port));
    assert!(has_attribution(&format!("# {line}\n"), &port));
    assert!(!has_attribution("fn main() {}\n", &port));
    assert!(!has_attribution(
        &format!("{}\n{line}\n", "\n".repeat(8)),
        &port
    ));
    assert!(!has_attribution(
        &format!(
            "// {}",
            line.replace("0123456789abcdef", "fedcba9876543210")
        ),
        &port
    ));

    let ports = read_ports(&repo_root());
    let mut hits = Vec::new();
    for file in tracked_files() {
        let Some(port) = ports
            .iter()
            .find(|port| !port.vendored && under(&file.path, &port.prefix))
        else {
            continue;
        };
        if !has_attribution(&file.text, port) {
            hits.push(format!(
                "  {}: no `Ported from {} ({})` line in the first eight lines",
                file.path, port.project, port.licence
            ));
        }
    }
    assert_no_hits("files under a ported path lack the attribution line", &hits);
}

#[test]
fn vendored_trees_carry_a_notice() {
    // The gate bites: a tree with no README, a README without the line, no licence file and a
    // README that does not name it all fail; the complete tree passes.
    let port = Port {
        prefix: "crates/tendy-gc/vendor".to_string(),
        vendored: true,
        project: "gecko".to_string(),
        licence: "GPL-3.0-only".to_string(),
        ..planted_port()
    };
    let names = vec!["LICENSE".to_string(), "README.md".to_string()];
    let line = "Ported from gecko (GPL-3.0-only), commit \
                0123456789abcdef0123456789abcdef01234567; upstream path src/.";
    assert!(vendored_problem(&names, None, &port).is_some());
    assert!(vendored_problem(&names, Some("# gecko\n"), &port).is_some());
    assert!(vendored_problem(&names, Some(line), &port).is_some());
    assert!(vendored_problem(&[], Some(line), &port).is_some());
    let readme = format!("# gecko\n\n# {line}\n\nLicence: `LICENSE` (GPLv3).\n");
    assert!(vendored_problem(&names, Some(&readme), &port).is_none());

    let root = repo_root();
    let mut hits = Vec::new();
    for port in read_ports(&root).iter().filter(|port| port.vendored) {
        let dir = root.join(&port.prefix);
        let mut names = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        let readme = std::fs::read_to_string(dir.join("README.md")).ok();
        if let Some(problem) = vendored_problem(&names, readme.as_deref(), port) {
            hits.push(format!("  {}: {problem}", port.prefix));
        }
    }
    assert_no_hits("vendored trees lack their notice", &hits);
}
