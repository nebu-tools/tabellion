#!/bin/sh
# Stages a standalone release copy of the R package for CRAN-style source
# builds: copies the two unpublished engine crates into src/rust/local,
# rewrites the staged manifests to point at them, drops dev-dependencies,
# seeds the release lockfile from the workspace lock, and vendors the
# registry sources into src/rust/vendor.tar.xz for offline builds, after
# checking their licences (tools/licenses.py, which writes
# inst/COPYRIGHTS).
#
# Run from the repository root after committing the packaging files:
#   tools/stage-r.sh
# It prints the staged directory; build it with e.g.
#   R CMD build "$STAGE/tabellion"
set -eu

repo=$(pwd)
export STAGE
STAGE=$(mktemp -d)
mkdir "$STAGE/tabellion"
# Stage tracked package files only, not rustlib/target or other build output.
git archive HEAD r/tabellion |
    tar -xf - -C "$STAGE/tabellion" --strip-components=2

python3 -I - <<'PY'
import os
import re
import shutil
from pathlib import Path

repo = Path.cwd()
src = Path(os.environ["STAGE"]) / "tabellion/src"
root_manifest = (repo / "Cargo.toml").read_text()
values = dict(re.findall(r"^([\w-]+) = (.+)$", root_manifest, re.M))
values["nebu-docx"] = '{ path = "../nebu-docx" }'

for name in ("nebu-docx", "tabellion-typst"):
    original = repo / "crates" / name
    dest = src / "rust/local" / name
    shutil.copytree(original / "src", dest / "src")
    # Files the sources include at build time live beside them.
    for extra in ("typst",):
        if (original / extra).is_dir():
            shutil.copytree(original / extra, dest / extra)
    manifest = (original / "Cargo.toml").read_text().split("[dev-dependencies]")[0]
    manifest = re.sub(
        r"^([\w-]+)\.workspace = true$",
        lambda m: f"{m[1]} = {values[m[1]]}",
        manifest,
        flags=re.M,
    )
    (dest / "Cargo.toml").write_text(manifest)

manifest = src / "rustlib/Cargo.toml"
release = re.search(r"^\[profile\.release\]\n(?:[^\[\n].*\n?)*", root_manifest, re.M)
manifest.write_text(
    manifest.read_text().split("[dev-dependencies]")[0]
    .replace("../../../../crates/", "../rust/local/")
    + "\n[workspace]\n\n"
    + (release.group(0) if release else "")
)
shutil.copyfile(repo / "Cargo.lock", src / "rustlib/Cargo.lock")
PY

(
    cd "$STAGE/tabellion/src"
    # Reconcile the copied workspace lock against the standalone release graph.
    cargo metadata --format-version 1 --manifest-path rustlib/Cargo.toml >/dev/null
    cargo vendor --locked --manifest-path rustlib/Cargo.toml rust/vendor \
        > rust/vendor-config.toml
    # R CMD check wants LF line ends in C sources; cargo checks vendored
    # files against .cargo-checksum.json, so the sums are written anew.
    python3 -I - rust/vendor <<'FIX'
import hashlib, json, pathlib, sys
for crate in pathlib.Path(sys.argv[1]).iterdir():
    sums = crate / ".cargo-checksum.json"
    if not sums.exists():
        continue
    meta = json.loads(sums.read_text())
    changed = False
    for f in list(crate.rglob("*")):
        if f.suffix in (".c", ".h") and b"\r\n" in f.read_bytes():
            data = f.read_bytes().replace(b"\r\n", b"\n")
            f.write_bytes(data)
            meta["files"][str(f.relative_to(crate))] = hashlib.sha256(data).hexdigest()
            changed = True
    if changed:
        sums.write_text(json.dumps(meta))
FIX
    # Every vendored crate's licence must allow the AGPL-3.0 release; the
    # list goes in inst/COPYRIGHTS, and a crate without its licence text
    # gets one.
    python3 -I "$repo/tools/licenses.py" rust/vendor ../inst/COPYRIGHTS
    XZ_OPT="-T0" tar -C rust -cJf rust/vendor.tar.xz vendor
    rm -rf rust/vendor
)
printf '%s\n' "$STAGE/tabellion"
