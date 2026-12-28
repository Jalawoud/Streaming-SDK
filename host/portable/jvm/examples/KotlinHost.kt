import org.streaming.portable.sdk.*

private fun useController(host: Host) {
    val stream = streamInfo(7, 1, 1920, 1080, 60) { controller(true) }
    val plan = host.prepare(stream).value
    println("Proposed stick deadzone ${plan.stickDeadzone}")
    check(plan.stickDeadzone == 4096)
}

fun main(args: Array<String>) {
    Host.open(args.single()).use(::useController)
    val controller = plugin {
        onPrepare { _, _ -> Reply.fulfilled(streamPlan(stickDeadzone = 4096)) }
    }
    controller.withHost(::useController)
}
