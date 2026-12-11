"""Runs schema rules: the one Python harness every dicompare surface uses.

dicompare's core (Rust) prepares rule jobs; this module runs them. The same
file runs in CPython (the Python package and the CLI) and in Pyodide (the web
app, which loads it on its own, without the rest of the package), so it only
depends on the standard library and pandas.

A rule's ``implementation`` is Python source run with these names:

- ``value``: a pandas DataFrame with one row per distinct combination of the
  rule's fields in the acquisition (missing values sort last), plus ``Count``
  (the number of images with that combination) and, when the rule lists it
  in its fields, ``SliceCount`` (the number of slices of that combination:
  the slices of a Siemens mosaic, else distinct slice locations). List-valued
  fields hold tuples.
- ``params``: the rule's parameter values (numbers are floats).
- ``ctx``: collects findings and gives typed values (see :class:`RuleContext`).
- ``ValidationError`` (fail), ``ValidationWarning`` (warning) and
  ``ValidationNotApplicable`` (not applicable): raise one with a message.
- ``pd``, ``np``, ``math``, ``ast``, ``re``, ``statistics`` and ``as_list``.
- ``import`` works for a short list of side-effect-free modules
  (``ALLOWED_RULE_MODULES``).
"""

import ast
import builtins
import json
import math
import re
import statistics

import numpy as np
import pandas as pd

# Modules rule code may import.
ALLOWED_RULE_MODULES = frozenset({
    'ast', 're', 'math', 'statistics', 'numpy', 'pandas', 'json',
    'datetime', 'itertools', 'collections', 'fractions', 'decimal',
})

_BLOCKED_BUILTINS = {
    'exec', 'eval', 'compile', 'open', 'input', 'print',
    'exit', 'quit', 'help', 'license', 'copyright', 'credits',
    '__import__', 'globals', 'locals', 'vars', 'dir',
    'delattr', 'setattr', 'getattr', 'hasattr',
}


class ValidationError(Exception):
    """The data fails the rule."""

    def __init__(self, message=None):
        self.message = message
        super().__init__(message)


class ValidationWarning(Exception):
    """The data passes with a warning."""

    def __init__(self, message=None):
        self.message = message
        super().__init__(message)


class ValidationNotApplicable(Exception):
    """The rule does not apply to this data."""

    def __init__(self, message=None):
        self.message = message
        super().__init__(message)


def as_list(value):
    """A cell as a plain list: tuples and lists as lists, a string holding a
    list literal ("[0, 1000]") parsed, None as [], anything else as [value]."""
    if value is None:
        return []
    if isinstance(value, (list, tuple)):
        return list(value)
    if isinstance(value, str):
        stripped = value.strip()
        if stripped.startswith('[') and stripped.endswith(']'):
            try:
                parsed = ast.literal_eval(stripped)
                if isinstance(parsed, (list, tuple)):
                    return list(parsed)
            except (ValueError, SyntaxError):
                pass
        return [value]
    return [value]


# Value types of typed registry fields (dicompare.fields), for ctx. The core
# sends them with each job; this table is only the fallback for test cases.
def _registry_types():
    try:
        from dicompare.fields import FIELD_REGISTRY  # noqa: PLC0415
    except Exception:  # Pyodide without the package
        return {}
    return {k: f.value_type for k, f in FIELD_REGISTRY.items()
            if f.value_type in ("number", "list_number", "list_string")}


class RuleContext:
    """``ctx`` inside rules.

    ``ctx.error(msg)`` and ``ctx.warn(msg)`` (also ``ctx.warning``) collect
    findings; after the rule runs, errors fail it (warnings listed with them)
    and warnings alone make it a warning. ``ctx.not_applicable(msg)`` stops
    the rule as not applicable. ``ctx.rows`` (a list of dicts) and
    ``ctx.get(field)`` (a list) give plain values: tuples as lists, and
    registry-typed text converted (numbers, lists). ``ctx.params`` is
    ``params``.
    """

    def __init__(self, df, params=None, types=None):
        self._df = df
        self.errors = []
        self.warnings = []
        self.params = dict(params) if params else {}
        self._types = types or {}

    def error(self, message):
        self.errors.append(str(message))

    def warn(self, message):
        self.warnings.append(str(message))

    warning = warn

    def not_applicable(self, message):
        raise ValidationNotApplicable(message)

    def _plain(self, field, value):
        if isinstance(value, tuple):
            return list(value)
        vt = self._types.get(field)
        if vt and isinstance(value, str):
            if vt in ("list_number", "list_string"):
                return as_list(value)
            if vt == "number":
                try:
                    return float(value)
                except ValueError:
                    return value
        return value

    def get(self, field):
        if field not in self._df.columns:
            raise KeyError(
                f"Field {field!r} is not available — declare it in the "
                f"rule's 'fields' list.")
        return [self._plain(field, v) for v in self._df[field]]

    @property
    def rows(self):
        return [
            {col: self._plain(col, row[col]) for col in self._df.columns}
            for _, row in self._df.iterrows()
        ]

    def finish(self):
        def bullet(msgs):
            return "\n".join("• " + m for m in msgs)
        if self.errors:
            raise ValidationError(bullet(self.errors + self.warnings))
        if self.warnings:
            raise ValidationWarning(bullet(self.warnings))


def _safe_import(name, globals=None, locals=None, fromlist=(), level=0):
    root = name.split('.')[0]
    if level != 0 or root not in ALLOWED_RULE_MODULES:
        raise ImportError(
            f"Import of '{name}' is not allowed in validation rules. "
            f"Allowed modules: {', '.join(sorted(ALLOWED_RULE_MODULES))}."
        )
    return builtins.__import__(name, globals, locals, fromlist, level)


def _namespace(value, params, ctx):
    safe = {k: getattr(builtins, k) for k in dir(builtins)
            if not k.startswith('_') and k not in _BLOCKED_BUILTINS}
    safe['__import__'] = _safe_import
    return {
        '__builtins__': safe,
        'ValidationError': ValidationError,
        'ValidationWarning': ValidationWarning,
        'ValidationNotApplicable': ValidationNotApplicable,
        'pd': pd, 'np': np, 'math': math, 'ast': ast, 're': re,
        'statistics': statistics, 'as_list': as_list,
        'value': value, 'ctx': ctx, 'params': dict(params),
    }


def run_rule(implementation, value, params, name="rule", types=None, legacy_not_found=False):
    """Runs one rule on ``value``. Returns (status, message): status is
    pass, warning, fail or na."""
    ctx = RuleContext(value, params=params, types=types)
    try:
        try:
            exec(implementation, _namespace(value, params, ctx))
            ctx.finish()
        except (ValidationError, ValidationWarning, ValidationNotApplicable):
            raise
        except Exception as e:  # a broken rule fails, it does not stop the check
            raise ValidationError(f"Rule '{name}' failed: {e}")
    except ValidationError as e:
        message = str(e)
        # D4: schemas without formatVersion: an error saying "not found" means not applicable
        if legacy_not_found and "not found" in message.lower():
            return "na", message
        return "fail", message
    except ValidationWarning as e:
        return "warning", str(e)
    except ValidationNotApplicable as e:
        return "na", str(e)
    return "pass", "OK"


def _cell(v):
    if isinstance(v, list):
        return tuple(_cell(x) for x in v)
    return v


def frame(columns, rows, dtypes=None):
    """The ``value`` DataFrame from the core's columns, rows and dtypes."""
    df = pd.DataFrame([[_cell(x) for x in r] for r in rows], columns=columns)
    for col, dt in zip(columns, dtypes or []):
        if dt == "float64":
            df[col] = df[col].astype("float64")
        elif dt == "int64" and df[col].notna().all():
            df[col] = df[col].astype("int64")
        elif dt == "object":
            df[col] = df[col].astype(object).where(df[col].notna(), np.nan)
    return df


def run_job(job):
    """One job from the core: {slot, status, message, value}."""
    value = frame(job["columns"], job["rows"], job.get("dtypes"))
    status, message = run_rule(job.get("implementation", ""), value, job.get("params") or {},
                               job.get("name", "rule"), job.get("types") or {},
                               job.get("legacy_not_found", False))
    try:
        shown = str(value.to_dict(orient="list"))
    except Exception:  # noqa: BLE001
        shown = ""
    return {"slot": job["slot"], "status": status, "message": message, "value": shown}


def run_jobs(jobs):
    return [run_job(j) for j in jobs]


def run_jobs_json(jobs_json):
    """JSON list of jobs in, JSON list of outcomes out (for hosts that pass text)."""
    return json.dumps(run_jobs(json.loads(jobs_json)))


def rule_params(rule, overrides=None):
    """Definition defaults overlaid with configured values (an explicit null
    stays null), then ``overrides``; numbers as floats, as in a loaded schema."""
    def resolve(p):
        if isinstance(p, dict):
            return dict(p)
        if isinstance(p, list):
            return {d['name']: d.get('default') for d in p if isinstance(d, dict) and 'name' in d}
        return {}

    def floats(v):
        if isinstance(v, dict):
            return {k: floats(x) for k, x in v.items()}
        if isinstance(v, list):
            return [floats(x) for x in v]
        if isinstance(v, (int, float)):
            return float(v)
        return v

    p = resolve(rule.get('parameterDefinitions'))
    p.update(resolve(rule.get('parameters')))
    if overrides:
        p.update(overrides)
    return floats(p)


def run_test_case(rule, test_data, params=None):
    """Runs a rule on one test case's data, grouped as the core groups an
    acquisition (one row per distinct combination of the rule's fields, Count
    images each; a ``Count`` column in the data is summed instead).

    Returns {result: pass|warning|fail|na, passed, message, status}.
    """
    fields = list(rule.get('fields', []))
    optional = list(rule.get('optional_fields', []) or [])
    names = fields + [f for f in optional if f not in fields]
    lengths = [len(v) for v in test_data.values() if isinstance(v, list)]
    n = max(lengths) if lengths else 1
    rows = []
    for i in range(n):
        row = {}
        for f, vals in test_data.items():
            cell = (vals[i] if i < len(vals) else None) if isinstance(vals, list) else vals
            row[f] = _cell(cell)
        rows.append(row)
    df = pd.DataFrame(rows)
    computed = ("Count", "SliceCount")

    def present(f):
        return f in computed or (f in df.columns and df[f].notna().any())

    missing = [f for f in fields if not present(f) and f not in optional]
    if missing:
        msg = f"Missing fields: {', '.join(missing)}."
        return {'result': 'fail', 'passed': False, 'message': msg, 'status': 'error'}
    data_cols = [f for f in names if present(f) and f not in computed]
    if data_cols:
        g = df.groupby(data_cols, dropna=False, sort=True)
        if "Count" in df.columns and df["Count"].notna().any():
            value = g["Count"].sum().reset_index()
        else:
            value = g.size().reset_index(name="Count")
    else:
        count = int(df["Count"].sum()) if "Count" in df.columns else len(df)
        value = pd.DataFrame({"Count": [count]})
    if "SliceCount" in names:
        if "SliceCount" in df.columns and df["SliceCount"].notna().any():
            if data_cols:
                value["SliceCount"] = g["SliceCount"].max().reset_index(drop=True)
            else:
                value["SliceCount"] = df["SliceCount"].max()
        else:
            value["SliceCount"] = value["Count"]
    status, message = run_rule(rule.get('implementation', ''), value, rule_params(rule, params),
                               rule.get('name', rule.get('id', 'rule')), _registry_types())
    return {
        'result': status,
        'passed': status != 'fail',
        'message': message,
        'status': {'pass': 'ok', 'fail': 'error'}.get(status, status),
    }


_EXPECTED = {"pass": "pass", "fail": "fail", "warning": "warning", "error": "fail", "na": "na"}


def run_tests(rule):
    """Runs all of a rule's test cases: a list of dicts with id, name,
    expected, got, ok and message."""
    out = []
    for case in rule.get("testCases") or []:
        res = run_test_case(rule, dict(case.get("data") or {}), case.get("params"))
        expected = _EXPECTED.get(str(case.get("expectedResult", "")).lower(), case.get("expectedResult"))
        out.append({"id": case.get("id"), "name": case.get("name"), "expected": expected,
                    "got": res["result"], "ok": res["result"] == expected, "message": res["message"]})
    return out
