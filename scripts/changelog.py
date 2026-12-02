#!/usr/bin/env python3
"""Assemble CHANGELOG.md from changelog.d/ fragments.

One fragment per issue: `changelog.d/<issue>.md`, holding the user-facing lines.
Running this script writes the workspace version's section at the top of
CHANGELOG.md, groups the fragments under Added, Changed and Fixed, and deletes
the fragments it consumed. A version whose section already exists is left
alone, so the script is safe to run again.

`--notes vX.Y.Z` prints that section's body for the GitHub release notes, and
refuses a tag that does not match the version in Cargo.toml.

Python 3 standard library only: this runs on GitHub's Windows and Linux runners.
"""

from __future__ import annotations

import argparse
import contextlib
import io
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HEADER = """# Changelog

TendyEmu's user-visible changes, newest first. `scripts/changelog.py` assembles
each release from `changelog.d/`."""

ORDER = ("added", "changed", "fixed")
TITLES = {"added": "Added", "changed": "Changed", "fixed": "Fixed"}

# Fragments that are not new features. Everything else lands under Added; the
# lists below are curated when a release's notes are written.
CHANGED = {"77", "78", "79", "81", "82", "128"}
FIXED = {"70", "71", "85", "86", "88", "89", "56", "118", "125", "129", "130", "131", "173"}


def workspace_version(root):
    with (root / "Cargo.toml").open("rb") as file:
        return tomllib.load(file)["workspace"]["package"]["version"]


def fragments(root):
    directory = root / "changelog.d"
    if not directory.is_dir():
        return []
    return sorted(
        (path for path in directory.glob("*.md") if path.is_file()),
        key=lambda path: (0, int(path.stem)) if path.stem.isdigit() else (1, 0, path.stem),
    )


def bullets(text):
    """Fragment text as bullets; an indented line continues the bullet above."""
    lines = []
    for line in text.splitlines():
        line = line.rstrip()
        if not line.strip():
            continue
        if line.startswith("- "):
            lines.append(line)
        elif lines and line.startswith((" ", "\t")):
            lines.append("  " + line.strip())
        else:
            lines.append("- " + line.strip())
    return lines


def group(paths):
    groups = {category: [] for category in ORDER}
    for path in paths:
        if path.stem in CHANGED:
            category = "changed"
        elif path.stem in FIXED:
            category = "fixed"
        else:
            category = "added"
        groups[category] += bullets(path.read_text(encoding="utf-8"))
    return groups


def section(version, groups):
    lines = [f"## {version}"]
    for category in ORDER:
        if groups[category]:
            lines += ["", f"### {TITLES[category]}", ""] + groups[category]
    return lines


def insert(existing, section_lines):
    """The new section above the first existing release section."""
    lines = existing.splitlines() if existing.strip() else HEADER.splitlines()
    cut = next(
        (index for index, line in enumerate(lines) if line.startswith("## ")), len(lines)
    )
    head = lines[:cut]
    while head and not head[-1].strip():
        head.pop()
    body = head + [""] + section_lines
    if cut < len(lines):
        body += [""] + lines[cut:]
    return "\n".join(body) + "\n"


def assemble(root):
    version = workspace_version(root)
    changelog = root / "CHANGELOG.md"
    existing = changelog.read_text(encoding="utf-8") if changelog.exists() else ""
    if f"## {version}" in existing.splitlines():
        paths = fragments(root)
        if paths:
            print(
                f"error: CHANGELOG.md already has a {version} section but changelog.d/ "
                f"still holds {len(paths)} fragment(s); bump the version in Cargo.toml first",
                file=sys.stderr,
            )
            return 1
        print(f"CHANGELOG.md is up to date for {version}")
        return 0
    paths = fragments(root)
    if not paths:
        print(f"error: no changelog.d/ fragments to assemble for {version}", file=sys.stderr)
        return 1
    groups = group(paths)
    changelog.write_text(
        insert(existing, section(version, groups)), encoding="utf-8", newline="\n"
    )
    for path in paths:
        path.unlink()
        print(f"removed {path.relative_to(root).as_posix()}")
    print(
        f"wrote CHANGELOG.md: {version}, {sum(map(len, groups.values()))} bullets "
        f"from {len(paths)} fragments"
    )
    return 0


def notes(root, tag):
    version = workspace_version(root)
    if tag != f"v{version}":
        print(f"error: tag {tag} does not match v{version} in Cargo.toml", file=sys.stderr)
        return 1
    changelog = root / "CHANGELOG.md"
    lines = (
        changelog.read_text(encoding="utf-8").splitlines() if changelog.exists() else []
    )
    heading = f"## {version}"
    if heading not in lines:
        print(
            f"error: CHANGELOG.md has no {heading} section; run python scripts/changelog.py "
            "and commit it",
            file=sys.stderr,
        )
        return 1
    start = lines.index(heading) + 1
    end = next(
        (index for index in range(start, len(lines)) if lines[index].startswith("## ")),
        len(lines),
    )
    body = lines[start:end]
    while body and not body[0].strip():
        body.pop(0)
    while body and not body[-1].strip():
        body.pop()
    if not body:
        print(f"error: the {heading} section of CHANGELOG.md is empty", file=sys.stderr)
        return 1
    print("\n".join(body))
    return 0


def self_test():
    """Assembly, re-run, the version guard and the notes mode."""
    def expect(condition, message):
        if not condition:
            raise SystemExit(f"self-test failed: {message}")

    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        (root / "Cargo.toml").write_text(
            '[workspace.package]\nversion = "1.2.3"\n', encoding="utf-8"
        )
        (root / "changelog.d").mkdir()
        (root / "changelog.d" / "7.md").write_text("- New thing (#7).\n", encoding="utf-8")
        (root / "changelog.d" / "70.md").write_text("Old thing now works.\n", encoding="utf-8")
        (root / "changelog.d" / "77.md").write_text("- Thing changed (#77).\n", encoding="utf-8")

        expect(main(["--root", str(root)]) == 0, "a fresh assembly must succeed")
        text = (root / "CHANGELOG.md").read_text(encoding="utf-8")
        expect("## 1.2.3" in text, "the version heading must be written")
        expect(
            text.index("### Added") < text.index("### Changed") < text.index("### Fixed"),
            "the groups must be Added, Changed, Fixed",
        )
        expect("- Old thing now works.\n" in text, "a line without a dash must become a bullet")
        expect(not list((root / "changelog.d").iterdir()), "consumed fragments must be deleted")

        expect(main(["--root", str(root)]) == 0, "a re-run must succeed")
        expect(
            (root / "CHANGELOG.md").read_text(encoding="utf-8") == text,
            "a re-run must not change CHANGELOG.md",
        )

        (root / "changelog.d" / "8.md").write_text("- Next release (#8).\n", encoding="utf-8")
        expect(
            main(["--root", str(root)]) == 1,
            "a fragment for an already released version must be refused",
        )
        (root / "changelog.d" / "8.md").unlink()

        printed = io.StringIO()
        with contextlib.redirect_stdout(printed):
            expect(main(["--root", str(root), "--notes", "v1.2.3"]) == 0, "notes must print")
        expect(
            "### Added" in printed.getvalue() and "## 1.2.3" not in printed.getvalue(),
            "notes are the section body without its heading",
        )
        expect(
            main(["--root", str(root), "--notes", "v9.9.9"]) == 1,
            "notes for another tag must be refused",
        )

    print("self-test: ok")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Assemble CHANGELOG.md from changelog.d/ fragments."
    )
    parser.add_argument(
        "--notes", metavar="TAG", help="print the release notes for a tag (e.g. v0.1.0) and exit"
    )
    parser.add_argument("--self-test", action="store_true", help="test assembly and exit")
    parser.add_argument("--root", type=Path, default=ROOT, help=argparse.SUPPRESS)
    args = parser.parse_args(argv)

    if args.self_test:
        return self_test()
    if args.notes:
        return notes(args.root, args.notes)
    return assemble(args.root)


if __name__ == "__main__":
    sys.exit(main())
