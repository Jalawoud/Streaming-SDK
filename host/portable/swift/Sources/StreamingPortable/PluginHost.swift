import CStreamingPortable
import Dispatch
import Foundation

/// One trusted provider instance. Concurrent or recursive calls fail with
/// `.busy` instead of racing the native handle or waiting for a callback.
/// Use one host per independent registration.
public final class PluginHost: @unchecked Sendable {
    public enum Operation: Equatable, Sendable {
        case attach, prepare, event, invoke, observe, cleanup
    }

    public enum Warning: Equatable, Sendable {
        case changed(Outcome)
        case failed(StreamingError)
    }

    /// Keep this callback short. A dropped diagnostic does not change the reply.
    public typealias Logger = @Sendable (Operation, Warning) throws -> Void

    // Every access to handle and services after initialization is protected by lock.
    private let lock = NSLock()
    private let asynchronous = DispatchSemaphore(value: 1)
    private var handle: OpaquePointer?
    private var services: Plugin.Invoke?
    private let logger: Logger?

    /// The operation set at registration. Closing the instance ends all access.
    public let capabilities: Capabilities

    /// Embed a Swift plugin in this process.
    public convenience init(
        plugin: Plugin, services: Plugin.Invoke? = nil, logger: Logger? = nil
    ) throws {
        try self.init(services: services, logger: logger) { handle, _ in
            var table = plugin.native()
            let status = vs_attach(&table, &handle)
            if status != VS_OK, let destroy = table.destroy {
                _ = try? Self.observe(.cleanup, logger) {
                    var output = vs_outcome()
                    let status = destroy(table.context, &output)
                    return Reply((), outcome: try decode(status, output))
                }
            }
            return status
        }
    }

    /// Use a trusted, statically linked C entry point with the same ownership
    /// rules as a dynamic library, including rollback after rejected attachment.
    public convenience init(
        factory: vs_entry_fn, services: Plugin.Invoke? = nil, logger: Logger? = nil
    ) throws {
        try self.init(services: services, logger: logger) { handle, rollback in
            vs_create(factory, &handle, &rollback)
        }
    }

    /// Open only a library selected by trusted host policy. A native library
    /// has the same operating-system privileges as this process.
    public convenience init(
        absolutePath: String, services: Plugin.Invoke? = nil, logger: Logger? = nil
    ) throws {
        try self.init(services: services, logger: logger) { handle, rollback in
            guard !absolutePath.utf8.contains(0) else { return VS_INVALID }
            return absolutePath.withCString { vs_open_with_rollback($0, &handle, &rollback) }
        }
    }

    private init(
        services: Plugin.Invoke?, logger: Logger?,
        open: (inout OpaquePointer?, inout vs_outcome) -> Int32
    ) throws {
        var instance: OpaquePointer?
        var rollback = vs_outcome()
        let status = vs_abi_version() == VS_ABI_VERSION ? open(&instance, &rollback) : VS_INCOMPATIBLE
        if rollback.action != VS_PENDING {
            // The native runtime settles rollback independently of the factory error.
            _ = try? Self.observe(.cleanup, logger) {
                let cleanup = rollback.action == VS_FAILURE ? VS_FAILED : VS_OK
                return Reply((), outcome: try decode(cleanup, rollback))
            }
        }
        guard status == VS_OK, let instance else {
            let error = StreamingError(
                StreamingError.Code(rawValue: status) ?? .contract,
                reason: vs_status_message(status).map { String(cString: $0) } ?? "Attachment failed",
                effect: "The host has no active plugin")
            Self.report(logger, .attach, .failed(error))
            throw error
        }
        self.capabilities = Capabilities(rawValue: vs_capabilities(instance))
        self.handle = instance
        self.services = services
        self.logger = logger
    }

    deinit { _ = try? close() }

    // A sink may query the same closed or busy instance while reporting its
    // failure. Suppress only recursive diagnostics on the current thread.
    private static func report(_ logger: Logger?, _ operation: Operation, _ warning: Warning) {
        guard let logger else { return }
        let key = "org.streaming.PluginHost.reporting"
        let state = Thread.current.threadDictionary
        guard state[key] == nil else { return }
        state[key] = true
        defer { state.removeObject(forKey: key) }
        try? logger(operation, warning)
    }

    private static func observe<T>(
        _ operation: Operation, _ logger: Logger?, _ body: () throws -> Reply<T>
    ) throws -> Reply<T> {
        do {
            let result = try body()
            if result.outcome != .fulfilled { report(logger, operation, .changed(result.outcome)) }
            return result
        } catch {
            let failure = error as? StreamingError ?? .unhandled
            report(logger, operation, .failed(failure))
            throw failure
        }
    }

    func perform<T>(
        _ operation: Operation, _ body: (OpaquePointer) throws -> Reply<T>
    ) throws -> Reply<T> {
        try Self.observe(operation, logger) {
            guard lock.try() else {
                throw StreamingError(.busy, reason: "A call is already in progress",
                                     effect: "This operation was not dispatched")
            }
            defer { lock.unlock() }
            guard let handle else {
                throw StreamingError(.unavailable, reason: "This provider has closed",
                                     effect: "The provider cannot accept calls")
            }
            return try body(handle)
        }
    }

    public func prepare(_ stream: StreamInfo) throws -> Reply<StreamPlan> {
        try perform(.prepare) { handle in
            var input = stream.native
            var plan = vs_plan()
            var output = vs_outcome()
            let status = Plugin.withServices(services) {
                vs_prepare(handle, $0, &input, &plan, &output)
            }
            let outcome = try decode(status, output)
            return Reply(try StreamPlan(plan), outcome: outcome)
        }
    }

    @discardableResult
    public func send(_ event: SessionEvent) throws -> Outcome {
        try perform(.event) { handle in
            var input = event.stream.native
            var output = vs_outcome()
            let status = Plugin.withServices(services) {
                vs_event(handle, $0, &input, event.phase.rawValue, &output)
            }
            return Reply((), outcome: try decode(status, output))
        }.outcome
    }

    public func invoke(
        _ request: Request, capacity: Int = Request.maximumBytes
    ) throws -> Reply<Data> {
        try perform(.invoke) { handle in
            try request.dispatch(capacity: capacity) { input, buffer, written, output in
                vs_invoke(handle, input, buffer, capacity, written, output)
            }
        }
    }

    /// Idempotent after consumption. Only a busy call leaves the provider open.
    /// A cleanup warning must never replace the result of an earlier operation.
    @discardableResult
    public func close() throws -> Outcome {
        try Self.observe(.cleanup, logger) {
            guard lock.try() else {
                throw StreamingError(.busy, reason: "A call is still in progress",
                                     effect: "The host must close this instance after the call")
            }
            defer { lock.unlock() }
            guard let handle else { return Reply(()) }
            self.handle = nil
            services = nil
            var output = vs_outcome()
            let status = vs_close(handle, &output)
            return Reply((), outcome: try decode(status, output))
        }.outcome
    }
}

extension PluginHost {
    // Keep synchronous, foreign callbacks off the cooperative executor.
    // Admit at most one pending asynchronous operation per host. Once admitted,
    // a call runs to completion even if its waiting task is cancelled.
    private func enqueue<T: Sendable>(
        _ operation: Operation, _ body: @escaping @Sendable (PluginHost) throws -> T
    ) async throws -> T {
        if operation != .cleanup { try Task.checkCancellation() }
        return try await withCheckedThrowingContinuation { continuation in
            guard asynchronous.wait(timeout: .now()) == .success else {
                let error = StreamingError(
                    .busy, reason: "An asynchronous call is already pending",
                    effect: "This operation was not queued")
                Self.report(logger, operation, .failed(error))
                continuation.resume(throwing: error)
                return
            }
            DispatchQueue.global(qos: .userInitiated).async { [self] in
                let result = Result { try body(self) }
                asynchronous.signal()
                continuation.resume(with: result)
            }
        }
    }

    public func prepare(_ stream: StreamInfo) async throws -> Reply<StreamPlan> {
        try await enqueue(.prepare) { try $0.prepare(stream) }
    }

    @discardableResult
    public func send(_ event: SessionEvent) async throws -> Outcome {
        try await enqueue(.event) { try $0.send(event) }
    }

    public func invoke(
        _ request: Request, capacity: Int = Request.maximumBytes
    ) async throws -> Reply<Data> {
        try await enqueue(.invoke) { try $0.invoke(request, capacity: capacity) }
    }

    @discardableResult
    public func close() async throws -> Outcome {
        try await enqueue(.cleanup) { try $0.close() }
    }
}
