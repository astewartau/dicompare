//! The values a row holds, as the Python reader builds them.

use indexmap::IndexMap;

/// A row: field name to value, in Python dict insertion order.
pub type Row = IndexMap<String, V>;

/// A Python value as it appears in dicompare's metadata dicts. Lists stand
/// for both Python lists and tuples (rows only ever hold lists; tuples
/// appear before flattening, where the two are treated alike).
#[derive(Debug, Clone, PartialEq)]
pub enum V {
    None,
    Str(String),
    Int(i128),
    Float(f64),
    List(Vec<V>),
    Dict(Row),
}

impl V {
    pub fn is_none(&self) -> bool {
        matches!(self, V::None)
    }
}

/// `dict[key] = value` (keeps the position of an existing key).
pub fn set(row: &mut Row, key: &str, value: V) {
    if let Some(slot) = row.get_mut(key) {
        *slot = value;
    } else {
        row.insert(key.to_string(), value);
    }
}

/// `dict.pop(key)` (keeps the order of the other keys).
pub fn pop(row: &mut Row, key: &str) -> Option<V> {
    row.shift_remove(key)
}
