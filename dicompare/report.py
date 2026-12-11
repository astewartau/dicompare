"""Report renderers: text (terminal), HTML (a standalone page) and JUnit XML
(for CI systems, one test case per check)."""

import html
import json
from typing import Any, Dict, List
from xml.sax.saxutils import escape, quoteattr

SYMBOL = {"pass": "ok", "warning": "WARN", "fail": "FAIL", "na": "n/a", "unmapped": "--"}


def _title(r: Dict[str, Any]) -> str:
    if r["kind"] in ("rule", "schema_rule"):
        return r.get("rule_name") or r.get("field") or ""
    if r["kind"] == "series":
        return f"series {r.get('series')}: {r.get('field')}"
    if r["kind"] == "acquisition":
        return r["schema_acquisition"]
    return r.get("field") or ""


def _by_pair(report: Dict[str, Any]) -> List[tuple]:
    out = []
    for p in report["pairing"]:
        rs = [r for r in report["results"] if r["schema_acquisition"] == p["schema_acquisition"]]
        out.append((p, rs))
    return out


def _counts_line(c: Dict[str, int]) -> str:
    return (f"{c.get('pass', 0)} pass, {c.get('warning', 0)} warning, {c.get('fail', 0)} fail, "
            f"{c.get('na', 0)} not applicable, {c.get('unmapped', 0)} unmapped")


def text_report(report: Dict[str, Any], verbose: bool = False) -> str:
    """A terminal summary: per schema acquisition, its pair and every check
    that did not pass (all checks with verbose)."""
    s = report["schema"]
    lines = [f"Schema: {s['name']}" + (f" (version {s['version']})" if s.get("version") else "")]
    for p, rs in _by_pair(report):
        if p["acquisition"] is None:
            lines.append(f"\n{p['schema_acquisition']}: no matching acquisition in the data")
            continue
        how = "fixed" if p["manual"] else f"score {p['score']}%"
        lines.append(f"\n{p['schema_acquisition']} <- {p['acquisition']} ({how})")
        for r in rs:
            if r["status"] == "pass" and not verbose:
                continue
            lines.append(f"  [{SYMBOL.get(r['status'], r['status'])}] {_title(r)}: {r['message']}")
    if report["unmatched_acquisitions"]:
        lines.append("\nNot in the schema: " + ", ".join(report["unmatched_acquisitions"]))
    lines.append("\n" + _counts_line(report["counts"]))
    lines.append("PASSED" if report["passed"] else "FAILED")
    return "\n".join(lines) + "\n"


def _cell(v: Any) -> str:
    if v is None:
        return ""
    if isinstance(v, str):
        return v
    return json.dumps(v)


def html_report(report: Dict[str, Any]) -> str:
    """A standalone HTML page."""
    s = report["schema"]
    e = html.escape
    rows = []
    for p, rs in _by_pair(report):
        head = (f"{e(p['schema_acquisition'])} &larr; {e(p['acquisition'])}" if p["acquisition"]
                else f"{e(p['schema_acquisition'])} (no matching acquisition)")
        rows.append(f'<tr class="pair"><th colspan="5">{head}</th></tr>')
        for r in rs:
            if r["kind"] == "acquisition":
                continue
            rows.append(
                f'<tr class="{e(r["status"])}"><td>{e(r["status"])}</td><td>{e(_title(r))}</td>'
                f'<td>{e(r["message"] or "")}</td><td>{e(_cell(r.get("expected")))}</td>'
                f'<td>{e(_cell(r.get("value")))}</td></tr>')
    unmatched = ""
    if report["unmatched_acquisitions"]:
        unmatched = "<p>Not in the schema: " + e(", ".join(report["unmatched_acquisitions"])) + "</p>"
    verdict = "Passed" if report["passed"] else "Failed"
    return f"""<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>dicompare report</title>
<style>
body{{font-family:system-ui,sans-serif;margin:16px;color:#1a1a1a;background:#fff}}
table{{border-collapse:collapse;width:100%}}td,th{{border-bottom:1px solid #ddd;padding:4px 6px;text-align:left;vertical-align:top}}
tr.pair th{{background:#f2f2f2}}tr.fail td:first-child{{color:#b00020;font-weight:600}}
tr.warning td:first-child{{color:#9a6700;font-weight:600}}tr.pass td:first-child{{color:#1a7f37}}
td{{word-break:break-word}}
</style></head><body>
<h1>{e(s['name'])}{(' ' + e(str(s['version']))) if s.get('version') else ''}: {verdict}</h1>
<p>{e(_counts_line(report['counts']))}. dicompare {e(report.get('dicompare_version', ''))}.</p>
{unmatched}
<table><thead><tr><th>Status</th><th>Check</th><th>Message</th><th>Expected</th><th>Found</th></tr></thead>
<tbody>
{chr(10).join(rows)}
</tbody></table></body></html>
"""


def junit_report(report: Dict[str, Any]) -> str:
    """JUnit XML: a test suite per schema acquisition, a test case per check;
    failures fail, warnings pass with the message as output, not applicable
    and unmapped are skipped."""
    suites = []
    for p, rs in _by_pair(report):
        cases = []
        fails = skips = 0
        for r in rs:
            name = quoteattr(_title(r))
            cls = quoteattr(p["schema_acquisition"])
            msg = r["message"] or ""
            if r["status"] == "fail":
                fails += 1
                body = f"<failure message={quoteattr(msg)}>{escape(msg)}</failure>"
            elif r["status"] in ("na", "unmapped"):
                skips += 1
                body = f"<skipped message={quoteattr(msg)}/>"
            elif r["status"] == "warning":
                body = f"<system-out>{escape('warning: ' + msg)}</system-out>"
            else:
                body = ""
            cases.append(f"    <testcase classname={cls} name={name}>{body}</testcase>")
        suites.append(
            f"  <testsuite name={quoteattr(p['schema_acquisition'])} tests=\"{len(rs)}\" "
            f"failures=\"{fails}\" skipped=\"{skips}\">\n" + "\n".join(cases) + "\n  </testsuite>")
    name = quoteattr(report["schema"]["name"])
    return f'<?xml version="1.0" encoding="UTF-8"?>\n<testsuites name={name}>\n' + "\n".join(suites) + "\n</testsuites>\n"
