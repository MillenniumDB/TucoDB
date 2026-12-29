// What both connections (local.js, remote.js) throw: { code, message, cancelled, timedOut }.

const CANCELLED = new Set(["ERR_TUCODB_INTERRUPTED", "ERR_UI_TERMINATED", "CANCELLED"]);
const TIMED_OUT = new Set(["ERR_TUCODB_TIMEOUT", "TIMEOUT"]);

export class ConnError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
    this.cancelled = CANCELLED.has(code);
    this.timedOut = TIMED_OUT.has(code);
  }
}
