#include <jni.h>
#include "streaming_sdk.h"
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

// One initial reference belongs to the caller of open/bind. Each C
// registration takes its own reference and can release it on any thread.
struct Lifetime {
    JavaVM *vm = nullptr;
    jobject ref = nullptr;
    jmethodID dispatch = nullptr;
    jmethodID released = nullptr;
    std::unique_ptr<jbyte[]> bytes;
    std::atomic<size_t> refs{1};
    jobject on_release = nullptr;
};

void retain(void *ctx) {
    static_cast<Lifetime *>(ctx)->refs.fetch_add(1, std::memory_order_relaxed);
}

void release(void *ctx) {
    auto peer = static_cast<Lifetime *>(ctx);
    if (peer->refs.fetch_sub(1, std::memory_order_acq_rel) == 1) {
        if (peer->ref) {
            ThreadEnv thread(peer->vm);
            if (thread.env) {
                if (peer->on_release) thread.env->DeleteGlobalRef(peer->on_release);
                thread.env->DeleteGlobalRef(peer->ref);
            }
        }
        delete peer;
    }
}

// Only the SDK calls this after retaining a registration. Dropping the
// caller's initial reference (including on validation failure) never notifies.
void release_registration(void *ctx) {
    auto pin = static_cast<Lifetime *>(ctx);
    ThreadEnv thread(pin->vm);
    if (JNIEnv *env = thread.env) {
        // Preserve an outer JNI failure. A callback must never unwind through C.
        jthrowable pending = env->ExceptionOccurred();
        if (pending) env->ExceptionClear();
        env->CallVoidMethod(pin->on_release ? pin->on_release : pin->ref, pin->released);
        if (env->ExceptionCheck()) env->ExceptionClear();
        if (pending) {
            env->Throw(pending);
            env->DeleteLocalRef(pending);
        }
    }
    release(ctx);
}

int32_t callback_error(streaming_write write, void *writer) {
    constexpr char message[] = "Java peer callback failed";
    write(writer, {reinterpret_cast<const uint8_t *>(message), sizeof(message) - 1});
    return STREAMING_FAILED;
}

int32_t dispatch(JNIEnv *env, Lifetime *peer, streaming_bytes method, streaming_bytes input,
                 streaming_write write, void *writer) {
    jbyteArray name = array(env, method);
    if (!name) return STREAMING_FAILED;
    jbyteArray payload = array(env, input);
    if (!payload) return STREAMING_FAILED;
    jintArray code = env->NewIntArray(1);
    if (!code) return STREAMING_FAILED;
    auto result = static_cast<jbyteArray>(
        env->CallObjectMethod(peer->ref, peer->dispatch, name, payload, code));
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
    auto peer = static_cast<Lifetime *>(ctx);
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
        jbyteArray config, jobject adapter, jlongArray shared,
        jlongArray result, jobjectArray error) {
    constexpr jsize max_services = 65;
    const streaming_shared *services[max_services]{};
    jsize count = 0;
    if (shared) {
        count = env->GetArrayLength(shared);
        if (count > max_services) return STREAMING_INVALID;
        if (count) {
            jlong handles[max_services];
            env->GetLongArrayRegion(shared, 0, count, handles);
            if (env->ExceptionCheck()) return STREAMING_FAILED;
            for (jsize i = 0; i < count; ++i)
                services[i] = reinterpret_cast<const streaming_shared *>(handles[i]);
        }
    }
    Input name(env, domain), payload(env, config);
    if (env->ExceptionCheck()) return STREAMING_FAILED;
    streaming_peer callbacks{STREAMING_ABI_V1, sizeof(streaming_peer), nullptr,
                             invoke, retain, release_registration};
    if (adapter) {
        JavaVM *vm = nullptr;
        if (env->GetJavaVM(&vm) != JNI_OK) return STREAMING_FAILED;
        jclass type = env->GetObjectClass(adapter);
        if (!type) return STREAMING_FAILED;
        jmethodID id = env->GetMethodID(type, "dispatch", "([B[B[I)[B");
        if (!id) return STREAMING_FAILED;
        jmethodID released = env->GetMethodID(type, "released", "()V");
        if (!released) return STREAMING_FAILED;
        jobject ref = env->NewGlobalRef(adapter);
        if (!ref) return STREAMING_FAILED;
        callbacks.context = new (std::nothrow) Lifetime{vm, ref, id, released, {}};
        if (!callbacks.context) {
            env->DeleteGlobalRef(ref);
            return STREAMING_FAILED;
        }
    }
    Output out{env, error};
    streaming_endpoint *endpoint = nullptr;
    const auto *peer = adapter ? &callbacks : nullptr;
    int32_t status = shared
        ? streaming_open_shared_v1(name.span(), payload.span(), peer, services,
                                   static_cast<size_t>(count), &endpoint, write_result, &out)
        : streaming_open_v1(name.span(), payload.span(), peer, &endpoint, write_result, &out);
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

extern "C" JNIEXPORT jint JNICALL
Java_com_vibeshine_streaming_Endpoint_shareNative(JNIEnv *env, jclass, jlong handle,
        jbyteArray name, jlongArray result, jobjectArray error) {
    Input slot(env, name);
    if (env->ExceptionCheck()) return STREAMING_FAILED;
    streaming_shared *service = nullptr;
    Output out{env, error};
    int32_t status = streaming_share_v1(reinterpret_cast<streaming_endpoint *>(handle),
                                        slot.span(), &service, write_result, &out);
    if (status == STREAMING_OK) {
        jlong address = reinterpret_cast<jlong>(service);
        env->SetLongArrayRegion(result, 0, 1, &address);
        if (env->ExceptionCheck()) streaming_release_shared_v1(service);
    }
    return status;
}

extern "C" JNIEXPORT void JNICALL
Java_com_vibeshine_streaming_Endpoint_releaseSharedNative(JNIEnv *, jclass, jlong service) {
    streaming_release_shared_v1(reinterpret_cast<streaming_shared *>(service));
}

extern "C" JNIEXPORT jlong JNICALL
Java_com_vibeshine_streaming_Endpoint_bufferAddressNative(JNIEnv *env, jclass, jobject buffer) {
    return reinterpret_cast<jlong>(env->GetDirectBufferAddress(buffer));
}

static jint bind_resource(JNIEnv *env, jlong handle, jbyteArray name, jbyteArray kind,
        jbyteArray copy, jlong address, jlong length, jobject owner, jobject on_release,
        jobjectArray error) {
    Input slot(env, name);
    if (env->ExceptionCheck()) return STREAMING_FAILED;
    Output out{env, error};
    auto *endpoint = reinterpret_cast<streaming_endpoint *>(handle);
    if (!kind) return streaming_bind_v1(endpoint, slot.span(), nullptr, write_result, &out);
    Input type(env, kind);
    if (env->ExceptionCheck()) return STREAMING_FAILED;
    std::unique_ptr<Lifetime, decltype(&release)> pin(new (std::nothrow) Lifetime, release);
    if (!pin) return STREAMING_FAILED;
    streaming_resource resource{STREAMING_ABI_V1, sizeof(streaming_resource),
        type.span(), nullptr, 0, pin.get(), retain, release};
    if (copy) {
        const jsize size = env->GetArrayLength(copy);
        // Even an empty binding needs a non-null stable address.
        pin->bytes.reset(new (std::nothrow) jbyte[size ? size : 1]);
        if (!pin->bytes) return STREAMING_FAILED;
        if (size) env->GetByteArrayRegion(copy, 0, size, pin->bytes.get());
        if (env->ExceptionCheck()) return STREAMING_FAILED;
        resource.address = pin->bytes.get();
        resource.len = static_cast<size_t>(size);
    } else {
        if (!owner || length < 0 || static_cast<uint64_t>(length) > SIZE_MAX ||
                static_cast<uint64_t>(address) > UINTPTR_MAX) return STREAMING_INVALID;
        if (env->GetJavaVM(&pin->vm) != JNI_OK) return STREAMING_FAILED;
        pin->ref = env->NewGlobalRef(owner);
        if (!pin->ref) return STREAMING_FAILED;
        if (on_release) {
            jclass callback = env->GetObjectClass(on_release);
            if (!callback) return STREAMING_FAILED;
            pin->released = env->GetMethodID(callback, "run", "()V");
            if (!pin->released) return STREAMING_FAILED;
            pin->on_release = env->NewGlobalRef(on_release);
            if (!pin->on_release) return STREAMING_FAILED;
            resource.release = release_registration;
        }
        resource.address = reinterpret_cast<const void *>(static_cast<uintptr_t>(address));
        resource.len = static_cast<size_t>(length);
    }
    return streaming_bind_v1(endpoint, slot.span(), &resource, write_result, &out);
}

extern "C" JNIEXPORT jint JNICALL
Java_com_vibeshine_streaming_Endpoint_bindNative(JNIEnv *env, jclass, jlong handle,
        jbyteArray name, jbyteArray kind, jbyteArray copy, jlong address, jlong length,
        jobject owner, jobjectArray error) {
    return bind_resource(env, handle, name, kind, copy, address, length, owner, nullptr, error);
}

extern "C" JNIEXPORT jint JNICALL
Java_com_vibeshine_streaming_Endpoint_bindOwnedNative(JNIEnv *env, jclass, jlong handle,
        jbyteArray name, jbyteArray kind, jlong address, jlong length,
        jobject owner, jobject on_release, jobjectArray error) {
    return bind_resource(env, handle, name, kind, nullptr, address, length, owner, on_release, error);
}

extern "C" JNIEXPORT jint JNICALL
Java_com_vibeshine_streaming_Endpoint_viewNative(JNIEnv *env, jclass, jbyteArray name,
        jbyteArray kind, jobjectArray bytes, jlongArray native) {
    Input slot(env, name), type(env, kind);
    if (env->ExceptionCheck()) return STREAMING_FAILED;
    streaming_view view{};
    int32_t status = streaming_view_v1(slot.span(), type.span(), &view);
    if (status != STREAMING_OK) return status;
    if (bytes) {
        Output out{env, bytes};
        write_result(&out, {static_cast<const uint8_t *>(view.address), view.len});
    } else {
        if (view.len > INT64_MAX) return STREAMING_INVALID;
        const jlong pair[] = {reinterpret_cast<jlong>(view.address), static_cast<jlong>(view.len)};
        env->SetLongArrayRegion(native, 0, 2, pair);
    }
    return status;
}

extern "C" JNIEXPORT jint JNICALL
Java_com_vibeshine_streaming_Endpoint_serviceNative(JNIEnv *env, jclass, jbyteArray method,
        jbyteArray input, jobjectArray result) {
    Input name(env, method), payload(env, input);
    if (env->ExceptionCheck()) return STREAMING_FAILED;
    Output out{env, result};
    return streaming_service_v1(name.span(), payload.span(), write_result, &out);
}

namespace {
struct Presentation {
    JNIEnv *env;
    jobject adapter;
    jmethodID intercept;
    jmethodID submit;

    int32_t call(jmethodID method) const {
        jint status = env->CallIntMethod(adapter, method);
        if (!env->ExceptionCheck()) return status;
        env->ExceptionClear();
        return STREAMING_PRESENT_FAILED;
    }
};

// Tokens never enter the JVM. Java carries only an object identity. Stack
// lookup rejects escaped callbacks, other threads and nested lookalikes.
struct Active {
    jobject adapter;
    streaming_present_next next;
    void *token;
    Active *previous;
};
thread_local Active *current = nullptr;

int32_t intercept(void *context, streaming_present_next next, void *token) {
    auto *p = static_cast<Presentation *>(context);
    Active active{p->adapter, next, token, current};
    current = &active;
    int32_t result = p->call(p->intercept);
    current = active.previous;
    return result;
}

int32_t submit(void *context) {
    auto *p = static_cast<Presentation *>(context);
    return p->call(p->submit);
}
} // namespace

extern "C" JNIEXPORT jint JNICALL
Java_com_vibeshine_streaming_Endpoint_presentNative(JNIEnv *env, jclass, jobject adapter) {
    jclass type = env->GetObjectClass(adapter);
    if (!type) return STREAMING_PRESENT_FAILED;
    jmethodID hook = env->GetMethodID(type, "intercept", "()I");
    if (!hook) return STREAMING_PRESENT_FAILED;
    jmethodID sink = env->GetMethodID(type, "submit", "()I");
    if (!sink) return STREAMING_PRESENT_FAILED;
    Presentation p{env, adapter, hook, sink};
    return streaming_present_v1(intercept, &p, submit, &p);
}

extern "C" JNIEXPORT jint JNICALL
Java_com_vibeshine_streaming_Endpoint_nextNative(JNIEnv *env, jclass, jobject adapter) {
    for (auto *frame = current; frame; frame = frame->previous) {
        if (env->IsSameObject(adapter, frame->adapter)) return frame->next(frame->token);
    }
    return STREAMING_PRESENT_INVALID;
}
