use napi::{Error, Status};
use tucodb::DatabaseError;

pub fn to_napi_err(err: DatabaseError) -> Error {
    let (status, code) = match &err {
        DatabaseError::Io(_) => (Status::GenericFailure, "ERR_TUCODB_IO"),
        DatabaseError::ParseError(_) => (Status::InvalidArg, "ERR_TUCODB_PARSE"),
        DatabaseError::MissingParameter(_) | DatabaseError::InvalidParameter(_, _) => {
            (Status::InvalidArg, "ERR_TUCODB_PARAMETER")
        }
        DatabaseError::DatabaseLocked(_) => (Status::GenericFailure, "ERR_TUCODB_LOCKED"),
        DatabaseError::CorruptedDatabase(_, _) => {
            (Status::GenericFailure, "ERR_TUCODB_CORRUPTED")
        }
        DatabaseError::IncompatibleFormatVersion { .. } => {
            (Status::GenericFailure, "ERR_TUCODB_INCOMPATIBLE_FORMAT")
        }
        DatabaseError::NeedsRecovery(_) => {
            (Status::GenericFailure, "ERR_TUCODB_NEEDS_RECOVERY")
        }
        DatabaseError::QueryExecution(_) => (Status::GenericFailure, "ERR_TUCODB_QUERY"),
        DatabaseError::Interrupted => (Status::Cancelled, "ERR_TUCODB_INTERRUPTED"),
        _ => (Status::GenericFailure, "ERR_TUCODB"),
    };
    Error::new(status, format!("[{}] {}", code, err))
}
