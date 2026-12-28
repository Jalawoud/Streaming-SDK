import CStreamingPortable
import Foundation

/// A trusted, synchronous plugin. Each host owns one registration and calls
/// cleanup exactly once. Create a fresh registration for independent state.
public struct Plugin: Sendable {
    /// A nonescaping service capability for the current prepare or event call.
    public typealias Service = (Request) throws -> Reply<Data>
    public typealias Prepare = @Sendable (StreamInfo, Service) throws -> Reply<StreamPlan>
    public typealias Event = @Sendable (SessionEvent, Service) throws -> Outcome
    public typealias Invoke = @Sendable (Request) throws -> Reply<Data>
    /// The visitor cannot escape the observation. Each unsafe plane is valid
    /// only during its visit, on this callback thread.
    public typealias VisitPlanes = (_ visit: (UnsafeMediaPlane) throws -> Void) throws -> Void
    public typealias Observe = @Sendable (StreamInfo, MediaInfo, VisitPlanes) throws -> Outcome
    public typealias Cleanup = @Sendable () throws -> Outcome

    private let prepare: Prepare?
    private let onEvent: Event?
    private let invoke: Invoke?
    private let observe: Observe?
    private let cleanup: Cleanup

    public init(
        prepare: Prepare? = nil, onEvent: Event? = nil, invoke: Invoke? = nil,
        observe: Observe? = nil, cleanup: @escaping Cleanup = { .fulfilled }
    ) {
        self.prepare = prepare
        self.onEvent = onEvent
        self.invoke = invoke
        self.observe = observe
        self.cleanup = cleanup
    }

    /// The ABI type used by a dynamic library's single C entry point.
    public typealias Table = vs_plugin

    /// Validate the caller before allocating plugin state. On failure the
    /// factory owns rollback and the output table is left untouched.
    public static func export(
        abi: UInt32, size: Int, into table: UnsafeMutablePointer<Table>?,
        make: () throws -> Plugin
    ) -> Int32 {
        let full = MemoryLayout<Table>.size
        let prefix = MemoryLayout<Table>.offset(of: \.observe)
        guard abi == VS_ABI_VERSION, size >= full || size == prefix else { return VS_INCOMPATIBLE }
        guard let table else { return VS_INVALID }
        do {
            let plugin = try make()
            if size < full, plugin.observe != nil {
                // Preserve the compatibility error if rolling back also fails.
                _ = try? plugin.cleanup()
                return VS_INCOMPATIBLE
            }
            // A pre-observer v1 host may supply exactly the session prefix.
            // Never dereference a full Table through the shorter destination.
            var registration = plugin.native()
            let bytes = min(size, full)
            registration.struct_size = UInt32(bytes)
            withUnsafePointer(to: &registration) {
                UnsafeMutableRawPointer(table).copyMemory(from: UnsafeRawPointer($0), byteCount: bytes)
            }
            return VS_OK
        } catch let error as StreamingError {
            return error.code.rawValue
        } catch {
            return VS_FAILED
        }
    }

    /// Both embedded and dynamic registrations use this exact same table.
    func native() -> Table {
        var table = Table()
        table.abi_version = UInt32(VS_ABI_VERSION)
        table.struct_size = UInt32(MemoryLayout<Table>.size)
        table.context = Unmanaged.passRetained(Endpoint(self)).toOpaque()
        table.prepare = prepare == nil ? nil : Self.prepareCallback
        table.event = onEvent == nil ? nil : Self.eventCallback
        table.invoke = invoke == nil ? nil : Self.invokeCallback
        table.destroy = Self.destroyCallback
        table.observe = observe == nil ? nil : Self.observeCallback
        return table
    }

    private final class Endpoint {
        let plugin: Plugin
        init(_ plugin: Plugin) { self.plugin = plugin }
    }

    private static func endpoint(_ context: UnsafeMutableRawPointer?) throws -> Plugin {
        guard let context else { throw StreamingError.invalidRequest }
        return Unmanaged<Endpoint>.fromOpaque(context).takeUnretainedValue().plugin
    }

    private static let prepareCallback: vs_prepare_fn = { context, services, input, output, result in
        answer(result) {
            guard let input, let output, let callback = try endpoint(context).prepare else {
                throw StreamingError.invalidRequest
            }
            let reply = try callback(StreamInfo(input.pointee)) { try $0.call(services) }
            do {
                output.pointee = try reply.value.native()
            } catch let error as StreamingError {
                throw error.carrying(reply.outcome.receipt)
            }
            return reply.outcome
        }
    }

    private static let eventCallback: vs_event_fn = { context, services, input, phase, result in
        answer(result) {
            guard let input, let phase = SessionEvent.Phase(rawValue: phase),
                  let callback = try endpoint(context).onEvent else {
                throw StreamingError.invalidRequest
            }
            let event = try SessionEvent(phase, stream: StreamInfo(input.pointee))
            return try callback(event) { try $0.call(services) }
        }
    }

    private static let invokeCallback: vs_invoke_fn = { context, input, output, capacity, count, result in
        answer(result) {
            guard let input, let count, let callback = try endpoint(context).invoke,
                  (0...Request.maximumBytes).contains(capacity), output != nil || capacity == 0 else {
                throw StreamingError.invalidRequest
            }
            let reply = try callback(Request(input.pointee))
            guard reply.value.count <= capacity else {
                throw StreamingError.limit.carrying(reply.outcome.receipt)
            }
            if let output { reply.value.copyBytes(to: output, count: reply.value.count) }
            count.pointee = reply.value.count
            return reply.outcome
        }
    }

    private static let observeCallback: vs_observe_fn = { context, input, media, result in
        answer(result) {
            guard let input, let media, let planes = media.pointee.planes,
                  (1...Int(VS_MAX_PLANES)).contains(media.pointee.plane_count),
                  let callback = try endpoint(context).observe else {
                throw StreamingError.invalidRequest
            }
            return try callback(StreamInfo(input.pointee), MediaInfo(media.pointee)) { visit in
                for plane in UnsafeBufferPointer(start: planes, count: media.pointee.plane_count) {
                    try visit(UnsafeMediaPlane(plane))
                }
            }
        }
    }

    private static let destroyCallback: vs_destroy_fn = { context, result in
        guard let context else { return VS_INVALID }
        let endpoint = Unmanaged<Endpoint>.fromOpaque(context).takeRetainedValue()
        return answer(result) { try endpoint.plugin.cleanup() }
    }

    /// Host-to-plugin calls pass services only on the stack. This separate,
    /// unretained endpoint never transfers ownership to the foreign provider.
    static func withServices<T>(
        _ services: Invoke?, _ body: (UnsafePointer<vs_services>?) -> T
    ) -> T {
        guard let services else { return body(nil) }
        let endpoint = Endpoint(Plugin(invoke: services))
        return withExtendedLifetime(endpoint) {
            var table = vs_services(
                context: Unmanaged.passUnretained(endpoint).toOpaque(), invoke: invokeCallback)
            return body(&table)
        }
    }
}
