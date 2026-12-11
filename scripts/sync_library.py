"""Copy the schema library from dicompare-web into the package.

dicompare-web's ``public/schemas`` is the one source of the library (it is
what the web app shows and what gets DOIs). The package ships a copy in
``dicompare/schemas`` for ``dicompare.library`` and the command line; this
script refreshes it, and with ``--check`` only reports differences (exit 1).

    python scripts/sync_library.py ../dicompare-web
    python scripts/sync_library.py ../dicompare-web --check
"""
import filecmp
import json
import os
import shutil
import sys

here = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "dicompare", "schemas")
web = os.path.join(sys.argv[1], "public", "schemas")
check = "--check" in sys.argv[2:]

with open(os.path.join(web, "index.json")) as f:
    files = [os.path.basename(p) for p in json.load(f)]
index = json.dumps(files, indent=2) + "\n"
diff = []
for name in files:
    a, b = os.path.join(web, name), os.path.join(here, name)
    if not os.path.exists(b) or not filecmp.cmp(a, b, shallow=False):
        diff.append(name)
        if not check:
            shutil.copyfile(a, b)
stale = [n for n in os.listdir(here) if n.endswith(".json") and n != "index.json" and n not in files]
for name in stale:
    diff.append(f"{name} (not in the library)")
    if not check:
        os.remove(os.path.join(here, name))
with open(os.path.join(here, "index.json")) as f:
    if f.read() != index:
        diff.append("index.json")
        if not check:
            with open(os.path.join(here, "index.json"), "w") as g:
                g.write(index)
print(("Differs from dicompare-web: " if check else "Updated: ") + (", ".join(diff) or "nothing"))
sys.exit(1 if check and diff else 0)
