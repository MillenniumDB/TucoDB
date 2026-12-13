use pyo3::create_exception;
use pyo3::exceptions::PyException;
use pyo3::prelude::*;
use hupaludb::DatabaseError as RustDatabaseError;

create_exception!(_hupaludb, DatabaseError, PyException);
create_exception!(_hupaludb, ParseError, DatabaseError);
create_exception!(_hupaludb, QueryError, DatabaseError);
create_exception!(_hupaludb, QueryCancelledError, DatabaseError);
create_exception!(_hupaludb, ParameterError, DatabaseError);
create_exception!(_hupaludb, DatabaseLockedError, DatabaseError);
create_exception!(_hupaludb, CorruptedDatabaseError, DatabaseError);
create_exception!(_hupaludb, IncompatibleFormatError, DatabaseError);
create_exception!(_hupaludb, NeedsRecoveryError, DatabaseError);

pub fn register_exceptions(py: Python<'_>, m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("DatabaseError", py.get_type::<DatabaseError>())?;
    m.add("ParseError", py.get_type::<ParseError>())?;
    m.add("QueryError", py.get_type::<QueryError>())?;
    m.add("QueryCancelledError", py.get_type::<QueryCancelledError>())?;
    m.add("ParameterError", py.get_type::<ParameterError>())?;
    m.add("DatabaseLockedError", py.get_type::<DatabaseLockedError>())?;
    m.add(
        "CorruptedDatabaseError",
        py.get_type::<CorruptedDatabaseError>(),
    )?;
    m.add(
        "IncompatibleFormatError",
        py.get_type::<IncompatibleFormatError>(),
    )?;
    m.add("NeedsRecoveryError", py.get_type::<NeedsRecoveryError>())?;
    Ok(())
}

pub fn to_py_err(err: RustDatabaseError) -> PyErr {
    match err {
        RustDatabaseError::Io(io_err) => PyErr::from(io_err),
        RustDatabaseError::ParseError(msg) => ParseError::new_err(msg),
        RustDatabaseError::MissingParameter(_) | RustDatabaseError::InvalidParameter(_, _) => {
            ParameterError::new_err(err.to_string())
        }
        RustDatabaseError::DatabaseLocked(_) => DatabaseLockedError::new_err(err.to_string()),
        RustDatabaseError::CorruptedDatabase(_, _) => {
            CorruptedDatabaseError::new_err(err.to_string())
        }
        RustDatabaseError::IncompatibleFormatVersion { .. } => {
            IncompatibleFormatError::new_err(err.to_string())
        }
        RustDatabaseError::NeedsRecovery(_) => NeedsRecoveryError::new_err(err.to_string()),
        RustDatabaseError::QueryExecution(msg) => QueryError::new_err(msg),
        RustDatabaseError::Interrupted => QueryCancelledError::new_err("Query cancelled"),
        other => DatabaseError::new_err(other.to_string()),
    }
}
