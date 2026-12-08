//! The session table as pandas holds it: one column per field, with the
//! dtype pandas infers (int64, float64 or object), missing values, and the
//! pandas/Python rules the grouping code depends on: equality as pandas'
//! hash tables see it, the sort order of group keys (`safe_sort` and its
//! fallbacks), `str()`/`repr()` of values, and numpy scalar reprs.
//!
//! Values: [`V::None`] is a missing value (NaN or None); [`V::List`] stands
//! for a tuple (rows hold lists, which `make_hashable` turns into tuples).
//!
//! Wherever pandas would do something this code does not reproduce, or would
//! raise, functions return [`Fail::Fallback`] and the caller runs the pandas
//! code instead.

use crate::py;
use crate::value::{Row, V};
use std::cmp::Ordering;
use std::collections::HashMap;

/// Why the Rust grouping stops.
#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    /// The pandas code must handle this session (with the reason).
    Fallback(String),
    /// The pandas code raises this error (the exception text).
    Error(String),
}

pub type Res<T> = Result<T, Fail>;

pub fn fallback<T>(why: impl Into<String>) -> Res<T> {
    Err(Fail::Fallback(why.into()))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dtype {
    Int,
    Float,
    Object,
}

pub const NA: u32 = u32::MAX;

pub struct Col {
    pub dtype: Dtype,
    pub cells: Vec<V>,
    /// Equality class of each cell (pandas hash-table equality); NA for missing.
    pub codes: Vec<u32>,
}

impl Col {
    pub fn new(dtype: Dtype, cells: Vec<V>) -> Res<Col> {
        let mut codes = Vec::with_capacity(cells.len());
        let mut map: HashMap<String, u32> = HashMap::new();
        let mut key = String::new();
        for c in &cells {
            if c.is_none() {
                codes.push(NA);
                continue;
            }
            key.clear();
            hkey(c, &mut key)?;
            let n = map.len() as u32;
            codes.push(*map.entry(key.clone()).or_insert(n));
        }
        Ok(Col { dtype, cells, codes })
    }

    pub fn is_na(&self, i: usize) -> bool {
        self.codes[i] == NA
    }

    /// `col[rows].dropna().unique()`: first row of each distinct value.
    pub fn unique_rows(&self, rows: &[usize]) -> Vec<usize> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for &r in rows {
            let c = self.codes[r];
            if c != NA && seen.insert(c) {
                out.push(r);
            }
        }
        out
    }

    pub fn any_notna(&self, rows: &[usize]) -> bool {
        rows.iter().any(|&r| self.codes[r] != NA)
    }
}

pub struct Table {
    pub n: usize,
    pub cols: HashMap<String, Col>,
}

impl Table {
    pub fn col(&self, name: &str) -> Option<&Col> {
        self.cols.get(name)
    }
    pub fn has(&self, name: &str) -> bool {
        self.cols.contains_key(name)
    }

    /// `pd.DataFrame(rows)` + `make_dataframe_hashable` + `dropna(axis=1, how="all")`,
    /// keeping only the named columns.
    pub fn from_rows(rows: &[Row], names: &[&str]) -> Res<Table> {
        let mut cols = HashMap::new();
        for &name in names {
            if cols.contains_key(name) {
                continue;
            }
            let raw: Vec<Option<&V>> = rows.iter().map(|r| r.get(name)).collect();
            if raw.iter().all(|v| v.map_or(true, is_na_value)) {
                continue; // absent, or dropped by dropna(how="all")
            }
            let dtype = infer_dtype(&raw)?;
            let cells: Vec<V> = raw
                .iter()
                .map(|v| match v {
                    None => Ok(V::None),
                    Some(v) => cell(dtype, v),
                })
                .collect::<Res<_>>()?;
            cols.insert(name.to_string(), Col::new(dtype, cells)?);
        }
        Ok(Table { n: rows.len(), cols })
    }

    /// Reorder rows (`order[i]` is the old row at new position i).
    pub fn permute(&mut self, order: &[usize]) {
        for c in self.cols.values_mut() {
            let cells = std::mem::take(&mut c.cells);
            let mut slots: Vec<Option<V>> = cells.into_iter().map(Some).collect();
            c.cells = order.iter().map(|&i| slots[i].take().unwrap_or(V::None)).collect();
            let codes: Vec<u32> = order.iter().map(|&i| c.codes[i]).collect();
            c.codes = codes;
        }
    }
}

fn is_na_value(v: &V) -> bool {
    match v {
        V::None => true,
        V::Float(f) => f.is_nan(),
        _ => false,
    }
}

/// `lib.maybe_convert_objects` on a column built from dicts (missing key = NaN).
fn infer_dtype(raw: &[Option<&V>]) -> Res<Dtype> {
    let (mut int, mut float, mut nan, mut none, mut other) = (false, false, false, false, false);
    for v in raw {
        match v {
            None => nan = true,
            Some(V::None) => none = true,
            Some(V::Int(i)) => {
                if *i > i64::MAX as i128 || *i < i64::MIN as i128 {
                    return fallback("integer outside int64");
                }
                int = true
            }
            Some(V::Float(f)) => {
                if f.is_nan() {
                    nan = true
                } else {
                    float = true
                }
            }
            Some(_) => other = true,
        }
    }
    let _ = none;
    Ok(if other {
        Dtype::Object
    } else if int && !float && !nan && !none {
        Dtype::Int
    } else if int || float || nan {
        Dtype::Float
    } else {
        Dtype::Object
    })
}

/// A row value as it sits in a column of this dtype (after make_hashable).
fn cell(dtype: Dtype, v: &V) -> Res<V> {
    if is_na_value(v) {
        return Ok(V::None);
    }
    Ok(match dtype {
        Dtype::Float => match v {
            V::Int(i) => V::Float(*i as f64),
            other => other.clone(),
        },
        _ => hashable(v),
    })
}

/// `make_hashable`: lists (tuples here) recursively, dicts to (key, value) pairs.
fn hashable(v: &V) -> V {
    match v {
        V::List(l) => V::List(l.iter().map(hashable).collect()),
        V::Dict(d) => V::List(d.iter().map(|(k, x)| V::List(vec![V::Str(k.clone()), hashable(x)])).collect()),
        other => other.clone(),
    }
}

/// A key equal for values pandas' hash tables treat as equal: numbers by
/// value (1 == 1.0, -0.0 == 0.0), NaN equal to NaN (also inside tuples).
pub fn hkey(v: &V, out: &mut String) -> Res<()> {
    use std::fmt::Write;
    match v {
        V::None => out.push('N'),
        V::Str(s) => {
            let _ = write!(out, "s{}:", s.len());
            out.push_str(s);
        }
        V::Int(i) => {
            let _ = write!(out, "i{i};");
        }
        V::Float(f) => {
            if f.is_nan() {
                out.push_str("n;")
            } else if f.fract() == 0.0 && f.abs() < 1e30 {
                let _ = write!(out, "i{};", *f as i128);
            } else {
                let _ = write!(out, "f{};", f.to_bits());
            }
        }
        V::List(l) => {
            let _ = write!(out, "t{}(", l.len());
            for x in l {
                hkey(x, out)?;
            }
            out.push(')');
        }
        V::Dict(_) => return fallback("dict value"),
    }
    Ok(())
}

pub fn hkey_of(v: &V) -> Res<String> {
    let mut s = String::new();
    hkey(v, &mut s)?;
    Ok(s)
}

pub fn has_nan(v: &V) -> bool {
    match v {
        V::Float(f) => f.is_nan(),
        V::List(l) => l.iter().any(has_nan),
        _ => false,
    }
}

/// Python `==` for two non-missing values.
fn py_eq(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Int(x), V::Int(y)) => x == y,
        (V::Int(x), V::Float(y)) | (V::Float(y), V::Int(x)) => (*x as f64) == *y,
        (V::Float(x), V::Float(y)) => x == y,
        (V::Str(x), V::Str(y)) => x == y,
        (V::None, V::None) => true,
        (V::List(x), V::List(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
        _ => false,
    }
}

#[derive(Debug, PartialEq)]
pub enum CmpErr {
    /// Python raises TypeError.
    Type,
    /// The result depends on the sort algorithm (NaN).
    Ambiguous,
}

/// Python `a < b` as a total order where Python has one.
pub fn py_cmp(a: &V, b: &V) -> Result<Ordering, CmpErr> {
    match (a, b) {
        (V::Int(x), V::Int(y)) => Ok(x.cmp(y)),
        (V::Int(_) | V::Float(_), V::Int(_) | V::Float(_)) => {
            let x = num(a);
            let y = num(b);
            x.partial_cmp(&y).ok_or(CmpErr::Ambiguous)
        }
        (V::Str(x), V::Str(y)) => Ok(x.cmp(y)),
        (V::List(x), V::List(y)) => {
            for (p, q) in x.iter().zip(y) {
                if has_nan(p) || has_nan(q) {
                    return Err(CmpErr::Ambiguous);
                }
                if !py_eq(p, q) {
                    return py_cmp(p, q);
                }
            }
            Ok(x.len().cmp(&y.len()))
        }
        (V::None, V::None) => Err(CmpErr::Type),
        _ => Err(CmpErr::Type),
    }
}

fn num(v: &V) -> f64 {
    match v {
        V::Int(i) => *i as f64,
        V::Float(f) => *f,
        _ => f64::NAN,
    }
}

fn sort_class(v: &V) -> u8 {
    match v {
        V::None => 0,
        V::Int(_) | V::Float(_) => 1,
        V::Str(_) => 2,
        V::List(_) => 3,
        V::Dict(_) => 4,
    }
}

/// Sort distinct values with Python's `<` (np.argsort of an object array),
/// or say why that raises / is not reproducible.
fn sort_python(vals: &[&V]) -> Result<Vec<usize>, CmpErr> {
    if vals.len() < 2 {
        return Ok((0..vals.len()).collect());
    }
    let c0 = sort_class(vals[0]);
    if vals.iter().any(|v| sort_class(v) != c0) {
        // some neighbours in any sorted order are of different kinds
        if vals.iter().any(|v| sort_class(v) == 1 && has_nan(v)) && vals.iter().all(|v| matches!(sort_class(v), 1)) {
            return Err(CmpErr::Ambiguous);
        }
        return Err(CmpErr::Type);
    }
    if c0 == 0 {
        return Err(CmpErr::Type);
    }
    if c0 == 3 {
        // tuples: every pair must compare cleanly, else numpy may or may not raise
        for i in 0..vals.len() {
            for j in i + 1..vals.len() {
                match py_cmp(vals[i], vals[j]) {
                    Ok(_) => {}
                    Err(_) => return Err(CmpErr::Ambiguous),
                }
            }
        }
    }
    let mut err = None;
    let mut idx: Vec<usize> = (0..vals.len()).collect();
    idx.sort_by(|&i, &j| match py_cmp(vals[i], vals[j]) {
        Ok(o) => o,
        Err(e) => {
            err = Some(e);
            Ordering::Equal
        }
    });
    match err {
        Some(e) => Err(e),
        None => Ok(idx),
    }
}

/// Whether Python's `sorted()` of these values succeeds with a defined order.
pub fn sorted_check(vals: &[V]) -> Result<(), CmpErr> {
    let refs: Vec<&V> = vals.iter().collect();
    sort_python(&refs).map(|_| ())
}

/// pandas `safe_sort` of factorize uniques (first-appearance order; `None`
/// marks the NA unique). Returns positions into `uniq` in sorted order.
pub fn safe_sort(uniq: &[V]) -> Res<Vec<usize>> {
    let has_int = uniq.iter().any(|v| matches!(v, V::Int(_)));
    let has_nonnum = uniq.iter().any(|v| matches!(v, V::Str(_) | V::List(_) | V::Dict(_)));
    if has_int && has_nonnum {
        return fallback("integers mixed with other values in a group key");
    }
    let refs: Vec<&V> = uniq.iter().collect();
    // NA (NaN) among numbers: numpy puts NaN last for float arrays; object
    // arrays of numbers with NaN compare NaN ambiguously.
    let numeric = uniq.iter().all(|v| matches!(v, V::Int(_) | V::Float(_) | V::None));
    if numeric {
        if uniq.len() > 1 && uniq.iter().any(|v| v.is_none()) {
            return fallback("NaN among numbers in an object column");
        }
        let nn: Vec<usize> = (0..uniq.len()).filter(|&i| !uniq[i].is_none()).collect();
        let vals: Vec<&V> = nn.iter().map(|&i| &uniq[i]).collect();
        let mut order: Vec<usize> = match sort_python(&vals) {
            Ok(o) => o.into_iter().map(|k| nn[k]).collect(),
            Err(_) => return fallback("unsortable numeric group key"),
        };
        order.extend((0..uniq.len()).filter(|&i| uniq[i].is_none()));
        return Ok(order);
    }
    match sort_python(&refs) {
        Ok(o) => Ok(o),
        Err(CmpErr::Ambiguous) => fallback("group key order depends on the sort algorithm"),
        Err(CmpErr::Type) => {
            if matches!(uniq[0], V::List(_)) {
                sort_tuples(uniq)
            } else {
                sort_mixed(uniq)
            }
        }
    }
}

/// pandas `_sort_mixed`: numbers (anything not str and not null), then
/// strings, then nulls.
fn sort_mixed(uniq: &[V]) -> Res<Vec<usize>> {
    let strs: Vec<usize> = (0..uniq.len()).filter(|&i| matches!(uniq[i], V::Str(_))).collect();
    let nulls: Vec<usize> = (0..uniq.len()).filter(|&i| uniq[i].is_none()).collect();
    let nums: Vec<usize> = (0..uniq.len()).filter(|&i| !matches!(uniq[i], V::Str(_) | V::None)).collect();
    let mut out = Vec::new();
    for part in [&nums, &strs] {
        let vals: Vec<&V> = part.iter().map(|&i| &uniq[i]).collect();
        match sort_python(&vals) {
            Ok(o) => out.extend(o.into_iter().map(|k| part[k])),
            Err(_) => return fallback("unsortable group key values"),
        }
    }
    out.extend(nulls);
    Ok(out)
}

/// pandas `_sort_tuples`: split values into columns (tuples by element,
/// strings by character, anything else as one value; padded with None) and
/// lexsort them, missing values last.
fn sort_tuples(uniq: &[V]) -> Res<Vec<usize>> {
    let rows: Vec<Vec<V>> = uniq
        .iter()
        .map(|v| match v {
            V::List(l) => l.clone(),
            V::Str(s) => s.chars().map(|c| V::Str(c.to_string())).collect(),
            other => vec![other.clone()],
        })
        .collect();
    let width = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut keys: Vec<Vec<u32>> = vec![Vec::with_capacity(width); rows.len()];
    for j in 0..width {
        let colvals: Vec<V> = rows.iter().map(|r| r.get(j).cloned().unwrap_or(V::None)).map(|v| if is_na_value(&v) { V::None } else { v }).collect();
        // Categorical(ordered): categories = sorted distinct non-missing values
        let mut cats: Vec<V> = Vec::new();
        let mut cat_keys: Vec<String> = Vec::new();
        let mut code_of: Vec<Option<usize>> = Vec::new();
        for v in &colvals {
            if v.is_none() {
                code_of.push(None);
                continue;
            }
            let k = hkey_of(v)?;
            match cat_keys.iter().position(|x| *x == k) {
                Some(p) => code_of.push(Some(p)),
                None => {
                    cat_keys.push(k);
                    cats.push(v.clone());
                    code_of.push(Some(cats.len() - 1));
                }
            }
        }
        let order = {
            let refs: Vec<&V> = cats.iter().collect();
            if cats.iter().any(|v| matches!(v, V::Int(_))) && cats.iter().any(|v| matches!(v, V::Str(_) | V::List(_))) {
                return fallback("mixed tuple elements");
            }
            match sort_python(&refs) {
                Ok(o) => o,
                Err(_) => return fallback("unsortable tuple elements"),
            }
        };
        let mut rank = vec![0u32; cats.len()];
        for (r, &c) in order.iter().enumerate() {
            rank[c] = r as u32;
        }
        for (i, c) in code_of.iter().enumerate() {
            keys[i].push(match c {
                Some(c) => rank[*c],
                None => u32::MAX,
            });
        }
    }
    let mut idx: Vec<usize> = (0..uniq.len()).collect();
    idx.sort_by(|&a, &b| keys[a].cmp(&keys[b]));
    Ok(idx)
}

/// One grouping key over a set of rows: the codes of each row's value and
/// the sorted levels (`Grouping` with sort=True, dropna=False).
pub struct Level {
    /// rank (position in sorted order) per row of the subset
    pub rank: Vec<u32>,
    /// level values in sorted order (NA as V::None)
    pub values: Vec<V>,
    /// numpy dtype of the level Index (None = object)
    pub numeric: Option<Dtype>,
}

/// Factorize `col` over `rows` with sort=True, dropna=False.
pub fn level(col: &Col, rows: &[usize]) -> Res<Level> {
    let mut first: Vec<usize> = Vec::new(); // first row per unique (incl NA)
    let mut pos: HashMap<u32, usize> = HashMap::new();
    let mut code_idx = Vec::with_capacity(rows.len());
    for &r in rows {
        let c = col.codes[r];
        let k = *pos.entry(c).or_insert_with(|| {
            first.push(r);
            first.len() - 1
        });
        code_idx.push(k);
    }
    let uniq: Vec<V> = first.iter().map(|&r| col.cells[r].clone()).collect();
    let order = match col.dtype {
        Dtype::Int | Dtype::Float => {
            let nn: Vec<usize> = (0..uniq.len()).filter(|&i| !uniq[i].is_none()).collect();
            let mut o = nn.clone();
            o.sort_by(|&a, &b| num(&uniq[a]).partial_cmp(&num(&uniq[b])).unwrap_or(Ordering::Equal));
            o.extend((0..uniq.len()).filter(|&i| uniq[i].is_none()));
            o
        }
        Dtype::Object => safe_sort(&uniq)?,
    };
    let mut rank_of = vec![0u32; uniq.len()];
    for (r, &u) in order.iter().enumerate() {
        rank_of[u] = r as u32;
    }
    let mut values: Vec<V> = order.iter().map(|&u| uniq[u].clone()).collect();
    // Index._with_infer: an object level holding only numbers becomes numeric
    let numeric = match col.dtype {
        Dtype::Int => Some(Dtype::Int),
        Dtype::Float => Some(Dtype::Float),
        Dtype::Object => {
            let nums = values.iter().all(|v| matches!(v, V::Int(_) | V::Float(_) | V::None));
            if nums {
                if values.iter().all(|v| matches!(v, V::Int(_))) {
                    Some(Dtype::Int)
                } else {
                    for v in values.iter_mut() {
                        if let V::Int(i) = v {
                            *v = V::Float(*i as f64);
                        }
                    }
                    Some(Dtype::Float)
                }
            } else {
                None
            }
        }
    };
    if col.dtype == Dtype::Int && values.iter().any(|v| v.is_none()) {
        return fallback("missing value in an integer column");
    }
    Ok(Level { rank: code_idx.iter().map(|&k| rank_of[k]).collect(), values, numeric })
}

/// Groups of rows by several keys, in pandas' sorted group order: for each
/// group, the level value of each key and the rows (in table order).
pub struct Groups {
    pub keys: Vec<Vec<V>>,
    pub rows: Vec<Vec<usize>>,
    pub levels: Vec<Level>,
}

pub fn groupby(t: &Table, fields: &[&str], rows: &[usize]) -> Res<Groups> {
    let levels: Vec<Level> = fields.iter().map(|f| level(t.col(f).unwrap(), rows)).collect::<Res<_>>()?;
    let mut map: HashMap<Vec<u32>, usize> = HashMap::new();
    let mut combos: Vec<Vec<u32>> = Vec::new();
    let mut members: Vec<Vec<usize>> = Vec::new();
    for (i, &r) in rows.iter().enumerate() {
        let combo: Vec<u32> = levels.iter().map(|l| l.rank[i]).collect();
        let g = *map.entry(combo.clone()).or_insert_with(|| {
            combos.push(combo);
            members.push(Vec::new());
            members.len() - 1
        });
        members[g].push(r);
    }
    let mut order: Vec<usize> = (0..combos.len()).collect();
    order.sort_by(|&a, &b| combos[a].cmp(&combos[b]));
    let keys = order
        .iter()
        .map(|&g| combos[g].iter().zip(&levels).map(|(&k, l)| l.values[k as usize].clone()).collect())
        .collect();
    let rows = order.iter().map(|&g| std::mem::take(&mut members[g])).collect();
    Ok(Groups { keys, rows, levels })
}

/// `str(value)` (tuples as tuples).
pub fn py_str(v: &V) -> String {
    match v {
        V::None => "nan".into(),
        V::Str(s) => s.clone(),
        V::Int(i) => i.to_string(),
        V::Float(f) => py::float_repr(*f),
        V::List(_) | V::Dict(_) => py_repr(v),
    }
}

/// `repr(value)` (tuples as tuples; missing as nan).
pub fn py_repr(v: &V) -> String {
    match v {
        V::Str(s) => py::str_repr(s),
        V::List(items) => {
            let parts: Vec<String> = items.iter().map(py_repr_inner).collect();
            if parts.len() == 1 {
                format!("({},)", parts[0])
            } else {
                format!("({})", parts.join(", "))
            }
        }
        other => py_str(other),
    }
}

/// repr inside a tuple: None stays None there.
fn py_repr_inner(v: &V) -> String {
    match v {
        V::None => "None".into(),
        other => py_repr(other),
    }
}

/// repr of a level value: numpy scalars for numeric levels.
pub fn level_repr(v: &V, numeric: Option<Dtype>, numpy: bool) -> String {
    match (numeric, numpy) {
        (Some(Dtype::Float), true) => format!("np.float64({})", py_str(v)),
        (Some(Dtype::Int), true) => format!("np.int64({})", py_str(v)),
        _ => py_repr(v),
    }
}

/// `str()` of a level value (numpy scalars print like Python numbers).
pub fn level_str(v: &V) -> String {
    py_str(v)
}
