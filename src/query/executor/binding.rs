use crate::catalog::Value;
use crate::query::var::Var;

#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    values: Vec<Value>,
}

impl Binding {
    pub fn new(size: usize) -> Self {
        Self {
            values: vec![Value::Null; size],
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.values.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    #[inline]
    pub fn get(&self, var: &Var) -> &Value {
        &self.values[var.id]
    }

    #[inline]
    pub fn get_mut(&mut self, var: &Var) -> &mut Value {
        &mut self.values[var.id]
    }

    #[inline]
    pub fn set(&mut self, var: &Var, val: Value) {
        self.values[var.id] = val;
    }

    #[inline]
    pub fn get_by_id(&self, id: usize) -> &Value {
        &self.values[id]
    }

    #[inline]
    pub fn set_by_id(&mut self, id: usize, val: Value) {
        self.values[id] = val;
    }

    #[inline]
    pub fn clear(&mut self) {
        self.values.fill(Value::Null);
    }

    #[inline]
    pub fn as_slice(&self) -> &[Value] {
        &self.values
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [Value] {
        &mut self.values
    }
}
