#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""The notices a package owes for the Rust in it: every crate that is linked for a target, with its licence texts (the same text once), and
Rust's own library. For every package that is given away:
    python3 tools/notices.py TARGET OUT.txt [MANIFEST DIR...]"""
import hashlib, json, pathlib, re, struct, subprocess, sys

target, out, *where = sys.argv[1:]
root = pathlib.Path(__file__).resolve().parents[1]
# Fonts inside the crates: a crate's own licence says nothing of them. (what for, where it is from), or None for one that no program of ours has in it. A font that does
# not stand here stops this script: somebody has to look at it first.
FONTS = {
    "Cantarell-Regular.ttf": ("the window's title where the desktop leaves the title bar to the program", "https://gitlab.gnome.org/GNOME/cantarell-fonts"),
    "Inter-VariableFont.ttf": None,
}
crates, texts, bare = {}, {}, []
for d in map(pathlib.Path, where or [root]):
    member = ["-p", "ah-player"] if (d / "app/ah-player").exists() else []
    linked = set()
    tree = subprocess.run(["cargo", "tree", *member, "-e", "normal,no-proc-macro", "--target", target, "--prefix", "none", "--format", "{p}"],
                          cwd=d, capture_output=True, text=True, check=True).stdout
    for line in tree.splitlines():
        m = re.match(r"(\S+) v(\S+)", line)
        linked.add((m[1], m[2])) if m else None
    meta = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1", "--filter-platform", target], cwd=d, capture_output=True, text=True, check=True).stdout)
    for p in meta["packages"]:
        # (ours have no source; a copy of another's with our changes lies in third_party)
        if (p["name"], p["version"]) in linked and (p["source"] or "/third_party/" in p["manifest_path"]):
            crates[p["name"], p["version"]] = p
for (name, version), p in sorted(crates.items()):
    d = pathlib.Path(p["manifest_path"]).parent
    files = sorted(f for f in d.iterdir() if f.is_file() and re.match(r"(licen[sc]e|copying|copyright|notice|unlicense)", f.name, re.I))
    if p.get("license_file") and (d / p["license_file"]).is_file() and (d / p["license_file"]) not in files:
        files.append(d / p["license_file"])
    label = f"{name} {version} ({p['license'] or 'its own licence'})"
    if not files:
        bare.append(f"{label}, by {', '.join(p['authors']) or 'its authors'}: {p['repository'] or p['homepage'] or 'https://crates.io/crates/' + name}")
    for f in files:
        t = f.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
        key = hashlib.sha256(re.sub(r"\s+", " ", t).encode()).hexdigest()
        texts.setdefault(key, (t, []))[1].append(label)
def copyright_of(d):
    """What a font says of itself, in its table of names: the first entry, for Windows (platform 3)."""
    at = next(o for t, o in (struct.unpack(">4s4xI", d[k:k + 12]) for k in range(12, 12 + 16 * struct.unpack(">H", d[4:6])[0], 16)) if t == b"name")
    count, words = struct.unpack(">HH", d[at + 2:at + 6])
    for k in range(at + 6, at + 6 + 12 * count, 12):
        platform, _, _, what, long, off = struct.unpack(">6H", d[k:k + 12])
        if (platform, what) == (3, 0):
            text = d[at + words + off:at + words + off + long].decode("utf-16-be")
            return text.replace("\r", "").split("This Font Software")[0].strip()
    sys.exit("notices.py: a font without a line about its makers")


ofl = (root / "app/ah-player/ui/fonts/Manrope-OFL.txt").read_text(encoding="utf-8")
ofl = ofl[ofl.index("This Font Software is licensed under the SIL Open Font License"):].strip()
listed = []
for (name, version), p in sorted(crates.items()):
    home = pathlib.Path(p["manifest_path"]).parent
    for f in sorted(home.rglob("*")):
        inside = f.relative_to(home).parts
        if f.suffix.lower() not in (".ttf", ".otf", ".ttc", ".pfb", ".woff", ".woff2") or {"tests", "examples", "benches"} & set(inside[:-1]):
            continue
        if f.name not in FONTS:
            sys.exit(f"notices.py: a font nobody has looked at yet: {f}")
        if FONTS[f.name]:
            why, at = FONTS[f.name]; who = copyright_of(f.read_bytes())
            label = f"the font {f.stem.split('-')[0]} (in {name} {version}): {why}"
            listed.append(f"- {label}: SIL Open Font License 1.1, {at}")
            texts[f.name] = (f"{who}\n\n{ofl}", [label])
sysroot = pathlib.Path(subprocess.run(["rustc", "--print", "sysroot"], cwd=root, capture_output=True, text=True, check=True).stdout.strip())
rust = sysroot / "share/doc/rust"
library = rust / "COPYRIGHT-library.html"
if not library.exists():
    sys.exit(f"notices.py: no {library}: Rust's own notices are owed too")
import html
plain = html.unescape(re.sub(r"<[^>]+>", "", re.sub(r"(?s)<(style|script|head).*?</\1>", "", library.read_text(encoding="utf-8"))))
plain = re.sub(r"\n\s*\n\s*(\n\s*)+", "\n\n", plain).strip()
line = "=" * 100
with open(out, "w", encoding="utf-8", newline="\n") as f:
    f.write(f"The Rust crates in this program ({len(crates)}), their licences, and Rust's own library. Where a crate offers a choice of licences, any of them.\n\n")
    f.write("\n".join(f"- {n} {v}: {p['license'] or 'its own licence, below'}" for (n, v), p in sorted(crates.items())) + "\n")
    if listed:
        f.write("\nFonts in them:\n" + "\n".join(listed) + "\n")
    if bare:
        f.write("\nThese carry no licence text of their own; the usual text of the licence named applies:\n" + "\n".join("- " + b for b in bare) + "\n")
    for t, who in sorted(texts.values(), key=lambda x: x[1]):
        f.write(f"\n{line}\n{', '.join(sorted(set(who)))}\n{line}\n\n{t}\n")
    f.write(f"\n{line}\nRust's standard library\n{line}\n\n{plain}\n")
print(f"{len(crates)} crates, {len(texts)} texts, {len(bare)} without one: {out}")
