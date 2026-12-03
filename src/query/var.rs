use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VarType {
    Node,
    Edge,
    Label,
    Key,
    Value,
    Variant,
    Path,
    Unassigned,
}

impl VarType {
    pub const fn size(&self) -> usize {
        match self {
            Self::Node | Self::Edge => 6,
            Self::Label | Self::Key | Self::Path => 4,
            Self::Value => 9,
            Self::Variant | Self::Unassigned => 0,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Var {
    pub id: usize,
    pub name: String,
    pub var_type: VarType,
    pub binding_id_pos: usize,
}

impl Var {
    pub fn new(
        id: usize,
        name: impl Into<String>,
        var_type: VarType,
        binding_id_pos: usize,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            var_type,
            binding_id_pos,
        }
    }

    pub fn size(&self) -> usize {
        self.var_type.size()
    }

    pub fn is_anonymous(&self) -> bool {
        self.name
            .strip_prefix('.')
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    }
}

impl fmt::Debug for Var {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Var({}:{} pos={} {:?})",
            self.id, self.name, self.binding_id_pos, self.var_type
        )
    }
}

impl fmt::Display for Var {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "?{}", self.name)
    }
}

/// Manages variable allocation, variable ID assignments, and offsets within `BindingId`.
#[derive(Debug, Clone, Default)]
pub struct VarManager {
    vars: Vec<Var>,
    next_id: usize,
    next_binding_id_pos: usize,
}

impl VarManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Looks up an existing variable by name or allocates a new one.
    pub fn get_or_create_var(&mut self, name: &str, var_type: VarType) -> Var {
        if let Some(v) = self.vars.iter().find(|v| v.name == name) {
            return v.clone();
        }
        self.create_var(name, var_type)
    }

    /// Creates and allocates a new named variable.
    pub fn create_var(&mut self, name: impl Into<String>, var_type: VarType) -> Var {
        let id = self.next_id;
        self.next_id += 1;

        let binding_id_pos = self.next_binding_id_pos;
        self.next_binding_id_pos += var_type.size();

        let var = Var::new(id, name, var_type, binding_id_pos);
        self.vars.push(var.clone());
        var
    }

    /// Creates an internal anonymous variable (e.g. for expression evaluation or property lookups).
    pub fn create_anonymous_var(&mut self, var_type: VarType) -> Var {
        let name = format!(".{}", self.next_id);
        self.create_var(name, var_type)
    }

    pub fn total_binding_id_size(&self) -> usize {
        self.next_binding_id_pos
    }

    pub fn total_var_count(&self) -> usize {
        self.next_id
    }

    pub fn vars(&self) -> &[Var] {
        &self.vars
    }

    pub fn create_context(
        &self,
        catalog: std::sync::Arc<crate::catalog::GraphCatalog>,
    ) -> crate::query::context::ExecutionContext {
        crate::query::context::ExecutionContext::new(
            catalog,
            self.total_binding_id_size(),
            self.total_var_count(),
        )
    }
}
