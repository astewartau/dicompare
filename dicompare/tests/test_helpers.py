"""Shared test helper functions for dicompare tests."""

from enum import Enum

from dicompare.validation import check_acquisition_compliance


class ComplianceStatus(Enum):
    """Status values of check_acquisition_compliance records."""
    OK = "ok"
    ERROR = "error"
    WARNING = "warning"
    NA = "na"


def check_session_compliance(in_session, schema_data, session_map, validation_rules=None, **_):
    """check_acquisition_compliance for every schema acquisition in session_map
    (schema acquisition -> session acquisition); unmapped ones give an error record."""
    all_results = []
    for ref_acq_name, schema_acq in schema_data["acquisitions"].items():
        if ref_acq_name not in session_map:
            all_results.append({
                "field": "Acquisition Mapping",
                "value": None,
                "expected": f"Acquisition '{ref_acq_name}' to be mapped",
                "message": f"Reference acquisition '{ref_acq_name}' is not mapped to any input acquisition.",
                "status": ComplianceStatus.ERROR.value,
                "series": None,
            })
            continue
        acq_rules = validation_rules.get(ref_acq_name) if validation_rules else None
        all_results.extend(check_acquisition_compliance(
            in_session, schema_acq, acquisition_name=session_map[ref_acq_name],
            validation_rules=acq_rules, schema=schema_data if "rules" in schema_data else None))
    return all_results


def resolve_rule_params(parameters):
    """A rule's parameter values from configured values (dict) or declarations (list)."""
    from dicompare.rules_host import rule_params

    key = "parameterDefinitions" if isinstance(parameters, list) else "parameters"
    return rule_params({key: parameters})


class _RulesModel:
    def __init__(self, rules):
        self.rules = rules

    def validate(self, df):
        """(passed, errors, warnings, passes) for the rules on the whole frame."""
        recs = check_acquisition_compliance(df, {}, validation_rules=self.rules)
        errors = [r for r in recs if r["status"] == "error"]
        warnings = [r for r in recs if r["status"] == "warning"]
        passes = [r for r in recs if r["status"] == "ok"]
        return not errors, errors, warnings, passes


def create_validation_model_from_rules(name, rules):
    """The rules as a model with validate(df), as dicompare's old rule models."""
    return _RulesModel(rules)
