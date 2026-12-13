use napi::{Error, Status};
use hupaludb::DatabaseError;

pub fn to_napi_err(err: DatabaseError) -> Error {
    let (status, code) = match &err {
        DatabaseError::Io(_) => (Status::GenericFailure, "ERR_HUPALUDB_IO"),
        DatabaseError::ParseError(_) => (Status::InvalidArg, "ERR_HUPALUDB_PARSE"),
        DatabaseError::MissingParameter(_) | DatabaseError::InvalidParameter(_, _) => {
            (Status::InvalidArg, "ERR_HUPALUDB_PARAMETER")
        }
        DatabaseError::DatabaseLocked(_) => (Status::GenericFailure, "ERR_HUPALUDB_LOCKED"),
        DatabaseError::CorruptedDatabase(_, _) => {
            (Status::GenericFailure, "ERR_HUPALUDB_CORRUPTED")
        }
        DatabaseError::IncompatibleFormatVersion { .. } => {
            (Status::GenericFailure, "ERR_HUPALUDB_INCOMPATIBLE_FORMAT")
        }
        DatabaseError::NeedsRecovery(_) => {
            (Status::GenericFailure, "ERR_HUPALUDB_NEEDS_RECOVERY")
        }
        DatabaseError::QueryExecution(_) => (Status::GenericFailure, "ERR_HUPALUDB_QUERY"),
        DatabaseError::Interrupted => (Status::Cancelled, "ERR_HUPALUDB_INTERRUPTED"),
        _ => (Status::GenericFailure, "ERR_HUPALUDB"),
    };
    Error::new(status, format!("[{}] {}", code, err))
}
