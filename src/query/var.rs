use std::collections::HashMap;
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
#[derive(Debug, Clone)]
pub struct VarManager {
    vars: Vec<Var>,
    next_id: usize,
    next_binding_id_pos: usize,
    /// Lexical name-visibility stack mapping `var_name -> var.id` per active scope.
    /// Each `UNION` branch or `CALL { ... }` subquery pushes a fresh frame so internal variables
    /// cannot collide with or leak into outer scopes.
    scopes: Vec<HashMap<String, usize>>,
    /// Name of the first variable used both as a node and as an edge, if any. Such a pattern can
    /// never match, and reading one as the other would alias unrelated IDs (P4).
    node_edge_conflict: Option<String>,
    /// IDs of entity variables whose kind isn't known yet (a `CALL ... YIELD` column can hold
    /// nodes or edges). They take the kind of their first node or edge pattern position.
    undecided_entities: Vec<usize>,
}

impl Default for VarManager {
    fn default() -> Self {
        Self::new()
    }
}

impl VarManager {
    pub fn new() -> Self {
        Self {
            vars: Vec::new(),
            next_id: 0,
            next_binding_id_pos: 0,
            scopes: vec![HashMap::new()],
            node_edge_conflict: None,
            undecided_entities: Vec::new(),
        }
    }

    /// Looks up an existing variable by name in the current lexical scope without creating one.
    pub fn lookup_var(&self, name: &str) -> Option<Var> {
        let &id = self.scopes.last()?.get(name)?;
        self.vars.get(id).cloned()
    }

    /// Looks up an existing variable by name or allocates a new one.
    ///
    /// If the variable was first referenced in an expression (`Unassigned`) or dynamic binding
    /// (`Variant`) and is later used in a pattern requiring a `BindingId` slot (e.g. `Node`,
    /// `Edge`, `Label`), its type and `binding_id_pos` are upgraded in place so `BindingId`
    /// has space for it.
    pub fn get_or_create_var(&mut self, name: &str, var_type: VarType) -> Var {
        if let Some(&id) = self.scopes.last().and_then(|s| s.get(name)) {
            let v = &mut self.vars[id];
            if matches!(var_type, VarType::Node | VarType::Edge)
                && let Some(i) = self.undecided_entities.iter().position(|&eid| eid == v.id)
            {
                // Node and edge slots are both 6 bytes, so the slot stays where it is.
                self.undecided_entities.swap_remove(i);
                v.var_type = var_type;
                return v.clone();
            }
            if matches!(
                (v.var_type, var_type),
                (VarType::Node, VarType::Edge) | (VarType::Edge, VarType::Node)
            ) && self.node_edge_conflict.is_none()
            {
                self.node_edge_conflict = Some(name.to_string());
            }
            if v.var_type.size() == 0 && var_type.size() > 0 {
                v.var_type = var_type;
                v.binding_id_pos = self.next_binding_id_pos;
                self.next_binding_id_pos += var_type.size();
            } else if v.var_type.size() < var_type.size() {
                // Keep the original concrete type, but reserve a wide enough BindingId slot
                // so a wider pattern position cannot write out of bounds.
                v.binding_id_pos = self.next_binding_id_pos;
                self.next_binding_id_pos += var_type.size();
            } else if v.var_type == VarType::Unassigned && var_type == VarType::Variant {
                v.var_type = VarType::Variant;
            }
            return v.clone();
        }
        self.create_var(name, var_type)
    }

    /// Starts a new nested name scope: variables created in outer scopes keep their IDs and
    /// `BindingId` slots, while [`VarManager::get_or_create_var`] only sees variables declared
    /// in the new scope. Used for `UNION` branches and `CALL { ... }` subqueries.
    pub fn begin_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    /// Looks up or creates a variable for an entity that may be a node or an edge (a procedure's
    /// `YIELD` column). A new one reserves a node-sized slot and takes the kind of its first node
    /// or edge pattern position.
    pub fn get_or_create_entity_var(&mut self, name: &str) -> Var {
        let existed = self.scopes.last().is_some_and(|s| s.contains_key(name));
        let var = self.get_or_create_var(name, VarType::Node);
        if !existed {
            self.undecided_entities.push(var.id);
        }
        var
    }

    /// Returns (and clears) the first variable that was used both as a node and as an edge.
    pub fn take_node_edge_conflict(&mut self) -> Option<String> {
        self.node_edge_conflict.take()
    }

    /// Pops the current lexical scope, restoring visibility to the enclosing scope.
    pub fn end_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    /// Makes an already-allocated `var` visible by name in the current lexical scope
    /// (used to share `WITH`-imported variables across `UNION` branches inside `CALL { ... }`).
    pub fn bind_in_current_scope(&mut self, var: &Var) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(var.name.clone(), var.id);
        }
    }

    /// Updates `var` in place with the canonical `Var` stored for `var.id`, if present.
    pub fn refresh_var(&self, var: &mut Var) {
        if let Some(canonical) = self.vars.get(var.id)
            && canonical.id == var.id
        {
            *var = canonical.clone();
        }
    }

    /// Creates and allocates a new named variable.
    pub fn create_var(&mut self, name: impl Into<String>, var_type: VarType) -> Var {
        let id = self.next_id;
        self.next_id += 1;

        let binding_id_pos = self.next_binding_id_pos;
        self.next_binding_id_pos += var_type.size();

        let var = Var::new(id, name, var_type, binding_id_pos);
        if let Some(scope) = self.scopes.last_mut() {
            scope.entry(var.name.clone()).or_insert(id);
        }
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
