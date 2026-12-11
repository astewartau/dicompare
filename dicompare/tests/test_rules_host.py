"""The rules host: the namespace rules run in (shared by CPython and Pyodide)."""

import pandas as pd

from dicompare import rules_host as h


def run(code, value=None, params=None, **kw):
    value = value if value is not None else pd.DataFrame({"EchoTime": [5.0], "Count": [1]})
    return h.run_rule(code, value, params or {}, **kw)


def test_outcomes():
    assert run("pass") == ("pass", "OK")
    assert run("raise ValidationError('bad')") == ("fail", "bad")
    assert run("raise ValidationWarning('meh')") == ("warning", "meh")
    assert run("raise ValidationNotApplicable('n/a')") == ("na", "n/a")
    assert run("1/0", name="R") == ("fail", "Rule 'R' failed: division by zero")


def test_preloaded_modules_and_import_whitelist():
    assert run("x = np.mean([1, 2]); y = re.sub('a', 'b', 'a'); z = statistics.median([1, 2]); "
               "w = ast.literal_eval('[1]'); import collections")[0] == "pass"
    status, msg = run("import os")
    assert status == "fail" and "not allowed" in msg
    assert run("open('x')")[0] == "fail"


def test_ctx_collects_and_types():
    v = pd.DataFrame({"DiffusionBValues": ["[0, 1000]"], "EchoTime": ["5.0"], "ImageType": [("M", "P")], "Count": [1]})
    code = ("rows = ctx.rows\n"
            "assert rows[0]['DiffusionBValues'] == [0, 1000]\n"
            "assert rows[0]['EchoTime'] == 5.0\n"
            "assert ctx.get('ImageType') == [['M', 'P']]\n"
            "ctx.warn('w1'); ctx.warning('w2')\n")
    status, msg = h.run_rule(code, v, {}, types={"DiffusionBValues": "list_number", "EchoTime": "number"})
    assert status == "warning" and msg == "• w1\n• w2"
    status, msg = run("ctx.error('e'); ctx.warn('w')")
    assert status == "fail" and msg == "• e\n• w"
    assert run("ctx.not_applicable('x')")[0] == "na"
    assert run("ctx.get('Nope')")[0] == "fail"


def test_as_list():
    assert h.as_list(None) == [] and h.as_list((1, 2)) == [1, 2]
    assert h.as_list("[0, 1000]") == [0, 1000] and h.as_list("abc") == ["abc"] and h.as_list(3) == [3]


def test_jobs_json_and_frame_types():
    job = {"slot": 4, "name": "r", "implementation": "raise ValidationWarning(str(value.dtypes.tolist()))",
           "columns": ["EchoTime", "ImageType", "Count"], "dtypes": ["float64", "object", "int64"],
           "rows": [[5, ["M", "P"], 2], [None, ["P"], 1]], "params": {}, "legacy_not_found": False}
    out = h.run_job(job)
    assert out["slot"] == 4 and out["status"] == "warning"
    assert out["message"] == "[dtype('float64'), dtype('O'), dtype('int64')]"
    assert out["value"].startswith("{'EchoTime': [5.0, nan], 'ImageType': [('M', 'P'), ('P',)]")


def test_test_cases():
    rule = {"id": "r", "name": "r", "fields": ["EchoTime"],
            "parameterDefinitions": [{"name": "n", "default": 2}],
            "implementation": "if value['EchoTime'].nunique() < params['n']: raise ValidationError('few')",
            "testCases": [{"id": "a", "name": "a", "data": {"EchoTime": [1, 2]}, "expectedResult": "pass"},
                          {"id": "b", "name": "b", "data": {"EchoTime": [1]}, "expectedResult": "fail"},
                          {"id": "c", "name": "c", "data": {"EchoTime": [1, 2]}, "params": {"n": 3}, "expectedResult": "fail"}]}
    assert all(t["ok"] for t in h.run_tests(rule))
    assert h.run_test_case(rule, {"Other": [1]})["message"] == "Missing fields: EchoTime."
    sc = {"id": "s", "name": "s", "fields": ["SliceThickness", "SliceCount"],
          "implementation": "assert value['SliceCount'].iloc[0] == 40"}
    assert h.run_test_case(sc, {"SliceThickness": [2.0], "SliceCount": [40]})["result"] == "pass"
