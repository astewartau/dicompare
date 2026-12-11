"""dicompare's Python API (1.0): load sessions, check them against schemas.

    import dicompare as dc

    session = dc.load("session/", "more.zip")      # Session
    schema = dc.Schema.load("QSM")                  # library name, path, dict or JSON text
    report = dc.check(session, schema)              # Report
    report.passed, report.counts, report.to_frame(), report.to_json()

Validation runs in dicompare's Rust core (the same code the web app runs as
WebAssembly); schema rules run in Python (``dicompare.rules_host``).
"""

import io
import json
import os
import zipfile
from pathlib import Path
from typing import Any, Dict, Iterable, List, Optional, Union

import pandas as pd

from . import rules_host

PathLike = Union[str, os.PathLike]

#: Statuses that fail a report.
FAILING = ("fail",)


def _native():
    """The compiled core. Checking always uses it (DICOMPARE_NO_NATIVE only
    switches reading and grouping to Python): there is no Python validator."""
    try:
        from . import _native as native
    except ImportError:
        native = None
    if native is None or not hasattr(native, "check_data"):
        raise ImportError(
            "Checking needs dicompare's compiled core (dicompare._native), which this "
            "installation does not have. Install a dicompare wheel for your platform."
        )
    return native


# ---------------------------------------------------------------------------
# Sessions
# ---------------------------------------------------------------------------

class Session:
    """DICOM images grouped into acquisitions, series and runs.

    ``frame`` has one row per image (every field the reader found) plus the
    ``Acquisition``, ``Series`` and ``RunNumber`` columns.
    """

    def __init__(self, frame: pd.DataFrame, files: int = 0):
        if "Acquisition" not in frame.columns:
            from .session import assign_acquisition_and_run_numbers

            frame = assign_acquisition_and_run_numbers(frame)
        self.frame = frame
        self.files = files
        self._data = None

    def __repr__(self):
        return f"<Session: {len(self.frame)} images, {len(self.acquisitions)} acquisitions>"

    @property
    def acquisitions(self) -> List[str]:
        """Acquisition names, as the web app shows them."""
        return [ui for ui, _ in self._check_data().ui_names()]

    def to_frame(self) -> pd.DataFrame:
        """One row per image."""
        return self.frame.copy()

    def table(self) -> pd.DataFrame:
        """The acquisition table: one row per acquisition with its image and
        series counts and the settings every image shares."""
        from .config import DEFAULT_DICOM_FIELDS

        rows = []
        names = dict((a, ui) for ui, a in self._check_data().ui_names())
        for acq, df in self.frame.groupby("Acquisition", sort=True):
            row = {"Acquisition": names.get(acq, acq), "Images": len(df),
                   "Series": df["Series"].nunique() if "Series" in df else 1}
            for f in DEFAULT_DICOM_FIELDS:
                if f in df.columns:
                    vals = df[f].dropna()
                    uniq = vals.map(lambda v: json.dumps(v, default=str) if isinstance(v, (list, tuple)) else v).unique()
                    if len(uniq) == 1:
                        v = vals.iloc[0]
                        row[f] = list(v) if isinstance(v, tuple) else v
            rows.append(row)
        return pd.DataFrame(rows)

    def _check_data(self):
        if self._data is None:
            native = _native()
            df = self.frame
            cols = []
            for c in df.columns:
                if c in ("Acquisition",):
                    continue
                s = df[c]
                cols.append((str(c), str(s.dtype), list(s.astype(object))))
            self._data = native.check_data(len(df), cols, [str(a) for a in df["Acquisition"]])
        return self._data


def _build_schema_native(frame: pd.DataFrame, fields: Optional[List[str]]) -> Optional[Dict[str, Any]]:
    """``make_json_serializable(build_schema(frame, fields))`` from dicompare's
    compiled core (acquisitions are assigned as ``build_schema`` assigns them),
    or None to run the pandas code (counted in ``grouping_fallbacks``)."""
    from .config import DEFAULT_SETTINGS_FIELDS
    from .session import assign_acquisition_and_run_numbers
    from .session.acquisition import _count_fallback, grouping_native

    nat = grouping_native()
    if nat is None or not hasattr(nat, "build_schema") or frame.empty:
        return None
    reference = fields or [f for f in DEFAULT_SETTINGS_FIELDS if f in frame.columns]
    df = assign_acquisition_and_run_numbers(frame.copy())
    if df.columns.has_duplicates:
        return None
    available = [f for f in reference if f in df.columns]
    columns = [(c, str(df[c].dtype), df[c].tolist()) for c in dict.fromkeys(available)]
    status, text = nat.build_schema(len(df), columns, [str(a) for a in df["Acquisition"]], available)
    if status == 0:
        return json.loads(text)
    if status == 1:
        raise ValueError(text)
    _count_fallback(f"schema: {text}")
    return None


def _walk(path: Path) -> Iterable[Path]:
    if path.is_dir():
        for root, _, files in os.walk(path):
            for f in sorted(files):
                yield Path(root) / f
    else:
        yield path


def load(*paths: PathLike, threads: Optional[int] = None, show_progress: bool = False) -> Session:
    """Read DICOM files from folders (any depth), single files and zip archives
    into a Session. Files that are not DICOM images are skipped."""
    import asyncio

    from .data_utils import prepare_session_dataframe
    from .io.dicom import _load_items

    if not paths:
        raise ValueError("Give at least one folder, file or zip archive.")
    files: List[str] = []
    blobs: Dict[str, bytes] = {}
    for p in paths:
        p = Path(p)
        if not p.exists():
            raise FileNotFoundError(f"No such file or folder: {p}")
        for f in _walk(p):
            if f.suffix.lower() == ".zip" and zipfile.is_zipfile(f):
                with zipfile.ZipFile(f) as z:
                    for info in z.infolist():
                        if not info.is_dir():
                            blobs[f"{f}/{info.filename}"] = z.read(info)
            else:
                files.append(str(f))

    async def run():
        items = []
        if files:
            items += await _load_items(files, False, True, 1, None, show_progress, "Loading DICOM files")
        if blobs:
            items += await _load_items(list(blobs.items()), True, True, 1, None, show_progress, "Loading DICOM bytes")
        return items

    try:
        asyncio.get_running_loop()
        import concurrent.futures

        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as ex:
            items = ex.submit(asyncio.run, run()).result()
    except RuntimeError:
        items = asyncio.run(run())
    rows = []
    for item in items:
        if item is None:
            continue
        rows.extend(item if isinstance(item, list) else [item])
    if not rows:
        raise ValueError("No DICOM images found in " + ", ".join(str(p) for p in paths))
    del threads  # reading uses all cores in the Rust reader
    return Session(prepare_session_dataframe(rows), files=len(files) + len(blobs))


# ---------------------------------------------------------------------------
# Schemas
# ---------------------------------------------------------------------------

class Schema:
    """A dicompare schema (the JSON format of the schema library)."""

    def __init__(self, data: Dict[str, Any], source: Optional[str] = None, validate: bool = True):
        if validate:
            from .io import validate_schema

            validate_schema(data)
        self.data = data
        self.source = source

    def __repr__(self):
        return f"<Schema {self.name!r} {self.version or ''}: {len(self.acquisitions)} acquisitions>"

    @property
    def name(self) -> str:
        return self.data.get("name", "")

    @property
    def version(self) -> Optional[str]:
        v = self.data.get("version")
        return None if v is None else str(v)

    @property
    def acquisitions(self) -> List[str]:
        return list(self.data.get("acquisitions", {}))

    @classmethod
    def load(cls, schema: Union["Schema", Dict[str, Any], PathLike]) -> "Schema":
        """From a Schema, a dict, a JSON file, JSON text or a library name
        ("QSM", "QSM_Consensus_Guidelines_v1.0", or the schema's name)."""
        if isinstance(schema, Schema):
            return schema
        if isinstance(schema, dict):
            return cls(schema)
        text = str(schema)
        if text.lstrip().startswith("{"):
            return cls(json.loads(text))
        p = Path(text)
        if p.exists():
            with open(p) as f:
                return cls(json.load(f), source=str(p))
        from . import library

        return library.load(text)

    @classmethod
    def from_session(cls, session: Session, name: str = "Generated schema",
                     fields: Optional[List[str]] = None, description: str = "") -> "Schema":
        """A schema describing a reference session: per acquisition, the
        fields every image shares, and series for fields that vary."""
        from .io import make_json_serializable

        data = _build_schema_native(session.frame, fields)
        if data is None:
            from .schema import build_schema

            data = make_json_serializable(build_schema(session.frame, fields))
        data = {**data, "name": name, "description": description or data.get("description", ""),
                "version": str(data.get("version") or "1.0")}
        # Fields without a DICOM tag are marked "derived", as schemas from the web app are.
        for acq in data.get("acquisitions", {}).values():
            for f in acq.get("fields", []) + [f for s in acq.get("series", []) for f in s.get("fields", [])]:
                if f.get("tag") is None:
                    f["tag"] = "derived"
        return cls(make_json_serializable(data))

    def to_dict(self) -> Dict[str, Any]:
        return self.data

    def to_json(self, indent: Optional[int] = 2) -> str:
        return json.dumps(self.data, indent=indent)

    def save(self, path: PathLike) -> None:
        with open(path, "w") as f:
            f.write(self.to_json())
            f.write("\n")


# ---------------------------------------------------------------------------
# Reports
# ---------------------------------------------------------------------------

class Report:
    """The result of :func:`check`.

    ``results`` is a list of dicts, one per check: ``schema_acquisition``,
    ``acquisition``, ``kind`` (field, series, rule, schema_rule, acquisition),
    ``field``, ``series``, ``rule_name``, ``status`` (pass, warning, fail, na,
    unmapped), ``message``, ``value`` and ``expected``. ``pairing`` says which
    data acquisition each schema acquisition was checked against (with its
    score); ``unmatched_acquisitions`` lists data acquisitions the schema does
    not describe. Unmapped schema acquisitions and unmatched data are
    information: only ``fail`` results fail a report.
    """

    def __init__(self, data: Dict[str, Any]):
        self.data = data

    def __repr__(self):
        c = self.counts
        return (f"<Report {'passed' if self.passed else 'failed'}: {c['pass']} pass, "
                f"{c['warning']} warning, {c['fail']} fail, {c['na']} n/a, {c['unmapped']} unmapped>")

    @property
    def passed(self) -> bool:
        return bool(self.data["passed"])

    @property
    def counts(self) -> Dict[str, int]:
        return dict(self.data["counts"])

    @property
    def results(self) -> List[Dict[str, Any]]:
        return self.data["results"]

    @property
    def pairing(self) -> Dict[str, Optional[str]]:
        return {p["schema_acquisition"]: p["acquisition"] for p in self.data["pairing"]}

    @property
    def unmatched_acquisitions(self) -> List[str]:
        return list(self.data["unmatched_acquisitions"])

    def to_frame(self) -> pd.DataFrame:
        """One row per check, plus a ``passed`` column (False for failures)."""
        cols = ["schema_acquisition", "acquisition", "kind", "field", "series", "rule_name",
                "status", "message", "value", "expected"]
        df = pd.DataFrame(self.results, columns=cols)
        df["passed"] = ~df["status"].isin(FAILING)
        return df

    def to_dict(self) -> Dict[str, Any]:
        return self.data

    def to_json(self, indent: Optional[int] = 2) -> str:
        return json.dumps(self.data, indent=indent)

    def to_text(self) -> str:
        from .report import text_report

        return text_report(self.data)

    def to_html(self) -> str:
        from .report import html_report

        return html_report(self.data)

    def to_junit(self) -> str:
        from .report import junit_report

        return junit_report(self.data)

    def save(self, path: PathLike, format: Optional[str] = None) -> None:
        """Write the report; the format follows the extension (.json, .html,
        .xml for JUnit, else text) unless given."""
        fmt = format or {".json": "json", ".html": "html", ".htm": "html", ".xml": "junit"}.get(
            Path(path).suffix.lower(), "text")
        text = {"json": self.to_json, "html": self.to_html, "junit": self.to_junit, "text": self.to_text}[fmt]()
        with open(path, "w") as f:
            f.write(text)


def check(session: Union[Session, PathLike], schema: Union[Schema, Dict[str, Any], PathLike],
          pairing: Optional[Dict[str, Optional[str]]] = None) -> Report:
    """Check a session against a schema.

    Each schema acquisition is paired with the data acquisition that fits it
    best (field and series checks; at least 30% must pass), each used once.
    ``pairing`` fixes pairs: ``{schema acquisition: data acquisition}``, or
    ``None`` to leave one unpaired.
    """
    if not isinstance(session, Session):
        session = load(session)
    schema = Schema.load(schema)
    data = session._check_data()
    fixed = list((pairing or {}).items())
    plan = data.prepare(json.dumps(schema.data), fixed)
    outcomes = rules_host.run_jobs(json.loads(plan.jobs_json()))
    return Report(json.loads(plan.finalize(json.dumps(outcomes))))


def lint(schema: Union[Schema, Dict[str, Any], PathLike]):
    """Check a schema: the metaschema, best practice, and every rule's test
    cases. Returns a list of findings (``LintFinding``)."""
    from .schema.lint import lint_schema

    if isinstance(schema, Schema):
        data = schema.data
    elif isinstance(schema, dict):
        data = schema
    else:
        text = str(schema)
        if Path(text).exists():
            with open(text) as f:
                data = json.load(f)
        else:
            from . import library

            data = library.load(text).data
    return lint_schema(data)


def check_acquisition_compliance(in_session: pd.DataFrame, schema_acquisition: Dict[str, Any],
                                 acquisition_name: Optional[str] = None,
                                 validation_rules: Optional[List[Dict[str, Any]]] = None,
                                 schema: Optional[Dict[str, Any]] = None) -> List[Dict[str, Any]]:
    """Check one acquisition of a session DataFrame against one schema
    acquisition: a list of records (``field``, ``value``, ``message``,
    ``status`` ok/error/warning/na, ``series``, ``expected``, ``rule_name``).

    ``validation_rules`` replaces the schema acquisition's ``rules``; the
    top-level rules of ``schema`` (if given) also run.
    """
    native = _native()
    df = in_session
    if acquisition_name is not None:
        if "Acquisition" not in df.columns:
            raise ValueError("in_session must have 'Acquisition' column when acquisition_name is specified")
        if not (df["Acquisition"] == acquisition_name).any():
            return [{"field": "Acquisition", "value": None,
                     "message": f"Acquisition '{acquisition_name}' not found in session data.",
                     "status": "error", "series": None,
                     "expected": f"Acquisition '{acquisition_name}' to exist"}]
        df = df[df["Acquisition"] == acquisition_name]
    sa = dict(schema_acquisition)
    if validation_rules is not None:
        sa["rules"] = validation_rules
    full = dict(schema or {"name": "schema"})
    full["acquisitions"] = {"acquisition": sa}
    cols = [(str(c), str(df[c].dtype), list(df[c].astype(object))) for c in df.columns]
    data = native.check_data(len(df), cols, ["acquisition"] * len(df))
    records, jobs = data.check_acquisition(None, json.dumps(full, default=str), "acquisition")
    outcomes = rules_host.run_jobs(json.loads(jobs))
    return json.loads(native.finish_records(records, json.dumps(outcomes)))
