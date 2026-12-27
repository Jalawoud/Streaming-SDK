#include <jni.h>
#include "streaming.h"
#ifdef STREAMING_CHECK_SIGNATURES
#include "com_vibeshine_streaming_Endpoint.h"
#endif

#include <atomic>
#include <limits>
#include <memory>
#include <new>

namespace {
// Snapshot shared Java arrays. Calls may synchronously reenter Java and
// other threads may mutate the originals while Rust borrows the snapshot.
class Input {
    std::unique_ptr<jbyte[]> data;
    jsize size = 0;
public:
    Input(JNIEnv *env, jbyteArray bytes) {
        if (env->ExceptionCheck()) return;
        size = env->GetArrayLength(bytes);
        if (!size) return;
        data.reset(new (std::nothrow) jbyte[size]);
        if (!data) {
            jclass error = env->FindClass("java/lang/OutOfMemoryError");
            if (error) env->ThrowNew(error, "Unable to copy SDK payload");
            return;
        }
        env->GetByteArrayRegion(bytes, 0, size, data.get());
    }
    streaming_bytes span() const {
        return {reinterpret_cast<const uint8_t *>(data.get()), static_cast<size_t>(size)};
    }
};

jbyteArray array(JNIEnv *env, streaming_bytes bytes) {
    if (bytes.len > static_cast<size_t>(std::numeric_limits<jsize>::max())) {
        jclass error = env->FindClass("java/lang/OutOfMemoryError");
        if (error) env->ThrowNew(error, "SDK payload exceeds Java array limit");
        return nullptr;
    }
    const auto size = static_cast<jsize>(bytes.len);
    jbyteArray result = env->NewByteArray(size);
    if (result && size) {
        env->SetByteArrayRegion(result, 0, size, reinterpret_cast<const jbyte *>(bytes.data));
    }
    return env->ExceptionCheck() ? nullptr : result;
}

struct Output {
    JNIEnv *env;
    jobjectArray result;
};

void write_result(void *ctx, streaming_bytes bytes) {
    auto &out = *static_cast<Output *>(ctx);
    jbyteArray result = array(out.env, bytes);
    if (result) out.env->SetObjectArrayElement(out.result, 0, result);
}

class ThreadEnv {
    JavaVM *vm;
    bool attached = false;
public:
    JNIEnv *env = nullptr;
    explicit ThreadEnv(JavaVM *jvm) : vm(jvm) {
        void *raw = nullptr;
        jint status = vm->GetEnv(&raw, JNI_VERSION_1_6);
        if (status == JNI_OK) env = static_cast<JNIEnv *>(raw);
        if (status == JNI_EDETACHED) {
#ifdef __ANDROID__
            status = vm->AttachCurrentThread(&env, nullptr);
#else
            status = vm->AttachCurrentThread(&raw, nullptr);
            env = static_cast<JNIEnv *>(raw);
#endif
            attached = status == JNI_OK;
            if (!attached) env = nullptr;
        }
    }
    ~ThreadEnv() { if (attached) vm->DetachCurrentThread(); }
};

struct Peer {
    JavaVM *vm;
    jobject adapter;
    jmethodID dispatch;
    std::atomic<size_t> refs{1};
};

void retain(void *ctx) {
    static_cast<Peer *>(ctx)->refs.fetch_add(1, std::memory_order_relaxed);
}

void release(void *ctx) {
    auto peer = static_cast<Peer *>(ctx);
    if (peer->refs.fetch_sub(1, std::memory_order_acq_rel) == 1) {
        ThreadEnv thread(peer->vm);
        if (thread.env) thread.env->DeleteGlobalRef(peer->adapter);
        delete peer;
    }
}

int32_t callback_error(streaming_write write, void *writer) {
    constexpr char message[] = "Java peer callback failed";
    write(writer, {reinterpret_cast<const uint8_t *>(message), sizeof(message) - 1});
    return STREAMING_FAILED;
}

int32_t dispatch(JNIEnv *env, Peer *peer, streaming_bytes method, streaming_bytes input,
                 streaming_write write, void *writer) {
    jbyteArray name = array(env, method);
    if (!name) return STREAMING_FAILED;
    jbyteArray payload = array(env, input);
    if (!payload) return STREAMING_FAILED;
    jintArray code = env->NewIntArray(1);
    if (!code) return STREAMING_FAILED;
    auto result = static_cast<jbyteArray>(
        env->CallObjectMethod(peer->adapter, peer->dispatch, name, payload, code));
    if (env->ExceptionCheck()) return STREAMING_FAILED;
    jint status = 0;
    env->GetIntArrayRegion(code, 0, 1, &status);
    if (env->ExceptionCheck()) return STREAMING_FAILED;
    Input output(env, result); // Adapter.dispatch guarantees non-null on normal return.
    if (!env->ExceptionCheck()) write(writer, output.span());
    return status;
}

int32_t invoke(void *ctx, streaming_bytes method, streaming_bytes input,
               streaming_write write, void *writer) {
    auto peer = static_cast<Peer *>(ctx);
    ThreadEnv thread(peer->vm);
    JNIEnv *env = thread.env;
    if (!env) return callback_error(write, writer);
    // A pending outer exception must survive this boundary.
    if (env->ExceptionCheck()) return callback_error(write, writer);
    if (env->PushLocalFrame(8) != JNI_OK) {
        env->ExceptionClear();
        return callback_error(write, writer);
    }
    int32_t status = dispatch(env, peer, method, input, write, writer);
    if (env->ExceptionCheck()) {
        env->ExceptionClear();
        status = callback_error(write, writer);
    }
    env->PopLocalFrame(nullptr);
    return status;
}
} // namespace

extern "C" JNIEXPORT jint JNICALL
Java_com_vibeshine_streaming_Endpoint_version(JNIEnv *, jclass) {
    return streaming_abi_version();
}

extern "C" JNIEXPORT jint JNICALL
Java_com_vibeshine_streaming_Endpoint_openNative(JNIEnv *env, jclass, jbyteArray domain,
        jbyteArray config, jobject adapter, jlongArray result, jobjectArray error) {
    Input name(env, domain), payload(env, config);
    if (env->ExceptionCheck()) return STREAMING_FAILED;
    streaming_peer callbacks{STREAMING_ABI_V1, sizeof(streaming_peer), nullptr,
                             invoke, retain, release};
    if (adapter) {
        JavaVM *vm = nullptr;
        if (env->GetJavaVM(&vm) != JNI_OK) return STREAMING_FAILED;
        jclass type = env->GetObjectClass(adapter);
        if (!type) return STREAMING_FAILED;
        jmethodID id = env->GetMethodID(type, "dispatch", "([B[B[I)[B");
        if (!id) return STREAMING_FAILED;
        jobject ref = env->NewGlobalRef(adapter);
        if (!ref) return STREAMING_FAILED;
        callbacks.context = new (std::nothrow) Peer{vm, ref, id};
        if (!callbacks.context) {
            env->DeleteGlobalRef(ref);
            return STREAMING_FAILED;
        }
    }
    Output out{env, error};
    streaming_endpoint *endpoint = nullptr;
    int32_t status = streaming_open_v1(name.span(), payload.span(),
            adapter ? &callbacks : nullptr, &endpoint, write_result, &out);
    if (adapter) release(callbacks.context);
    if (status == STREAMING_OK) {
        jlong handle = reinterpret_cast<jlong>(endpoint);
        env->SetLongArrayRegion(result, 0, 1, &handle);
        if (env->ExceptionCheck()) streaming_close_v1(endpoint);
    }
    return status;
}

extern "C" JNIEXPORT jint JNICALL
Java_com_vibeshine_streaming_Endpoint_callNative(JNIEnv *env, jclass, jlong handle,
        jbyteArray method, jbyteArray input, jobjectArray result) {
    Input name(env, method), payload(env, input);
    if (env->ExceptionCheck()) return STREAMING_FAILED;
    Output out{env, result};
    return streaming_call_v1(reinterpret_cast<streaming_endpoint *>(handle),
            name.span(), payload.span(), write_result, &out);
}

extern "C" JNIEXPORT jint JNICALL
Java_com_vibeshine_streaming_Endpoint_closeNative(JNIEnv *, jclass, jlong handle) {
    return streaming_close_v1(reinterpret_cast<streaming_endpoint *>(handle));
}
