import CStreaming
import Foundation
#if canImport(Darwin)
import Darwin
#else
import Glibc
#endif

/// A synchronous continuation. A second call while active returns used.
/// Calls after the hook returns or on other threads return invalid.
public final class StreamingPresentNext {
    private let thread = pthread_self()
    private var next: streaming_present_next?
    private var token: UnsafeMutableRawPointer?

    fileprivate init(_ next: streaming_present_next?, _ token: UnsafeMutableRawPointer?) {
        self.next = next
        self.token = token
    }

    fileprivate func invalidate() {
        next = nil
        token = nil
    }

    public func callAsFunction() -> Int32 {
        guard pthread_equal(thread, pthread_self()) != 0, let next else {
            return StreamingPresentation.invalid
        }
        return next(token)
    }
}

private final class Presentation {
    let hook: (StreamingPresentNext) throws -> Int32
    let downstream: () throws -> Int32

    init(_ hook: @escaping (StreamingPresentNext) throws -> Int32,
         _ downstream: @escaping () throws -> Int32) {
        self.hook = hook
        self.downstream = downstream
    }
}

private func invokeHook(_ context: UnsafeMutableRawPointer?, _ next: streaming_present_next?,
                        _ token: UnsafeMutableRawPointer?) -> Int32 {
    let continuation = StreamingPresentNext(next, token)
    defer { continuation.invalidate() }
    let registration = Unmanaged<Presentation>.fromOpaque(context!).takeUnretainedValue()
    return (try? registration.hook(continuation)) ?? StreamingPresentation.failed
}

private func submit(_ context: UnsafeMutableRawPointer?) -> Int32 {
    let registration = Unmanaged<Presentation>.fromOpaque(context!).takeUnretainedValue()
    return (try? registration.downstream()) ?? StreamingPresentation.failed
}

public enum StreamingPresentation {
    public static let accepted = Int32(STREAMING_PRESENT_ACCEPTED)
    public static let skipped = Int32(STREAMING_PRESENT_SKIPPED)
    public static let failed = Int32(STREAMING_PRESENT_FAILED)
    public static let invalid = Int32(STREAMING_PRESENT_INVALID)
    public static let used = Int32(STREAMING_PRESENT_USED)
    public static let panic = Int32(STREAMING_PRESENT_PANIC)

    /// Keep frames in the calling language. A thrown error becomes failed.
    public static func present(hook: (StreamingPresentNext) throws -> Int32,
                               downstream: () throws -> Int32) -> Int32 {
        withoutActuallyEscaping(hook) { hook in
            withoutActuallyEscaping(downstream) { downstream in
                let registration = Presentation(hook, downstream)
                return withExtendedLifetime(registration) {
                    let pointer = Unmanaged.passUnretained(registration).toOpaque()
                    return streaming_present_v1(invokeHook, pointer, submit, pointer)
                }
            }
        }
    }
}
