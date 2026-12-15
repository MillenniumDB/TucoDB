use hupaludb::DatabaseError;
use js_sys::{Error, Reflect};
use wasm_bindgen::JsValue;

/// Maps an engine [`DatabaseError`] to a JS `Error` with matching `[ERR_HUPALUDB_*]` prefix
/// and `error.code` property (parity with `bindings/node`).
pub fn to_js_err(err: DatabaseError) -> JsValue {
    let code = match &err {
        DatabaseError::Io(_) => "ERR_HUPALUDB_IO",
        DatabaseError::ParseError(_) => "ERR_HUPALUDB_PARSE",
        DatabaseError::MissingParameter(_) | DatabaseError::InvalidParameter(_, _) => {
            "ERR_HUPALUDB_PARAMETER"
        }
        DatabaseError::DatabaseLocked(_) => "ERR_HUPALUDB_LOCKED",
        DatabaseError::ImportTargetExists(_, _) => "ERR_HUPALUDB_EXISTS",
        DatabaseError::CorruptedDatabase(_, _) => "ERR_HUPALUDB_CORRUPTED",
        DatabaseError::IncompatibleFormatVersion { .. } => "ERR_HUPALUDB_INCOMPATIBLE_FORMAT",
        DatabaseError::NeedsRecovery(_) => "ERR_HUPALUDB_NEEDS_RECOVERY",
        DatabaseError::QueryExecution(_) => "ERR_HUPALUDB_QUERY",
        DatabaseError::Interrupted => "ERR_HUPALUDB_INTERRUPTED",
        _ => "ERR_HUPALUDB",
    };
    make_coded_err(code, &err.to_string())
}

pub fn make_coded_err(code: &str, message: &str) -> JsValue {
    let js_err = Error::new(&format!("[{}] {}", code, message));
    let _ = Reflect::set(&js_err, &JsValue::from_str("code"), &JsValue::from_str(code));
    js_err.into()
}

pub fn invalid_arg(message: impl AsRef<str>) -> JsValue {
    make_coded_err("ERR_HUPALUDB_PARAMETER", message.as_ref())
}

pub fn io_err(message: impl AsRef<str>) -> JsValue {
    make_coded_err("ERR_HUPALUDB_IO", message.as_ref())
}
