import QtQuick

// A trusted presenter shows the SDK question in plain text. Nothing is
// submitted until acceptance. Closing the presenter must call cancel().
QtObject {
    property var pending: null
    readonly property string title: pending?.title || ""
    readonly property string message: pending?.message || ""
    signal requested()

    function ask(title, message, submit) {
        if (pending) return;
        pending = {title, message, submit};
        requested();
    }
    function cancel() { pending = null; }
    function accept() {
        const review = pending;
        cancel();
        if (review) review.submit();
    }
    function install(row, submit) {
        const args = PluginPermissions.installArgs(row);
        ask(qsTr("Install plugin?"), [PluginPermissions.access(row.contract),
            row.name + " · " + row.version, row.id, row.publisher, row.repo].join("\n"),
            () => submit("install", args));
    }
    function local(name, worker, guestAdmin, gpu, submit) {
        const lines = [qsTr("Unsigned filter. It will stay off until enabled."),
            PluginPermissions.access("sandbox/video-filter/1")];
        if (!worker && guestAdmin) lines.push(qsTr("Runs as guest administrator inside its private namespace."));
        if (!worker && gpu) lines.push(qsTr("Can use the configured GPU."));
        lines.push(name);
        ask(qsTr("Install local filter?"), lines.join("\n"), () => submit("install-native", [name]));
    }
    function update(row, submit) {
        if (pending) return;
        if (!row.review) return submit("update", [row.id]);
        const args = [row.id, row.review.pin];
        ask(qsTr("Permissions changed. Approve update?"), [PluginPermissions.access(row.review.contract),
            qsTr("Previously: %1").arg(PluginPermissions.access(row.contract)),
            row.id + " · " + row.latestVersion].join("\n"), () => submit("update", args));
    }
}
