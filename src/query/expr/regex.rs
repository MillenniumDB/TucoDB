use std::borrow::Cow;
use std::fmt;
use std::sync::Mutex;

use regex::{Regex, RegexBuilder};

use crate::catalog::Value;
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::expr::BindingExpr;

/// Validates a `REGEX` flags string.
///
/// Supported flags:
/// - `i`: case-insensitive matching
/// - `m`: multi-line mode (`^` and `$` match line boundaries)
/// - `s`: dot-all mode (`.` matches `\n`)
/// - `x`: ignore whitespace and `#` comments in the pattern
pub fn validate_regex_flags(flags: &str) -> std::result::Result<(), String> {
    for ch in flags.chars() {
        match ch {
            'i' | 'm' | 's' | 'x' => {}
            other => {
                return Err(format!(
                    "Invalid REGEX flag '{}': supported flags are 'i', 'm', 's', 'x'",
                    other
                ));
            }
        }
    }
    Ok(())
}

/// Compiles a regular expression pattern with the given `REGEX` flags.
pub fn compile_regex(pattern: &str, flags: &str) -> std::result::Result<Regex, String> {
    validate_regex_flags(flags)?;

    let mut builder = RegexBuilder::new(pattern);
    for ch in flags.chars() {
        match ch {
            'i' => {
                builder.case_insensitive(true);
            }
            'm' => {
                builder.multi_line(true);
            }
            's' => {
                builder.dot_matches_new_line(true);
            }
            'x' => {
                builder.ignore_whitespace(true);
            }
            _ => unreachable!("flags validated above"),
        }
    }

    builder
        .build()
        .map_err(|e| format!("Invalid regular expression '{}': {}", pattern, e))
}

#[derive(Debug)]
enum RegexMatcher {
    /// Pre-compiled regex for constant `(pattern, flags)` literals: lock-free per-row evaluation.
    Compiled {
        pattern: String,
        flags: Option<String>,
        regex: Regex,
    },
    /// Dynamic pattern and/or flags (e.g. `$param` or variable property), with single-entry cache.
    Dynamic {
        pattern: Box<dyn BindingExpr>,
        flags: Option<Box<dyn BindingExpr>>,
        cache: Mutex<Option<(String, String, Regex)>>,
    },
}

/// Evaluates `REGEX(text, pattern[, flags])`, returning `Value::Bool` for string inputs
/// or `Value::Null` when any argument evaluates to `null` or a non-string value.
#[derive(Debug)]
pub struct RegexExpr {
    pub text: Box<dyn BindingExpr>,
    matcher: RegexMatcher,
}

impl RegexExpr {
    pub fn compiled(
        text: Box<dyn BindingExpr>,
        pattern: String,
        flags: Option<String>,
        regex: Regex,
    ) -> Self {
        Self {
            text,
            matcher: RegexMatcher::Compiled {
                pattern,
                flags,
                regex,
            },
        }
    }

    pub fn dynamic(
        text: Box<dyn BindingExpr>,
        pattern: Box<dyn BindingExpr>,
        flags: Option<Box<dyn BindingExpr>>,
    ) -> Self {
        Self {
            text,
            matcher: RegexMatcher::Dynamic {
                pattern,
                flags,
                cache: Mutex::new(None),
            },
        }
    }
}

impl fmt::Display for RegexExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.matcher {
            RegexMatcher::Compiled {
                pattern,
                flags: Some(fl),
                ..
            } => write!(f, "REGEX({}, \"{}\", \"{}\")", self.text, pattern, fl),
            RegexMatcher::Compiled {
                pattern,
                flags: None,
                ..
            } => write!(f, "REGEX({}, \"{}\")", self.text, pattern),
            RegexMatcher::Dynamic {
                pattern,
                flags: Some(fl),
                ..
            } => write!(f, "REGEX({}, {}, {})", self.text, pattern, fl),
            RegexMatcher::Dynamic {
                pattern,
                flags: None,
                ..
            } => write!(f, "REGEX({}, {})", self.text, pattern),
        }
    }
}

impl BindingExpr for RegexExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        match &self.matcher {
            RegexMatcher::Compiled { regex, .. } => {
                let text_val = self.text.eval(ctx)?;
                match &*text_val {
                    Value::String(s) => Ok(Cow::Owned(Value::Bool(regex.is_match(s)))),
                    _ => Ok(Cow::Owned(Value::Null)),
                }
            }
            RegexMatcher::Dynamic {
                pattern,
                flags,
                cache,
            } => {
                let pat_val = pattern.eval(ctx)?;
                let flags_val = match flags {
                    Some(fl_expr) => Some(fl_expr.eval(ctx)?),
                    None => None,
                };
                let text_val = self.text.eval(ctx)?;

                    let Value::String(pat_str) = &*pat_val else {
                        return Ok(Cow::Owned(Value::Null));
                    };
                    let pat_str: &str = pat_str.as_ref();
                    let flags_str: &str = match &flags_val {
                        None => "",
                        Some(v) => match &**v {
                            Value::String(s) => s.as_ref(),
                            _ => return Ok(Cow::Owned(Value::Null)),
                        },
                    };

                    let mut guard = cache.lock().unwrap();
                    let hit = matches!(
                        guard.as_ref(),
                        Some((p, f, _)) if p == pat_str && f == flags_str
                    );
                    if !hit {
                        let compiled = compile_regex(pat_str, flags_str)
                            .map_err(DatabaseError::QueryExecution)?;
                        *guard = Some((pat_str.to_string(), flags_str.to_string(), compiled));
                    }
                let Some((_, _, regex)) = guard.as_ref() else {
                    unreachable!()
                };

                match &*text_val {
                    Value::String(s) => Ok(Cow::Owned(Value::Bool(regex.is_match(s)))),
                    _ => Ok(Cow::Owned(Value::Null)),
                }
            }
        }
    }
}
