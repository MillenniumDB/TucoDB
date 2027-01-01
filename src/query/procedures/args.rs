//! Arguments of `CALL` procedures: how a procedure declares them, how the ones written in a query
//! are matched with that declaration, and how their values are checked when the call runs.

use std::fmt;

use crate::catalog::Value;
use crate::catalog::tensor::Tensor;
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::expr::BindingExpr;
use crate::query::procedures::Procedure;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    String,
    /// An integer that is zero or more.
    UInt,
    /// An integer or a double.
    Number,
    Tensor,
    /// One string, or a list of them.
    Strings,
}

impl Type {
    fn accepts(self, value: &Value) -> bool {
        match self {
            Self::String => matches!(value, Value::String(_)),
            Self::UInt => matches!(value, Value::Int(n) if *n >= 0),
            Self::Number => matches!(value, Value::Int(_) | Value::Double(_)),
            Self::Tensor => value.as_tensor().is_some(),
            Self::Strings => match value {
                Value::List(items) => items.iter().all(|i| matches!(i, Value::String(_))),
                other => matches!(other, Value::String(_)),
            },
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::String => "a string",
            Self::UInt => "a non-negative integer",
            Self::Number => "a number",
            Self::Tensor => "a tensor",
            Self::Strings => "a string or a list of strings",
        })
    }
}

/// The value of an argument that a query leaves out. It also sets the argument's type.
#[derive(Debug, Clone, Copy)]
pub enum DefaultValue {
    String(&'static str),
    UInt(u32),
    Number(f64),
}

impl DefaultValue {
    const fn ty(self) -> Type {
        match self {
            Self::String(_) => Type::String,
            Self::UInt(_) => Type::UInt,
            Self::Number(_) => Type::Number,
        }
    }

    fn value(self) -> Value {
        match self {
            Self::String(s) => Value::string(s),
            Self::UInt(n) => Value::Int(i64::from(n)),
            Self::Number(n) => Value::Double(n),
        }
    }
}

/// What happens if a query leaves an argument out.
#[derive(Debug, Clone, Copy)]
enum Absent {
    Error,
    Default(DefaultValue),
    /// The procedure decides.
    Allowed,
}

/// One argument that a procedure accepts. Queries can give it by position, or by name after the
/// positional ones: `CALL P(1, 2, name=3)`. `NULL` is never a valid value.
#[derive(Debug)]
pub struct Arg {
    /// Lower case. Queries can write it in any case.
    pub name: &'static str,
    alias: Option<&'static str>,
    ty: Type,
    absent: Absent,
}

impl Arg {
    const fn new(name: &'static str, ty: Type, absent: Absent) -> Self {
        Self {
            name,
            alias: None,
            ty,
            absent,
        }
    }

    /// Must be given.
    pub const fn required(name: &'static str, ty: Type) -> Self {
        Self::new(name, ty, Absent::Error)
    }

    /// Has this value if the query leaves it out.
    pub const fn default(name: &'static str, default: DefaultValue) -> Self {
        Self::new(name, default.ty(), Absent::Default(default))
    }

    /// Can be left out. The procedure then gets `None` and decides what that means.
    pub const fn optional(name: &'static str, ty: Type) -> Self {
        Self::new(name, ty, Absent::Allowed)
    }

    /// A second name for the argument.
    pub const fn alias(mut self, alias: &'static str) -> Self {
        self.alias = Some(alias);
        self
    }

    fn is_called(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
            || self.alias.is_some_and(|a| a.eq_ignore_ascii_case(name))
    }
}

/// What a query writes for one argument: an expression, or `[expr, ...]`.
#[derive(Debug, Clone, PartialEq)]
pub enum ArgExpr<E> {
    One(E),
    List(Vec<E>),
}

impl<E> ArgExpr<E> {
    fn exprs(&self) -> &[E] {
        match self {
            Self::One(e) => std::slice::from_ref(e),
            Self::List(es) => es,
        }
    }

    fn exprs_mut(&mut self) -> &mut [E] {
        match self {
            Self::One(e) => std::slice::from_mut(e),
            Self::List(es) => es,
        }
    }
}

/// A procedure with the arguments of one call to it.
#[derive(Debug, Clone, PartialEq)]
pub struct CallArgs<E> {
    pub procedure: &'static Procedure,
    /// One entry per [`Procedure::args`], in the same order. `None` if the query leaves it out.
    exprs: Vec<Option<ArgExpr<E>>>,
}

impl<E> CallArgs<E> {
    /// Matches the arguments written in a query with the ones `procedure` declares.
    pub fn bind(
        procedure: &'static Procedure,
        positional: Vec<ArgExpr<E>>,
        named: Vec<(String, ArgExpr<E>)>,
    ) -> std::result::Result<Self, String> {
        let args = procedure.args;
        if positional.len() > args.len() {
            return Err(format!(
                "{} takes at most {} argument(s), got {}. Arguments: {}",
                procedure.name,
                args.len(),
                positional.len(),
                arg_names(procedure)
            ));
        }

        let mut exprs: Vec<Option<ArgExpr<E>>> = positional.into_iter().map(Some).collect();
        exprs.resize_with(args.len(), || None);
        for (name, expr) in named {
            let Some(i) = args.iter().position(|a| a.is_called(&name)) else {
                return Err(format!(
                    "{} has no argument \"{}\". Arguments: {}",
                    procedure.name,
                    name,
                    arg_names(procedure)
                ));
            };
            if exprs[i].replace(expr).is_some() {
                return Err(format!(
                    "{} got the argument \"{}\" more than once",
                    procedure.name, args[i].name
                ));
            }
        }

        for (arg, expr) in args.iter().zip(&exprs) {
            if matches!(arg.absent, Absent::Error) && expr.is_none() {
                return Err(format!(
                    "{} is missing the argument \"{}\"",
                    procedure.name, arg.name
                ));
            }
        }
        Ok(Self { procedure, exprs })
    }

    pub fn exprs(&self) -> impl Iterator<Item = &E> {
        self.exprs.iter().flatten().flat_map(ArgExpr::exprs)
    }

    pub fn exprs_mut(&mut self) -> impl Iterator<Item = &mut E> {
        self.exprs.iter_mut().flatten().flat_map(ArgExpr::exprs_mut)
    }

    /// The same call with every expression converted by `f`.
    pub fn try_map<T>(&self, mut f: impl FnMut(&E) -> Result<T>) -> Result<CallArgs<T>> {
        let mut exprs = Vec::with_capacity(self.exprs.len());
        for expr in &self.exprs {
            exprs.push(match expr {
                None => None,
                Some(ArgExpr::One(e)) => Some(ArgExpr::One(f(e)?)),
                Some(ArgExpr::List(es)) => Some(ArgExpr::List(
                    es.iter().map(&mut f).collect::<Result<Vec<T>>>()?,
                )),
            });
        }
        Ok(CallArgs {
            procedure: self.procedure,
            exprs,
        })
    }
}

fn arg_names(procedure: &Procedure) -> String {
    if procedure.args.is_empty() {
        return "none".to_string();
    }
    let names: Vec<&str> = procedure.args.iter().map(|a| a.name).collect();
    names.join(", ")
}

impl<E: fmt::Display> fmt::Display for CallArgs<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}(", self.procedure.name)?;
        let given = self.procedure.args.iter().zip(&self.exprs);
        let mut sep = "";
        for (arg, expr) in given.filter_map(|(a, e)| Some((a, e.as_ref()?))) {
            write!(f, "{sep}{}=", arg.name)?;
            match expr {
                ArgExpr::One(e) => write!(f, "{e}")?,
                ArgExpr::List(es) => {
                    let items: Vec<String> = es.iter().map(|e| e.to_string()).collect();
                    write!(f, "[{}]", items.join(", "))?;
                }
            }
            sep = ", ";
        }
        write!(f, ")")
    }
}

impl CallArgs<Box<dyn BindingExpr>> {
    /// Computes the arguments for the current row, checks their types and fills in the defaults.
    pub fn evaluate(&self, ctx: &ExecutionContext) -> Result<ArgValues> {
        let mut values = Vec::with_capacity(self.exprs.len());
        for (arg, expr) in self.procedure.args.iter().zip(&self.exprs) {
            let mut value = match expr {
                None => {
                    values.push(match arg.absent {
                        Absent::Default(default) => Some(default.value()),
                        Absent::Error | Absent::Allowed => None,
                    });
                    continue;
                }
                Some(ArgExpr::One(e)) => e.eval(ctx)?.into_owned(),
                Some(ArgExpr::List(es)) => Value::list(
                    es.iter()
                        .map(|e| Ok(e.eval(ctx)?.into_owned()))
                        .collect::<Result<_>>()?,
                ),
            };
            if arg.ty == Type::Strings {
                value = flatten(value);
            }
            if !arg.ty.accepts(&value) {
                let got = match value {
                    Value::Null => "NULL".to_string(),
                    other => format!("{other:?}"),
                };
                return Err(DatabaseError::QueryExecution(format!(
                    "{} {} must be {}, got {got}",
                    self.procedure.name, arg.name, arg.ty
                )));
            }
            values.push(Some(value));
        }
        Ok(ArgValues {
            procedure: self.procedure,
            values,
        })
    }
}

/// Lets `["A", $more]` mix strings and lists of strings.
fn flatten(value: Value) -> Value {
    let Value::List(items) = value else {
        return value;
    };
    let items = std::sync::Arc::unwrap_or_clone(items);
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::List(inner) => out.extend(std::sync::Arc::unwrap_or_clone(inner)),
            other => out.push(other),
        }
    }
    Value::list(out)
}

/// Checked argument values, read by the name the procedure declares.
///
/// The `opt_` getters are for optional arguments, and return `None` if the query leaves them out.
/// The others are for arguments that always have a value: required ones and ones with a default.
/// They panic if the procedure declares the argument differently, which is a bug in the procedure
/// and not in the query.
#[derive(Debug)]
pub struct ArgValues {
    procedure: &'static Procedure,
    values: Vec<Option<Value>>,
}

impl ArgValues {
    pub fn opt(&self, name: &str) -> Option<&Value> {
        let i = self.procedure.args.iter().position(|a| a.name == name);
        match i {
            Some(i) => self.values[i].as_ref(),
            None => panic!("{} does not declare \"{name}\"", self.procedure.name),
        }
    }

    pub fn get(&self, name: &str) -> &Value {
        self.opt(name).unwrap_or_else(|| {
            panic!(
                "{} declares \"{name}\" as optional, so it can be missing",
                self.procedure.name
            )
        })
    }

    pub fn string(&self, name: &str) -> &str {
        match self.get(name) {
            Value::String(s) => s,
            other => self.wrong_type(name, other),
        }
    }

    pub fn uint(&self, name: &str) -> usize {
        self.to_uint(name, self.get(name))
    }

    pub fn opt_uint(&self, name: &str) -> Option<usize> {
        self.opt(name).map(|v| self.to_uint(name, v))
    }

    pub fn number(&self, name: &str) -> f64 {
        self.to_number(name, self.get(name))
    }

    pub fn opt_number(&self, name: &str) -> Option<f64> {
        self.opt(name).map(|v| self.to_number(name, v))
    }

    pub fn tensor(&self, name: &str) -> &Tensor {
        let value = self.get(name);
        value
            .as_tensor()
            .unwrap_or_else(|| self.wrong_type(name, value))
    }

    fn to_uint(&self, name: &str, value: &Value) -> usize {
        match value {
            // Larger than memory on 32-bit targets: the same as the largest size.
            Value::Int(n) => usize::try_from(*n).unwrap_or(usize::MAX),
            other => self.wrong_type(name, other),
        }
    }

    fn to_number(&self, name: &str, value: &Value) -> f64 {
        match value {
            Value::Int(n) => *n as f64,
            Value::Double(d) => *d,
            other => self.wrong_type(name, other),
        }
    }

    fn wrong_type(&self, name: &str, value: &Value) -> ! {
        panic!(
            "{} declares \"{name}\" with another type, got {value:?}",
            self.procedure.name
        )
    }

    /// Empty if the query leaves it out.
    pub fn strings(&self, name: &str) -> Vec<&str> {
        let items = match self.opt(name) {
            None => &[],
            Some(Value::List(items)) => items.as_slice(),
            Some(other) => std::slice::from_ref(other),
        };
        items
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.as_ref()),
                _ => None,
            })
            .collect()
    }
}
