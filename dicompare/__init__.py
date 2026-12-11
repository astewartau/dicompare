"""
dicompare: check MRI acquisitions against protocol schemas, using DICOM
metadata, the same way on the web, on the command line and in Python.

    import dicompare as dc

    session = dc.load("session/")                 # folders, files, zip archives
    report = dc.check(session, "QSM")             # a library schema, a file or a dict
    print(report.passed, report.counts)
    report.to_frame()                             # one row per check

- ``load`` -> :class:`Session` (``.acquisitions``, ``.table()``, ``.to_frame()``)
- :class:`Schema` (``Schema.load``, ``Schema.from_session``, ``.save``)
- ``check`` -> :class:`Report` (``.passed``, ``.counts``, ``.pairing``,
  ``.to_frame()``, ``.to_json()``, ``.to_html()``, ``.to_junit()``)
- ``lint`` (metaschema, best practice, rule test cases)
- ``dicompare.protocol`` (scanner protocol files), ``dicompare.library``
  (the schema library), ``dicompare.fields`` (field registry)
- Rule code: ``ValidationError``, ``ValidationWarning``,
  ``ValidationNotApplicable``, ``as_list`` (see :mod:`dicompare.rules_host`)

The command line tool is ``dicompare`` (``dicompare --help``).
"""

__version__ = "0.0.0"  # Replaced at build time by the publish workflow

from .api import Report, Schema, Session, check, check_acquisition_compliance, lint, load
from . import fields, io, library, protocol, schema, session
from .rules_host import ValidationError, ValidationNotApplicable, ValidationWarning, as_list
from .schema import get_tag_info

__all__ = [
    "load",
    "check",
    "lint",
    "Session",
    "Schema",
    "Report",
    "check_acquisition_compliance",
    "fields",
    "library",
    "protocol",
    "ValidationError",
    "ValidationWarning",
    "ValidationNotApplicable",
    "as_list",
    "get_tag_info",
]
