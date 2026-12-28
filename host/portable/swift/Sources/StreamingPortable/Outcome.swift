import CStreamingPortable
import Foundation

/// A successful call may still have used a fallback or delivered less than requested.
public enum Outcome: Equatable, Sendable {
    case fulfilled
    case fallback(reason: String, effect: String, auditID: UInt64? = nil)
    case degraded(reason: String, effect: String, auditID: UInt64? = nil)

    var receipt: UInt64? {
        switch self {
        case .fulfilled: return nil
        case let .fallback(_, _, id), let .degraded(_, _, id): return id
        }
    }
}

public struct Reply<Value: Sendable>: Sendable {
    public var value: Value
    public var outcome: Outcome

    public init(_ value: Value, outcome: Outcome = .fulfilled) {
        self.value = value
        self.outcome = outcome
    }
}

extension Reply: Equatable where Value: Equatable {}

/// Use only short, log-safe explanations. Arbitrary thrown errors are redacted at the ABI.
public struct StreamingError: Error, Equatable, Sendable, CustomStringConvertible {
    public enum Code: Int32, Sendable {
        case invalid = 1, incompatible, unavailable, unsupported, failed, contract, busy, limit, denied
    }

    public let code: Code
    public let reason: String
    public let effect: String
    public let auditID: UInt64?

    public var description: String { "\(code) — \(reason). \(effect)" }

    public init(_ code: Code, reason: String, effect: String, auditID: UInt64? = nil) {
        self.code = code
        self.reason = reason
        self.effect = effect
        self.auditID = auditID
    }

    func carrying(_ receipt: UInt64?) -> Self {
        Self(code, reason: reason, effect: effect, auditID: auditID ?? receipt)
    }

    static let invalidRequest = StreamingError(
        .invalid, reason: "The request does not match the native interface",
        effect: "The operation was not dispatched")
    static let invalidReply = StreamingError(
        .contract, reason: "The provider returned an invalid reply",
        effect: "The host cannot use this reply")
    static let limit = StreamingError(
        .limit, reason: "The data exceeds the requested byte limit",
        effect: "No data was transferred")
    static let unhandled = StreamingError(
        .failed, reason: "The Swift callback threw an unclassified error",
        effect: "No result is available for this operation")
}

func writeString<T>(_ string: String, to field: inout T) throws {
    guard string.utf8.count < MemoryLayout<T>.size, !string.utf8.contains(0) else {
        throw StreamingError.invalidReply
    }
    withUnsafeMutableBytes(of: &field) { buffer in
        buffer.copyBytes(from: string.utf8)
        buffer[string.utf8.count] = 0
    }
}

func readString<T>(_ field: T) throws -> String {
    try withUnsafeBytes(of: field) { bytes in
        guard let end = bytes.firstIndex(of: 0),
              let string = String(bytes: bytes[..<end], encoding: .utf8) else {
            throw StreamingError.invalidReply
        }
        return string
    }
}

private func logSafe(_ text: String) -> Bool {
    text.utf8.count <= 255
        && text.unicodeScalars.contains { !$0.properties.isWhitespace }
        && !text.unicodeScalars.contains {
            $0.properties.generalCategory == .control || $0.value == 0x2028 || $0.value == 0x2029
        }
}

private func explanation(
    _ action: Int32, _ reason: String, _ effect: String, _ auditID: UInt64?
) throws -> vs_outcome {
    guard logSafe(reason), logSafe(effect) else {
        throw StreamingError.invalidReply.carrying(auditID)
    }
    var output = vs_outcome()
    output.action = UInt32(action)
    output.has_audit_id = auditID == nil ? 0 : 1
    output.audit_id = auditID ?? 0
    try writeString(reason, to: &output.reason)
    try writeString(effect, to: &output.effect)
    return output
}

/// A Swift exception never crosses the C boundary. Invalid diagnostics are replaced
/// with a safe contract error even if a callback supplied an invalid error itself.
func answer(_ output: UnsafeMutablePointer<vs_outcome>?, _ body: () throws -> Outcome) -> Int32 {
    guard let output else { return VS_INVALID }
    do {
        switch try body() {
        case .fulfilled:
            output.pointee = vs_outcome()
            output.pointee.action = UInt32(VS_FULFILLED)
        case let .fallback(reason, effect, id):
            output.pointee = try explanation(VS_FALLBACK, reason, effect, id)
        case let .degraded(reason, effect, id):
            output.pointee = try explanation(VS_DEGRADED, reason, effect, id)
        }
        return VS_OK
    } catch {
        let failure = error as? StreamingError ?? .unhandled
        if let valid = try? explanation(VS_FAILURE, failure.reason, failure.effect, failure.auditID) {
            output.pointee = valid
            return failure.code.rawValue
        }
        let contract = StreamingError.invalidReply
        output.pointee = (try? explanation(VS_FAILURE, contract.reason, contract.effect, failure.auditID))
            ?? vs_outcome()
        return VS_CONTRACT
    }
}

func decode(_ status: Int32, _ native: vs_outcome) throws -> Outcome {
    let auditID = native.has_audit_id == 1 ? native.audit_id : nil
    guard native.has_audit_id <= 1, let reason = try? readString(native.reason),
          let effect = try? readString(native.effect) else {
        throw StreamingError.invalidReply.carrying(auditID)
    }
    if status == VS_OK, native.action == VS_FULFILLED,
       reason.isEmpty, effect.isEmpty, auditID == nil { return .fulfilled }
    guard logSafe(reason), logSafe(effect) else {
        throw StreamingError.invalidReply.carrying(auditID)
    }
    if native.action == VS_FAILURE, let code = StreamingError.Code(rawValue: status) {
        throw StreamingError(code, reason: reason, effect: effect, auditID: auditID)
    }
    if status == VS_OK, native.action == VS_FALLBACK {
        return .fallback(reason: reason, effect: effect, auditID: auditID)
    }
    if status == VS_OK, native.action == VS_DEGRADED {
        return .degraded(reason: reason, effect: effect, auditID: auditID)
    }
    throw StreamingError.invalidReply.carrying(auditID)
}
