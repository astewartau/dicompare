//! Checking acquisitions against a schema.
//!
//! The field and series checks follow dicompare's Python validation
//! (`validation/helpers.py`, `compliance.py` up to 0.12), with the decisions
//! taken for stage 3 (Dec 2026):
//!
//! - D1: a schema's top-level `rules` run for every paired acquisition.
//! - D2: a field the acquisition lacks fails (or warns, for warning-severity
//!   fields) unless it is marked `optional` (not applicable) or expects an
//!   empty value (passes). Empty values (missing, NaN, blank text, empty list)
//!   are ignored everywhere, so a field whose values are all empty is missing.
//! - D4: rules may raise `ValidationNotApplicable`; schemas without
//!   `formatVersion` keep the old "not found" heuristic.
//! - D5: in rules, `Count` is the number of images with each combination of
//!   the rule's fields; `SliceCount` (when a rule lists it) is the number of
//!   slices of that combination (mosaic-aware).
//! - D6: data acquisitions paired with nothing are reported as information.
//!
//! Python rules do not run here: [`prepare`] returns rule jobs, the host runs
//! them with `rules_host.py` (CPython or Pyodide), and [`finalize`] puts the
//! outcomes back.

use crate::py;
use crate::pyval::{self, list_repr, str_of, P};
use crate::table::{self, Col, Dtype, Res, Table};
use crate::value::{Row, V};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------
// Data
// ---------------------------------------------------------------------------

/// A session table with acquisition labels: every column of every image.
pub struct Data {
    pub table: Table,
    /// Column names in table order.
    pub columns: Vec<String>,
    /// Acquisition of each row.
    pub acquisition: Vec<String>,
}

impl Data {
    /// From per-image rows (as the reader builds them): rows sorted as the
    /// Python loader sorts them, acquisitions assigned as
    /// `assign_acquisition_and_run_numbers` does.
    pub fn from_rows(rows: &[Row]) -> Res<Data> {
        let mut names: Vec<String> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for r in rows {
            for k in r.keys() {
                if seen.insert(k.as_str()) {
                    names.push(k.clone());
                }
            }
        }
        let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        let mut t = Table::from_rows(rows, &refs)?;
        let order = crate::ui::session_order(&t)?;
        t.permute(&order);
        let a = crate::grouping::assign(
            &t,
            crate::grouping::DEFAULT_SETTINGS_FIELDS,
            crate::grouping::DEFAULT_SERIES_FIELDS,
        )?;
        let columns = names.into_iter().filter(|n| t.has(n)).collect();
        Ok(Data { table: t, columns, acquisition: a.acquisition })
    }

    /// Distinct acquisition names, sorted.
    pub fn acquisitions(&self) -> Vec<String> {
        let mut v: Vec<String> = self.acquisition.iter().cloned().collect::<HashSet<_>>().into_iter().collect();
        v.sort();
        v
    }

    pub fn rows_of(&self, acq: &str) -> Vec<usize> {
        (0..self.table.n).filter(|&r| self.acquisition[r] == acq).collect()
    }
}

/// The name the web app shows for an acquisition (`build_schema`'s key):
/// cleaned, keeping the `_N` of a split acquisition.
pub fn ui_name(acq: &str) -> String {
    if let Some((base, n)) = acq.rsplit_once('_') {
        if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
            return format!("{}_{}", crate::grouping::clean_string(base), n);
        }
    }
    crate::grouping::clean_string(acq)
}

fn v_empty(v: &V) -> bool {
    match v {
        V::None => true,
        V::Float(f) => f.is_nan(),
        V::Str(s) => py::strip(s).is_empty(),
        V::List(l) => l.is_empty(),
        V::Dict(d) => d.is_empty(),
        V::Int(_) => false,
    }
}

/// One acquisition's images, plus constant fields the caller adds (fields the
/// web app attached to the acquisition that the images do not carry).
pub struct View<'a> {
    pub data: &'a Data,
    pub rows: Vec<usize>,
    pub extra: Vec<(String, V)>,
    /// Columns with at least one non-empty value, in column order.
    pub present: Vec<String>,
}

impl<'a> View<'a> {
    pub fn new(data: &'a Data, rows: Vec<usize>, extra: Vec<(String, V)>) -> View<'a> {
        let mut present: Vec<String> = data
            .columns
            .iter()
            .filter(|c| {
                let col = data.table.col(c).unwrap();
                rows.iter().any(|&r| !v_empty(&col.cells[r]))
            })
            .cloned()
            .collect();
        let extra: Vec<(String, V)> = extra
            .into_iter()
            .filter(|(k, v)| !present.contains(k) && !v_empty(v))
            .collect();
        present.extend(extra.iter().map(|(k, _)| k.clone()));
        View { data, rows, extra, present }
    }

    fn col(&self, name: &str) -> Option<&Col> {
        self.data.table.col(name)
    }

    fn constant(&self, name: &str) -> Option<&V> {
        self.extra.iter().find(|(k, _)| k == name).map(|(_, v)| v)
    }

    /// The column's cells over the view's rows.
    fn cells(&self, name: &str) -> Vec<V> {
        if let Some(v) = self.constant(name) {
            return vec![v.clone(); self.rows.len()];
        }
        match self.col(name) {
            Some(c) => self.rows.iter().map(|&r| c.cells[r].clone()).collect(),
            None => vec![V::None; self.rows.len()],
        }
    }

    /// `col.unique().tolist()` without empty values, in order of appearance.
    fn unique(&self, name: &str) -> Vec<P> {
        if let Some(v) = self.constant(name) {
            return vec![P::cell(v)];
        }
        let Some(c) = self.col(name) else { return vec![] };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &r in &self.rows {
            let v = &c.cells[r];
            if v_empty(v) {
                continue;
            }
            if seen.insert(c.codes[r]) {
                out.push(P::cell(v));
            }
        }
        out
    }
}

/// `_find_column_match`: exact, without spaces, without underscores, then
/// ignoring case, then ignoring case, spaces and underscores.
pub fn find_column(field: &str, columns: &[String]) -> Option<String> {
    if columns.iter().any(|c| c == field) {
        return Some(field.to_string());
    }
    let no_space = field.replace(' ', "");
    if columns.contains(&no_space) {
        return Some(no_space);
    }
    let no_us = field.replace('_', "");
    if columns.contains(&no_us) {
        return Some(no_us);
    }
    let lower = py::lower(field);
    if let Some(c) = columns.iter().find(|c| py::lower(c) == lower) {
        return Some(c.clone());
    }
    let norm = |s: &str| py::lower(&s.replace([' ', '_'], ""));
    let f = norm(field);
    columns.iter().find(|c| norm(c) == f).cloned()
}

// ---------------------------------------------------------------------------
// Constraint helpers (validation/helpers.py)
// ---------------------------------------------------------------------------

/// `normalize_value`
pub fn normalize(v: &P) -> P {
    match v {
        P::Int(_) | P::Float(_) => v.clone(),
        P::List(l) => P::List(l.iter().map(normalize).collect()),
        P::Str(s) => P::Str(py::lower(py::strip(s))),
        other => P::Str(py::lower(py::strip(&str_of(other)))),
    }
}

/// `try_numeric` inside `check_equality`.
fn try_numeric(v: &P) -> P {
    match v {
        P::Str(s) => {
            if s.contains('.') {
                match py::parse_float(s) {
                    py::Parsed::Ok(f) => P::Float(f),
                    _ => v.clone(),
                }
            } else {
                match py::parse_int(s) {
                    py::Parsed::Ok(i) => P::Int(i),
                    _ => v.clone(),
                }
            }
        }
        P::Int(i) => P::Float(*i as f64),
        P::Float(_) => v.clone(),
        other => other.clone(),
    }
}

/// `x != y` for the "conversion was successful" tests (NaN != NaN).
fn ne(a: &P, b: &P) -> bool {
    !pyval::eq(a, b)
}

fn norm_for_cmp(v: &P) -> P {
    if let P::List(l) | P::Tuple(l) = v {
        return P::Tuple(l.iter().map(norm_for_cmp).collect());
    }
    let n = try_numeric(v);
    if ne(&n, v) {
        return n;
    }
    if let P::Str(_) = v {
        return normalize(v);
    }
    v.clone()
}

/// `check_equality`
pub fn check_equality(val: &P, expected: &P) -> bool {
    if let (P::List(l), P::Str(_)) = (val, expected) {
        if l.len() == 1 {
            if let P::Str(_) = l[0] {
                return pyval::eq(&normalize(&l[0]), &normalize(expected));
            }
        }
        return false;
    }
    if let (P::Str(_), P::List(l)) = (val, expected) {
        if l.len() == 1 {
            if let P::Str(_) = l[0] {
                return pyval::eq(&normalize(val), &normalize(&l[0]));
            }
        }
        return false;
    }
    if matches!(val, P::Str(_)) || matches!(expected, P::Str(_)) {
        let vn = try_numeric(val);
        let en = try_numeric(expected);
        if (ne(&vn, val) || val.is_num()) && (ne(&en, expected) || expected.is_num()) {
            return pyval::eq(&vn, &en);
        }
        return pyval::eq(&normalize(val), &normalize(expected));
    }
    pyval::eq(&norm_for_cmp(val), &norm_for_cmp(expected))
}

fn check_contains(actual: &P, sub: &P) -> bool {
    let sub = py::lower(py::strip(&str_of(sub)));
    match actual {
        P::Str(_) => matches!(normalize(actual), P::Str(s) if s.contains(&sub)),
        P::List(l) | P::Tuple(l) => l
            .iter()
            .any(|x| matches!(x, P::Str(_)) && matches!(normalize(x), P::Str(s) if s.contains(&sub))),
        _ => false,
    }
}

fn check_contains_any(actual: &P, list: &[P]) -> bool {
    match actual {
        P::List(l) | P::Tuple(l) => {
            let a: Vec<P> = l.iter().map(normalize).collect();
            let mut c: Vec<P> = Vec::new();
            for item in list {
                match item {
                    P::List(x) | P::Tuple(x) => c.extend(x.iter().map(normalize)),
                    other => c.push(normalize(other)),
                }
            }
            c.iter().any(|x| pyval::contains(&a, x))
        }
        P::Str(_) => {
            let P::Str(a) = normalize(actual) else { return false };
            list.iter().any(|s| matches!(normalize(s), P::Str(n) if a.contains(&n)))
        }
        _ => false,
    }
}

fn check_contains_all(actual: &P, list: &[P]) -> bool {
    match actual {
        P::List(l) | P::Tuple(l) => {
            let a: Vec<P> = l.iter().map(normalize).collect();
            list.iter().map(normalize).all(|x| pyval::contains(&a, &x))
        }
        _ => false,
    }
}

/// The constraint keys of a field entry (`fdef.get(...)`: null counts as absent).
#[derive(Clone, Default)]
pub struct Constraint {
    pub value: Option<P>,
    pub tolerance: Option<P>,
    pub contains: Option<P>,
    pub contains_any: Option<P>,
    pub contains_all: Option<P>,
    pub min: Option<P>,
    pub max: Option<P>,
}

fn get(o: &Map<String, Value>, k: &str) -> Option<P> {
    o.get(k).filter(|v| !v.is_null()).map(P::schema)
}

impl Constraint {
    pub fn of(f: &Map<String, Value>) -> Constraint {
        Constraint {
            value: get(f, "value"),
            tolerance: get(f, "tolerance"),
            contains: get(f, "contains"),
            contains_any: get(f, "contains_any"),
            contains_all: get(f, "contains_all"),
            min: get(f, "min"),
            max: get(f, "max"),
        }
    }
}

fn seq(p: &P) -> Vec<P> {
    match p {
        P::List(l) | P::Tuple(l) => l.clone(),
        P::Str(s) => s.chars().map(|c| P::Str(c.to_string())).collect(),
        other => vec![other.clone()],
    }
}

fn lt(a: &P, b: &P) -> bool {
    a.num() < b.num()
}

/// `make_hashable(normalize_value(...))` items, compared as sets.
fn set_eq(a: &[P], b: &[P]) -> bool {
    let hash = |p: &P| match p {
        P::List(l) => P::Tuple(l.clone()),
        other => other.clone(),
    };
    let a: Vec<P> = a.iter().map(hash).collect();
    let b: Vec<P> = b.iter().map(hash).collect();
    a.iter().all(|x| pyval::contains(&b, x)) && b.iter().all(|x| pyval::contains(&a, x))
}

/// `validate_constraint`
pub fn validate_constraint(actual: &P, c: &Constraint) -> bool {
    if let Some(l) = &c.contains_any {
        return check_contains_any(actual, &seq(l));
    }
    if let Some(l) = &c.contains_all {
        return check_contains_all(actual, &seq(l));
    }
    if let Some(s) = &c.contains {
        return check_contains(actual, s);
    }
    if c.min.is_some() || c.max.is_some() {
        if !actual.is_num() {
            return false;
        }
        if let Some(m) = &c.min {
            if lt(actual, m) {
                return false;
            }
        }
        if let Some(m) = &c.max {
            if actual.num() > m.num() {
                return false;
            }
        }
        return true;
    }
    if let Some(t) = &c.tolerance {
        if !actual.is_num() {
            return false;
        }
        let Some(e) = c.value.as_ref().filter(|e| e.is_num()) else { return false };
        let (e, t, a) = (e.num(), t.num(), actual.num());
        return e - t <= a && a <= e + t;
    }
    if let Some(P::List(exp)) = &c.value {
        if !actual.is_seq() {
            return false;
        }
        let a: Vec<P> = actual.items().iter().map(normalize).collect();
        let e: Vec<P> = exp.iter().map(normalize).collect();
        return set_eq(&a, &e);
    }
    if let Some(e) = &c.value {
        return check_equality(actual, e);
    }
    true
}

fn flatten(values: &[P]) -> Vec<P> {
    let mut out = Vec::new();
    for v in values {
        match v {
            P::List(l) | P::Tuple(l) => out.extend(l.iter().cloned()),
            other => out.push(other.clone()),
        }
    }
    out
}

/// `validate_field_values`: (passed, invalid values, message).
pub fn validate_field_values(values: &[P], c: &Constraint) -> (bool, Vec<P>, String) {
    let only = |k: Constraint| k;
    if let Some(l) = &c.contains_any {
        let k = only(Constraint { contains_any: Some(l.clone()), ..Default::default() });
        let inv: Vec<P> = values.iter().filter(|v| !validate_constraint(v, &k)).cloned().collect();
        if !inv.is_empty() {
            let m = format!("Expected to contain any of {}, but got {}", pyval::repr(l), list_repr(&inv));
            return (false, inv, m);
        }
    } else if let Some(l) = &c.contains_all {
        let k = only(Constraint { contains_all: Some(l.clone()), ..Default::default() });
        let inv: Vec<P> = values.iter().filter(|v| !validate_constraint(v, &k)).cloned().collect();
        if !inv.is_empty() {
            let m = format!("Expected to contain all of {}, but got {}", pyval::repr(l), list_repr(&inv));
            return (false, inv, m);
        }
    } else if let Some(s) = &c.contains {
        let k = only(Constraint { contains: Some(s.clone()), ..Default::default() });
        let inv: Vec<P> = values.iter().filter(|v| !validate_constraint(v, &k)).cloned().collect();
        if !inv.is_empty() {
            let m = format!("Expected to contain '{}', but got {}", str_of(s), list_repr(&inv));
            return (false, inv, m);
        }
    } else if c.min.is_some() || c.max.is_some() {
        let vals = flatten(values);
        let non: Vec<P> = vals.iter().filter(|v| !v.is_num()).cloned().collect();
        if !non.is_empty() {
            let m = format!("Field must be numeric; found {}", list_repr(&non));
            return (false, non, m);
        }
        let k = only(Constraint { min: c.min.clone(), max: c.max.clone(), ..Default::default() });
        let inv: Vec<P> = vals.iter().filter(|v| !validate_constraint(v, &k)).cloned().collect();
        if !inv.is_empty() {
            let range = match (&c.min, &c.max) {
                (Some(a), Some(b)) => format!("{}-{}", str_of(a), str_of(b)),
                (Some(a), None) => format!(">= {}", str_of(a)),
                (None, Some(b)) => format!("<= {}", str_of(b)),
                _ => unreachable!(),
            };
            let m = format!("Expected {range}, but got {}", list_repr(&inv));
            return (false, inv, m);
        }
    } else if let Some(t) = &c.tolerance {
        let vals = flatten(values);
        let non: Vec<P> = vals.iter().filter(|v| !v.is_num()).cloned().collect();
        if !non.is_empty() {
            let m = format!("Field must be numeric; found {}", list_repr(&non));
            return (false, non, m);
        }
        let mut inv = Vec::new();
        match &c.value {
            Some(P::List(e)) => {
                if vals.len() != e.len() {
                    let m = format!("Expected {} values, got {}", e.len(), vals.len());
                    return (false, vals, m);
                }
                for (v, ev) in vals.iter().zip(e) {
                    let k = Constraint { value: Some(ev.clone()), tolerance: Some(t.clone()), ..Default::default() };
                    if !validate_constraint(v, &k) {
                        inv.push(v.clone());
                    }
                }
            }
            other => {
                let k = Constraint { value: other.clone(), tolerance: Some(t.clone()), ..Default::default() };
                inv = vals.iter().filter(|v| !validate_constraint(v, &k)).cloned().collect();
            }
        }
        if !inv.is_empty() {
            let e = c.value.as_ref().map(str_of).unwrap_or_else(|| "None".into());
            let m = format!("Expected {e} ±{}, but got {}", str_of(t), list_repr(&inv));
            return (false, inv, m);
        }
    } else if let Some(e @ P::List(_)) = &c.value {
        let k = Constraint { value: Some(e.clone()), ..Default::default() };
        let ok = if values.len() == 1 && values[0].is_seq() {
            validate_constraint(&values[0], &k)
        } else {
            validate_constraint(&P::List(values.to_vec()), &k)
        };
        if !ok {
            let m = format!("Expected {}, got {}", str_of(e), list_repr(values));
            return (false, values.to_vec(), m);
        }
    } else if let Some(e) = &c.value {
        let k = Constraint { value: Some(e.clone()), ..Default::default() };
        let inv: Vec<P> = values.iter().filter(|v| !validate_constraint(v, &k)).cloned().collect();
        if !inv.is_empty() {
            let m = if inv.len() == 1 {
                format!("Expected {} but got {}", str_of(e), str_of(&inv[0]))
            } else {
                format!("Expected {} but got values: {}", str_of(e), list_repr(&inv))
            };
            return (false, inv, m);
        }
    }
    (true, vec![], "Passed.".into())
}

fn has_graded_edges(f: &Map<String, Value>) -> bool {
    ["errorMin", "errorMax", "errorTolerance"].iter().any(|k| f.get(*k).is_some_and(|v| !v.is_null()))
}

/// `validate_field_graded`: (status, message).
fn validate_graded(values: &[P], f: &Map<String, Value>) -> (St, String) {
    let target = Constraint {
        value: get(f, "value"),
        tolerance: get(f, "tolerance"),
        min: get(f, "min"),
        max: get(f, "max"),
        ..Default::default()
    };
    let (ok, _, message) = validate_field_values(values, &target);
    if ok {
        return (St::Ok, message);
    }
    let accept = if let Some(et) = get(f, "errorTolerance") {
        Constraint { value: get(f, "value"), tolerance: Some(et), ..Default::default() }
    } else {
        Constraint { min: get(f, "errorMin"), max: get(f, "errorMax"), ..Default::default() }
    };
    let (acc, _, _) = validate_field_values(values, &accept);
    (if acc { St::Warning } else { St::Error }, message)
}

fn format_actual(values: &[P]) -> String {
    if values.len() == 1 {
        str_of(&values[0])
    } else {
        values.iter().map(str_of).collect::<Vec<_>>().join(", ")
    }
}

/// `apply_message_template`: %V = the values found, %% = %.
fn apply_template(t: &str, values: &[P]) -> String {
    t.replace("%%", "\u{0}").replace("%V", &format_actual(values)).replace('\u{0}', "%")
}

fn custom_message(f: &Map<String, Value>, st: St, values: &[P]) -> Option<String> {
    let key = match st {
        St::Error => "errorMessage",
        St::Warning => "warningMessage",
        _ => return None,
    };
    match f.get(key) {
        Some(Value::String(t)) if !t.is_empty() => Some(apply_template(t, values)),
        _ => None,
    }
}

/// `format_constraint_description`
fn describe(c: &Constraint) -> String {
    if let Some(l) = &c.contains_any {
        return format!("contains_any={}", pyval::repr(l));
    }
    if let Some(l) = &c.contains_all {
        return format!("contains_all={}", pyval::repr(l));
    }
    if let Some(s) = &c.contains {
        return format!("contains='{}'", str_of(s));
    }
    match (&c.min, &c.max) {
        (Some(a), Some(b)) => return format!("range={}-{}", str_of(a), str_of(b)),
        (Some(a), None) => return format!("min={}", str_of(a)),
        (None, Some(b)) => return format!("max={}", str_of(b)),
        _ => {}
    }
    if let Some(t) = &c.tolerance {
        return format!("value=None ± {}", str_of(t));
    }
    "(none)".into()
}

/// The `expected` of a field record: the value, else a description of the
/// other constraints, else nothing.
fn expected_of(c: &Constraint) -> Option<P> {
    if c.value.is_some() {
        return c.value.clone();
    }
    if c.tolerance.is_some()
        || c.contains.is_some()
        || c.contains_any.is_some()
        || c.contains_all.is_some()
        || c.min.is_some()
        || c.max.is_some()
    {
        return Some(P::Str(describe(c)));
    }
    None
}

// ---------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum St {
    Ok,
    Warning,
    Error,
    Na,
    /// A rule waiting for its outcome.
    Pending,
}

impl St {
    /// The status word the web app and reports use.
    pub fn word(self) -> &'static str {
        match self {
            St::Ok => "pass",
            St::Warning => "warning",
            St::Error => "fail",
            St::Na => "na",
            St::Pending => "pending",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Kind {
    Field,
    Series,
    Rule,
}

/// One check result (a `create_compliance_record`).
#[derive(Clone, Debug)]
pub struct Rec {
    pub kind: Kind,
    pub field: String,
    pub series: Option<String>,
    pub rule_name: Option<String>,
    /// Rule results: whether the rule is a schema-level rule (D1).
    pub schema_rule: bool,
    pub status: St,
    pub message: String,
    pub value: P,
    pub expected: Option<P>,
}

/// A rule to run on one acquisition (see `rules_host.py`).
#[derive(Clone, Debug)]
pub struct Job {
    /// Index of the rule's record.
    pub slot: usize,
    pub name: String,
    pub implementation: String,
    pub columns: Vec<String>,
    pub dtypes: Vec<&'static str>,
    pub rows: Vec<Vec<V>>,
    pub params: Map<String, Value>,
    pub legacy_not_found: bool,
}

impl Job {
    pub fn json(&self) -> Value {
        let rows: Vec<Value> = self
            .rows
            .iter()
            .map(|r| Value::Array(r.iter().map(|v| P::cell(v).json()).collect()))
            .collect();
        let types: Map<String, Value> = self
            .columns
            .iter()
            .filter_map(|c| field_type(c).map(|t| (c.clone(), Value::from(t))))
            .collect();
        json!({
            "slot": self.slot,
            "name": self.name,
            "implementation": self.implementation,
            "columns": self.columns,
            "dtypes": self.dtypes,
            "rows": rows,
            "params": self.params,
            "legacy_not_found": self.legacy_not_found,
            "types": types,
        })
    }
}

/// The registry value type of a field (number, list_number, list_string).
pub fn field_type(name: &str) -> Option<&'static str> {
    static TXT: &str = include_str!("../data/field_types.txt");
    TXT.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('\t'))
        .find(|(k, _)| *k == name)
        .map(|(_, t)| t)
}

fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn text(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| match x {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    })
}

fn is_optional(f: &Map<String, Value>) -> bool {
    match f.get("optional") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        _ => false,
    }
}

/// D2: a field that expects an empty value is satisfied by its absence.
fn expects_empty(f: &Map<String, Value>) -> bool {
    match f.get("value") {
        Some(Value::Null) => true,
        Some(Value::String(s)) => py::strip(s).is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    }
}

fn warning_severity(f: &Map<String, Value>) -> bool {
    f.get("severity").and_then(Value::as_str) == Some("warning")
}

// ---------------------------------------------------------------------------
// Checking one acquisition
// ---------------------------------------------------------------------------

fn field_records(view: &View, fields: &[Value], out: &mut Vec<Rec>) {
    let empty = Map::new();
    for fv in fields {
        let f = fv.as_object().unwrap_or(&empty);
        let name = text(fv, "field").unwrap_or_default();
        let c = Constraint::of(f);
        let fail = if warning_severity(f) { St::Warning } else { St::Error };
        let rec = |status: St, message: String, value: P| Rec {
            kind: Kind::Field,
            field: name.clone(),
            series: None,
            rule_name: None,
            schema_rule: false,
            status,
            message,
            value,
            expected: expected_of(&c),
        };
        let Some(col) = find_column(&name, &view.present) else {
            // D2
            let (st, msg) = if f.contains_key("value") && expects_empty(f) {
                (St::Ok, "Passed.".to_string())
            } else if is_optional(f) {
                (St::Na, "Field not found in input session.".to_string())
            } else {
                (fail, "Field not found in input session.".to_string())
            };
            out.push(rec(st, msg, P::None));
            continue;
        };
        let values = view.unique(&col);
        let (status, mut message) = if has_graded_edges(f) {
            validate_graded(&values, f)
        } else {
            let (ok, _, m) = validate_field_values(&values, &c);
            (if ok { St::Ok } else { fail }, m)
        };
        if let Some(m) = custom_message(f, status, &values) {
            message = m;
        }
        out.push(rec(status, message, P::List(values)));
    }
}

fn series_records(view: &View, series: &[Value], out: &mut Vec<Rec>) {
    let empty = Map::new();
    for s in series {
        let name = text(s, "name").unwrap_or_else(|| "<unnamed>".into());
        let fields: Vec<&Map<String, Value>> = arr(s, "fields").iter().map(|f| f.as_object().unwrap_or(&empty)).collect();
        if fields.is_empty() {
            continue;
        }
        let fname = |f: &Map<String, Value>| f.get("field").and_then(Value::as_str).unwrap_or("").to_string();
        let field_list = fields.iter().map(|f| fname(f)).collect::<Vec<_>>().join(", ");
        let all_warning = fields.iter().all(|f| warning_severity(f));
        let fail = if all_warning { St::Warning } else { St::Error };
        let rec = |status: St, message: String| Rec {
            kind: Kind::Series,
            field: field_list.clone(),
            series: Some(name.clone()),
            rule_name: None,
            schema_rule: false,
            status,
            message,
            value: P::None,
            expected: None,
        };
        // D2: missing fields fail the series, unless optional or expecting empty
        let mut missing = Vec::new();
        let mut checks: Vec<(&Map<String, Value>, String)> = Vec::new();
        for f in &fields {
            match find_column(&fname(f), &view.present) {
                Some(c) => checks.push((f, c)),
                None => {
                    if !(is_optional(f) || (f.contains_key("value") && expects_empty(f))) {
                        missing.push(fname(f));
                    }
                }
            }
        }
        if !missing.is_empty() {
            let word = if missing.len() == 1 { "field" } else { "fields" };
            out.push(rec(
                fail,
                format!("Series not found (required {word} '{}' not in data)", missing.join(", ")),
            ));
            continue;
        }
        let cols: Vec<Vec<P>> = checks.iter().map(|(_, c)| view.cells(c).iter().map(P::cell).collect()).collect();
        let cons: Vec<Constraint> = checks.iter().map(|(f, _)| Constraint::of(f)).collect();
        let found = (0..view.rows.len()).any(|i| cols.iter().zip(&cons).all(|(col, c)| validate_constraint(&col[i], c)));
        if found {
            out.push(rec(St::Ok, "Passed.".into()));
            continue;
        }
        let mut desc = Vec::new();
        for f in &fields {
            let c = Constraint::of(f);
            let n = fname(f);
            if c.min.is_some() || c.max.is_some() {
                desc.push(match (&c.min, &c.max) {
                    (Some(a), Some(b)) => format!("{n} in [{}, {}]", str_of(a), str_of(b)),
                    (Some(a), None) => format!("{n} >= {}", str_of(a)),
                    (None, Some(b)) => format!("{n} <= {}", str_of(b)),
                    _ => unreachable!(),
                });
            } else if let Some(e) = &c.value {
                match &c.tolerance {
                    Some(t) => desc.push(format!("{n}={}±{}", str_of(e), str_of(t))),
                    None => desc.push(format!("{n}={}", str_of(e))),
                }
            } else if let Some(s) = &c.contains {
                desc.push(format!("{n} contains '{}'", str_of(s)));
            } else if let Some(l) = &c.contains_any {
                desc.push(format!("{n} contains any of {}", pyval::repr(l)));
            } else if let Some(l) = &c.contains_all {
                desc.push(format!("{n} contains all of {}", pyval::repr(l)));
            }
        }
        let mut message = format!("Series '{name}' not found with constraints: {}", desc.join(" AND "));
        let mut custom = Vec::new();
        for ((f, col), (cells, c)) in checks.iter().zip(cols.iter().zip(&cons)) {
            let key = if fail == St::Warning { "warningMessage" } else { "errorMessage" };
            if !f.get(key).is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
                continue;
            }
            if cells.iter().any(|x| validate_constraint(x, c)) {
                continue;
            }
            let _ = col;
            let mut seen: Vec<String> = Vec::new();
            for x in cells {
                if x.is_empty() {
                    continue;
                }
                let s = str_of(x);
                if !seen.contains(&s) {
                    seen.push(s);
                }
            }
            let seen: Vec<P> = seen.into_iter().map(P::Str).collect();
            if let Some(m) = custom_message(f, fail, &seen) {
                custom.push(m);
            }
        }
        if !custom.is_empty() {
            message = custom.join("; ");
        }
        out.push(rec(fail, message));
    }
}

/// Parameter values: definition defaults overlaid with the configured values
/// (an explicit null stays null), all numbers as floats (`resolve_rule_params`
/// on a `normalize_numeric_values` schema).
pub fn rule_params(rule: &Value) -> Map<String, Value> {
    fn resolve(v: Option<&Value>) -> Map<String, Value> {
        match v {
            Some(Value::Object(o)) => o.clone(),
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|d| {
                    let n = d.get("name")?.as_str()?;
                    Some((n.to_string(), d.get("default").cloned().unwrap_or(Value::Null)))
                })
                .collect(),
            _ => Map::new(),
        }
    }
    let mut p = resolve(rule.get("parameterDefinitions"));
    for (k, v) in resolve(rule.get("parameters")) {
        p.insert(k, v);
    }
    p.into_iter().map(|(k, v)| (k, floats(&v))).collect()
}

/// `normalize_numeric_values` on JSON.
fn floats(v: &Value) -> Value {
    match v {
        Value::Bool(b) => json!(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => serde_json::Number::from_f64(n.as_f64().unwrap_or(0.0)).map(Value::Number).unwrap_or(Value::Null),
        Value::Array(a) => Value::Array(a.iter().map(floats).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), floats(x))).collect()),
        other => other.clone(),
    }
}

/// Columns the core computes for rules.
pub const COMPUTED: &[&str] = &["Count", "SliceCount"];

/// One grouping level: sorted values and each row's rank.
struct Lvl {
    rank: Vec<u32>,
    values: Vec<V>,
    dtype: &'static str,
}

fn level_of(view: &View, name: &str) -> Lvl {
    let dname = |d: Option<Dtype>| match d {
        Some(Dtype::Int) => "int64",
        Some(Dtype::Float) => "float64",
        _ => "object",
    };
    if let Some(v) = view.constant(name) {
        let d = match v {
            V::Int(_) => Some(Dtype::Int),
            V::Float(_) => Some(Dtype::Float),
            _ => None,
        };
        return Lvl { rank: vec![0; view.rows.len()], values: vec![v.clone()], dtype: dname(d) };
    }
    let col = view.col(name).unwrap();
    match table::level(col, &view.rows) {
        Ok(l) => Lvl { rank: l.rank, values: l.values, dtype: dname(l.numeric) },
        Err(_) => {
            // values pandas cannot sort: order of first appearance
            let mut index: HashMap<u32, u32> = HashMap::new();
            let mut values = Vec::new();
            let mut rank = Vec::new();
            for &r in &view.rows {
                let n = index.len() as u32;
                let k = *index.entry(col.codes[r]).or_insert_with(|| {
                    values.push(col.cells[r].clone());
                    n
                });
                rank.push(k);
            }
            Lvl { rank, values, dtype: dname(if col.dtype == Dtype::Object { None } else { Some(col.dtype) }) }
        }
    }
}

/// D5's slice count for a group of rows: slices of a mosaic, else distinct
/// slice locations when there are several, else the number of images.
fn slice_count(view: &View, rows: &[usize]) -> i128 {
    let mosaic = view.col("NumberOfImagesInMosaic");
    if let Some(c) = mosaic {
        if let Some(v) = rows.iter().map(|&i| &c.cells[view.rows[i]]).find(|v| !v_empty(v)) {
            if let py::Parsed::Ok(n) = py::to_int(v) {
                return n;
            }
        }
    }
    if let Some(c) = view.col("SliceLocation") {
        let distinct: HashSet<u32> = rows
            .iter()
            .map(|&i| c.codes[view.rows[i]])
            .filter(|&k| k != table::NA)
            .collect();
        if distinct.len() > 1 {
            return distinct.len() as i128;
        }
    }
    rows.len() as i128
}

fn rule_record(
    view: &View,
    rule: &Value,
    schema_rule: bool,
    legacy: bool,
    out: &mut Vec<Rec>,
    jobs: &mut Vec<Job>,
) {
    let strs = |k: &str| -> Vec<String> { arr(rule, k).iter().filter_map(Value::as_str).map(String::from).collect() };
    let fields = strs("fields");
    let optional = strs("optional_fields");
    let mut names = fields.clone();
    for f in &optional {
        if !names.contains(f) {
            names.push(f.clone());
        }
    }
    let id = text(rule, "id").unwrap_or_default();
    let name = text(rule, "name").unwrap_or_else(|| id.clone());
    let description = text(rule, "description").unwrap_or_default();
    let present = |f: &String| COMPUTED.contains(&f.as_str()) || view.present.contains(f);
    let mut rec = Rec {
        kind: Kind::Rule,
        field: names.join(", "),
        series: None,
        rule_name: Some(name.clone()),
        schema_rule,
        status: St::Pending,
        message: String::new(),
        value: P::None,
        expected: Some(P::Str(description)),
    };
    let missing: Vec<&String> = fields.iter().filter(|f| !present(f) && !optional.contains(f)).collect();
    if !missing.is_empty() {
        rec.status = St::Error;
        rec.message = format!(
            "Missing fields: {}.",
            missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
        );
        out.push(rec);
        return;
    }
    let available: Vec<&String> = names.iter().filter(|f| present(f)).collect();
    if available.is_empty() {
        return;
    }
    let data_cols: Vec<&String> = available.iter().copied().filter(|f| !COMPUTED.contains(&f.as_str())).collect();
    let levels: Vec<Lvl> = data_cols.iter().map(|f| level_of(view, f)).collect();
    // groups in sorted key order (pandas groupby, sort=True, dropna=False)
    let mut map: HashMap<Vec<u32>, usize> = HashMap::new();
    let mut combos: Vec<Vec<u32>> = Vec::new();
    let mut members: Vec<Vec<usize>> = Vec::new();
    for i in 0..view.rows.len() {
        let combo: Vec<u32> = levels.iter().map(|l| l.rank[i]).collect();
        let g = *map.entry(combo.clone()).or_insert_with(|| {
            combos.push(combo);
            members.push(Vec::new());
            members.len() - 1
        });
        members[g].push(i);
    }
    let mut order: Vec<usize> = (0..combos.len()).collect();
    order.sort_by(|&a, &b| combos[a].cmp(&combos[b]));
    let data_count = view.col("Count").filter(|_| view.present.iter().any(|p| p == "Count"));
    let mut columns: Vec<String> = data_cols.iter().map(|s| s.to_string()).collect();
    let mut dtypes: Vec<&'static str> = levels.iter().map(|l| l.dtype).collect();
    // Count where the rule lists it, else last; SliceCount only when listed
    let mut computed: Vec<&str> = available.iter().filter(|f| COMPUTED.contains(&f.as_str())).map(|s| s.as_str()).collect();
    if !computed.contains(&"Count") {
        computed.push("Count");
    }
    let mut rows: Vec<Vec<V>> = Vec::new();
    for &g in &order {
        let mut row: Vec<V> = combos[g].iter().zip(&levels).map(|(&k, l)| l.values[k as usize].clone()).collect();
        for c in &computed {
            let v = match *c {
                "Count" => match data_count {
                    // rows that carry their own image count (the web app's
                    // per-series rows): the sum within the combination
                    Some(col) => {
                        let mut s = 0.0;
                        let mut int = true;
                        for &i in &members[g] {
                            match &col.cells[view.rows[i]] {
                                V::Int(x) => s += *x as f64,
                                V::Float(x) if !x.is_nan() => {
                                    s += x;
                                    int = false
                                }
                                _ => {}
                            }
                        }
                        if int {
                            V::Int(s as i128)
                        } else {
                            V::Float(s)
                        }
                    }
                    None => V::Int(members[g].len() as i128),
                },
                _ => V::Int(slice_count(view, &members[g])),
            };
            row.push(v);
        }
        rows.push(row);
    }
    for c in &computed {
        columns.push(c.to_string());
        dtypes.push("int64");
    }
    jobs.push(Job {
        slot: out.len(),
        name: name.clone(),
        implementation: text(rule, "implementation").unwrap_or_default(),
        columns,
        dtypes,
        rows,
        params: rule_params(rule),
        legacy_not_found: legacy,
    });
    out.push(rec);
}

/// Checks one acquisition against one schema acquisition (fields, series,
/// its rules and the schema's top-level rules). Returns the records and the
/// rule jobs (whose `slot`s index the records).
pub fn check_acquisition(view: &View, schema: &Value, schema_acq: &Value, with_rules: bool) -> (Vec<Rec>, Vec<Job>) {
    let mut out = Vec::new();
    let mut jobs = Vec::new();
    field_records(view, arr(schema_acq, "fields"), &mut out);
    series_records(view, arr(schema_acq, "series"), &mut out);
    if with_rules {
        let legacy = schema.get("formatVersion").is_none();
        for r in arr(schema_acq, "rules") {
            rule_record(view, r, false, legacy, &mut out, &mut jobs);
        }
        for r in arr(schema, "rules") {
            rule_record(view, r, true, legacy, &mut out, &mut jobs);
        }
    }
    (out, jobs)
}

/// A rule's outcome from the host.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub slot: usize,
    /// pass, warning, fail or na
    pub status: String,
    pub message: String,
    /// `str(value.to_dict(orient="list"))`
    pub value: String,
}

pub fn outcomes_from_json(v: &Value) -> Vec<Outcome> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|o| Outcome {
                    slot: o.get("slot").and_then(Value::as_u64).unwrap_or(u64::MAX) as usize,
                    status: text(o, "status").unwrap_or_default(),
                    message: text(o, "message").unwrap_or_default(),
                    value: text(o, "value").unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Puts rule outcomes into their records.
pub fn apply_outcomes(recs: &mut [Rec], outcomes: &[Outcome]) {
    for o in outcomes {
        if let Some(r) = recs.get_mut(o.slot) {
            r.status = match o.status.as_str() {
                "pass" => St::Ok,
                "warning" => St::Warning,
                "na" => St::Na,
                _ => St::Error,
            };
            r.message = if r.status == St::Ok && o.message.is_empty() { "OK".into() } else { o.message.clone() };
            r.value = P::Str(o.value.clone());
        }
    }
}

/// The web app's result rows (what `validate_acquisition_direct` returned).
pub fn ui_results(recs: &[Rec]) -> Value {
    let rows: Vec<Value> = recs
        .iter()
        .map(|r| {
            let actual = match &r.value {
                P::List(l) => l.first().map(P::json).unwrap_or(Value::Null),
                other => other.json(),
            };
            let mut o = Map::new();
            o.insert("fieldPath".into(), Value::String(r.field.clone()));
            o.insert("fieldName".into(), Value::String(r.field.clone()));
            o.insert("status".into(), Value::from(r.status.word()));
            o.insert("message".into(), Value::String(r.message.clone()));
            o.insert("actualValue".into(), actual);
            let expected = r.expected.as_ref().map(P::json).unwrap_or(Value::Null);
            o.insert("expectedValue".into(), expected);
            o.insert(
                "validationType".into(),
                Value::from(match r.kind {
                    Kind::Rule => "rule",
                    Kind::Series => "series",
                    Kind::Field => "field",
                }),
            );
            if let Some(n) = &r.rule_name {
                o.insert("rule_name".into(), Value::String(n.clone()));
                if r.expected.is_none() {
                    o.insert("expectedValue".into(), Value::from(""));
                }
                if r.schema_rule {
                    o.insert("schemaRule".into(), Value::Bool(true));
                }
            }
            if let Some(s) = &r.series {
                o.insert("seriesName".into(), Value::String(s.clone()));
            }
            Value::Object(o)
        })
        .collect();
    Value::Array(rows)
}

// ---------------------------------------------------------------------------
// Sessions: pairing and reports
// ---------------------------------------------------------------------------

/// Minimum score (percent of decided field and series checks passed) for an
/// automatic pair, as dicompare-web's matching panel.
pub const MIN_PAIR_SCORE: i64 = 30;

/// Score of a pair: passes over decided checks, rounded percent, and the
/// number of passes (tie-break).
pub fn pair_score(recs: &[Rec]) -> (i64, usize) {
    let pass = recs.iter().filter(|r| r.status == St::Ok).count();
    let total = recs.iter().filter(|r| r.status != St::Na).count();
    let score = if total > 0 { (pass as f64 / total as f64 * 100.0).round() as i64 } else { 0 };
    (score, pass)
}

#[derive(Clone, Debug)]
pub struct Pair {
    pub schema_acquisition: String,
    pub acquisition: Option<String>,
    pub score: Option<i64>,
    pub manual: bool,
}

/// A prepared check of a whole session: pairs, records per pair, rule jobs.
pub struct Plan {
    pub schema_name: String,
    pub schema_version: Option<String>,
    pub pairs: Vec<Pair>,
    /// records of each pair (empty for unpaired)
    pub recs: Vec<Vec<Rec>>,
    /// rule jobs; `slot` is a global index: pair index * 1_000_000 + record index
    pub jobs: Vec<Job>,
    pub unmatched: Vec<String>,
}

const SLOT: usize = 1_000_000;

/// Pairs schema acquisitions with data acquisitions and checks every pair.
/// `fixed` pairs a schema acquisition with a data acquisition (or with
/// nothing, `None`); the rest pair automatically: best score first (ties: more
/// passes), each side used once, never below [`MIN_PAIR_SCORE`].
pub fn prepare(data: &Data, schema: &Value, fixed: &[(String, Option<String>)]) -> Result<Plan, String> {
    let sa: Vec<(String, &Value)> = schema
        .get("acquisitions")
        .and_then(Value::as_object)
        .ok_or("Schema contains no acquisitions")?
        .iter()
        .map(|(k, v)| (k.clone(), v))
        .collect();
    let acqs = data.acquisitions();
    let rows: Vec<Vec<usize>> = acqs.iter().map(|a| data.rows_of(a)).collect();
    let views: Vec<View> = rows.iter().map(|r| View::new(data, r.clone(), vec![])).collect();
    let mut chosen: Vec<Option<usize>> = vec![None; sa.len()];
    let mut manual = vec![false; sa.len()];
    let mut used = vec![false; acqs.len()];
    for (s, d) in fixed {
        let i = sa.iter().position(|(n, _)| n == s).ok_or(format!("The schema has no acquisition named '{s}'"))?;
        manual[i] = true;
        if let Some(d) = d {
            let j = acqs
                .iter()
                .position(|a| a == d || ui_name(a) == *d)
                .ok_or(format!("The data has no acquisition named '{d}'"))?;
            chosen[i] = Some(j);
            used[j] = true;
        }
    }
    let mut scores: Vec<Vec<(i64, usize)>> = vec![vec![(0, 0); acqs.len()]; sa.len()];
    let mut cand = Vec::new();
    for (j, v) in views.iter().enumerate() {
        for (i, (_, a)) in sa.iter().enumerate() {
            let (recs, _) = check_acquisition(v, schema, a, false);
            scores[i][j] = pair_score(&recs);
            if !manual[i] && !used[j] {
                cand.push((i, j));
            }
        }
    }
    cand.sort_by(|&(i1, j1), &(i2, j2)| {
        let (a, b) = (scores[i1][j1], scores[i2][j2]);
        b.0.cmp(&a.0).then(b.1.cmp(&a.1))
    });
    let mut taken_s = manual.clone();
    for (i, j) in cand {
        if taken_s[i] || used[j] || scores[i][j].0 < MIN_PAIR_SCORE {
            continue;
        }
        chosen[i] = Some(j);
        taken_s[i] = true;
        used[j] = true;
    }
    let mut pairs = Vec::new();
    let mut all_recs = Vec::new();
    let mut jobs = Vec::new();
    for (i, (name, a)) in sa.iter().enumerate() {
        pairs.push(Pair {
            schema_acquisition: name.clone(),
            acquisition: chosen[i].map(|j| ui_name(&acqs[j])),
            score: chosen[i].map(|j| scores[i][j].0),
            manual: manual[i],
        });
        match chosen[i] {
            Some(j) => {
                let (recs, js) = check_acquisition(&views[j], schema, a, true);
                for mut job in js {
                    job.slot += i * SLOT;
                    jobs.push(job);
                }
                all_recs.push(recs);
            }
            None => all_recs.push(Vec::new()),
        }
    }
    let unmatched = (0..acqs.len()).filter(|&j| !chosen.contains(&Some(j))).map(|j| ui_name(&acqs[j])).collect();
    Ok(Plan {
        schema_name: text(schema, "name").unwrap_or_default(),
        schema_version: text(schema, "version"),
        pairs,
        recs: all_recs,
        jobs,
        unmatched,
    })
}

/// The report: pairs, every result, information lines, counts and the verdict.
pub fn finalize(mut plan: Plan, outcomes: &[Outcome]) -> Value {
    for o in outcomes {
        let (p, s) = (o.slot / SLOT, o.slot % SLOT);
        if let Some(recs) = plan.recs.get_mut(p) {
            let local = Outcome { slot: s, ..o.clone() };
            apply_outcomes(recs, &[local]);
        }
    }
    let mut results = Vec::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (pair, recs) in plan.pairs.iter().zip(&plan.recs) {
        if pair.acquisition.is_none() {
            results.push(json!({
                "schema_acquisition": pair.schema_acquisition,
                "acquisition": null,
                "kind": "acquisition",
                "field": null, "series": null, "rule_name": null,
                "status": "unmapped",
                "message": format!("No acquisition in the data was paired with schema acquisition '{}'.", pair.schema_acquisition),
                "value": null, "expected": null,
            }));
            *counts.entry("unmapped").or_default() += 1;
            continue;
        }
        for r in recs {
            let st = if r.status == St::Pending { St::Error } else { r.status };
            *counts.entry(st.word()).or_default() += 1;
            results.push(json!({
                "schema_acquisition": pair.schema_acquisition,
                "acquisition": pair.acquisition,
                "kind": match r.kind { Kind::Field => "field", Kind::Series => "series", Kind::Rule => if r.schema_rule { "schema_rule" } else { "rule" } },
                "field": r.field,
                "series": r.series,
                "rule_name": r.rule_name,
                "status": st.word(),
                "message": if r.status == St::Pending { "Rule was not run.".to_string() } else { r.message.clone() },
                "value": r.value.json(),
                "expected": r.expected.as_ref().map(P::json),
            }));
        }
    }
    let passed = counts.get("fail").copied().unwrap_or(0) == 0;
    let pairs: Vec<Value> = plan
        .pairs
        .iter()
        .map(|p| json!({"schema_acquisition": p.schema_acquisition, "acquisition": p.acquisition, "score": p.score, "manual": p.manual}))
        .collect();
    let order = ["pass", "warning", "fail", "na", "unmapped"];
    let counts: Map<String, Value> =
        order.iter().map(|k| (k.to_string(), Value::from(counts.get(k).copied().unwrap_or(0)))).collect();
    json!({
        "dicompare_version": crate::VERSION,
        "schema": {"name": plan.schema_name, "version": plan.schema_version},
        "pairing": pairs,
        "unmatched_acquisitions": plan.unmatched,
        "results": results,
        "counts": counts,
        "passed": passed,
    })
}

pub fn jobs_json(jobs: &[Job]) -> Value {
    Value::Array(jobs.iter().map(Job::json).collect())
}

// ---------------------------------------------------------------------------
// The web app's single-acquisition validation
// ---------------------------------------------------------------------------

/// Values the web app sends for a field: lists as lists.
fn ui_value(v: &Value) -> V {
    match v {
        Value::Null => V::None,
        Value::Bool(b) => V::Int(*b as i128),
        Value::Number(n) => match n.as_i64() {
            Some(i) => V::Int(i as i128),
            None => V::Float(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => V::Str(s.clone()),
        Value::Array(a) => V::List(a.iter().map(ui_value).collect()),
        Value::Object(o) => V::Dict(o.iter().map(|(k, x)| (k.clone(), ui_value(x))).collect()),
    }
}

fn ui_field_name(f: &Value) -> Option<String> {
    for k in ["keyword", "name", "tag"] {
        if let Some(s) = f.get(k).and_then(Value::as_str) {
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

/// Rows from a web-app acquisition (no images loaded: one row per series,
/// as `validate_acquisition_direct` built them; `Count` is the slice count).
pub fn rows_from_ui(acq: &Value) -> Vec<Row> {
    let mut base = Row::new();
    base.insert("Count".into(), V::Int(acq.get("sliceCount").and_then(Value::as_i64).unwrap_or(0) as i128));
    for f in arr(acq, "acquisitionFields") {
        if let Some(n) = ui_field_name(f) {
            crate::value::set(&mut base, &n, ui_value(f.get("value").unwrap_or(&Value::Null)));
        }
    }
    let series = arr(acq, "series");
    if series.is_empty() {
        return vec![base];
    }
    series
        .iter()
        .map(|s| {
            let mut row = base.clone();
            for f in arr(s, "fields") {
                if let Some(n) = ui_field_name(f) {
                    crate::value::set(&mut row, &n, ui_value(f.get("value").unwrap_or(&Value::Null)));
                }
            }
            row
        })
        .collect()
}

/// A table straight from rows (no sorting, one acquisition).
pub fn data_from_ui_rows(rows: &[Row]) -> Res<Data> {
    let mut names: Vec<String> = Vec::new();
    for r in rows {
        for k in r.keys() {
            if !names.contains(k) {
                names.push(k.clone());
            }
        }
    }
    let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    let t = Table::from_rows(rows, &refs)?;
    let columns = names.into_iter().filter(|n| t.has(n)).collect();
    Ok(Data { acquisition: vec!["acquisition".into(); t.n], table: t, columns })
}

/// The schema acquisition the web app asks for (by index, or the only one).
pub fn schema_acquisition(schema: &Value, index: Option<usize>) -> Result<&Value, String> {
    let acqs = schema.get("acquisitions").and_then(Value::as_object).ok_or("Schema contains no acquisitions")?;
    if acqs.is_empty() {
        return Err("Schema contains no acquisitions".into());
    }
    match index {
        Some(i) => acqs.values().nth(i).ok_or(format!(
            "Invalid acquisition index {i}. Schema has {} acquisitions.",
            acqs.len()
        )),
        None if acqs.len() == 1 => Ok(acqs.values().next().unwrap()),
        None => Err(format!(
            "Multiple acquisitions in schema {:?} but no index specified.",
            acqs.keys().collect::<Vec<_>>()
        )),
    }
}

/// Fields of a web-app acquisition to add to its images (gradient-derived
/// fields and the like that the images lack).
pub fn ui_constants(acq: &Value) -> Vec<(String, V)> {
    arr(acq, "acquisitionFields")
        .iter()
        .filter_map(|f| Some((ui_field_name(f)?, ui_value(f.get("value").unwrap_or(&Value::Null)))))
        .collect()
}

/// Validates one web-app acquisition: `{"results": [...], "jobs": "..."}`.
/// Rule rows are "pending" until [`finish_ui`] fills them in from the rule
/// outcomes. The jobs are JSON text inside the JSON, so a JavaScript host
/// passes them on to Python untouched (parsing them in JavaScript would turn
/// 2.0 into 2, which Python rules can tell apart).
pub fn validate_view(view: &View, schema: &Value, index: Option<usize>) -> Result<Value, String> {
    let sa = schema_acquisition(schema, index)?;
    let (recs, jobs) = check_acquisition(view, schema, sa, true);
    Ok(json!({"results": ui_results(&recs), "jobs": jobs_json(&jobs).to_string()}))
}

/// Fills rule outcomes into web-app result rows.
pub fn finish_ui(results: &mut Value, outcomes: &[Outcome]) {
    let Some(rows) = results.as_array_mut() else { return };
    for o in outcomes {
        let Some(r) = rows.get_mut(o.slot) else { continue };
        let st = match o.status.as_str() {
            "pass" => St::Ok,
            "warning" => St::Warning,
            "na" => St::Na,
            _ => St::Error,
        };
        let msg = if st == St::Ok && o.message.is_empty() { "OK".to_string() } else { o.message.clone() };
        r["status"] = Value::from(st.word());
        r["message"] = Value::String(msg);
        r["actualValue"] = Value::String(o.value.clone());
    }
}

/// Records as `check_acquisition_compliance` returned them (status ok,
/// error, warning, na; pending for rules not yet run).
pub fn records_json(recs: &[Rec]) -> Value {
    Value::Array(
        recs.iter()
            .map(|r| {
                let mut o = Map::new();
                o.insert("field".into(), Value::String(r.field.clone()));
                o.insert("value".into(), r.value.json());
                o.insert("message".into(), Value::String(r.message.clone()));
                o.insert(
                    "status".into(),
                    Value::from(match r.status {
                        St::Ok => "ok",
                        St::Error => "error",
                        St::Warning => "warning",
                        St::Na => "na",
                        St::Pending => "pending",
                    }),
                );
                o.insert("series".into(), r.series.clone().map(Value::String).unwrap_or(Value::Null));
                if let Some(e) = &r.expected {
                    o.insert("expected".into(), e.json());
                }
                if let Some(n) = &r.rule_name {
                    o.insert("rule_name".into(), Value::String(n.clone()));
                }
                Value::Object(o)
            })
            .collect(),
    )
}

/// Fills rule outcomes into records from [`records_json`].
pub fn finish_records(records: &mut Value, outcomes: &[Outcome]) {
    let Some(rows) = records.as_array_mut() else { return };
    for o in outcomes {
        let Some(r) = rows.get_mut(o.slot) else { continue };
        let st = match o.status.as_str() {
            "pass" => "ok",
            "warning" => "warning",
            "na" => "na",
            _ => "error",
        };
        r["status"] = Value::from(st);
        r["message"] = Value::String(if st == "ok" && o.message.is_empty() { "OK".into() } else { o.message.clone() });
        r["value"] = Value::String(o.value.clone());
    }
}

/// Data from per-image records JSON as the web parse workers produce it
/// (`[[name, status, payload], ...]`), every column kept.
pub fn data_from_records_json(text: &str) -> Res<Data> {
    let entries = match crate::jsonin::Parser::new(text).records(None) {
        Ok(e) => e,
        Err(e) => return table::fallback(format!("records could not be read: {e}")),
    };
    let mut rows = Vec::new();
    for (_, e) in entries {
        match e {
            crate::jsonin::Entry::Rows(r) => rows.extend(r),
            crate::jsonin::Entry::Skip(_) => {}
            crate::jsonin::Entry::Fallback(_) => return table::fallback("a file is read by the Python reader"),
        }
    }
    if rows.is_empty() {
        return Err(table::Fail::Error("No session data found to process.".into()));
    }
    Data::from_rows(&rows)
}

/// The data acquisition the web app shows under this name.
pub fn find_acquisition(data: &Data, ui: &str) -> Option<String> {
    data.acquisitions().into_iter().find(|a| ui_name(a) == ui || a == ui)
}

/// Validates a web-app acquisition: against its images when `data` holds
/// them (every field of every image, plus fields the app attached to the
/// acquisition), else against rows built from the acquisition table.
pub fn validate_ui(data: Option<&Data>, ui_acq: &Value, schema: &Value, index: Option<usize>) -> Result<Value, String> {
    let name = ui_acq.get("protocolName").and_then(Value::as_str).unwrap_or("");
    if let Some(d) = data {
        if let Some(acq) = find_acquisition(d, name) {
            let view = View::new(d, d.rows_of(&acq), ui_constants(ui_acq));
            return validate_view(&view, schema, index);
        }
    }
    let rows = rows_from_ui(ui_acq);
    let d = data_from_ui_rows(&rows).map_err(|e| format!("{e:?}"))?;
    let view = View::new(&d, (0..d.table.n).collect(), vec![]);
    validate_view(&view, schema, index)
}
