#!/usr/bin/env python3
"""Write THIRD-PARTY-LICENSES.txt for the TendyEmu binary.

The census is the linked set: `cargo tree -e normal --target all -p tendyemu`,
joined to `cargo metadata` on (name, version). Workspace crates are first-party
and excluded; LICENSE in the repository root covers them.

The gate fails on a licence GPL-3.0-or-later cannot absorb, a missing licence, a
crate whose package ships no licence file, or a cargo tree entry that cargo
metadata does not know. Every excuse is an explicit entry in ALLOW with the
reason it was reviewed.

Python 3 standard library only: this runs on GitHub's Windows and Linux runners.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "THIRD-PARTY-LICENSES.txt"
PORTS = ROOT / "docs" / "ports.txt"
LICENCE_DIR = "docs/third-party"

# Licences a GPL-3.0-or-later binary may ship: permissive ones, plus the copyleft
# ones GPL-3.0-or-later can absorb. GPL-2.0-only (and bare GPL-2.0), AGPL, SSPL,
# CDDL and EPL cannot; an unlisted licence fails until someone reviews it.
COMPATIBLE = {
    # Permissive.
    "0BSD",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "CC0-1.0",
    "ISC",
    "MIT",
    "MIT-0",
    "Unicode-3.0",
    "Unlicense",
    "Zlib",
    # Copyleft GPL-3.0-or-later can absorb.
    "GPL-2.0+",
    "GPL-2.0-or-later",
    "GPL-3.0",
    "GPL-3.0+",
    "GPL-3.0-only",
    "GPL-3.0-or-later",
    "LGPL-2.1+",
    "LGPL-2.1-or-later",
    "LGPL-3.0",
    "LGPL-3.0+",
    "LGPL-3.0-only",
    "LGPL-3.0-or-later",
    "MPL-2.0",
}
TOKEN = re.compile(r"[A-Za-z0-9.+-]+|[()]")
EXCEPTION = re.compile(r"\s+WITH\s+\S+")  # "Apache-2.0 WITH LLVM-exception" -> "Apache-2.0"


def compatible(licence):
    """True when the SPDX licence expression allows use under GPL-3.0-or-later.

    OR offers a choice, so one compatible branch is enough; AND needs every branch.
    The legacy "MIT/Apache-2.0" slash and "A WITH exception" are handled as OR and
    as the base licence.
    """
    tokens = TOKEN.findall(EXCEPTION.sub("", licence).replace("/", " OR "))

    def parse(index):
        """Parse an OR of ANDs at tokens[index]; return (compatible, next index)."""
        value, index = parse_and(index)
        while index < len(tokens) and tokens[index] == "OR":
            more, index = parse_and(index + 1)
            value = value or more
        return value, index

    def parse_and(index):
        value, index = parse_atom(index)
        while index < len(tokens) and tokens[index] == "AND":
            more, index = parse_atom(index + 1)
            value = value and more
        return value, index

    def parse_atom(index):
        if index < len(tokens) and tokens[index] == "(":
            value, index = parse(index + 1)
            return value, index + 1  # the closing ")"
        if index < len(tokens) and tokens[index] in COMPATIBLE:
            return True, index + 1
        return False, index + 1  # an incompatible or unknown licence

    return parse(0) == (True, len(tokens))


LICENSE_FILE = re.compile(r"^(?:licen[cs]e|copying|notice)", re.IGNORECASE)
TREE_LINE = re.compile(r"^(\S+) v(\S+)(?: \(.*\))?$")

# Reviewed exceptions: crates whose published package ships no licence file even
# though Cargo.toml declares a permissive licence. Checked by opening each
# package directory in the cargo registry (see docs/licences.md).
_NO_FILE = "package ships no licence file; Cargo.toml declares "
ALLOW = {
    # objc2 family, Apple platform bindings.
    ("block2", "0.6.2"): _NO_FILE + "MIT",
    ("dispatch2", "0.3.1"): _NO_FILE + "Zlib OR Apache-2.0 OR MIT",
    ("objc2", "0.6.5"): _NO_FILE + "MIT",
    ("objc2-app-kit", "0.3.2"): _NO_FILE + "Zlib OR Apache-2.0 OR MIT",
    ("objc2-audio-toolbox", "0.3.2"): _NO_FILE + "Zlib OR Apache-2.0 OR MIT",
    ("objc2-avf-audio", "0.3.2"): _NO_FILE + "Zlib OR Apache-2.0 OR MIT",
    ("objc2-core-audio", "0.3.2"): _NO_FILE + "Zlib OR Apache-2.0 OR MIT",
    ("objc2-core-audio-types", "0.3.2"): _NO_FILE + "Zlib OR Apache-2.0 OR MIT",
    ("objc2-core-foundation", "0.3.2"): _NO_FILE + "Zlib OR Apache-2.0 OR MIT",
    ("objc2-encode", "4.1.0"): _NO_FILE + "MIT",
    ("objc2-foundation", "0.3.2"): _NO_FILE + "MIT",
    ("objc2-metal", "0.3.2"): _NO_FILE + "Zlib OR Apache-2.0 OR MIT",
    ("objc2-quartz-core", "0.3.2"): _NO_FILE + "Zlib OR Apache-2.0 OR MIT",
    # Android NDK bindings.
    ("ndk", "0.9.0"): _NO_FILE + "MIT OR Apache-2.0",
    ("ndk-context", "0.1.1"): _NO_FILE + "MIT OR Apache-2.0",
    ("ndk-sys", "0.2.2"): _NO_FILE + "MIT OR Apache-2.0",
    ("ndk-sys", "0.6.0+11769913"): _NO_FILE + "MIT OR Apache-2.0",
    # JNI bindings.
    ("jni", "0.22.4"): _NO_FILE + "MIT OR Apache-2.0",
    ("jni-macros", "0.22.4"): _NO_FILE + "MIT OR Apache-2.0",
    ("jni-sys-macros", "0.4.1"): _NO_FILE + "MIT OR Apache-2.0",
    # cpal's samples type and macroquad's RNG.
    ("dasp_sample", "0.11.0"): _NO_FILE + "MIT OR Apache-2.0",
    ("quad-rand", "0.2.3"): _NO_FILE + "MIT",
    # Misc.
    ("malloc_buf", "0.0.6"): _NO_FILE + "MIT",
    ("winapi-i686-pc-windows-gnu", "0.4.0"): _NO_FILE + "MIT/Apache-2.0",
    ("winapi-x86_64-pc-windows-gnu", "0.4.0"): _NO_FILE + "MIT/Apache-2.0",
    # gecko's texture decoder and its WiFi stack: chapa reads GX texture formats, and defile
    # reaches the tree through macro-bits and ether-type.
    ("chapa", "0.11.0"): _NO_FILE + "MIT",
    ("chapa-macros", "0.11.0"): _NO_FILE + "MIT",
    ("defile-proc_macros", "0.2.1"): _NO_FILE + "Zlib",
    # jitastic's code generators: dynasm for AArch64, iced-x86 for x64, yaxpeax-arm its decoder,
    # and the wasm backend's assembler and parser.
    ("dynasm", "5.1.0"): _NO_FILE + "MPL-2.0",
    ("dynasmrt", "5.1.0"): _NO_FILE + "MPL-2.0",
    ("iced-x86", "1.22.0"): _NO_FILE + "MIT",
    ("yaxpeax-arm", "0.5.0"): _NO_FILE + "0BSD",
    ("wasm-encoder", "0.245.1"): _NO_FILE + "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
    ("wasmparser", "0.245.1"): _NO_FILE + "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
    ("wasmprinter", "0.245.1"): _NO_FILE + "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
    # wgpu 29's WGSL front end and shader compiler (wesl, wgsl-parse, wgsl-types and naga's
    # spirv/hexf-parse), wgpu-hal's descriptor plumbing, and r-efi through getrandom <- rand.
    ("wesl", "0.3.2"): _NO_FILE + "MIT OR Apache-2.0",
    ("wesl-macros", "0.3.2"): _NO_FILE + "MIT OR Apache-2.0",
    ("wgsl-parse", "0.3.2"): _NO_FILE + "MIT OR Apache-2.0",
    ("wgsl-types", "0.3.2"): _NO_FILE + "MIT OR Apache-2.0",
    ("profiling", "1.0.18"): _NO_FILE + "MIT OR Apache-2.0",
    ("hexf-parse", "0.2.1"): _NO_FILE + "CC0-1.0",
    ("spirv", "0.4.0+sdk-1.4.341.0"): _NO_FILE + "Apache-2.0",
    ("gpu-descriptor", "0.3.2"): _NO_FILE + "MIT OR Apache-2.0",
    ("gpu-descriptor-types", "0.2.0"): _NO_FILE + "MIT OR Apache-2.0",
    ("r-efi", "7.2.0"): _NO_FILE + "MIT OR Apache-2.0 OR LGPL-2.1-or-later",
}

# macroquad links this font into every binary (src/text.rs, src/ui.rs); the crate
# package ships only macroquad's own LICENSE-MIT/LICENSE-APACHE, so the font's
# notice is reproduced here. Proggy fonts: https://github.com/bluescan/proggyfonts
PROGGY_CLEAN_MIT = """Copyright (c) 2004, 2005 Tristan Grimmer

MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""

EMBEDDED = [
    ("ProggyClean.ttf, embedded by macroquad (src/text.rs, src/ui.rs)", PROGGY_CLEAN_MIT),
]

# Vendored or ported third-party sources included directly in the tree. Ports and vendored
# trees land in `docs/ports.txt` and are read from there by from_ports(), one notice per row
# (00-foundation.md §8.4.1). This list keeps the reviewed entries that predate the manifest:
# ares's RSP reciprocal unit carries its upstream notice verbatim rather than the §8.1
# `Ported from` header, so it has no manifest row.
#
# Each entry is a mapping with keys: "name", "license", "license_file", and
# optional "commit" and "path". Entries are checked by gate() with no allow-list:
# every vendored component must declare a licence compatible with GPL-3.0-or-later
# and ship a file.
VENDORED: list[dict[str, str]] = [
    {
        "name": "PokeMini S1C88 CPU core",
        "commit": "ac59d1a627b5d4bebf83126a7141259668e5fb09",
        "license": "GPL-3.0-or-later",
        "license_file": "docs/third-party/pokemini-GPL-3.0-or-later.txt",
        "path": "crates/tendy-pm/src/cpu",
    },
    {
        "name": "ares RSP reciprocal unit",
        "commit": "99a40a48677075c4b6b120ef69c656fe48fbed98",
        "license": "ISC",
        "license_file": "docs/third-party/ares-ISC.txt",
        "path": "crates/tendy-n64/src/rsp/lle/rcp_lut.rs",
    },
    # The GameCube core, vendored whole at one pinned commit (GC.S2, 06-gamecube.md §10). The
    # tree holds two other licences, each with its own entry below, because a row's licence
    # covers the tree's own files and cannot speak for either.
    {
        "name": "gecko GameCube/Wii core",
        "commit": "7064036155fae1f067a2ead55b57820e4cbfed7f",
        "license": "GPL-3.0-only",
        "license_file": "docs/third-party/gecko-GPL-3.0-only.txt",
        "path": "crates/tendy-gc/vendor",
    },
    # gecko's build includes these instruction tables at compile time; the submodule carries the
    # MPL-2.0, file-level copyleft the combined GPLv3 binary may carry.
    {
        "name": "chipi-spec instruction tables",
        "commit": "b424d46c",
        "license": "MPL-2.0",
        "license_file": "docs/third-party/chipi-spec-MPL-2.0.txt",
        "path": "crates/tendy-gc/vendor/gecko/submodules/chipi-spec",
    },
    # Dolphin's own DSP IROM replacement, not a Nintendo dump (06-gamecube.md §10): gecko's DSP
    # core includes the 8 KiB ROM and 4 KiB coefficients at compile time.
    {
        "name": "Dolphin free DSP ROM v0.4",
        "commit": "a5e2a0d97307ef146879a6f46a86d728a3ac2e97",
        "license": "GPL-2.0-or-later",
        "license_file": "docs/third-party/dolphin-GPL-2.0-or-later.txt",
        "path": "crates/tendy-gc/vendor/gecko/submodules/dolphin/Data/Sys/GC",
    },
]


def slug(text):
    """A filename-safe project name: lowercase, every other run collapsed to one `-`."""
    return re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")


def from_ports(path=PORTS):
    """One notice per `docs/ports.txt` row, the manifest §8.1 already makes the gate enforce.

    The licence file is `docs/third-party/<project>-<licence>.txt` below the repository that
    holds the manifest, the convention ports.txt documents, so a row and its licence text land
    together and a missing file fails the gate instead of printing a bare name.
    """
    entries, problems = [], []
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as error:
        return [], [f"cannot read {path}: {error}"]
    root = path.resolve().parent.parent
    for number, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        fields = [field.strip() for field in line.split("|")]
        if len(fields) != 6 or not all(fields):
            problems.append(f"docs/ports.txt:{number}: want six non-blank fields, got {len(fields)}")
            continue
        prefix, _, project, licence, commit, _ = fields
        entries.append(
            {
                "name": project,
                "commit": commit,
                "license": licence,
                "license_file": str(root / LICENCE_DIR / f"{slug(project)}-{licence}.txt"),
                "path": prefix,
            }
        )
    return entries, problems


# Binaries and data that are not Rust source (§8.4.2): name, licence, licence file, path and
# SHA-256. FreeBIOS and the five PokeMini example ROMs land with the Pokemon Mini port; a row
# arrives with its bytes, so the gate's missing-file and hash checks can never pass air.
ASSETS: list[dict[str, str]] = [
    # The Pokemon Mini port ships a free firmware so no user BIOS is needed; the assembly and
    # the prebuilt image land together in PM.S3 (§4, §8.4.2).
    {
        "name": "FreeBIOS 1.3 (PokeMini)",
        "license": "GPL-3.0-or-later",
        "license_file": "docs/third-party/pokemini-GPL-3.0-or-later.txt",
        "path": "crates/tendy-pm/bios/freebios.bin",
        "sha256": "9d7d49945993fa3d085a3056ac583c970890b8c384f6c275fec77a01026e06f2",
    },
    # The graphics the assembly above includes with `.incbin gfx.bin`; without it the shipped
    # firmware cannot be rebuilt from the sources kept next to it.
    {
        "name": "FreeBIOS 1.3 graphics (PokeMini)",
        "license": "GPL-3.0-or-later",
        "license_file": "docs/third-party/pokemini-GPL-3.0-or-later.txt",
        "path": "crates/tendy-pm/bios/gfx.bin",
        "sha256": "21c1901392b414341111ae89def15ca95f02755f8f336835ba0bb4b7fd230305",
    },
]

HEADER = """THIRD-PARTY LICENCES
====================

TendyEmu is licensed under GPL-3.0-or-later. This file lists every
third-party crate linked into the binary for any supported target (normal
dependencies only; dev and build dependencies are not linked) and reproduces
the licence files shipped in each crate's package.

First-party workspace crates are covered by LICENSE in the repository root and
are not repeated here.

Generated by scripts/third-party-licenses.py. Do not edit.

Licence summary (third-party crates per declared licence):
"""


def licence_files(package):
    """The LICENSE*/COPYING*/NOTICE* files in the package directory."""
    directory = Path(package["manifest_path"]).parent
    files = sorted(
        (path for path in directory.iterdir() if path.is_file() and LICENSE_FILE.match(path.name)),
        key=lambda path: path.name.lower(),
    )
    declared = package.get("license_file")
    if declared:
        path = directory / declared
        if path.is_file() and path not in files:
            files.append(path)
    return files


def read_text(path):
    return path.read_text(encoding="utf-8", errors="replace").strip()


def join(tree_text, metadata):
    """Join cargo tree entries to cargo metadata packages on (name, version)."""
    by_key = {}
    for package in metadata.get("packages", []):
        by_key.setdefault((package["name"], package["version"]), package)
    packages, problems, seen = [], [], set()
    lines = [line.strip() for line in tree_text.splitlines() if line.strip()]
    for line in lines:
        match = TREE_LINE.match(line)
        if not match:
            problems.append(f"unparsed cargo tree line: {line}")
            continue
        key = (match.group(1), match.group(2))
        if key in seen:
            continue
        seen.add(key)
        package = by_key.get(key)
        if package is None:
            problems.append(f"{key[0]} {key[1]}: in cargo tree but not in cargo metadata")
            continue
        if package.get("source") is None:
            continue  # first-party workspace crate
        packages.append(package)
    if not packages:
        problems.append("cargo tree produced no third-party packages")
    print(
        f"census: {len(lines)} cargo tree entries, {len(seen)} unique packages, "
        f"{len(packages)} third-party"
    )
    return packages, problems


def from_cargo():
    # cargo tree is parsed, so color escapes must never appear; CI exports
    # CARGO_TERM_COLOR=always for readable logs.
    env = {**os.environ, "CARGO_TERM_COLOR": "never"}

    def cargo(*args):
        return subprocess.run(
            ["cargo", *args],
            cwd=ROOT,
            check=True,
            capture_output=True,
            text=True,
            encoding="utf-8",
            env=env,
        ).stdout

    tree = cargo("tree", "-e", "normal", "--target", "all", "--prefix", "none", "-p", "tendyemu")
    metadata = json.loads(cargo("metadata", "--format-version", "1"))
    return join(tree, metadata)


def resolve(path_text):
    """A manifest or asset path, taken as relative to the repository when it is not absolute."""
    path = Path(path_text)
    return path if path.is_absolute() else ROOT / path


def gate_licence(kind, entry):
    """The licence a borrowed tree or asset declares: compatible, with its text on disk."""
    name = entry.get("name") or f"<unnamed {kind}>"
    problems = []
    licence = entry.get("license")
    if not licence:
        problems.append(f"{kind} {name}: no licence declared")
    elif not compatible(licence):
        problems.append(f"{kind} {name}: licence not compatible with GPL-3.0-or-later ({licence})")
    licence_file = entry.get("license_file")
    if not licence_file:
        problems.append(f"{kind} {name}: no licence file path declared")
    elif not resolve(licence_file).is_file():
        problems.append(f"{kind} {name}: missing licence file {licence_file}")
    return problems


def gate_vendored(vendored):
    """Check vendored/ported source entries: GPL-3.0-or-later compatible, and a licence file must exist."""
    problems = []
    for entry in vendored:
        problems.extend(gate_licence("vendored", entry))
    return problems


def gate_assets(assets):
    """Every asset exists, carries a compatible licence and hashes to its recorded digest (§8.4.2)."""
    problems = []
    for entry in assets:
        name = entry.get("name") or "<unnamed asset>"
        problems.extend(gate_licence("asset", entry))
        path_text = entry.get("path")
        if not path_text:
            problems.append(f"asset {name}: no path declared")
            continue
        path = resolve(path_text)
        if not path.is_file():
            problems.append(f"asset {name}: missing file {path_text}")
            continue
        digest = (entry.get("sha256") or "").lower()
        if not re.fullmatch(r"[0-9a-f]{64}", digest):
            problems.append(f"asset {name}: sha256 `{digest}` is not 64 hex digits")
        elif hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            problems.append(f"asset {name}: SHA-256 does not match {path_text}")
    return problems


def gate(packages, vendored=None, assets=None):
    """Every reason the tree may not ship as a free public binary."""
    problems = []
    for package in packages:
        key = (package["name"], package["version"])
        if key in ALLOW:
            continue
        licence = package.get("license")
        label = f"{key[0]} {key[1]}"
        if not licence:
            problems.append(f"{label}: no licence declared in Cargo.toml")
        elif not compatible(licence):
            problems.append(f"{label}: licence not compatible with GPL-3.0-or-later ({licence})")
        if not licence_files(package):
            problems.append(f"{label}: package ships no LICENSE*/COPYING*/NOTICE* file")
    problems.extend(gate_vendored(VENDORED if vendored is None else vendored))
    problems.extend(gate_assets(ASSETS if assets is None else assets))
    return problems


def render(packages, vendored=None, assets=None):
    vendored = VENDORED if vendored is None else vendored
    assets = ASSETS if assets is None else assets
    lines = [HEADER.rstrip()]
    counts = Counter(package["license"] for package in packages)
    for licence, count in sorted(counts.items(), key=lambda item: (-item[1], item[0])):
        lines.append(f"{count:>4}  {licence}")
    for package in sorted(packages, key=lambda p: (p["name"].lower(), p["version"])):
        key = (package["name"], package["version"])
        lines += ["", "=" * 78, f"{key[0]} {key[1]}", f"licence: {package['license']}", "=" * 78]
        if key in ALLOW:
            lines.append(f"note: reviewed exception - {ALLOW[key]}")
        for path in licence_files(package):
            lines += ["", f"--- {path.name} ---", "", read_text(path)]
    if vendored:
        lines += ["", "=" * 78, "Vendored sources", "=" * 78]
        for entry in sorted(vendored, key=lambda e: e["name"].lower()):
            lines += ["", f"{entry['name']} ({entry['license']})"]
            if entry.get("commit"):
                lines.append(f"commit: {entry['commit']}")
            if entry.get("path"):
                lines.append(f"path: {entry['path']}")
            path = resolve(entry["license_file"])
            lines += ["", f"--- {path.name} ---", "", read_text(path)]
    if assets:
        lines += ["", "=" * 78, "Third-party assets", "=" * 78]
        for entry in sorted(assets, key=lambda e: e["name"].lower()):
            lines += [
                "",
                f"{entry['name']} ({entry['license']})",
                f"path: {entry['path']}",
                f"sha256: {entry['sha256']}",
            ]
            path = resolve(entry["license_file"])
            lines += ["", f"--- {path.name} ---", "", read_text(path)]
    if EMBEDDED:
        lines += ["", "=" * 78, "Embedded assets", "=" * 78]
        for title, text in EMBEDDED:
            lines += ["", title, "", text]
    return "\n".join(lines) + "\n"


def run(packages, problems, output, vendored=None, assets=None):
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    if problems:
        print(f"licence gate failed: {len(problems)} problem(s); nothing written", file=sys.stderr)
        return 1
    output.write_text(render(packages, vendored, assets), encoding="utf-8", newline="\n")
    files = sum(len(licence_files(package)) for package in packages)
    print(f"wrote {output.name}: {len(packages)} third-party crates, {files} licence files")
    return 0


def fake_package(directory, name, version, licence, licence_name=None):
    crate = directory / f"{name}-{version}"
    crate.mkdir()
    (crate / "Cargo.toml").write_text(
        f'[package]\nname = "{name}"\nversion = "{version}"\n', encoding="utf-8"
    )
    if licence_name:
        (crate / licence_name).write_text("Permission is hereby granted.\n", encoding="utf-8")
    return {
        "name": name,
        "version": version,
        "license": licence,
        "license_file": None,
        "source": "registry+https://example.invalid/index",
        "manifest_path": str(crate / "Cargo.toml"),
    }


def self_test():
    """The gate must pass licences GPL-3.0-or-later can absorb and catch the ones it cannot."""
    cases = 0

    def attempt(directory, tag, packages, tree_lines, vendored=None, ports=None, assets=None):
        metadata = directory / f"{tag}.json"
        tree = directory / f"{tag}.tree"
        output = directory / f"{tag}.txt"
        metadata.write_text(json.dumps({"packages": packages}), encoding="utf-8")
        tree.write_text("\n".join(tree_lines) + "\n", encoding="utf-8")
        cmd = ["--metadata", str(metadata), "--tree", str(tree), "--output", str(output)]
        if vendored is not None:
            vendored_path = directory / f"{tag}.vendored.json"
            vendored_path.write_text(json.dumps(vendored), encoding="utf-8")
            cmd.extend(["--vendored", str(vendored_path)])
        if ports is not None:
            cmd.extend(["--ports", str(ports)])
        if assets is not None:
            assets_path = directory / f"{tag}.assets.json"
            assets_path.write_text(json.dumps(assets), encoding="utf-8")
            cmd.extend(["--assets", str(assets_path)])
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            code = main(cmd)
        return code, stderr.getvalue(), output

    def expect(condition, message):
        if not condition:
            raise SystemExit(f"self-test failed: {message}")

    with tempfile.TemporaryDirectory() as temporary:
        directory = Path(temporary)

        gpl3 = fake_package(directory, "gpl3-dep", "1.0.0", "GPL-3.0-or-later", "LICENSE")
        code, stderr, output = attempt(directory, "gpl3", [gpl3], ["gpl3-dep v1.0.0"])
        expect(code == 0, f"a GPL-3.0-or-later crate must exit 0: {stderr}")
        cases += 1

        gpl2 = fake_package(directory, "gpl2-dep", "1.0.0", "GPL-2.0-only", "LICENSE")
        code, stderr, output = attempt(directory, "gpl2", [gpl2], ["gpl2-dep v1.0.0"])
        expect(code == 1, "a GPL-2.0-only crate must exit 1")
        expect(
            "not compatible with GPL-3.0-or-later" in stderr and "GPL-2.0-only" in stderr,
            "the failure must name the incompatible licence",
        )
        expect(not output.exists(), "a failed gate must not write the file")
        cases += 1

        either = fake_package(directory, "either-dep", "1.0.0", "GPL-2.0-only OR MIT", "LICENSE")
        code, stderr, _ = attempt(directory, "either", [either], ["either-dep v1.0.0"])
        expect(code == 0, f"an OR with a compatible branch must exit 0: {stderr}")
        cases += 1

        mit = fake_package(directory, "mit-dep", "1.0.0", "MIT", "LICENSE-MIT")
        code, stderr, output = attempt(directory, "mit", [mit], ["mit-dep v1.0.0"])
        expect(code == 0, f"a permissive crate must exit 0: {stderr}")
        text = output.read_text(encoding="utf-8")
        expect("mit-dep 1.0.0" in text and "Permission is hereby granted." in text, "the text must be reproduced")
        cases += 1

        no_file = fake_package(directory, "nofile-dep", "1.0.0", "MIT")
        code, stderr, _ = attempt(directory, "nofile", [no_file], ["nofile-dep v1.0.0"])
        expect(code == 1, "a crate with no licence file must exit 1")
        expect("no LICENSE" in stderr, "the failure must say the licence file is missing")
        cases += 1

        missing = fake_package(directory, "missing-dep", "1.0.0", None, "LICENSE")
        code, stderr, _ = attempt(directory, "missing", [missing], ["missing-dep v1.0.0"])
        expect(code == 1 and "no licence declared" in stderr, "a missing licence field must exit 1")
        cases += 1

        code, stderr, _ = attempt(directory, "ghost", [mit], ["mit-dep v1.0.0", "ghost-dep v9.9.9"])
        expect(code == 1 and "not in cargo metadata" in stderr, "an unjoined tree line must exit 1")
        cases += 1

        vendored_gpl_license = directory / "COPYING.vendored"
        vendored_gpl_license.write_text("GNU GENERAL PUBLIC LICENSE\n", encoding="utf-8")
        code, stderr, output = attempt(
            directory,
            "vendored-gpl2",
            [mit],
            ["mit-dep v1.0.0"],
            vendored=[
                {
                    "name": "gpl2-core",
                    "license": "GPL-2.0-only",
                    "license_file": str(vendored_gpl_license),
                }
            ],
        )
        expect(code == 1, "a GPL-2.0-only vendored source must exit 1")
        expect(
            "not compatible with GPL-3.0-or-later" in stderr and "GPL-2.0-only" in stderr,
            "the failure must name the vendored incompatible licence",
        )
        expect(not output.exists(), "a failed vendored gate must not write the file")
        cases += 1

        code, stderr, output = attempt(
            directory,
            "vendored-gpl3",
            [mit],
            ["mit-dep v1.0.0"],
            vendored=[
                {
                    "name": "gpl3-core",
                    "license": "GPL-3.0-or-later",
                    "license_file": str(vendored_gpl_license),
                }
            ],
        )
        expect(code == 0, f"a GPL-3.0-or-later vendored source must exit 0: {stderr}")
        cases += 1

        code, stderr, _ = attempt(
            directory,
            "vendored-nofile",
            [mit],
            ["mit-dep v1.0.0"],
            vendored=[
                {
                    "name": "isc-missing",
                    "license": "ISC",
                    "license_file": str(directory / "MISSING-LICENSE"),
                }
            ],
        )
        expect(code == 1 and "missing licence file" in stderr, "a vendored source without a licence file must exit 1")
        cases += 1

        vendored_isc_license = directory / "ISC.vendored"
        vendored_isc_license.write_text("ISC Permission to use, copy, modify.\n", encoding="utf-8")
        code, stderr, output = attempt(
            directory,
            "vendored-isc",
            [mit],
            ["mit-dep v1.0.0"],
            vendored=[
                {
                    "name": "isc-port",
                    "license": "ISC",
                    "license_file": str(vendored_isc_license),
                }
            ],
        )
        expect(code == 0, f"a permissive vendored source must exit 0: {stderr}")
        text = output.read_text(encoding="utf-8")
        expect("isc-port (ISC)" in text and "ISC Permission to use, copy, modify." in text, "the vendored notice must be reproduced")
        cases += 1

        # §8.4.1: every docs/ports.txt row becomes a licence notice, and its text is the file
        # the convention names; a row without that file fails instead of printing a bare name.
        repo = directory / "repo"
        (repo / "docs" / "third-party").mkdir(parents=True)
        manifest = repo / "docs" / "ports.txt"
        row = (
            "crates/tendy-pm | ported | PokeMini | GPL-3.0-or-later | "
            "0123456789abcdef0123456789abcdef01234567 | src/"
        )
        manifest.write_text("# temp manifest\n" + row + "\n", encoding="utf-8")
        licence = repo / "docs" / "third-party" / "pokemini-GPL-3.0-or-later.txt"
        licence.write_text("PokeMini licence text.\n", encoding="utf-8")
        code, stderr, output = attempt(
            directory, "ports-row", [mit], ["mit-dep v1.0.0"], ports=manifest
        )
        expect(code == 0, f"a ports.txt row must produce a notice: {stderr}")
        text = output.read_text(encoding="utf-8")
        expect(
            "PokeMini (GPL-3.0-or-later)" in text
            and "crates/tendy-pm" in text
            and "0123456789abcdef0123456789abcdef01234567" in text
            and "PokeMini licence text." in text,
            "a new ports.txt row must appear in the notices with its licence text",
        )
        cases += 1

        licence.unlink()
        code, stderr, _ = attempt(
            directory, "ports-nolicense", [mit], ["mit-dep v1.0.0"], ports=manifest
        )
        expect(
            code == 1 and "missing licence file" in stderr,
            "a ports.txt row without its licence text must exit 1",
        )
        cases += 1

        manifest.write_text(
            "crates/tendy-pm | ported | PokeMini | GPL-3.0-or-later\n", encoding="utf-8"
        )
        code, stderr, _ = attempt(
            directory, "ports-bad", [mit], ["mit-dep v1.0.0"], ports=manifest
        )
        expect(
            code == 1 and "six non-blank fields" in stderr,
            "a malformed ports.txt row must exit 1",
        )
        cases += 1

        # §8.4.2: assets must exist, carry a compatible licence and hash to their record.
        payload = directory / "freebios.bin"
        payload.write_bytes(b"FreeBIOS 1.3\n")
        digest = hashlib.sha256(payload.read_bytes()).hexdigest()
        asset_licence = directory / "freebios-GPL-3.0-or-later.txt"
        asset_licence.write_text("FreeBIOS licence text.\n", encoding="utf-8")
        asset = {
            "name": "FreeBIOS 1.3",
            "license": "GPL-3.0-or-later",
            "license_file": str(asset_licence),
            "path": str(payload),
            "sha256": digest,
        }
        code, stderr, output = attempt(
            directory, "asset", [mit], ["mit-dep v1.0.0"], assets=[asset]
        )
        expect(code == 0, f"a hashed asset must exit 0: {stderr}")
        text = output.read_text(encoding="utf-8")
        expect(
            "Third-party assets" in text
            and "FreeBIOS 1.3 (GPL-3.0-or-later)" in text
            and digest in text
            and "FreeBIOS licence text." in text,
            "the asset section must name the file, its hash and its licence text",
        )
        cases += 1

        for tag, broken, message in [
            ("asset-missing", dict(asset, path=str(directory / "absent.bin")), "missing file"),
            ("asset-licence", dict(asset, license="GPL-2.0-only"), "not compatible with GPL-3.0-or-later"),
            ("asset-hash", dict(asset, sha256="0" * 64), "SHA-256 does not match"),
        ]:
            code, stderr, _ = attempt(directory, tag, [mit], ["mit-dep v1.0.0"], assets=[broken])
            expect(code == 1 and message in stderr, f"a {tag} asset must exit 1: {stderr}")
            cases += 1

    print(f"self-test: ok ({cases} gate cases)")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description="Write TendyEmu's third-party licence notices.")
    parser.add_argument("--output", type=Path, default=OUTPUT, help=f"file to write (default: {OUTPUT.name})")
    parser.add_argument("--metadata", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--tree", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--vendored", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--ports", type=Path, default=PORTS, help=argparse.SUPPRESS)
    parser.add_argument("--assets", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--self-test", action="store_true", help="test the licence gate and exit")
    args = parser.parse_args(argv)

    if args.self_test:
        return self_test()
    if bool(args.metadata) != bool(args.tree):
        parser.error("--metadata and --tree must be given together")

    assets = ASSETS
    if args.assets:
        assets = json.loads(args.assets.read_text(encoding="utf-8"))

    port_problems = []
    if args.vendored:
        vendored = json.loads(args.vendored.read_text(encoding="utf-8"))
    else:
        ports, port_problems = from_ports(args.ports)
        vendored = VENDORED + ports

    if args.metadata:
        metadata = json.loads(args.metadata.read_text(encoding="utf-8"))
        packages, problems = join(args.tree.read_text(encoding="utf-8"), metadata)
    else:
        try:
            packages, problems = from_cargo()
        except (OSError, subprocess.CalledProcessError) as error:
            print(f"error: cargo failed: {error}", file=sys.stderr)
            return 1

    problems = problems + port_problems
    return run(packages, problems + gate(packages, vendored, assets), args.output, vendored, assets)


if __name__ == "__main__":
    sys.exit(main())
