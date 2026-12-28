#include <streaming_portable.hpp>
#include <streaming_portable_jni.h>

// C++ host, Kotlin plugin. All headers and symbols come from the packaged AAR.
extern "C" JNIEXPORT jint JNICALL
Java_org_streaming_portable_check_Check_nativeDeadzone(JNIEnv* env, jclass, jobject plugin) {
    vs_plugin table{};
    if (vs_java_plugin(env, plugin, &table) != VS_OK) return -1;
    try {
        auto attached = streaming::Host{}.attach_raw(table);
        streaming::StreamInfo stream{};
        stream.session_id = 17;
        stream.generation = 2;
        stream.controller = true;
        auto plan = attached.prepare(stream);
        return plan.stick_deadzone ? *plan.stick_deadzone : -2;
    } catch (...) {
        // A failed attach leaves the table with its original owner.
        vs_outcome cleanup{};
        if (table.destroy) table.destroy(table.context, &cleanup);
        return -3;
    }
}

// A second host opens the identical library while Kotlin's instance is connected.
extern "C" JNIEXPORT jboolean JNICALL
Java_org_streaming_portable_check_Check_nativeSession(JNIEnv* env, jclass, jbyteArray path) {
    using namespace streaming;
    try {
        const auto length = env->GetArrayLength(path);
        std::string name(static_cast<size_t>(length), '\0');
        env->GetByteArrayRegion(path, 0, length, reinterpret_cast<jbyte*>(name.data()));
        if (env->ExceptionCheck()) return JNI_FALSE;
        auto plugin = Host{}.load(name);
        StreamInfo stream{};
        stream.session_id = 18;
        stream.generation = 1;
        stream.controller = true;
        const Request query{"example.session", 1, "phase", {}};
        if (plugin.prepare(stream).stick_deadzone != 4096 || plugin.invoke(query, 1).value != Bytes{0})
            return JNI_FALSE;
        plugin.event(stream, Phase::Paused);
        return plugin.invoke(query, 1).value == Bytes{VS_PAUSED};
    } catch (...) {
        return JNI_FALSE;
    }
}
