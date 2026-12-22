"use strict";

// The error channel (ADR-0502 §2): the ABI's one error shape, parsed once
// into a typed exception, and the one policy for a closed vocabulary. Pure
// over the FFI — the koffi decode/free of the error out-array stays in
// index.js — so the parsing contract is testable on its own (a malformed
// shape never needs a library to reproduce).

/// The error shape's field table (ADR-0502 §2, ADR-0745): the ABI key,
/// the exception's property (a null jsKey — the message — rides the
/// constructor's first argument, Error's own channel, never assigned from
/// facts), the required type, and the value the client-side refusal
/// carries for the field (the no-classification shape: null for every
/// classified field but the boolean `retryable`, which is a real
/// `false`). One vocabulary drives every half: errorFromJson validates
/// through it, the constructor assigns through it, and
/// clientRefusalError builds its facts from it — so a new wire field is
/// exactly one edit, never a second hand-maintained spelling of the key
/// set.
const ERROR_FIELDS = [
  ["message", null, "string", null],
  ["code", "code", "string", null],
  ["gql_status", "gqlStatus", "string", null],
  ["stage", "stage", "string", null],
  ["retryable", "retryable", "boolean", false],
  ["kind", "kind", "string", null],
];

/// The typed form of the ABI's error shape: the classification (code,
/// gql_status, stage, retryable) and the binding kind come straight from
/// the engine's single tables (ADR-0745) — never re-derived from message
/// text. `retryable` is the drivers'
/// transient test: re-run the work only when it is true. `stage ===
/// "internal"` means a boundary failure (a poisoned handle, a caught
/// panic, an argument that failed to decode): close the handle and open a
/// new one instead of retrying.
///
/// `facts` is the complete shape, with no defaults: errorFromJson has
/// validated every field before constructing, and clientRefusalError
/// below is the one non-ABI construction.
class RelateError extends Error {
  constructor(message, facts) {
    super(message);
    this.name = "RelateError";
    for (const [abiKey, jsKey] of ERROR_FIELDS) {
      if (jsKey !== null) this[jsKey] = facts[abiKey];
    }
    // Where the engine located the failure (ADR-0824): {line, column,
    // offset} or null — an optional, all-or-nothing group, so not a row of
    // ERROR_FIELDS (whose entries are all required).
    this.position = facts.position ?? null;
  }

  /// The drivers' retriable spelling, like Neo4j's Neo4jError.isRetriable().
  get isRetriable() {
    return this.retryable === true;
  }
}

/// The one spelling of an ABI-contract violation on the error path: a
/// plain Error naming the problem (the same prefix values.js's walker
/// refusals use), never a RelateError with fabricated fields.
function abiViolation(detail) {
  return new Error(`ABI contract violated: ${detail}`);
}

/// The one policy for a closed vocabulary: a listed value passes through,
/// anything else is an ABI contract violation naming `what` and listing the
/// vocabulary it must be one of. The lowest module's copy — metadata.js's
/// query-type and namespace decoders call it too, so no surface keeps a
/// second Set/.has() policy beside it.
function decodeClosed(vocabulary, what, raw) {
  if (!vocabulary.includes(raw)) {
    throw abiViolation(`${what} ${JSON.stringify(raw)} is not one of ${vocabulary.join(", ")}`);
  }
  return raw;
}

/// The no-classification facts of a client-side RelateError: every
/// classified field at its refusal value, from the one field table (its
/// fourth column). One derivation of the refusal shape, so the
/// constructions below cannot drift from the shape they mirror or from
/// each other. They are the only RelateErrors built without the ABI's
/// error shape; every other one comes from errorFromJson's validated
/// shape.
function refusalFacts() {
  const facts = {};
  for (const [abiKey, jsKey, , refusal] of ERROR_FIELDS) {
    if (jsKey !== null) facts[abiKey] = refusal;
  }
  return facts;
}

/// The base of the client-side refusals: a RelateError whose facts are
/// the refusal shape (no engine classification, never retriable) and
/// whose type is the discrimination — the name comes from the subclass
/// itself (`new.target`), so a subclass is its declaration and nothing
/// else, matching its empty declaration in index.d.ts.
class RefusalError extends RelateError {
  constructor(message) {
    super(message, refusalFacts());
    this.name = new.target.name;
  }
}

/// The untyped client-side refusal (index.js: setStatementTimeout's
/// argument check) — a plain RelateError carrying the refusal facts, no
/// engine classification. The handle-state refusals have their own
/// types below.
function clientRefusalError(message) {
  return new RelateError(message, refusalFacts());
}

/// The closed-handle refusal (index.js close): a call on a Database or
/// Connection whose close() already ran. Caught with
/// `instanceof ClosedError` (the Go client's ErrClosed sentinel, the
/// Java client's "database is closed" RelateException) — never message
/// text.
class ClosedError extends RefusalError {}

/// The sync-call refusal while an async query is in flight (index.js):
/// a synchronous call on a connection whose worker-thread call owns it
/// right now. The typed sibling of ClosedError — caught with
/// `instanceof SyncRefusalError`.
class SyncRefusalError extends RefusalError {}

/// The stage vocabulary of the ABI's error shape (ADR-0502 §2). The prose
/// definition of the three stages lives on the `ErrorStage` d.ts union;
/// test.js pins this array to it so the two cannot drift.
const ERROR_STAGES = Object.freeze(["compile", "runtime", "internal"]);

/// The stage check through the one closed-vocabulary policy.
const decodeStage = (raw) => decodeClosed(ERROR_STAGES, "error stage", raw);

/// The optional line/column/offset keys (ADR-0824): all absent is no
/// position (null), all three present integers is one, anything between is
/// an ABI contract violation — never a zero standing in for a missing key.
const POSITION_KEYS = ["line", "column", "offset"];
function decodePosition(facts, json) {
  const present = POSITION_KEYS.filter((k) => facts[k] !== undefined && facts[k] !== null);
  if (present.length === 0) return null;
  if (present.length !== POSITION_KEYS.length) {
    throw abiViolation(`the error shape carries a partial position (line, column and offset come together): ${json}`);
  }
  for (const k of POSITION_KEYS) {
    if (!Number.isInteger(facts[k])) {
      throw abiViolation(`error shape field "${k}" must be an integer, got ${typeof facts[k]}`);
    }
  }
  return Object.freeze({ line: facts.line, column: facts.column, offset: facts.offset });
}

/// Parse the error shape once into the typed exception. Input is the ABI's
/// JSON text (the one JSON that remains on the error path — metadata, not
/// cell payloads). Every field is required and correctly typed, and the
/// stage must be one of the vocabulary: a malformed or partial shape is an
/// ABI contract violation naming the problem — never a fabricated default
/// (a missing "retryable" would silently decode as false and a retry loop
/// would decline to retry). The Go and Swift clients hold the same
/// contract.
function errorFromJson(json) {
  let facts;
  try {
    facts = JSON.parse(json);
  } catch (e) {
    throw abiViolation(`the error shape is not JSON (${e.message})`);
  }
  if (facts === null || typeof facts !== "object" || Array.isArray(facts)) {
    throw abiViolation(`the error shape is not an object: ${json}`);
  }
  for (const [field, , type] of ERROR_FIELDS) {
    if (facts[field] === undefined) {
      throw abiViolation(`the error shape is missing "${field}"`);
    }
    if (typeof facts[field] !== type) {
      throw abiViolation(`error shape field "${field}" must be a ${type}, got ${typeof facts[field]}`);
    }
  }
  decodeStage(facts.stage);
  return new RelateError(facts.message, { ...facts, position: decodePosition(facts, json) });
}

module.exports = {
  RelateError,
  ClosedError,
  SyncRefusalError,
  abiViolation,
  clientRefusalError,
  decodeClosed,
  ERROR_STAGES,
  errorFromJson,
};
