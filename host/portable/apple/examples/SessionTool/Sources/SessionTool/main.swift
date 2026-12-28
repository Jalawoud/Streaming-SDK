import StreamingPortable

let plugin = Plugin(prepare: { stream, _ in
    guard stream.controller else { return Reply(StreamPlan()) }
    return Reply(StreamPlan(rumblePercent: 50, stickDeadzone: 4096))
})
let host = try PluginHost(plugin: plugin)
defer { _ = try? host.close() }

let stream = StreamInfo(
    sessionID: 1, generation: 1, appID: 42,
    width: 1920, height: 1080, fps: 60, bitrateBps: 15_000_000, controller: true)
let plan = try host.prepare(stream).value
precondition(plan.stickDeadzone == 4096 && plan.rumblePercent == 50)
print("SessionTool received a deadzone of 4096 and a rumble limit of 50 percent.")
