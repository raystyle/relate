import CRelate
import Foundation

// MARK: - The module's shared C ABI helpers

/// Converts a status into a throw through the call's own `error_json`
/// out-param — the v2 error channel (ADR-0502 §2). No thread-local slot
/// remains, so nothing here depends on the calling thread.
func check(
    _ status: relate_status, _ err: UnsafeMutablePointer<CChar>?, _ what: String
) throws(RelateError) {
    guard status != RELATE_OK else { return }
    throw takeError(err, what)
}

/// The error channel's one decode: the `error_json` document (six keys, plus the optional position keys) into
/// the typed engine error. A NULL or malformed json is a contract
/// violation through `required`'s single path; a well-formed but unknown
/// document is the typed error it returns, with the raw json riding the
/// refusal text (the channel itself is the contract being violated).
func engineError(from json: UnsafePointer<CChar>?, what: String) -> RelateError {
    struct Wire: Decodable {
        let code: String
        let gqlStatus: String
        let stage: String
        let retryable: Bool
        let kind: String
        let message: String
        let line: Int?
        let column: Int?
        let offset: Int?
    }
    do {
        let text = try required(json, what)
        let wire = try decodeMetadata(
            Wire.self, text, what: "the error channel is not the documented shape: \(safeWire(text))")
        let stage: EngineError.Stage = try closedWire(wire.stage, what: "unknown error stage")
        let position = try enginePosition(wire.line, wire.column, wire.offset, text: text)
        return .engine(EngineError(
            code: wire.code, gqlStatus: wire.gqlStatus, stage: stage,
            retryable: wire.retryable, kind: wire.kind, message: wire.message,
            position: position))
    } catch {
        return error
    }
}

/// The optional `line`/`column`/`offset` keys (ADR-0824): all absent is no
/// position, all three present is one, a partial set is a contract
/// violation — never a zero standing in for a missing key.
func enginePosition(
    _ line: Int?, _ column: Int?, _ offset: Int?, text: String
) throws(RelateError) -> EngineError.Position? {
    switch (line, column, offset) {
    case (nil, nil, nil):
        return nil
    case let (line?, column?, offset?):
        return .init(line: line, column: column, offset: offset)
    default:
        throw RelateError.decoding(
            "the error channel carries a partial position (line, column and offset come together): \(safeWire(text))")
    }
}

/// Copies and frees a caller-owned `error_json` out-param through the one
/// error-channel decode — the free is the only thing that differs from the
/// result-owned channel `engineError` also serves.
func takeError(_ err: UnsafeMutablePointer<CChar>?, _ what: String) -> RelateError {
    defer { if let err { relate_free_string(err) } }
    return engineError(from: err, what: what)
}

/// An FFI call that returned OK must have written its out-handle; NULL is
/// a contract violation.
func requireHandle(_ out: OpaquePointer?, _ what: String) throws(RelateError) -> OpaquePointer {
    guard let out else {
        throw RelateError.decoding("\(what) returned OK without a handle")
    }
    return out
}

/// The module's one bridge for a typed throw through a standard-library
/// scope function. `String.withCString`, `Array.withUnsafeBufferPointer` and
/// their kin only rethrow an untyped error, so a body that throws
/// `RelateError` runs inside them through this, crosses as a `Result`, and
/// the caller rethrows it typed with `.get()`.
func typedResult<R>(_ body: () throws(RelateError) -> R) -> Result<R, RelateError> {
    do throws(RelateError) {
        return .success(try body())
    } catch {
        return .failure(error)
    }
}

/// `withCString` stops at the first NUL, which would silently truncate the
/// text the engine sees. The refusal lives inside the crossing helpers, so
/// no call site can forget it.
private func rejectNUL(_ text: String, what: String) throws(RelateError) {
    if text.utf8.contains(0) {
        throw RelateError.invalidParameter("\(what) contains a NUL byte")
    }
}

/// Crosses a required string to the C boundary as its NUL-terminated form:
/// the one crossing for a caller-supplied string, interior-NUL refusal
/// built in.
func withCString<R>(
    _ text: String, what: String, _ body: (UnsafePointer<CChar>) throws(RelateError) -> R
) throws(RelateError) -> R {
    try rejectNUL(text, what: what)
    return try text.withCString { pointer in typedResult { () throws(RelateError) in try body(pointer) } }
        .get()
}

/// The length-prefixed twin of `withCString`: crosses a string's UTF-8
/// bytes with their length, so an interior NUL crosses whole.
/// `utf8CString` is NUL-terminated, so its base is never NULL — even an
/// empty string crosses with a real pointer and length zero (the
/// terminator is not part of the length).
func withUTF8<R>(
    _ text: String, _ body: (UnsafePointer<CChar>, Int) throws -> R
) rethrows -> R {
    try text.utf8CString.withUnsafeBufferPointer { chars in
        // The documented never-NULL base: the buffer holds at least the
        // terminator, so the unwrap asserts that invariant.
        try body(chars.baseAddress!, chars.count - 1)
    }
}

/// A byte buffer that hands its storage to the C boundary under its own
/// scope — the one input-kind abstraction behind ``withBytes(_:_:)``
/// (the bundle-bytes grammars' trusted-length crossing, ADR-0835). `Data`
/// and `[UInt8]` conform; each conformance is its storage's own scope
/// function, so the crossing never copies. Internal: the public
/// grammars spell their input kinds as concrete overloads.
protocol ByteBuffer {
    /// The buffer's base pointer and count — `nil` and zero for an empty
    /// buffer, the canonical empty spelling — valid for `body`'s duration
    /// only.
    func withStorage<R>(_ body: (UnsafePointer<UInt8>?, Int) throws -> R) rethrows -> R
}

extension Data: ByteBuffer {
    func withStorage<R>(_ body: (UnsafePointer<UInt8>?, Int) throws -> R) rethrows -> R {
        try withUnsafeBytes { raw in
            try body(raw.baseAddress?.assumingMemoryBound(to: UInt8.self), raw.count)
        }
    }
}

extension Array: ByteBuffer where Element == UInt8 {
    func withStorage<R>(_ body: (UnsafePointer<UInt8>?, Int) throws -> R) rethrows -> R {
        try withUnsafeBufferPointer { buffer in
            try body(buffer.baseAddress, buffer.count)
        }
    }
}

/// Crosses a byte buffer to the C boundary under its own storage — the
/// one crossing for caller-supplied bytes (the bundle-bytes grammars'
/// trusted-length contract, ADR-0835): the body runs inside the buffer's
/// scope, so the pointer it receives is call-stable, and an empty buffer
/// crosses as the canonical NULL pointer with length zero — no copy,
/// whatever the input kind. The body crosses typed: the scope functions
/// rethrow untyped, so the body rides `typedResult` and the caller
/// rethrows it typed.
func withBytes<R>(
    _ bytes: some ByteBuffer,
    _ body: (UnsafePointer<UInt8>?, Int) throws(RelateError) -> R
) throws(RelateError) -> R {
    try bytes.withStorage { base, count in
        typedResult { () throws(RelateError) in
            try body(base, count)
        }
    }.get()
}

/// The signature of the C ABI call every database open makes: the shared
/// out-handle and error out-param the call fills. Spelled once — the
/// designated open takes it, every public spelling builds it.
typealias OpenCrossing = (
    UnsafeMutablePointer<OpaquePointer?>, UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>
) throws(RelateError) -> relate_status

/// Runs `body` with an optional string as the C boundary's optional
/// pointer — `nil` stays `nil`, a value crosses through `withCString`'s
/// refusal. The params builder uses it for a child's name and a datetime's
/// zone; `connect` uses it for the session namespace.
func withOptionalCString<R>(
    _ text: String?, what: String, _ body: (UnsafePointer<CChar>?) throws(RelateError) -> R
) throws(RelateError) -> R {
    guard let text else { return try body(nil) }
    return try withCString(text, what: what) { (pointer) throws(RelateError) in try body(pointer) }
}

/// The pointer-shaped twin of `withOptionalCString`: runs `body` with an
/// optional value as the C boundary's optional pointer — `nil` stays
/// `nil`, a value crosses as a pointer to a call-stable copy. The params
/// builder uses it for a point's z coordinate.
func withOptionalPointer<T, R>(
    to value: T?, _ body: (UnsafePointer<T>?) throws -> R
) rethrows -> R {
    guard let value else { return try body(nil) }
    return try withUnsafePointer(to: value) { try body($0) }
}

/// A required NUL-terminated C string from the boundary: NULL is a
/// contract violation for every accessor this is used on (in-range index,
/// non-NULL handle) — never a silent empty string — and so is malformed
/// UTF-8, refused like `utf8` refuses it (never silently replaced with
/// U+FFFD).
func required(_ pointer: UnsafePointer<CChar>?, _ what: String) throws(RelateError) -> String {
    guard let pointer else {
        throw RelateError.decoding("C ABI returned NULL for \(what)")
    }
    return try utf8(pointer, strlen(pointer), what: what)
}

/// A length-prefixed UTF-8 buffer as a `String` — the decode twin of
/// `required`'s NUL-terminated read. Malformed UTF-8 is a contract
/// violation, refused like every other broken-ABI shape — never silently
/// replaced with U+FFFD.
func utf8(_ pointer: UnsafePointer<CChar>, _ length: Int, what: String) throws(RelateError) -> String {
    let bytes = UnsafeRawBufferPointer(start: pointer, count: length)
    guard let text = String(bytes: bytes, encoding: .utf8) else {
        throw RelateError.decoding("\(what) is not valid UTF-8")
    }
    return text
}

/// Decodes the snake_case metadata documents the C ABI returns — the one
/// key-mapping policy for every boundary JSON, the error channel's own
/// document included.
func decodeMetadata<T: Decodable>(
    _: T.Type, _ json: String, what: String
) throws(RelateError) -> T {
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    do {
        return try decoder.decode(T.self, from: Data(json.utf8))
    } catch {
        throw RelateError.decoding("\(what): \(error)")
    }
}
