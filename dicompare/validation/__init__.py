"""
Validation for dicompare.

Field, series and rule checks run in dicompare's Rust core; rules themselves
run in Python through :mod:`dicompare.rules_host`, which also defines the
names rule code uses (``ValidationError``, ``ValidationWarning``,
``ValidationNotApplicable``, ``RuleContext``, ``as_list``).
"""

from ..api import check_acquisition_compliance
from ..rules_host import (
    RuleContext,
    ValidationError,
    ValidationNotApplicable,
    ValidationWarning,
    as_list,
    rule_params,
    run_rule,
    run_test_case,
)

__all__ = [
    "check_acquisition_compliance",
    "RuleContext",
    "ValidationError",
    "ValidationWarning",
    "ValidationNotApplicable",
    "as_list",
    "rule_params",
    "run_rule",
    "run_test_case",
]
