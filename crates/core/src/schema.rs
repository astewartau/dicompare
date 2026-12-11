//! Schema tools: a schema built from a reference session (`build_schema`,
//! used by `Schema.from_session` and `dicompare build`) and schema lint
//! (`lint_schema`) apart from what needs Python (the metaschema, reading rule
//! code and running rule test cases).

use crate::fields::{self, py_eq, py_hashable, py_str, py_truthy};
use crate::py;
use crate::table::{Res, Table};
use crate::ui::{self, J};
use serde_json::{Map, Value};

/// `make_json_serializable(build_schema(df, reference))` as JSON text, for
/// a table whose acquisitions are assigned (`acquisition`, one per row).
pub fn build_from_table(t: &Table, acquisition: &[String], reference: &[&str]) -> Res<String> {
    let acqs = ui::build_schema(t, acquisition, reference, false)?;
    let field_j = |f: &ui::SchemaField| {
        let info = fields::tag_info(&f.field);
        J::Obj(vec![
            ("field", J::Str(f.field.clone())),
            ("tag", info.bare_tag().map(J::Str).unwrap_or(J::Null)),
            ("value", f.value.clone()),
            ("fieldType", J::Str(info.field_type.into())),
        ])
    };
    let mut out: Vec<(String, J)> = Vec::new();
    for (key, acq) in &acqs {
        let fields: Vec<J> = acq.fields.iter().map(field_j).collect();
        let series: Vec<J> = acq
            .series
            .iter()
            .map(|(name, fs)| {
                J::Obj(vec![("name", J::Str(name.clone())), ("fields", J::List(fs.iter().map(field_j).collect()))])
            })
            .collect();
        out.push((key.clone(), J::Obj(vec![("fields", J::List(fields)), ("series", J::List(series))])));
    }
    let schema = J::Obj(vec![("name", J::Str("Generated Schema".into())), ("acquisitions", J::Map(out))]);
    let mut text = String::new();
    ui::dump(&mut text, &schema);
    Ok(text)
}

// ---------------------------------------------------------------------------
// Lint
// ---------------------------------------------------------------------------

/// Constraint keys that make a field something other than an exact match.
const NON_EXACT_KEYS: &[&str] = &["tolerance", "min", "max", "contains", "contains_any", "contains_all"];

fn finding(sev: &str, code: &str, location: &str, message: String) -> Value {
    let mut m = Map::new();
    m.insert("severity".into(), sev.into());
    m.insert("code".into(), code.into());
    m.insert("location".into(), location.into());
    m.insert("message".into(), message.into());
    Value::Object(m)
}

/// `d.get(key, default) or []` for a list; Err when Python would fail on it.
fn list_of<'a>(d: &'a Map<String, Value>, key: &str) -> Result<&'a [Value], String> {
    match d.get(key) {
        None => Ok(&[]),
        Some(v) if !py_truthy(v) => Ok(&[]),
        Some(Value::Array(a)) => Ok(a),
        Some(_) => Err(format!("'{key}' is not a list")),
    }
}

fn obj(v: &Value) -> Result<&Map<String, Value>, String> {
    v.as_object().ok_or_else(|| "a list item is not an object".to_string())
}

/// `d.get(key, "?")`, written into a location.
fn name_of(d: &Map<String, Value>, key: &str) -> String {
    d.get(key).map(py_str).unwrap_or_else(|| "?".into())
}

fn lint_field(fdef: &Map<String, Value>, location: &str, out: &mut Vec<Value>) -> Result<(), String> {
    let keyword = fdef.get("field").cloned().unwrap_or_else(|| Value::String(String::new()));
    if !py_hashable(&keyword) {
        return Err("a field name is not hashable".into());
    }
    let kw_str = py_str(&keyword);
    let value = fdef.get("value").cloned().unwrap_or(Value::Null);
    let reg = keyword.as_str().and_then(|k| fields::registry().get(k));
    if !value.is_null() {
        let problems = match &keyword {
            Value::String(k) => fields::check_value(k, &value),
            // not a registry key: only the display-string check applies
            _ => fields::check_value(&kw_str, &value).into_iter().filter(|p| p.contains("display string")).collect(),
        };
        for p in problems {
            let code = if p.contains("display string") { "display-string" } else { "vocabulary" };
            out.push(finding("warning", code, location, p));
        }
    }
    let is_exact = !value.is_null() && !NON_EXACT_KEYS.iter().any(|k| fdef.contains_key(*k));
    let is_requirement = !fdef.get("severity").map(|s| py_eq(s, &Value::String("warning".into()))).unwrap_or(false);
    if reg.map(|r| r.continuous).unwrap_or(false) && is_exact && is_requirement {
        out.push(finding(
            "warning",
            "exact-continuous",
            location,
            format!(
                "Exact match on continuous field {kw_str} is brittle \u{2014} real scans vary slightly. Consider a \u{b1} tolerance, or mark the constraint severity 'warning' if it is reference information."
            ),
        ));
    }
    Ok(())
}

/// Ids seen so far in a container (Python dict keys: 1, 1.0 and True are one key).
struct Seen(Vec<Value>);

impl Seen {
    fn add(&mut self, id: &Value) -> Result<bool, String> {
        if !py_hashable(id) {
            return Err("an id is not hashable".into());
        }
        if self.0.iter().any(|x| py_eq(x, id)) {
            return Ok(true);
        }
        self.0.push(id.clone());
        Ok(false)
    }
}

/// `lint_schema` without the parts that need Python, as a list of items in
/// the order Python reports them: findings (`severity`, `code`, `location`,
/// `message`) and, where each rule's own checks belong (code, test cases),
/// `{"rule": [acquisition, index], "location": ...}`. The metaschema check
/// comes before all of these. Err when the schema has a shape the Python code
/// handles differently (it then lints the schema itself).
pub fn lint_plan(schema: &Value) -> Result<Value, String> {
    let schema = schema.as_object().ok_or("the schema is not an object")?;
    let mut out: Vec<Value> = Vec::new();
    let acqs = match schema.get("acquisitions") {
        None => return Ok(Value::Array(out)),
        Some(v) if !py_truthy(v) => return Ok(Value::Array(out)),
        Some(Value::Object(m)) => m,
        Some(_) => return Err("'acquisitions' is not an object".into()),
    };
    for (acq_name, acq) in acqs {
        let Value::Object(acq) = acq else { continue };
        let base = format!("acquisitions[{acq_name}]");
        let desc = match acq.get("detailed_description") {
            Some(v) if py_truthy(v) => match v {
                Value::String(s) => s.as_str(),
                _ => return Err("detailed_description is not text".into()),
            },
            _ => "",
        };
        if py::strip(desc).is_empty() {
            out.push(finding("warning", "empty-description", &base, "Acquisition has no detailed description.".into()));
        }
        for f in list_of(acq, "fields")? {
            let f = obj(f)?;
            lint_field(f, &format!("{base}.fields[{}]", name_of(f, "field")), &mut out)?;
        }
        for s in list_of(acq, "series")? {
            let s = obj(s)?;
            for f in list_of(s, "fields")? {
                let f = obj(f)?;
                let loc = format!("{base}.series[{}].fields[{}]", name_of(s, "name"), name_of(f, "field"));
                lint_field(f, &loc, &mut out)?;
            }
        }
        let mut seen_rules = Seen(Vec::new());
        for (index, rule) in list_of(acq, "rules")?.iter().enumerate() {
            let rule = obj(rule)?;
            let rid = rule.get("id").cloned().unwrap_or_else(|| Value::String("?".into()));
            let loc = format!("{base}.rules[{}]", py_str(&rid));
            if seen_rules.add(&rid)? {
                out.push(finding(
                    "error",
                    "duplicate-id",
                    &loc,
                    format!(
                        "Rule id '{}' is used twice in this acquisition \u{2014} one of the rules will be silently dropped.",
                        py_str(&rid)
                    ),
                ));
            }
            let mut seen_tests = Seen(Vec::new());
            for tc in list_of(rule, "testCases")? {
                let tc = obj(tc)?;
                let tid = tc.get("id").cloned().unwrap_or_else(|| Value::String("?".into()));
                if seen_tests.add(&tid)? {
                    out.push(finding(
                        "error",
                        "duplicate-id",
                        &format!("{loc}.testCases[{}]", py_str(&tid)),
                        format!("Test case id '{}' is used twice in this rule.", py_str(&tid)),
                    ));
                }
            }
            let mut m = Map::new();
            m.insert("rule".into(), Value::Array(vec![Value::String(acq_name.clone()), Value::from(index as u64)]));
            m.insert("location".into(), loc.into());
            out.push(Value::Object(m));
        }
    }
    Ok(Value::Array(out))
}
