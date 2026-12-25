#!/usr/bin/env bash
# Vendor the craft-libs closure needed by the vendored WordCraft tree.
#
# WordCraft pins storytold/craft-libs at rev c09cc994... (see
# vendor/wordcraft/Cargo.toml). This script:
#   1. clones craft-libs at that exact rev,
#   2. computes the NORMAL-dependency closure (dependencies +
#      target-specific dependencies; dev-dependencies excluded) seeded
#      from every craft-* package referenced by vendor/wordcraft,
#   3. copies those crates (stripped of tests/benches/examples/*.snap)
#      into vendor/craft-libs/crates/<dir>, plus direct craft-* path
#      dependencies and the forked crates the [patch.crates-io] section
#      points at (craft-libs/vendor/<name>),
#   4. recreates the pinned Craft-libs workspace root (package metadata,
#      workspace dependencies and lints) under vendor/craft-libs,
#   5. rewrites the craft-libs git dependencies in vendor/wordcraft/Cargo.toml
#      to path dependencies.
#
# Measured at the pinned rev (run 2026-12-25): 252-crate closure ->
# 251 dirs / 115 MiB stripped crates + 8 patch forks (5.5 MiB) =
# ~120 MiB, 7,379 files under vendor/craft-libs/.
#
# NOT handled here: the [patch.crates-io] egui/winit forks point at a
# second repository (storytold/egui). A fully offline build also needs
# that clone vendored the same way; until then those patch entries stay
# git dependencies (Cargo still fetches them by pinned rev).
#
# Run when vendoring is wanted (no toolchain needed to copy; verify
# the result with cargo in a Rust-capable environment):
#     bash scripts/vendor-craft-libs.sh
# Requires: git, python3 (>=3.11, tomllib).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WC="$ROOT/vendor/wordcraft"
REV="c09cc994ba803972cbf7ae7f0c911035a6f43ce4"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

[ -f "$WC/Cargo.toml" ] || { echo "vendor/wordcraft not found — run Phase 1 vendoring first" >&2; exit 1; }

echo ">> cloning craft-libs @$REV"
git clone --quiet https://github.com/storytold/craft-libs "$TMP/craft-libs"
git -C "$TMP/craft-libs" checkout --quiet "$REV"

echo ">> computing normal-dependency closure + patch forks"
CLOSURE="$TMP/closure.txt"
PATCHDIRS="$TMP/patchdirs.txt"
CLOSURE="$CLOSURE" PATCHDIRS="$PATCHDIRS" python3 - "$TMP/craft-libs" "$WC" <<'PY'
import os, pathlib, sys
try:
    import tomllib
except ModuleNotFoundError:
    sys.exit("python3 >= 3.11 (tomllib) required")
CLROOT = pathlib.Path(sys.argv[1])
CL = CLROOT / "crates"
WC = pathlib.Path(sys.argv[2])

def deps_of(manifest):
    try:
        d = tomllib.loads(pathlib.Path(manifest).read_text())
    except Exception:
        return set()
    out = set()
    def scan(section):
        for k, v in (section or {}).items():
            if isinstance(v, str):
                out.add((k, k))
            elif isinstance(v, dict):
                out.add((k, v.get("package", k)))
    scan(d.get("dependencies"))
    scan(d.get("build-dependencies"))
    for t in (d.get("target") or {}).values():
        if isinstance(t, dict):
            scan(t.get("dependencies"))
            scan(t.get("build-dependencies"))
    return out

name2dir, crate_deps = {}, {}
for man in sorted(CL.glob("*/Cargo.toml")):
    pkg = tomllib.loads(man.read_text()).get("package", {}).get("name")
    if pkg:
        name2dir[pkg] = man.parent
        crate_deps[pkg] = {p for _, p in deps_of(man)}

wc_root = tomllib.loads((WC / "Cargo.toml").read_text())
seeds = set()
for k, v in (wc_root.get("workspace", {}).get("dependencies") or {}).items():
    if not isinstance(v, dict):
        continue
    pkg = v.get("package", k)
    git = str(v.get("git", ""))
    dep_path = str(v.get("path", ""))
    # WordCraft's own workspace dependencies include both Git-pinned
    # Craft-libs packages and direct ../craft-libs path dependencies.
    # Seed both; scanning only Git entries silently omitted packages such
    # as craft-zip, even though WordCraft members require them.
    if "storytold/craft-libs" in git or (
        dep_path.startswith("../craft-libs/") and
        (k.startswith("craft") or pkg.startswith("craft"))
    ):
        seeds.add(pkg)
for man in list(WC.glob("crates/*/Cargo.toml")) + list(WC.glob("apps/*/Cargo.toml")) + [WC / "xtask/Cargo.toml"]:
    for key, pname in deps_of(man):
        if pname.startswith("craft") or key.startswith("craft"):
            seeds.add(pname)
missing = {s for s in seeds if s not in name2dir}
if missing:
    sys.exit(f"seeds missing at pinned rev: {sorted(missing)}")

closure = set(seeds)
frontier = list(closure)
while frontier:
    cur = frontier.pop()
    for dep in crate_deps.get(cur, set()):
        if dep in name2dir and dep not in closure:
            closure.add(dep)
            frontier.append(dep)
pathlib.Path(os.environ["CLOSURE"]).write_text(
    "\n".join(f"{n}\t{name2dir[n]}" for n in sorted(closure))
)
print(f"closure: {len(closure)} crates")

# [patch.crates-io] forks that live in craft-libs/vendor/<name>.
patch = wc_root.get("patch", {}).get("crates-io", {})
rows = []
for key, v in patch.items():
    if isinstance(v, dict) and "storytold/craft-libs" in str(v.get("git", "")):
        for base in ("vendor", "crates"):
            cand = CLROOT / base / key
            if cand.is_dir():
                rows.append(f"{key}\t{cand}")
                break
        else:
            sys.exit(f"patch fork not found in craft-libs: {key}")
pathlib.Path(os.environ["PATCHDIRS"]).write_text("\n".join(rows))
print(f"patch forks: {len(rows)}")
PY

copy_stripped() {
  local src="$1" dst="$2"
  mkdir -p "$dst"
  (cd "$src" && find . \( -path './tests' -o -path './benches' -o -path './examples' -o -path './target' \) -prune -o -type f ! -name '*.snap' -print0 | while IFS= read -r -d '' f; do
     mkdir -p "$dst/$(dirname "$f")"
     cp "$f" "$dst/$f"
   done)
}

echo ">> copying stripped closure into vendor/craft-libs/crates"
mkdir -p "$ROOT/vendor/craft-libs/crates" "$ROOT/vendor/craft-libs/vendor"
while IFS=$'\t' read -r name dir; do
  copy_stripped "$dir" "$ROOT/vendor/craft-libs/crates/$(basename "$dir")"
done < "$CLOSURE"

if [ -s "$PATCHDIRS" ]; then
  echo ">> copying patch forks into vendor/craft-libs/vendor"
  while IFS=python3 - "$WC/Cargo.toml" "$CLOSURE" "$PATCHDIRS" "$WC/crates/ui-egui/Cargo.toml" <<'PY'
import pathlib, re, sys
manifest = pathlib.Path(sys.argv[1])
text = manifest.read_text()
dirs = {}
for line in pathlib.Path(sys.argv[2]).read_text().splitlines():
    if not line.strip():
        continue
    name, d = line.split("\t")
    dirs[name] = f"crates/{pathlib.Path(d).name}"
patchfile = pathlib.Path(sys.argv[3])
if patchfile.exists():
    for line in patchfile.read_text().splitlines():
        if not line.strip():
            continue
        name, d = line.split("\t")
        dirs[name] = f"vendor/{pathlib.Path(d).name}"
rev = "c09cc994ba803972cbf7ae7f0c911035a6f43ce4"
base = (
    r'(?P<key>[A-Za-z0-9_-]+) = \{ '
    r'(?:package = "(?P<pkg>[^"]+)", )?git = "https://github\.com/storytold/craft-libs", rev = "' + rev + r'"'
)
def make_repl(trailing):
    def repl(m):
        pkg = m.group("pkg") or m.group("key")
        loc = dirs.get(pkg)
        if loc is None:
            raise SystemExit(f"no vendored dir for {pkg}")
        prefix = f'package = "{m.group("pkg")}", ' if m.group("pkg") else ""
        return f'{m.group("key")} = {{ {prefix}path = "../craft-libs/{loc}"{trailing}'
    return repl
# Entries followed by more keys:  rev = "...", <rest>
text, n1 = re.subn(base + r", ", make_repl(", "), text)
# Entries ending the inline table: rev = "..." }
text, n2 = re.subn(base + r" \}", make_repl(" }"), text)
print(f"rewrote {n1 + n2} git deps in root manifest")
manifest.write_text(text)

# Direct build-dependency in crates/ui-egui/Cargo.toml (craft-fonts-build).
ui = pathlib.Path(sys.argv[4])
if ui.exists():
    t = ui.read_text()
    loc = dirs.get("craft-fonts-build")
    if loc:
        t = t.replace(
            '{ git = "https://github.com/storytold/craft-libs", rev = "' + rev + '" }',
            '{ path = "../../craft-libs/' + loc + '" }',
        ).replace(
            '{ git = "https://github.com/storytold/craft-libs", rev = "' + rev + '", features = ["subset"] }',
            '{ path = "../../craft-libs/' + loc + '", features = ["subset"] }',
        )
        ui.write_text(t)
        print("rewrote ui-egui build-dep")
PY

echo ">> done. Remaining git deps (egui fork patches) still fetch by pinned rev."
echo ">> verify in a Rust env: cargo build --manifest-path vendor/wordcraft/Cargo.toml"
\t' read -r name dir; do
    copy_stripped "$dir" "$ROOT/vendor/craft-libs/vendor/$name"
  done < "$PATCHDIRS"
fi

echo ">> writing the pinned Craft-libs workspace root"
python3 - "$TMP/craft-libs/Cargo.toml" "$ROOT/vendor/craft-libs/Cargo.toml" <<'PY'
import pathlib, re, sys

source = pathlib.Path(sys.argv[1]).read_text()
target = pathlib.Path(sys.argv[2])

def section(name):
    pattern = re.compile(r"^\[" + re.escape(name) + r"\]\s*$", re.MULTILINE)
    match = pattern.search(source)
    if not match:
        raise SystemExit(f"missing [{name}] in pinned craft-libs Cargo.toml")
    next_section = re.search(r"^\[[^\]]+\]\s*$", source[match.end():], re.MULTILINE)
    end = match.end() + next_section.start() if next_section else len(source)
    return source[match.start():end].strip()

workspace = section("workspace")
workspace = re.sub(
    r"(?m)^members\s*=.*$",
    'members = ["crates/*"]',
    workspace,
)
parts = [
    workspace,
    section("workspace.package"),
    section("workspace.dependencies"),
    section("workspace.lints.rust"),
    section("workspace.lints.cargo"),
    section("workspace.lints.clippy"),
]
target.write_text("\n\n".join(parts) + "\n")
print(f"wrote {target} with pinned workspace metadata and dependencies")
PY

echo ">> rewriting craft-libs git deps to path deps in vendor/wordcraft/Cargo.toml"
python3 - "$WC/Cargo.toml" "$CLOSURE" "$PATCHDIRS" "$WC/crates/ui-egui/Cargo.toml" <<'PY'
import pathlib, re, sys
manifest = pathlib.Path(sys.argv[1])
text = manifest.read_text()
dirs = {}
for line in pathlib.Path(sys.argv[2]).read_text().splitlines():
    if not line.strip():
        continue
    name, d = line.split("\t")
    dirs[name] = f"crates/{pathlib.Path(d).name}"
patchfile = pathlib.Path(sys.argv[3])
if patchfile.exists():
    for line in patchfile.read_text().splitlines():
        if not line.strip():
            continue
        name, d = line.split("\t")
        dirs[name] = f"vendor/{pathlib.Path(d).name}"
rev = "c09cc994ba803972cbf7ae7f0c911035a6f43ce4"
base = (
    r'(?P<key>[A-Za-z0-9_-]+) = \{ '
    r'(?:package = "(?P<pkg>[^"]+)", )?git = "https://github\.com/storytold/craft-libs", rev = "' + rev + r'"'
)
def make_repl(trailing):
    def repl(m):
        pkg = m.group("pkg") or m.group("key")
        loc = dirs.get(pkg)
        if loc is None:
            raise SystemExit(f"no vendored dir for {pkg}")
        prefix = f'package = "{m.group("pkg")}", ' if m.group("pkg") else ""
        return f'{m.group("key")} = {{ {prefix}path = "../craft-libs/{loc}"{trailing}'
    return repl
# Entries followed by more keys:  rev = "...", <rest>
text, n1 = re.subn(base + r", ", make_repl(", "), text)
# Entries ending the inline table: rev = "..." }
text, n2 = re.subn(base + r" \}", make_repl(" }"), text)
print(f"rewrote {n1 + n2} git deps in root manifest")
manifest.write_text(text)

# Direct build-dependency in crates/ui-egui/Cargo.toml (craft-fonts-build).
ui = pathlib.Path(sys.argv[4])
if ui.exists():
    t = ui.read_text()
    loc = dirs.get("craft-fonts-build")
    if loc:
        t = t.replace(
            '{ git = "https://github.com/storytold/craft-libs", rev = "' + rev + '" }',
            '{ path = "../../craft-libs/' + loc + '" }',
        ).replace(
            '{ git = "https://github.com/storytold/craft-libs", rev = "' + rev + '", features = ["subset"] }',
            '{ path = "../../craft-libs/' + loc + '", features = ["subset"] }',
        )
        ui.write_text(t)
        print("rewrote ui-egui build-dep")
PY

echo ">> done. Remaining git deps (egui fork patches) still fetch by pinned rev."
echo ">> verify in a Rust env: cargo build --manifest-path vendor/wordcraft/Cargo.toml"
