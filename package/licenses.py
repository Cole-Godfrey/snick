"""prints the licence of everything that ends up in the program. takes the target as its argument."""

import json, pathlib, subprocess, sys

root = pathlib.Path(__file__).resolve().parent.parent
sys.stdout.reconfigure(encoding="utf-8")
cargo = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", sys.argv[1]]
data = json.loads(subprocess.run(cargo, cwd=root, check=True, stdout=subprocess.PIPE).stdout)

needs = {
    n["id"]: [d["pkg"] for d in n["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    for n in data["resolve"]["nodes"]
}
used, todo = set(), [data["resolve"]["root"]]
while todo:
    at = todo.pop()
    if at not in used:
        used.add(at)
        todo += needs[at]

# many parts share the same words, which are only printed once
names, texts = [], {}
for p in sorted(data["packages"], key=lambda p: p["name"]):
    if p["id"] not in used or p["source"] is None:
        continue
    names.append(f'{p["name"]} {p["version"]} ({p["license"]}) {p["repository"] or ""}')
    for f in sorted(pathlib.Path(p["manifest_path"]).parent.iterdir()):
        if f.is_file() and f.name.lower().startswith(("license", "licence", "copying", "copyright", "notice", "unlicense")):
            text = f.read_text(encoding="utf-8", errors="replace").strip()
            texts.setdefault(" ".join(text.split()), (text, []))[1].append(p["name"])
for f in sorted((root / "assets").glob("*-license.txt")):
    texts[f.name] = (f.read_text(encoding="utf-8"), [f.name.removesuffix("-license.txt")])

print("snick is under the mit licence. it is built from these parts:\n")
print("\n".join(names))
for text, by in texts.values():
    print(f"\n\n==== {', '.join(by)} ====\n\n{text}")
