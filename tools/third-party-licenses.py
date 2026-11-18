#!/usr/bin/env python3
"""Write the licence notices of everything linked into a bitcoindtop release binary.

    python3 -I tools/third-party-licenses.py --target x86_64-unknown-linux-musl --out FILE

A release binary is linked statically, so it carries the code of every crate in its runtime tree,
of the Rust standard library and of musl libc. Their licences (MIT, Apache-2.0, Zlib and the like)
ask that their copyright notices travel with the binary; this script collects them into one text
file for the release archive. The release workflow runs it for each target, and CI
runs it too, so a new crate whose package has no licence file fails a pull request, not a release.

It asks `cargo metadata --locked` for the tree of the given target, keeps the crates reached
through normal dependencies (not build or dev ones, and nothing behind a procedural macro, which
runs in the compiler and isn't linked), and copies every licence file each package ships, each
distinct text once. The standard library's notices are a file of the Rust toolchain itself, which
the release workflow copies beside this one; musl's is `tools/licenses/musl-COPYRIGHT`.

Nothing here reaches the network beyond what cargo needs to read the locked packages, and no local
path is written to the output. Only the Python standard library is used.
"""

import argparse
import json
import os
import subprocess
import sys

# A package's licence texts: files whose name starts with one of these, in any case.
LICENCE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")
# Larger than any licence file; a bigger one is a mistake, not a licence.
MAX_BYTES = 256 * 1024
# The width of the rule between sections.
RULE = "=" * 78


def fail(message):
    """Stops with a message: a missing notice must fail the build that would ship without it."""
    sys.exit(f"third-party-licenses: {message}")


def metadata(target):
    """The resolved dependency graph for `target`, exactly as Cargo.lock pins it."""
    command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]
    try:
        done = subprocess.run(command, check=True, capture_output=True, text=True)
    except (OSError, subprocess.CalledProcessError) as error:
        fail(f"cargo metadata failed: {getattr(error, 'stderr', '') or error}")
    return json.loads(done.stdout)


def split(graph):
    """The packages linked into the binary, and those used only by procedural macros."""
    packages = {package["id"]: package for package in graph["packages"]}
    nodes = {node["id"]: node for node in graph["resolve"]["nodes"]}
    root = graph["resolve"]["root"]
    linked, macros = set(), set()

    def walk(package_id, behind_macro):
        package = packages[package_id]
        is_macro = behind_macro or any("proc-macro" in target["kind"] for target in package["targets"])
        seen = macros if is_macro else linked
        if package_id in seen:
            return
        seen.add(package_id)
        for dependency in nodes[package_id]["deps"]:
            # `kind` is null for a normal dependency, "build" or "dev" for the others.
            if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
                walk(dependency["pkg"], is_macro)

    walk(root, False)
    linked.discard(root)

    def by_name(ids):
        return sorted((packages[i] for i in ids), key=lambda package: (package["name"], package["version"]))

    return by_name(linked), by_name(macros - linked)


def licence_files(package):
    """The licence texts a package ships, as (file name, text) pairs."""
    folder = os.path.dirname(package["manifest_path"])
    label = f"{package['name']} {package['version']}"
    names = sorted(name for name in os.listdir(folder) if name.upper().startswith(LICENCE_PREFIXES))
    texts = []
    for name in names:
        path = os.path.join(folder, name)
        if not os.path.isfile(path) or os.path.islink(path):
            continue
        if os.path.getsize(path) > MAX_BYTES:
            fail(f"{label}: {name} is larger than {MAX_BYTES} bytes")
        with open(path, encoding="utf-8", errors="replace") as file:
            # The same text often differs only in line endings or trailing blanks between crates.
            text = "\n".join(line.rstrip() for line in file.read().replace("\r\n", "\n").split("\n")).strip()
        if text:
            texts.append((name, text))
    if not texts:
        fail(f"{label} ships no licence file: add its notice by hand before releasing")
    return texts


def table(packages):
    """One line per package: name, version, licence and where it comes from."""
    lines = []
    for package in packages:
        if not package.get("license"):
            fail(f"{package['name']} {package['version']} names no licence")
        lines.append(f"  {package['name']} {package['version']}  ({package['license']})")
        if package.get("authors"):
            # Names only: each package keeps its authors' addresses; a list of credits needs none.
            lines.append("      by " + ", ".join(author.split(" <")[0] for author in package["authors"]))
        if package.get("repository"):
            lines.append(f"      {package['repository']}")
    return lines


def report(target, linked, macros, musl):
    """The whole file, as a list of lines."""
    out = [
        "bitcoindtop: third-party licences",
        "",
        f"The bitcoindtop binary for {target} is linked statically.",
        "Besides bitcoindtop's own code (MIT, see LICENSE) it contains the code of:",
        "",
        f"  - the {len(linked)} Rust crates listed below, each under the licence named beside it;",
        "  - the Rust standard library (MIT OR Apache-2.0, The Rust Project Developers) and the",
        "    libraries it builds on: their notices are in RUST-STD-COPYRIGHT.html, beside this file;",
        "  - musl libc (MIT): its notice is at the end of this file.",
        "",
        "Where a crate offers a choice of licences, bitcoindtop uses it under the MIT licence when",
        "that is one of them, and otherwise under the Apache License 2.0.",
        "",
        RULE,
        "Crates in the binary",
        RULE,
        "",
    ]
    out += table(linked)
    out += [
        "",
        RULE,
        "Crates used only while building",
        RULE,
        "",
        "These run inside the compiler, as procedural macros and their own dependencies, and none of",
        "their code is in the binary. They are named here in thanks:",
        "",
    ]
    out += table(macros)

    # Each distinct text once, with every crate and file it stands for.
    users = {}
    for package in linked:
        for name, text in licence_files(package):
            users.setdefault(text, []).append(f"{package['name']} {package['version']} ({name})")
    out += ["", RULE, "Licence texts of the crates in the binary", RULE]
    for text, used_by in sorted(users.items(), key=lambda item: (item[1][0], item[0])):
        out += ["", "-" * 78, "From: " + used_by[0]]
        out += [f"      {user}" for user in used_by[1:]]
        out += ["-" * 78, "", text]

    out += ["", RULE, "musl libc", RULE, "", musl.strip(), ""]
    return out


def main():
    """Reads the options, collects the notices and writes the file."""
    parser = argparse.ArgumentParser(description="Collect the licence notices of a bitcoindtop release binary.")
    parser.add_argument("--target", required=True, help="the Rust target the binary is built for")
    parser.add_argument("--out", required=True, help="the file to write")
    options = parser.parse_args()

    here = os.path.dirname(os.path.abspath(__file__))
    with open(os.path.join(here, "licenses", "musl-COPYRIGHT"), encoding="utf-8") as file:
        musl = file.read()
    linked, macros = split(metadata(options.target))
    if not linked:
        fail("no crates found: the dependency graph can't be right")
    lines = report(options.target, linked, macros, musl)
    with open(options.out, "w", encoding="utf-8", newline="\n") as file:
        file.write("\n".join(lines))
    print(f"third-party-licenses: {len(linked)} crates in the binary, {len(macros)} used while building")


if __name__ == "__main__":
    main()
