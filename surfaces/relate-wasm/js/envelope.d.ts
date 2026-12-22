/**
 * A decoded JSON value, where a JSON integer outside ±(2^53 − 1) is a
 * `bigint`.
 */
export type JsonValue =
  | null
  | boolean
  | number
  | bigint
  | string
  | JsonValue[]
  | { [key: string]: JsonValue };

/** The four keys every envelope carries, an error envelope included. */
interface EnvelopeBase {
  columns: string[];
  rows: Array<Record<string, JsonValue>>;
  stats: Record<string, JsonValue>;
  error: string | null;
}

/** An error envelope: `error` is the message and nothing else rides along. */
export interface ErrorEnvelope extends EnvelopeBase {
  error: string;
}

/**
 * A successful run's envelope: `error` is null and the result facts ride
 * along (see the WASM spec). Keys beyond the named ones — the finer timing
 * split, later wire keys — stay open by design.
 */
export interface SuccessEnvelope extends EnvelopeBase {
  error: null;
  columnTypes?: string[];
  notifications?: JsonValue[];
  elapsed_ms?: number;
  parse_ms?: number;
  plan_ms?: number;
  execute_ms?: number;
  plan_cache?: string;
  /** The `relate.plan/v1` document (typed by the plan spec, not here). */
  plan?: JsonValue;
  /** Plan-derived classification (`"r"` / `"w"` / `"rw"` / `"s"`), carried by `classify()`. */
  queryType?: string;
  /** Conservative write-routing signal (ADR-0937), carried by `classify()`. */
  writeRouted?: boolean;
  [key: string]: JsonValue | undefined;
}

/** A decoded statement envelope: narrow on `error`. */
export type Envelope = ErrorEnvelope | SuccessEnvelope;

/**
 * Parse a wire envelope without losing 64-bit integers: an integer token is a
 * `number` when exactly representable (within ±(2^53 − 1)) and a `bigint`
 * otherwise; floats stay `number`. Throws `SyntaxError` on malformed text.
 */
export function parseEnvelope(text: string): Envelope;
