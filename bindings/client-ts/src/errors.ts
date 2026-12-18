/** Base class for all HupaluDB client errors. `code` carries the server's machine error code. */
export class DatabaseError extends Error {
  readonly code: string;
  constructor(message: string, code = "ERR_HUPALUDB") {
    super(message);
    this.name = new.target.name;
    this.code = code;
  }
}

export class ParseError extends DatabaseError {}
export class ParameterError extends DatabaseError {}
export class QueryError extends DatabaseError {}
export class QueryCancelledError extends DatabaseError {}
export class DatabaseLockedError extends DatabaseError {}
export class CorruptedDatabaseError extends DatabaseError {}
export class IncompatibleFormatError extends DatabaseError {}
export class NeedsRecoveryError extends DatabaseError {}
export class QueryTimeoutError extends DatabaseError {}
export class PermissionError extends DatabaseError {}
export class ConnectionError extends DatabaseError {}

const CODE_TO_ERROR: Record<string, typeof DatabaseError> = {
  PARSE_ERROR: ParseError,
  INVALID_PARAMETER: ParameterError,
  QUERY_EXECUTION: QueryError,
  CANCELLED: QueryCancelledError,
  DATABASE_LOCKED: DatabaseLockedError,
  CORRUPTED_DATABASE: CorruptedDatabaseError,
  INCOMPATIBLE_FORMAT: IncompatibleFormatError,
  NEEDS_RECOVERY: NeedsRecoveryError,
  TIMEOUT: QueryTimeoutError,
  UNAUTHORIZED: PermissionError,
  FORBIDDEN: PermissionError,
  READ_ONLY: PermissionError,
};

/** Maps a server error response body (`{ error: { code, message } }`) onto the error hierarchy. */
export function raiseApiError(status: number, body: string): never {
  let code = "";
  let message = "";
  try {
    const payload = JSON.parse(body) as { error?: { code?: string; message?: string } };
    code = payload.error?.code ?? "";
    message = payload.error?.message ?? "";
  } catch {
    message = body;
  }
  if (!message) message = `HTTP ${status}`;
  const Ctor = CODE_TO_ERROR[code] ?? DatabaseError;
  throw new Ctor(message, code || "ERR_HUPALUDB");
}