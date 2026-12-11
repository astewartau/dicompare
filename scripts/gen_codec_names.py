"""Generate the list of codec names Python's codec registry accepts, for the
Rust reader: pydicom keeps a Specific Character Set term it does not know when
``codecs.lookup`` accepts it, and decodes text with that codec.

    python scripts/gen_codec_names.py crates/core/data/charsets/names.txt

Lines: ``module`` (a module of the ``encodings`` package that is a text
codec), ``!module`` (a codec that is not a text encoding: ``bytes.decode``
raises LookupError), ``alias module`` (``encodings.aliases``).
"""
import codecs
import encodings
import encodings.aliases
import pkgutil
import sys

lines = [f"# Python {sys.version.split()[0]} codec names"]
for m in sorted(x.name for x in pkgutil.iter_modules(encodings.__path__)):
    try:
        info = codecs.lookup(m)
    except LookupError:
        continue  # not a codec here (aliases; mbcs/oem off Windows)
    lines.append(m if getattr(info, "_is_text_encoding", True) else "!" + m)
for alias, module in sorted(encodings.aliases.aliases.items()):
    lines.append(f"{alias} {module}")
with open(sys.argv[1], "w") as f:
    f.write("\n".join(lines) + "\n")
