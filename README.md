# dicompare

[![](img/button.png)](https://dicompare.neurodesk.org/)

**dicompare** is an open-source, vendor-independent tool for automated validation and comparison of MRI acquisition protocols using DICOM metadata. It enables researchers to determine whether imaging protocols implemented at different sites are truly equivalent, similar, or meaningfully different — a task that is currently manual, error-prone, and often infeasible in large, multi-site studies.

dicompare is a collaboration between the [Neurodesk](https://www.neurodesk.org/) and [Brainlife](https://brainlife.io/) groups.

This repository contains dicompare's core (Rust, used natively and as WebAssembly by the web app) and the Python package, which provides a command-line interface (CLI) and Python API for building, validating, and matching protocol schemas.

For the visual web and desktop application, see [**dicompare-web**](https://github.com/astewartau/dicompare-web) or use the live app at [dicompare.neurodesk.org](https://dicompare.neurodesk.org/) or [brainlife.io/dicompare](https://brainlife.io/dicompare).

---

## What dicompare Does

dicompare performs structured comparisons of DICOM files to evaluate whether imaging protocols match a target reference or schema. It works directly with DICOM metadata and does not depend on scanner manufacturer formats or proprietary exam card systems.

dicompare supports validation against:

- **Reference sessions** — JSON schema files generated from a reference MRI scanning session
- **Domain guidelines** — Flexible guidelines for specific domains (e.g. [QSM](https://doi.org/10.1002/mrm.30006), [ASL](https://doi.org/10.1002/mrm.29024), [MS/CMSC](https://doi.org/10.3174/ajnr.A7406))
- **Landmark studies** — A bundled schema library with protocols from [HCP](https://doi.org/10.1038/s41586-018-0579-z), [ABCD](https://doi.org/10.1016/j.dcn.2018.03.001), [UK Biobank](https://doi.org/10.1038/s41586-018-0579-z), and more

---

## Installation

```bash
pip install dicompare
```

On Linux, macOS and Windows (x86-64 and ARM) the wheel includes dicompare's core, written in Rust: it reads DICOM headers in parallel, groups them into acquisitions, checks them and writes test DICOMs. Reading DICOM files and checking need it. On other platforms pip installs the pure-Python package, which reads scanner protocol files and runs rules but cannot read DICOM files. Building from source needs a Rust toolchain. `load_nifti_session` needs the `nifti` extra (`pip install "dicompare[nifti]"`).

Alternatively, use the [web app](https://dicompare.neurodesk.org/) or [desktop app](https://github.com/astewartau/dicompare-web/releases) for a visual interface with no installation required.

## Command-line interface (CLI)

```bash
dicompare check SESSION --schema SCHEMA        # check a session (folders, files or zip archives)
dicompare check --each SESSION... --schema S   # one result per session, in parallel
dicompare build SESSION -o schema.json         # a schema from a reference session
dicompare inspect SESSION                      # the acquisitions dicompare finds
dicompare match SESSION                        # rank the schema library (or --schemas) for the data
dicompare protocol exam.pro -o schema.json     # a scanner protocol file as a schema
dicompare lint schema.json                     # metaschema, best practice, rule test cases (--format text|json|markdown)
dicompare library                              # the schema library
```

`SCHEMA` is a schema file or a name from the library (`--schema QSM`).

`dicompare check` pairs each schema acquisition with the data acquisition that fits it best (each used
once; a pair needs at least 30% of its field and series checks to pass) and checks every pair. Fix pairs
with `--pair "SCHEMA_ACQUISITION=DATA_ACQUISITION"` (empty after `=` to leave one unpaired). The report
goes to standard output or `-o FILE`, as text (`--format text`, the default), JSON, a standalone HTML
page (`html`) or JUnit XML (`junit`, for CI systems: one test case per check).

Exit status: **0** when every check passes, **1** when a check fails, **2** when the data or schema
cannot be read. Schema acquisitions with no matching data and data the schema does not describe are
reported but do not fail the check; add `--require-all` to fail when a schema acquisition is unmapped.

```bash
# Scanner QA over many sessions: one JSON report per line, exit 1 if any fails
dicompare check --each /data/sessions/*/ --schema protocol.json --format json -o reports.jsonl
```

## Python API

```python
import dicompare as dc

session = dc.load("/path/to/session", "more.zip")     # Session: .acquisitions, .table(), .to_frame()
schema = dc.Schema.load("QSM")                        # library name, file, dict or JSON text
report = dc.check(session, schema)                    # Report
report.passed, report.counts, report.pairing
report.to_frame()                                     # one row per check
report.save("report.html")                            # .json, .html, .xml (JUnit) or text

reference = dc.Schema.from_session(dc.load("/path/to/reference"), name="My protocol")
reference.save("protocol.json")

dc.check(session, "protocol.json", pairing={"acq-t1": "acq-mprage"})
dc.lint("protocol.json")                              # findings (dicompare.schema.LintFinding)
dc.protocol.to_schema("exam.pro")                     # .pro, .exar1, ExamCard, LxProtocol, printouts
dc.library.names()
```

Each row of `report.to_frame()` has `schema_acquisition`, `acquisition`, `kind` (`field`, `series`,
`rule`, `schema_rule` or `acquisition`), `field`, `series`, `rule_name`, `status` (`pass`, `warning`,
`fail`, `na`, `unmapped`), `message`, `value`, `expected` and `passed`.

Checks run in dicompare's Rust core (the same code the web app runs as WebAssembly), so the package, the
CLI and the web app give the same results. Schema rules run in Python.

The tutorial notebook, [`examples/dicompare_tutorial.ipynb`](examples/dicompare_tutorial.ipynb), walks
through a multisite check. To try it without data of your own,
`dicompare.examples.write_multisite_example()` writes two small synthetic sessions, one of which deviates
from the other.

### How fields are checked

- A field the data lacks (or whose values are all empty) fails, or warns for a `"severity": "warning"`
  field. Mark fields only some vendors or file formats provide `"optional": true`: missing, they are not
  applicable. A field that expects an empty value passes when it is absent.
- Schemas made from protocol files (`dc.protocol.to_schema`) mark every field outside the classic MR image
  attributes optional (derived values, vendor-specific parameters, enhanced-MR-only attributes):
  `dicompare.io.protocol_common.CLASSIC_MR_IMAGE_FIELDS` lists the ones that stay required.
- Empty values (missing, blank text, empty lists) are ignored.
- A series passes when at least one image matches all its constraints.

### Writing validation rules

Schema rules are Python run with `value` (a pandas DataFrame with one row per distinct combination of
the rule's fields; list values are tuples) and `params` (the rule's parameter values):

- `value["Count"]`: the number of images with that combination.
- `value["SliceCount"]` (when the rule lists `SliceCount` in its fields): the number of slices of that
  combination: the slices of a Siemens mosaic, else the number of distinct slice locations. Use it for
  coverage (slice thickness times slices).
- Raise `ValidationError` (fail), `ValidationWarning` (warning) or `ValidationNotApplicable`.
- `ctx` collects findings and gives plain, typed values:

```python
for row in ctx.rows:
    bvals = row["DiffusionBValues"]        # plain list, no parsing needed
    if len([b for b in bvals if b > 0]) < 2:
        ctx.error("At least two non-zero b-value shells are required")
    elif len(bvals) < 4:
        ctx.warn("Four or more b-values are recommended")
```

`pd`, `np`, `math`, `re`, `ast`, `statistics` and `as_list` are available; a few side-effect-free modules
can be imported. A schema's top-level `rules` run for every paired acquisition. Every rule should ship
`testCases`; `dicompare lint` runs them. The same rules host (`dicompare/rules_host.py`) runs rules in
Python and in the web app.

### The field registry

`dicompare.fields` is the single source of truth for per-field knowledge: canonical DICOM keywords, tags,
value types, units, allowed vocabularies, suggested tolerances, and vendor encodings (e.g. Siemens
`ucCoilCombineMode` code `2` means `"Adaptive Combine"`). The protocol importers, the schema lint, and the
[dicompare-web](https://github.com/astewartau/dicompare-web) schema editor all consume it.

```python
from dicompare.fields import get_field, check_value, validate_fields

get_field("InPlanePhaseEncodingDirection").vocabulary   # ('ROW', 'COL')
check_value("CoilCombinationMethod", 2)                  # -> [".. not in the canonical vocabulary .."]
```

Export the registry as JSON (consumed by the web schema editor) with `python -m dicompare.fields`. The Rust
core carries a copy for schema lint (`scripts/gen_field_info.py` writes it); rerun the script after changing
the registry.

DICOM dictionary lookups (`dicompare.get_tag_info`, `dicompare.dictionary`) use pydicom 2.4's dictionaries as
built into the core (`scripts/gen_dicom_dict.py`), so they need no pydicom; without the core they read the same
dictionary files (copied into the pure-Python wheel).

### The schema library

The library shipped in `dicompare/schemas` is a copy of dicompare-web's `public/schemas`, which is the
one source (it is what the web app shows and what gets DOIs). Refresh the copy with
`python scripts/sync_library.py ../dicompare-web` (`--check` reports differences).

## Links

- [dicompare Web & Desktop App](https://github.com/astewartau/dicompare-web) — Visual interface for building, viewing, and validating protocol schemas
- [Live App (Neurodesk)](https://dicompare.neurodesk.org/)
- [Live App (Brainlife)](https://brainlife.io/dicompare)
- [Report Issues](https://github.com/astewartau/dicompare/issues)
