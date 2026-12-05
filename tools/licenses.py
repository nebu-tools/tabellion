"""Checks the licences of the vendored crates of the R release and writes
the list that travels with it.

    python3 -I tools/licenses.py VENDOR_DIR COPYRIGHTS_FILE

For each crate in VENDOR_DIR (as `cargo vendor` writes it) this reads the
licence expression of its Cargo.toml and checks that it allows a release
under AGPL-3.0: every crate must have one licence, or one choice among
alternatives, from the list below. A crate that ships no licence text gets
one, LICENSE, written next to its Cargo.toml, with the standard text of
the licence it is used under and its authors, and its checksum entry is
added so that cargo still accepts the vendored copy. COPYRIGHTS_FILE lists
every crate with its version, its licence, the licence it is used under,
its authors and where its licence text is. Exits with status 1 and names
the crate if a licence is missing or not on the list.
"""

import hashlib
import json
import re
import sys
import tomllib
from pathlib import Path

# Licences that allow a work under AGPL-3.0 to include the code.
COMPATIBLE = {
    "MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause",
    "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "Unicode-DFS-2016",
    "Unlicense", "0BSD", "CC0-1.0", "BSL-1.0", "MPL-2.0",
}
# The order in which a choice is made among alternatives.
PREFERRED = ["MIT", "Apache-2.0", "BSD-3-Clause", "BSD-2-Clause", "Zlib", "0BSD",
             "Unlicense", "Apache-2.0 WITH LLVM-exception", "ISC", "BSL-1.0",
             "Unicode-3.0", "CC0-1.0", "MPL-2.0"]
TEXT_FILES = ("LICENSE", "LICENCE", "COPYING", "UNLICENSE", "NOTICE")


def alternatives(expr):
    """The expression as a list of alternatives, each a list of licences
    that all apply. Handles OR, AND, WITH, parentheses and the old `/`."""
    expr = expr.replace("/", " OR ")
    tokens = re.findall(r"\(|\)|[A-Za-z0-9.+-]+", expr)
    pos = 0

    def atom():
        nonlocal pos
        if tokens[pos] == "(":
            pos += 1
            out = disj()
            pos += 1  # ")"
            return out
        name = tokens[pos]
        pos += 1
        if pos < len(tokens) and tokens[pos] == "WITH":
            name = f"{name} WITH {tokens[pos + 1]}"
            pos += 2
        return [[name]]

    def conj():
        nonlocal pos
        out = atom()
        while pos < len(tokens) and tokens[pos] == "AND":
            pos += 1
            right = atom()
            out = [a + b for a in out for b in right]
        return out

    def disj():
        nonlocal pos
        out = conj()
        while pos < len(tokens) and tokens[pos] == "OR":
            pos += 1
            out += conj()
        return out

    return disj()


def rank(choice):
    return max(PREFERRED.index(l) if l in PREFERRED else len(PREFERRED) for l in choice)


def main(vendor, out):
    texts = {}  # licence id -> standard text, taken from crates that ship it
    crates = []
    for manifest in sorted(Path(vendor).glob("*/Cargo.toml")):
        crate = manifest.parent
        meta = tomllib.loads(manifest.read_text())["package"]
        crates.append((crate, meta))
        for f in crate.iterdir():
            n = f.name.upper()
            if n in ("LICENSE-MIT", "LICENSE-APACHE", "LICENSE-ZLIB", "LICENSE-0BSD"):
                key = {"LICENSE-MIT": "MIT", "LICENSE-APACHE": "Apache-2.0",
                       "LICENSE-ZLIB": "Zlib", "LICENSE-0BSD": "0BSD"}[n]
                texts.setdefault(key, (crate.name, f.read_text(errors="replace")))
    failed = []
    lines = [
        "The R package tabellion is released under the GNU Affero General Public",
        "License, version 3 (AGPL-3.0). Its compiled code includes the Rust",
        "crates below, vendored in src/rust/vendor.tar.xz. Each is used under the",
        "licence named, which allows that inclusion; each crate's directory in",
        "the archive holds the licence text, as LICENSE when the crate did not",
        "ship one.",
        "",
    ]
    for crate, meta in crates:
        name, version = meta["name"], meta["version"]
        expr = meta.get("license")
        if not expr:
            failed.append(f"{name} {version}: no licence expression")
            continue
        choices = [c for c in alternatives(expr) if all(l in COMPATIBLE for l in c)]
        if not choices:
            failed.append(f"{name} {version}: {expr} is not on the list of compatible licences")
            continue
        chosen = min(choices, key=rank)
        shipped = sorted(f.name for f in crate.iterdir()
                         if f.name.upper().startswith(TEXT_FILES))
        if not shipped:
            parts = []
            for l in chosen:
                base = l.split(" WITH ")[0]
                if base not in texts:
                    failed.append(f"{name} {version}: ships no licence text, and none for {base} is at hand")
                    break
                source, text = texts[base]
                parts.append(f"{l}, standard text as shipped by {source}:\n\n{text}")
            else:
                authors = ", ".join(meta.get("authors", [])) or "the authors of " + name
                body = (f"{name} {version} is licensed under {expr}; it is used here under "
                        f"{' AND '.join(chosen)}.\nCopyright (c) {authors}.\n\n" + "\n\n".join(parts))
                (crate / "LICENSE").write_text(body)
                sums = crate / ".cargo-checksum.json"
                if sums.exists():
                    m = json.loads(sums.read_text())
                    m["files"]["LICENSE"] = hashlib.sha256(body.encode()).hexdigest()
                    sums.write_text(json.dumps(m))
                shipped = ["LICENSE (added)"]
        authors = ", ".join(meta.get("authors", [])) or "-"
        lines += [
            f"{name} {version}",
            f"  Licence: {expr}; used under {' AND '.join(chosen)}",
            f"  Authors: {authors}",
            f"  Source: {meta.get('repository', '-')}",
            f"  Text: {', '.join(shipped)}",
            "",
        ]
    if failed:
        print("\n".join(failed), file=sys.stderr)
        return 1
    Path(out).parent.mkdir(parents=True, exist_ok=True)
    Path(out).write_text("\n".join(lines))
    print(f"{len(crates)} crates, licences compatible with AGPL-3.0", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1], sys.argv[2]))
