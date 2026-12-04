use std::collections::HashMap;

use crate::catalog::Value;

/// Named parameter bindings passed into an MQL query (referenced in queries as `$name`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Params {
    values: HashMap<String, Value>,
}

impl Params {
    pub fn new() -> Self {
        Self::default()
    }

    /// Normalizes a parameter name by stripping an optional leading `$`.
    fn normalize_name(name: &str) -> &str {
        name.strip_prefix('$').unwrap_or(name)
    }

    /// Fluent builder helper to bind a parameter by name.
    pub fn set(mut self, name: impl AsRef<str>, value: impl Into<Value>) -> Self {
        self.insert(name, value);
        self
    }

    /// Inserts or replaces a named parameter value.
    pub fn insert(&mut self, name: impl AsRef<str>, value: impl Into<Value>) -> Option<Value> {
        let key = Self::normalize_name(name.as_ref()).to_string();
        self.values.insert(key, value.into())
    }

    /// Looks up a parameter value by name (with or without leading `$`).
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.values.get(Self::normalize_name(name))
    }

    /// Returns `true` if a parameter with the given name is bound.
    pub fn contains(&self, name: &str) -> bool {
        self.values.contains_key(Self::normalize_name(name))
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.values.iter()
    }
}

impl From<HashMap<String, Value>> for Params {
    fn from(map: HashMap<String, Value>) -> Self {
        let mut params = Self::new();
        for (k, v) in map {
            params.insert(k, v);
        }
        params
    }
}

impl<K: AsRef<str>, V: Into<Value>> FromIterator<(K, V)> for Params {
    fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
        let mut params = Self::new();
        for (k, v) in iter {
            params.insert(k, v);
        }
        params
    }
}
