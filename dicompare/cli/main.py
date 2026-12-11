"""The ``dicompare`` command line tool.

Exit status: 0 when every check passes, 1 when a check fails, 2 when the
input cannot be read (no DICOM images, a bad schema, a bad option).
"""

import argparse
import concurrent.futures
import json
import logging
import multiprocessing
import os
import sys
from typing import List, Optional

logging.basicConfig(level=logging.WARNING, format="%(levelname)s: %(message)s")

EXIT_PASS, EXIT_FAIL, EXIT_INPUT = 0, 1, 2


class InputError(Exception):
    """The input cannot be read (exit status 2)."""


def _out(text: str, path: Optional[str]) -> None:
    if path:
        with open(path, "w") as f:
            f.write(text)
    else:
        sys.stdout.write(text)


def _pairs(items: List[str]):
    fixed = {}
    for item in items or []:
        if "=" not in item:
            raise InputError(f"--pair takes SCHEMA_ACQUISITION=DATA_ACQUISITION, not {item!r}")
        a, b = item.split("=", 1)
        fixed[a] = b or None
    return fixed


def _load(paths):
    import dicompare as dc

    try:
        return dc.load(*paths)
    except (FileNotFoundError, ValueError) as e:
        raise InputError(str(e))


def _schema(s):
    import dicompare as dc

    try:
        return dc.Schema.load(s)
    except (KeyError, FileNotFoundError, ValueError) as e:
        raise InputError(str(e).strip("'\""))
    except Exception as e:  # jsonschema.ValidationError and the like
        raise InputError(f"Invalid schema {s}: {e}")


def _render(report, fmt: str, verbose: bool = False) -> str:
    from dicompare.report import text_report

    if fmt == "json":
        return report.to_json() + "\n"
    if fmt == "html":
        return report.to_html()
    if fmt == "junit":
        return report.to_junit()
    return text_report(report.to_dict(), verbose=verbose)


def _status(report, require_all: bool) -> int:
    if not report.passed:
        return EXIT_FAIL
    if require_all and report.counts.get("unmapped", 0):
        return EXIT_FAIL
    return EXIT_PASS


def _check_one(path: str, schema_data: dict, fixed: dict):
    """For --each: (path, report dict or None, error or None)."""
    import dicompare as dc

    try:
        report = dc.check(dc.load(path), dc.Schema(schema_data), pairing=fixed or None)
        return path, report.to_dict(), None
    except Exception as e:  # noqa: BLE001 - reported per session
        return path, None, f"{type(e).__name__}: {e}"


def check_command(args) -> int:
    import dicompare as dc

    schema = _schema(args.schema)
    fixed = _pairs(args.pair)
    if not args.each:
        session = _load(args.data)
        try:
            report = dc.check(session, schema, pairing=fixed or None)
        except ValueError as e:
            raise InputError(str(e))
        _out(_render(report, args.format, args.verbose), args.output)
        return _status(report, args.require_all)

    # --each: one report per session folder or zip, in parallel
    status = EXIT_PASS
    lines = []
    workers = args.jobs or min(4, os.cpu_count() or 1)
    # spawn, not fork: the Rust reader's thread pool does not survive a fork
    ctx = multiprocessing.get_context("spawn")
    with concurrent.futures.ProcessPoolExecutor(max_workers=workers, mp_context=ctx) as ex:
        futures = [ex.submit(_check_one, p, schema.data, fixed) for p in args.data]
        for fut in futures:
            path, rep, err = fut.result()
            if err is not None:
                status = EXIT_INPUT
                lines.append(json.dumps({"session": path, "error": err}) if args.format == "json"
                             else f"{path}: ERROR {err}")
                continue
            r = dc.Report(rep)
            st = _status(r, args.require_all)
            if st and status == EXIT_PASS:
                status = st
            if args.format == "json":
                lines.append(json.dumps({"session": path, **rep}))
            else:
                c = r.counts
                lines.append(f"{path}: {'PASSED' if st == EXIT_PASS else 'FAILED'} "
                             f"({c['pass']} pass, {c['warning']} warning, {c['fail']} fail, "
                             f"{c['na']} n/a, {c['unmapped']} unmapped)")
    _out("\n".join(lines) + "\n", args.output)
    return status


def build_command(args) -> int:
    import dicompare as dc

    session = _load(args.data)
    fields = [f.strip() for f in args.fields.split(",")] if args.fields else None
    schema = dc.Schema.from_session(session, name=args.name or "Generated schema", fields=fields)
    text = schema.to_json() + "\n"
    _out(text, args.output)
    if args.output:
        print(f"Schema with {len(schema.acquisitions)} acquisitions written to {args.output}", file=sys.stderr)
    return EXIT_PASS


def inspect_command(args) -> int:
    session = _load(args.data)
    table = session.table()
    if args.format == "json":
        text = table.to_json(orient="records", indent=2) + "\n"
    elif args.format == "csv":
        text = table.to_csv(index=False)
    else:
        from tabulate import tabulate

        cols = [c for c in ["Acquisition", "Images", "Series", "SeriesDescription", "ProtocolName",
                            "EchoTime", "RepetitionTime", "FlipAngle", "SliceThickness"] if c in table.columns]
        text = tabulate(table[cols].fillna(""), headers="keys", tablefmt="simple", showindex=False) + "\n"
    _out(text, args.output)
    return EXIT_PASS


def protocol_command(args) -> int:
    import dicompare as dc

    try:
        schema = dc.protocol.to_schema(args.file, name=args.name)
    except (ValueError, FileNotFoundError) as e:
        raise InputError(str(e))
    _out(schema.to_json() + "\n", args.output)
    return EXIT_PASS


def lint_command(args) -> int:
    from dicompare.schema import format_findings
    import dicompare as dc

    try:
        findings = dc.lint(args.schema)
    except (KeyError, FileNotFoundError, json.JSONDecodeError) as e:
        raise InputError(str(e))
    print(format_findings(findings, args.format))
    return EXIT_FAIL if any(f.severity == "error" for f in findings) else EXIT_PASS


def library_command(args) -> int:
    import dicompare as dc

    entries = dc.library.entries()
    if args.format == "json":
        print(json.dumps(entries, indent=2))
    else:
        for e in entries:
            print(f"{e['file']:<45} {e['name']} (version {e['version']}, {e['acquisitions']} acquisitions)")
    return EXIT_PASS


def match_command(args) -> int:
    import dicompare as dc

    session = _load(args.data)
    if args.schemas:
        schemas = [_schema(p) for p in args.schemas]
    else:
        schemas = [dc.library.load(f) for f in dc.library.files()]
    rows = []
    for s in schemas:
        r = dc.check(session, s)
        decided = [x for x in r.results if x["status"] in ("pass", "warning", "fail")]
        score = sum(x["status"] == "pass" for x in decided) / len(decided) if decided else 0.0
        paired = sum(1 for v in r.pairing.values() if v)
        rows.append((paired / max(1, len(r.pairing)) * score, s, paired, len(r.pairing), score, r.passed))
    rows.sort(key=lambda x: -x[0])
    rows = rows[: args.top] if args.top else rows
    if args.format == "json":
        print(json.dumps([{"schema": s.name, "version": s.version, "paired": p, "acquisitions": n,
                           "score": round(sc * 100), "passed": ok} for _, s, p, n, sc, ok in rows], indent=2))
    else:
        for _, s, p, n, sc, ok in rows:
            print(f"{round(sc * 100):>3}%  {p}/{n} acquisitions paired  {'pass' if ok else 'fail'}  {s.name}")
    return EXIT_PASS


def parser() -> argparse.ArgumentParser:
    import dicompare

    p = argparse.ArgumentParser(prog="dicompare", description=__doc__.splitlines()[0])
    p.add_argument("--version", action="version", version=f"dicompare {dicompare.__version__}")
    sub = p.add_subparsers(dest="command", required=True)

    c = sub.add_parser("check", help="Check DICOM data against a schema")
    c.add_argument("data", nargs="+", help="DICOM folders, files or zip archives (one session; with --each, one per session)")
    c.add_argument("--schema", "-s", required=True, help="schema file or library name")
    c.add_argument("--pair", action="append", metavar="SCHEMA_ACQ=DATA_ACQ",
                   help="pair a schema acquisition with a data acquisition (empty to leave it unpaired); repeatable")
    c.add_argument("--format", "-f", choices=["text", "json", "html", "junit"], default="text")
    c.add_argument("--output", "-o", help="write the report here instead of to standard output")
    c.add_argument("--each", action="store_true", help="each DATA is a separate session: one report line per session")
    c.add_argument("--jobs", "-j", type=int, help="sessions checked at once with --each (default: up to 4)")
    c.add_argument("--require-all", action="store_true",
                   help="also fail when a schema acquisition has no matching acquisition in the data")
    c.add_argument("--verbose", "-v", action="store_true", help="text format: list passing checks too")
    c.set_defaults(func=check_command)

    b = sub.add_parser("build", help="Build a schema from a reference session")
    b.add_argument("data", nargs="+", help="DICOM folders, files or zip archives")
    b.add_argument("--output", "-o", help="schema file to write (default: standard output)")
    b.add_argument("--name", help="schema name")
    b.add_argument("--fields", help="comma-separated fields to include (default: the standard set)")
    b.set_defaults(func=build_command)

    m = sub.add_parser("match", help="Rank schemas by how well DICOM data fits them")
    m.add_argument("data", nargs="+", help="DICOM folders, files or zip archives")
    m.add_argument("--schemas", nargs="+", help="schema files (default: the library)")
    m.add_argument("--top", type=int, help="show the best N")
    m.add_argument("--format", "-f", choices=["text", "json"], default="text")
    m.set_defaults(func=match_command)

    i = sub.add_parser("inspect", help="Show the acquisitions in DICOM data")
    i.add_argument("data", nargs="+", help="DICOM folders, files or zip archives")
    i.add_argument("--format", "-f", choices=["table", "json", "csv"], default="table")
    i.add_argument("--output", "-o")
    i.set_defaults(func=inspect_command)

    pr = sub.add_parser("protocol", help="Read a scanner protocol file as a schema")
    pr.add_argument("file", help=".pro, .exar1, ExamCard, LxProtocol or protocol printout")
    pr.add_argument("--output", "-o", help="schema file to write (default: standard output)")
    pr.add_argument("--name", help="schema name (default: the file name)")
    pr.set_defaults(func=protocol_command)

    li = sub.add_parser("lint", help="Check a schema: metaschema, best practice, rule test cases")
    li.add_argument("schema", help="schema file or library name")
    li.add_argument("--format", "-f", choices=["text", "json", "markdown"], default="text")
    li.set_defaults(func=lint_command)

    lb = sub.add_parser("library", help="List the schema library")
    lb.add_argument("--format", "-f", choices=["text", "json"], default="text")
    lb.set_defaults(func=library_command)
    return p


def main(argv: Optional[List[str]] = None) -> None:
    args = parser().parse_args(argv)
    try:
        code = args.func(args)
    except InputError as e:
        print(f"dicompare: {e}", file=sys.stderr)
        code = EXIT_INPUT
    sys.exit(code)


if __name__ == "__main__":
    main()
