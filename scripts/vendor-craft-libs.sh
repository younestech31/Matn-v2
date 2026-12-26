#!/usr/bin/env bash
# Rebuild the exact Craft-libs dependency closure used by the pinned WordCraft tree.
#
# This script vendors normal + build dependencies (not dev-dependencies),
# including test/bench/example sources needed to keep explicit Cargo targets
# parseable. Only build output is omitted; workspace metadata is recreated
# from the pinned source and Git dependencies are rewritten to local paths.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WC="$ROOT/vendor/wordcraft"
CL_OUT="$ROOT/vendor/craft-libs"
REV="c09cc994ba803972cbf7ae7f0c911035a6f43ce4"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

[ -f "$WC/Cargo.toml" ] || {
  echo "vendor/wordcraft not found — run Phase 1 vendoring first" >&2
  exit 1
}

echo ">> cloning craft-libs @$REV"
git clone --quiet https://github.com/storytold/craft-libs "$TMP/craft-libs"
git -C "$TMP/craft-libs" checkout --quiet "$REV"

echo ">> computing normal/build dependency closure"
CLOSURE="$TMP/closure.tsv"
PATCHDIRS="$TMP/patchdirs.tsv"
CLOSURE="$CLOSURE" PATCHDIRS="$PATCHDIRS" python3 - "$TMP/craft-libs" "$WC" <<'PY'
import os
import pathlib
import sys
import tomllib

cl_root = pathlib.Path(sys.argv[1])
wc_root_dir = pathlib.Path(sys.argv[2])
cl_crates = cl_root / "crates"
wc_manifest = tomllib.loads((wc_root_dir / "Cargo.toml").read_text())

def dependencies_of(manifest_path):
    try:
        doc = tomllib.loads(pathlib.Path(manifest_path).read_text())
    except Exception:
        return set()
    found = set()

    def scan(section):
        for key, value in (section or {}).items():
            if isinstance(value, str):
                found.add((key, key))
            elif isinstance(value, dict):
                found.add((key, value.get("package", key)))

    for section_name in ("dependencies", "build-dependencies"):
        scan(doc.get(section_name))
    for target in (doc.get("target") or {}).values():
        if isinstance(target, dict):
            for section_name in ("dependencies", "build-dependencies"):
                scan(target.get(section_name))
    return found

name_to_dir = {}
dependencies = {}
for manifest in sorted(cl_crates.glob("*/Cargo.toml")):
    package = tomllib.loads(manifest.read_text()).get("package", {}).get("name")
    if package:
        name_to_dir[package] = manifest.parent
        dependencies[package] = {
            package_name for _, package_name in dependencies_of(manifest)
        }

seeds = set()
for key, value in (wc_manifest.get("workspace", {}).get("dependencies") or {}).items():
    if not isinstance(value, dict):
        continue
    package = value.get("package", key)
    git_url = str(value.get("git", ""))
    local_path = str(value.get("path", ""))
    if "storytold/craft-libs" in git_url or (
        local_path.startswith("../craft-libs/")
        and (key.startswith("craft") or package.startswith("craft"))
    ):
        seeds.add(package)

    # Resolve every explicit ../craft-libs path from the filesystem too.
    # The path is relative to the WordCraft workspace root, not this script.
    if local_path.startswith("../craft-libs/"):
        relative_source = pathlib.Path(local_path).parts[2:]
        source_manifest = cl_root.joinpath(*relative_source, "Cargo.toml")
        if source_manifest.is_file():
            resolved_package = tomllib.loads(source_manifest.read_text()).get("package", {}).get("name")
            if resolved_package:
                name_to_dir.setdefault(resolved_package, source_manifest.parent)
                seeds.add(resolved_package)
            else:
                raise SystemExit(f"Craft-libs path has no package name: {local_path}")

# Catch craft-* dependencies declared directly in individual WordCraft crates,
# including build dependencies (for example craft-fonts-build).
for manifest in (
    list(wc_root_dir.glob("crates/*/Cargo.toml"))
    + list(wc_root_dir.glob("apps/*/Cargo.toml"))
    + [wc_root_dir / "xtask/Cargo.toml"]
):
    if not manifest.exists():
        continue
    for key, package in dependencies_of(manifest):
        if (key.startswith("craft") or package.startswith("craft")) and package in name_to_dir:
            seeds.add(package)

missing = sorted(seed for seed in seeds if seed not in name_to_dir)
if missing:
    raise SystemExit(f"Craft-libs seeds missing at pinned revision: {missing}")

closure = set(seeds)
frontier = list(seeds)
while frontier:
    package = frontier.pop()
    for dependency in dependencies.get(package, set()):
        if dependency in name_to_dir and dependency not in closure:
            closure.add(dependency)
            frontier.append(dependency)

pathlib.Path(os.environ["CLOSURE"]).write_text(
    "\n".join(f"{name}\t{name_to_dir[name]}" for name in sorted(closure)) + "\n"
)
print(f"closure: {len(closure)} crates")
for required in ("craft-zip", "craft-docx", "craft-codepage", "craft-fonts-build"):
    print(f"required {required}: {'included' if required in closure else 'not in selected closure'}")

# Every vendor/* directory listed by the pinned Craft-libs workspace is
# part of the path-dependency closure, even when the dependency is only
# optional or referenced by another vendored crate (e.g. bzip2-rs).
pinned_workspace = tomllib.loads((cl_root / "Cargo.toml").read_text()).get("workspace", {})
patch_rows = []
seen_patch_packages = set()
for relative in pinned_workspace.get("exclude", []) or []:
    if not isinstance(relative, str) or not relative.startswith("vendor/"):
        continue
    candidate = cl_root / relative
    if not candidate.is_dir():
        raise SystemExit(f"pinned Craft-libs vendor directory missing: {relative}")
    manifest = candidate / "Cargo.toml"
    if not manifest.is_file():
        raise SystemExit(f"pinned Craft-libs vendor manifest missing: {relative}/Cargo.toml")
    package = tomllib.loads(manifest.read_text()).get("package", {}).get("name")
    if not package:
        raise SystemExit(f"no package name in pinned Craft-libs vendor manifest: {relative}")
    if package not in seen_patch_packages:
        patch_rows.append(f"{package}\t{candidate}")
        seen_patch_packages.add(package)

# Also copy Craft-libs Git patch forks when present in WordCraft's patch table.
patches = wc_manifest.get("patch", {}).get("crates-io", {}) or {}
for name, value in patches.items():
    if not isinstance(value, dict):
        continue
    if "storytold/craft-libs" not in str(value.get("git", "")):
        continue
    for base in ("vendor", "crates"):
        candidate = cl_root / base / name
        if candidate.is_dir():
            if name not in seen_patch_packages:
                patch_rows.append(f"{name}\t{candidate}")
                seen_patch_packages.add(name)
            break
    else:
        raise SystemExit(f"Craft-libs patch crate missing at pinned revision: {name}")
pathlib.Path(os.environ["PATCHDIRS"]).write_text("\n".join(patch_rows) + "\n")
print(f"pinned vendor/patch directories: {len(patch_rows)}")
PY

copy_crate_tree() {
  local src="$1"
  local dst="$2"
  mkdir -p "$dst"
  # One recursive copy is substantially faster than spawning mkdir/cp for
  # every source file across hundreds of vendored crates. Preserve test
  # fixtures, examples, symlinks and permissions; drop only build output.
  cp -a "$src"/. "$dst"/
  find "$dst" -type d -name target -prune -exec rm -rf {} +
}

echo ">> copying dependency crates into vendor/craft-libs/crates"
mkdir -p "$CL_OUT/crates" "$CL_OUT/vendor"
while IFS=$'\t' read -r name source_dir; do
  [ -n "$name" ] || continue
  copy_crate_tree "$source_dir" "$CL_OUT/crates/$(basename "$source_dir")"
done < "$CLOSURE"

if [ -s "$PATCHDIRS" ]; then
  echo ">> copying Craft-libs patch forks"
  while IFS=$'\t' read -r name source_dir; do
    [ -n "$name" ] || continue
    copy_crate_tree "$source_dir" "$CL_OUT/vendor/$name"
  done < "$PATCHDIRS"
fi

echo ">> writing pinned Craft-libs workspace root"
python3 - "$TMP/craft-libs/Cargo.toml" "$CL_OUT/Cargo.toml" <<'PY'
import pathlib
import re
import sys

source = pathlib.Path(sys.argv[1]).read_text()
target = pathlib.Path(sys.argv[2])

def section(name):
    match = re.search(
        r"^\[" + re.escape(name) + r"\]\s*$",
        source,
        re.MULTILINE,
    )
    if not match:
        raise SystemExit(f"missing [{name}] in pinned craft-libs Cargo.toml")
    following = re.search(r"^\[[^\]]+\]\s*$", source[match.end():], re.MULTILINE)
    end = match.end() + following.start() if following else len(source)
    return source[match.start():end].strip()

workspace = re.sub(
    r"(?m)^members\s*=.*$",
    'members = ["crates/*"]',
    section("workspace"),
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
print(f"wrote {target} with exact pinned workspace metadata")
PY

echo ">> rewriting Craft-libs Git dependencies to local paths"
python3 - "$WC/Cargo.toml" "$CLOSURE" "$PATCHDIRS" "$WC/crates/ui-egui/Cargo.toml" <<'PY'
import pathlib
import re
import sys

manifest = pathlib.Path(sys.argv[1])
text = manifest.read_text()
locations = {}
for line in pathlib.Path(sys.argv[2]).read_text().splitlines():
    if not line.strip():
        continue
    package, source_dir = line.split("\t")
    locations[package] = f"crates/{pathlib.Path(source_dir).name}"

for line in pathlib.Path(sys.argv[3]).read_text().splitlines():
    if not line.strip():
        continue
    package, source_dir = line.split("\t")
    locations[package] = f"vendor/{pathlib.Path(source_dir).name}"

revision = "c09cc994ba803972cbf7ae7f0c911035a6f43ce4"
pattern = (
    r'(?P<key>[A-Za-z0-9_-]+) = \{ '
    r'(?:package = "(?P<package>[^"]+)", )?'
    r'git = "https://github\.com/storytold/craft-libs", rev = "'
    + revision
    + r'"'
)

def replacement(suffix):
    def replace(match):
        package = match.group("package") or match.group("key")
        location = locations.get(package)
        if location is None:
            raise SystemExit(f"no vendored directory for {package}")
        package_prefix = (
            f'package = "{match.group("package")}", '
            if match.group("package")
            else ""
        )
        return (
            f'{match.group("key")} = {{ {package_prefix}'
            f'path = "../craft-libs/{location}"{suffix}'
        )
    return replace

text, first = re.subn(pattern + r", ", replacement(", "), text)
text, second = re.subn(pattern + r" \}", replacement(" }"), text)
manifest.write_text(text)
print(f"rewrote {first + second} Craft-libs Git dependencies")

# ui-egui used a direct Craft-libs build dependency in some pins.
ui_manifest = pathlib.Path(sys.argv[4])
if ui_manifest.exists():
    ui_text = ui_manifest.read_text()
    original_ui_text = ui_text
    fonts_build = locations.get("craft-fonts-build")
    if fonts_build:
        old_plain = (
            '{ git = "https://github.com/storytold/craft-libs", '
            f'rev = "{revision}" }}'
        )
        old_subset = (
            '{ git = "https://github.com/storytold/craft-libs", '
            f'rev = "{revision}", features = ["subset"] }}'
        )
        new_plain = f'{{ path = "../../../craft-libs/{fonts_build}" }}'
        new_subset = (
            f'{{ path = "../../../craft-libs/{fonts_build}", '
            'features = ["subset"] }'
        )
        ui_text = ui_text.replace(old_subset, new_subset)
        ui_text = ui_text.replace(old_plain, new_plain)
        # Normalize the bad two-level path left by earlier vendor-script runs.
        # ui-egui lives at vendor/wordcraft/crates/ui-egui, so three
        # parent traversals are required to reach vendor/craft-libs.
        ui_text = ui_text.replace(
            'path = "../../craft-libs/',
            'path = "../../../craft-libs/',
        )
        if ui_text == original_ui_text and "craft-fonts-build" in ui_text:
            if 'path = "../../../craft-libs/' not in ui_text:
                raise SystemExit("ui-egui craft-fonts-build path was not normalized")
        if ui_text != original_ui_text:
            ui_manifest.write_text(ui_text)
            print("normalized ui-egui craft-fonts-build path")
PY

echo ">> Craft-libs vendoring complete"
echo ">> validate with: cargo check --manifest-path vendor/wordcraft/Cargo.toml"
