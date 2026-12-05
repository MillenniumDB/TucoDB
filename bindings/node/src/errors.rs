use napi::{Error, Status};
use rust_db::DatabaseError;

pub fn to_napi_err(err: DatabaseError) -> Error {
    let (status, code) = match &err {
        DatabaseError::Io(_) => (Status::GenericFailure, "ERR_RUST_DB_IO"),
        DatabaseError::ParseError(_) => (Status::InvalidArg, "ERR_RUST_DB_PARSE"),
        DatabaseError::MissingParameter(_) | DatabaseError::InvalidParameter(_, _) => {
            (Status::InvalidArg, "ERR_RUST_DB_PARAMETER")
        }
        DatabaseError::DatabaseLocked(_) => (Status::GenericFailure, "ERR_RUST_DB_LOCKED"),
        DatabaseError::CorruptedDatabase(_, _) => {
            (Status::GenericFailure, "ERR_RUST_DB_CORRUPTED")
        }
        DatabaseError::QueryExecution(_) => (Status::GenericFailure, "ERR_RUST_DB_QUERY"),
        DatabaseError::Interrupted => (Status::Cancelled, "ERR_RUST_DB_INTERRUPTED"),
        _ => (Status::GenericFailure, "ERR_RUST_DB"),
    };
    Error::new(status, format!("[{}] {}", code, err))
}
