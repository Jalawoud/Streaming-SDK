import CStreamingPortable

/// A PLAY attempt. A resumed session keeps its ID and gets a new generation.
public struct StreamInfo: Equatable, Sendable {
    public enum Codec: UInt32, Sendable, CaseIterable {
        case h264 = 1, hevc, av1, pyroWave
    }

    public enum BitDepth: UInt32, Sendable {
        case eight = 8, ten = 10
    }

    public enum Chroma: UInt32, Sendable {
        case yuv420 = 420, yuv444 = 444
    }

    public var sessionID: UInt64
    public var generation: UInt64
    public var appID: UInt32
    public var width: UInt32
    public var height: UInt32
    public var fps: UInt32
    public var bitrateBps: UInt64
    public var codec: Codec
    public var bitDepth: BitDepth
    public var chroma: Chroma
    public var audioDurationMS: UInt32
    public var resuming: Bool
    public var hdrRequested: Bool
    public var audio: Bool
    public var controller: Bool
    public var hapticsPCM: Bool

    public init(
        sessionID: UInt64, generation: UInt64, appID: UInt32,
        width: UInt32, height: UInt32, fps: UInt32, bitrateBps: UInt64,
        codec: Codec = .h264, bitDepth: BitDepth = .eight, chroma: Chroma = .yuv420,
        audioDurationMS: UInt32 = 0, resuming: Bool = false, hdrRequested: Bool = false,
        audio: Bool = false, controller: Bool = false, hapticsPCM: Bool = false
    ) {
        self.sessionID = sessionID
        self.generation = generation
        self.appID = appID
        self.width = width
        self.height = height
        self.fps = fps
        self.bitrateBps = bitrateBps
        self.codec = codec
        self.bitDepth = bitDepth
        self.chroma = chroma
        self.audioDurationMS = audioDurationMS
        self.resuming = resuming
        self.hdrRequested = hdrRequested
        self.audio = audio
        self.controller = controller
        self.hapticsPCM = hapticsPCM
    }
}

public struct SessionEvent: Equatable, Sendable {
    public enum Phase: UInt32, CaseIterable, Sendable {
        case preparing = 1, activated, connected, paused, aborted, ended
        case appStarting, appRunning, appLaunchFailed, appStatusUnavailable
        case appExited, appUnsuccessfulExit, appRetiring
    }

    public var phase: Phase
    public var stream: StreamInfo

    public init(_ phase: Phase, stream: StreamInfo) {
        self.phase = phase
        self.stream = stream
    }
}

/// Recommendations only. An absent value preserves the host default.
/// Both zero and false represent explicit requests.
public struct StreamPlan: Equatable, Sendable {
    public var preferEncoder: String?
    public var rumblePercent: UInt8?
    public var hapticsPercent: UInt8?
    public var stickDeadzone: UInt16?
    public var invertLeftY: Bool?
    public var invertRightY: Bool?

    public init(
        preferEncoder: String? = nil, rumblePercent: UInt8? = nil,
        hapticsPercent: UInt8? = nil, stickDeadzone: UInt16? = nil,
        invertLeftY: Bool? = nil, invertRightY: Bool? = nil
    ) {
        self.preferEncoder = preferEncoder
        self.rumblePercent = rumblePercent
        self.hapticsPercent = hapticsPercent
        self.stickDeadzone = stickDeadzone
        self.invertLeftY = invertLeftY
        self.invertRightY = invertRightY
    }
}

extension StreamInfo {
    var native: vs_stream {
        var flags: UInt32 = 0
        if resuming { flags |= UInt32(VS_RESUMING) }
        if hdrRequested { flags |= UInt32(VS_HDR_REQUESTED) }
        if audio { flags |= UInt32(VS_AUDIO) }
        if controller { flags |= UInt32(VS_CONTROLLER) }
        if hapticsPCM { flags |= UInt32(VS_HAPTICS_PCM) }
        return vs_stream(
            session_id: sessionID, generation: generation, bitrate_bps: bitrateBps,
            app_id: appID, width: width, height: height, fps: fps, codec: codec.rawValue,
            bit_depth: bitDepth.rawValue, chroma: chroma.rawValue,
            audio_duration_ms: audioDurationMS, flags: flags)
    }

    init(_ input: vs_stream) throws {
        let allowed = VS_RESUMING | VS_HDR_REQUESTED | VS_AUDIO | VS_CONTROLLER | VS_HAPTICS_PCM
        guard let codec = Codec(rawValue: input.codec),
              let depth = BitDepth(rawValue: input.bit_depth),
              let chroma = Chroma(rawValue: input.chroma),
              input.flags & ~UInt32(allowed) == 0 else { throw StreamingError.invalidRequest }
        func has(_ flag: Int32) -> Bool { input.flags & UInt32(flag) != 0 }
        self.init(
            sessionID: input.session_id, generation: input.generation, appID: input.app_id,
            width: input.width, height: input.height, fps: input.fps, bitrateBps: input.bitrate_bps,
            codec: codec, bitDepth: depth, chroma: chroma, audioDurationMS: input.audio_duration_ms,
            resuming: has(VS_RESUMING), hdrRequested: has(VS_HDR_REQUESTED), audio: has(VS_AUDIO),
            controller: has(VS_CONTROLLER), hapticsPCM: has(VS_HAPTICS_PCM))
    }
}

extension StreamPlan {
    func native() throws -> vs_plan {
        var plan = vs_plan()
        if let preferEncoder {
            plan.fields |= UInt32(VS_PREFER_ENCODER)
            try writeString(preferEncoder, to: &plan.prefer_encoder)
        }
        if let rumblePercent {
            plan.fields |= UInt32(VS_RUMBLE_PERCENT)
            plan.rumble_percent = UInt32(rumblePercent)
        }
        if let hapticsPercent {
            plan.fields |= UInt32(VS_HAPTICS_PERCENT)
            plan.haptics_percent = UInt32(hapticsPercent)
        }
        if let stickDeadzone {
            plan.fields |= UInt32(VS_STICK_DEADZONE)
            plan.stick_deadzone = UInt32(stickDeadzone)
        }
        if let invertLeftY {
            plan.fields |= UInt32(VS_INVERT_LEFT_Y)
            plan.invert_left_y = invertLeftY ? 1 : 0
        }
        if let invertRightY {
            plan.fields |= UInt32(VS_INVERT_RIGHT_Y)
            plan.invert_right_y = invertRightY ? 1 : 0
        }
        return plan
    }

    // Called only after the C host validates all fields and ranges.
    init(_ plan: vs_plan) throws {
        func has(_ flag: Int32) -> Bool { plan.fields & UInt32(flag) != 0 }
        self.init(
            preferEncoder: has(VS_PREFER_ENCODER) ? try readString(plan.prefer_encoder) : nil,
            rumblePercent: has(VS_RUMBLE_PERCENT) ? UInt8(exactly: plan.rumble_percent) : nil,
            hapticsPercent: has(VS_HAPTICS_PERCENT) ? UInt8(exactly: plan.haptics_percent) : nil,
            stickDeadzone: has(VS_STICK_DEADZONE) ? UInt16(exactly: plan.stick_deadzone) : nil,
            invertLeftY: has(VS_INVERT_LEFT_Y) ? plan.invert_left_y == 1 : nil,
            invertRightY: has(VS_INVERT_RIGHT_Y) ? plan.invert_right_y == 1 : nil)
    }
}
