#define VS_JNI_IMPLEMENTATION
#include <streaming_portable_jni.h>
#ifdef VS_VERIFY_JNI_SIGNATURES
#include "org_streaming_portable_sdk_Bridge.h"
#endif
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

/* Private transfer slots in Bridge.Packet. No Java object stores a C struct.
 * Byte arrays use standard UTF-8, including supplementary characters. */
enum { STATUS, ACTION, HAS_AUDIT, AUDIT, FIELDS, RUMBLE, HAPTICS, DEADZONE, LEFT, RIGHT, META_COUNT };
enum { REASON, EFFECT, CONTENT, BODY_COUNT };
enum { STREAM_COUNT = 12, MEDIA_HEADER = 9, PLANE_FIELDS = 4 };

typedef struct {
    JavaVM *vm;
    jobject object;
    jmethodID session, invoke, observe, close;
    jint capabilities;
} managed;

typedef struct {
    JNIEnv *env;
    bool attached, frame;
    jthrowable pending;
    jlongArray meta;
    jobjectArray body;
} call;

static vs_status failure(vs_outcome *outcome, vs_status status, const char *reason) {
    *outcome = (vs_outcome){.action = VS_FAILURE};
    size_t length = strlen(reason);
    if (length >= sizeof(outcome->reason)) length = sizeof(outcome->reason) - 1;
    memcpy(outcome->reason, reason, length);
    memcpy(outcome->effect, "The host continues without this result",
           sizeof("The host continues without this result"));
    return status;
}

static jbyteArray bytes(JNIEnv *env, const void *data, size_t size) {
    jbyteArray array = (*env)->NewByteArray(env, (jsize)size);
    if (array && size) (*env)->SetByteArrayRegion(env, array, 0, (jsize)size, (const jbyte *)data);
    return (*env)->ExceptionCheck(env) ? NULL : array;
}

static bool read_text(JNIEnv *env, jbyteArray src, char *dest, size_t capacity) {
    if (!src || (*env)->ExceptionCheck(env)) return false;
    jsize length = (*env)->GetArrayLength(env, src);
    if ((size_t)length >= capacity) return false;
    if (length) (*env)->GetByteArrayRegion(env, src, 0, length, (jbyte *)dest);
    dest[length] = 0;
    return !(*env)->ExceptionCheck(env) && !memchr(dest, '\0', (size_t)length);
}

static bool set_bytes(JNIEnv *env, jobjectArray body, int slot, const void *data, size_t size) {
    jbyteArray array = bytes(env, data, size);
    if (!array) return false;
    (*env)->SetObjectArrayElement(env, body, slot, array);
    return !(*env)->ExceptionCheck(env);
}

/* Only validated replies from the C runtime are converted to JVM results. */
static void send_reply(JNIEnv *env, jlongArray meta, jobjectArray body, vs_status status,
                       const vs_outcome *outcome, const vs_plan *plan, const uint8_t *data, size_t size) {
    jlong m[META_COUNT] = {status, outcome->action, outcome->has_audit_id, (jlong)outcome->audit_id};
    if (!set_bytes(env, body, REASON, outcome->reason, strlen(outcome->reason)) ||
        !set_bytes(env, body, EFFECT, outcome->effect, strlen(outcome->effect)))
        return;
    if (status == VS_OK && plan) {
        m[FIELDS] = plan->fields;
        m[RUMBLE] = plan->rumble_percent;
        m[HAPTICS] = plan->haptics_percent;
        m[DEADZONE] = plan->stick_deadzone;
        m[LEFT] = plan->invert_left_y;
        m[RIGHT] = plan->invert_right_y;
        if ((plan->fields & VS_PREFER_ENCODER) &&
            !set_bytes(env, body, CONTENT, plan->prefer_encoder, strlen(plan->prefer_encoder)))
            return;
    } else if (status == VS_OK && data && !set_bytes(env, body, CONTENT, data, size))
        return;
    (*env)->SetLongArrayRegion(env, meta, 0, META_COUNT, m);
}

/* Cache application method IDs while the SDK class loader is in scope.
 * Callbacks may later arrive on a native host's own threads. */
static bool bind_callbacks(JNIEnv *env, managed *context, jobject object) {
    if ((*env)->GetJavaVM(env, &context->vm) != JNI_OK) return false;
    jclass type = (*env)->GetObjectClass(env, object);
    if (!type) return false;
    jfieldID mask = (*env)->GetFieldID(env, type, "capabilityMask", "I");
    if (!mask) return false;
    context->capabilities = (*env)->GetIntField(env, object, mask);
    context->session = (*env)->GetMethodID(env, type, "onSession", "([JIJ[J[[B)V");
    if (!context->session) return false;
    context->invoke = (*env)->GetMethodID(env, type, "onInvoke", "([BJ[B[B[J[[B)V");
    if (!context->invoke) return false;
    context->observe = (*env)->GetMethodID(env, type, "onObserve", "([J[J[Ljava/nio/ByteBuffer;[J[[B)V");
    if (!context->observe) return false;
    context->close = (*env)->GetMethodID(env, type, "onClose", "([J[[B)V");
    if (!context->close) return false;
    context->object = (*env)->NewGlobalRef(env, object);
    return context->object != NULL;
}

static bool begin_call(managed *context, call *c) {
    JavaVM *vm = context->vm;
    jint rc = (*vm)->GetEnv(vm, (void **)&c->env, JNI_VERSION_1_6);
    if (rc == JNI_EDETACHED) {
#ifdef __ANDROID__
        rc = (*vm)->AttachCurrentThread(vm, &c->env, NULL);
#else
        rc = (*vm)->AttachCurrentThread(vm, (void **)&c->env, NULL);
#endif
        c->attached = rc == JNI_OK;
    }
    if (rc != JNI_OK) return false;
    JNIEnv *env = c->env;
    // An embedding host may close its plugin while propagating an earlier
    // exception. Preserve that local reference outside our callback frame.
    if ((*env)->ExceptionCheck(env)) {
        c->pending = (*env)->ExceptionOccurred(env);
        (*env)->ExceptionClear(env);
    }
    if ((*env)->PushLocalFrame(env, 24) != JNI_OK) return false;
    c->frame = true;
    jclass byte_array = (*env)->FindClass(env, "[B");
    if (!byte_array) return false;
    c->meta = (*env)->NewLongArray(env, META_COUNT);
    if (!c->meta) return false;
    c->body = (*env)->NewObjectArray(env, BODY_COUNT, byte_array, NULL);
    return c->body != NULL;
}

static void end_call(managed *context, call *c, bool destroy) {
    JNIEnv *env = c->env;
    if (env) {
        if ((*env)->ExceptionCheck(env)) (*env)->ExceptionClear(env);
        if (c->frame) (*env)->PopLocalFrame(env, NULL);
        if (destroy) (*env)->DeleteGlobalRef(env, context->object);
        if (c->pending) {
            (*env)->Throw(env, c->pending);
            (*env)->DeleteLocalRef(env, c->pending);
        }
        if (c->attached) (*context->vm)->DetachCurrentThread(context->vm);
    }
    if (destroy) free(context);
}

// Preserve the receipt for this exact reply even when its value cannot be
// converted. Never read receipt fields from an unrelated prior outcome.
static vs_status rejected_reply(vs_outcome *outcome, vs_status status, const char *reason,
                                const jlong *meta) {
    failure(outcome, status, reason);
    if (meta[HAS_AUDIT] == 1) {
        outcome->has_audit_id = 1;
        outcome->audit_id = (uint64_t)meta[AUDIT];
    }
    return status;
}

static vs_status read_reply(call *c, vs_outcome *outcome, vs_plan *plan, uint8_t *output, size_t capacity,
                            size_t *written) {
    JNIEnv *env = c->env;
    jlong m[META_COUNT] = {0};
    if ((*env)->ExceptionCheck(env)) goto invalid;
    (*env)->GetLongArrayRegion(env, c->meta, 0, META_COUNT, m);
    if ((*env)->ExceptionCheck(env)) goto invalid;
    *outcome = (vs_outcome){.action = (uint32_t)m[ACTION],
                            .has_audit_id = (uint32_t)m[HAS_AUDIT],
                            .audit_id = (uint64_t)m[AUDIT]};
    if (!read_text(env, (*env)->GetObjectArrayElement(env, c->body, REASON), outcome->reason,
                   sizeof(outcome->reason)) ||
        !read_text(env, (*env)->GetObjectArrayElement(env, c->body, EFFECT), outcome->effect,
                   sizeof(outcome->effect)))
        goto invalid;
    if (m[STATUS] != VS_OK) return (vs_status)m[STATUS];
    if (plan) {
        *plan = (vs_plan){.fields = (uint32_t)m[FIELDS],
                          .rumble_percent = (uint32_t)m[RUMBLE],
                          .haptics_percent = (uint32_t)m[HAPTICS],
                          .stick_deadzone = (uint32_t)m[DEADZONE],
                          .invert_left_y = (uint32_t)m[LEFT],
                          .invert_right_y = (uint32_t)m[RIGHT]};
        if ((plan->fields & VS_PREFER_ENCODER) &&
            !read_text(env, (*env)->GetObjectArrayElement(env, c->body, CONTENT), plan->prefer_encoder,
                       sizeof(plan->prefer_encoder)))
            goto invalid;
    } else if (written) {
        jbyteArray data = (*env)->GetObjectArrayElement(env, c->body, CONTENT);
        if (!data || (*env)->ExceptionCheck(env)) goto invalid;
        jsize size = (*env)->GetArrayLength(env, data);
        if ((size_t)size > capacity || size > VS_MAX_BYTES)
            return rejected_reply(outcome, VS_LIMIT, "The managed reply exceeded the caller's byte limit", m);
        if (size) (*env)->GetByteArrayRegion(env, data, 0, size, (jbyte *)output);
        if ((*env)->ExceptionCheck(env)) goto invalid;
        *written = (size_t)size;
    }
    return VS_OK;
invalid:
    return rejected_reply(outcome, VS_CONTRACT, "The managed callback returned no valid reply", m);
}

static jlongArray stream_array(JNIEnv *env, const vs_stream *s) {
    jlong stream_values[STREAM_COUNT] = {(jlong)s->session_id,
                                         (jlong)s->generation,
                                         (jlong)s->bitrate_bps,
                                         s->app_id,
                                         s->width,
                                         s->height,
                                         s->fps,
                                         s->codec,
                                         s->bit_depth,
                                         s->chroma,
                                         s->audio_duration_ms,
                                         s->flags};
    jlongArray stream = (*env)->NewLongArray(env, STREAM_COUNT);
    if (stream) (*env)->SetLongArrayRegion(env, stream, 0, STREAM_COUNT, stream_values);
    return (*env)->ExceptionCheck(env) ? NULL : stream;
}

static bool read_stream(JNIEnv *env, jlongArray stream, vs_stream *s) {
    jlong a[STREAM_COUNT];
    (*env)->GetLongArrayRegion(env, stream, 0, STREAM_COUNT, a);
    if ((*env)->ExceptionCheck(env)) return false;
    *s = (vs_stream){(uint64_t)a[0], (uint64_t)a[1], (uint64_t)a[2],  (uint32_t)a[3],
                     (uint32_t)a[4], (uint32_t)a[5], (uint32_t)a[6],  (uint32_t)a[7],
                     (uint32_t)a[8], (uint32_t)a[9], (uint32_t)a[10], (uint32_t)a[11]};
    return true;
}

static vs_status observe(void *opaque, const vs_stream *stream, const vs_media *media, vs_outcome *outcome) {
    managed *context = opaque;
    call c = {0};
    vs_status status = failure(outcome, VS_FAILED, "The managed observer was unavailable");
    if (!begin_call(context, &c)) goto done;
    JNIEnv *env = c.env;
    jlongArray info = stream_array(env, stream);
    if (!info) goto done;
    jclass type = (*env)->FindClass(env, "java/nio/ByteBuffer");
    if (!type) goto done;
    jobjectArray buffers = (*env)->NewObjectArray(env, (jsize)media->plane_count, type, NULL);
    if (!buffers) goto done;
    jlong fields[MEDIA_HEADER + PLANE_FIELDS * VS_MAX_PLANES] = {
        media->kind,   media->storage, (jlong)media->sequence, (jlong)media->timestamp_ns, media->width,
        media->height, media->format,  media->flags,           (jlong)media->modifier};
    for (size_t i = 0; i < media->plane_count; i++) {
        const vs_plane *plane = &media->planes[i];
        jlong *p = &fields[MEDIA_HEADER + PLANE_FIELDS * i];
        p[0] = (jlong)plane->handle;
        p[1] = (jlong)plane->offset;
        p[2] = plane->stride;
        p[3] = plane->acquire_fence;
        if (plane->data) {
            if (plane->size > INT32_MAX) {
                status = failure(outcome, VS_LIMIT, "A plane cannot fit in a JVM direct buffer");
                goto done;
            }
            // onObserve exposes only scoped reads and expires all views in a finally block.
            jobject buffer = (*env)->NewDirectByteBuffer(env, (void *)plane->data, (jlong)plane->size);
            if (!buffer) goto done;
            (*env)->SetObjectArrayElement(env, buffers, (jsize)i, buffer);
            if ((*env)->ExceptionCheck(env)) goto done;
        }
    }
    jsize length = (jsize)(MEDIA_HEADER + PLANE_FIELDS * media->plane_count);
    jlongArray descriptor = (*env)->NewLongArray(env, length);
    if (!descriptor) goto done;
    (*env)->SetLongArrayRegion(env, descriptor, 0, length, fields);
    if ((*env)->ExceptionCheck(env)) goto done;
    (*env)->CallVoidMethod(env, context->object, context->observe, info, descriptor, buffers, c.meta, c.body);
    status = read_reply(&c, outcome, NULL, NULL, 0, NULL);
done:
    end_call(context, &c, false);
    return status;
}

static vs_status session(managed *context, const vs_services *services, const vs_stream *s, uint32_t phase,
                         vs_plan *plan, vs_outcome *outcome) {
    call c = {0};
    vs_status status = failure(outcome, VS_FAILED, "The managed session callback was unavailable");
    if (begin_call(context, &c)) {
        JNIEnv *env = c.env;
        jlongArray stream = stream_array(env, s);
        if (stream) {
            (*env)->CallVoidMethod(env, context->object, context->session, stream, (jint)phase,
                                   (jlong)(intptr_t)services, c.meta, c.body);
            status = read_reply(&c, outcome, plan, NULL, 0, NULL);
        }
    }
    end_call(context, &c, false);
    return status;
}

static vs_status prepare(void *context, const vs_services *services, const vs_stream *stream, vs_plan *plan,
                         vs_outcome *outcome) {
    return session(context, services, stream, 0, plan, outcome);
}

static vs_status event(void *context, const vs_services *services, const vs_stream *stream, uint32_t phase,
                       vs_outcome *outcome) {
    return session(context, services, stream, phase, NULL, outcome);
}

static vs_status invoke(void *opaque, const vs_request *req, uint8_t *output, size_t capacity,
                        size_t *written, vs_outcome *outcome) {
    managed *context = opaque;
    call c = {0};
    *written = 0;
    vs_status status = failure(outcome, VS_FAILED, "The managed service was unavailable");
    if (begin_call(context, &c)) {
        JNIEnv *env = c.env;
        jbyteArray id = bytes(env, req->interface_id, strlen(req->interface_id));
        jbyteArray op = id ? bytes(env, req->operation, strlen(req->operation)) : NULL;
        jbyteArray data = op ? bytes(env, req->data, req->size) : NULL;
        if (data) {
            (*env)->CallVoidMethod(env, context->object, context->invoke, id, (jlong)req->major, op, data,
                                   c.meta, c.body);
            status = read_reply(&c, outcome, NULL, output, capacity, written);
        }
    }
    end_call(context, &c, false);
    return status;
}

static vs_status destroy(void *opaque, vs_outcome *outcome) {
    managed *context = opaque;
    call c = {0};
    vs_status status = failure(outcome, VS_FAILED, "The managed cleanup callback was unavailable");
    if (begin_call(context, &c)) {
        (*c.env)->CallVoidMethod(c.env, context->object, context->close, c.meta, c.body);
        status = read_reply(&c, outcome, NULL, NULL, 0, NULL);
    }
    end_call(context, &c, true);
    return status;
}

static vs_status plugin_table(JNIEnv *env, jobject bridge, vs_plugin *out) {
    managed *context = calloc(1, sizeof(*context));
    if (!context || !bind_callbacks(env, context, bridge)) {
        free(context);
        return VS_UNAVAILABLE;
    }
    jint caps = context->capabilities;
    *out = (vs_plugin){VS_ABI_VERSION,
                       sizeof(vs_plugin),
                       context,
                       (caps & VS_CAP_PREPARE) ? prepare : NULL,
                       (caps & VS_CAP_EVENT) ? event : NULL,
                       (caps & VS_CAP_INVOKE) ? invoke : NULL,
                       destroy,
                       (caps & VS_CAP_OBSERVE) ? observe : NULL};
    return VS_OK;
}

JNIEXPORT vs_status vs_java_plugin(JNIEnv *env, jobject plugin, vs_plugin *out) {
    if (!env || !plugin || !out || (*env)->ExceptionCheck(env)) return VS_INVALID;
    vs_status status = VS_UNAVAILABLE;
    if ((*env)->PushLocalFrame(env, 12) == JNI_OK) {
        jclass api = (*env)->FindClass(env, "org/streaming/portable/sdk/Plugin");
        if (api && !(*env)->IsInstanceOf(env, plugin, api))
            status = VS_INVALID;
        else if (api) {
            jclass type = (*env)->FindClass(env, "org/streaming/portable/sdk/Bridge");
            jmethodID ctor =
                type ? (*env)->GetMethodID(env, type, "<init>",
                                           "(Lorg/streaming/portable/sdk/Plugin;Lorg/streaming/portable/sdk/Services;)V")
                     : NULL;
            jobject bridge = ctor ? (*env)->NewObject(env, type, ctor, plugin, NULL) : NULL;
            if (bridge) status = plugin_table(env, bridge, out);
        }
        (*env)->PopLocalFrame(env, NULL);
    }
    if ((*env)->ExceptionCheck(env)) (*env)->ExceptionClear(env);
    return status;
}

JNIEXPORT jint JNICALL Java_org_streaming_portable_sdk_Bridge_version(JNIEnv *env, jclass type) {
    (void)env;
    (void)type;
    return (jint)vs_abi_version();
}

static void publish_handle(JNIEnv *env, jlongArray handle, vs_host *host) {
    jlong value[2] = {(jlong)(intptr_t)host, vs_capabilities(host)};
    (*env)->SetLongArrayRegion(env, handle, 0, 2, value);
}

JNIEXPORT jint JNICALL Java_org_streaming_portable_sdk_Bridge_attach(JNIEnv *env, jclass type, jobject bridge,
                                                            jlongArray handle) {
    (void)type;
    vs_host *host = NULL;
    vs_plugin plugin;
    vs_status status = plugin_table(env, bridge, &plugin);
    if (status != VS_OK) return status;
    status = vs_attach(&plugin, &host);
    if (status == VS_OK) {
        publish_handle(env, handle, host);
    } else {
        managed *context = plugin.context;
        (*env)->DeleteGlobalRef(env, context->object);
        free(context);
    }
    return status;
}

JNIEXPORT jint JNICALL Java_org_streaming_portable_sdk_Bridge_open(JNIEnv *env, jclass type, jbyteArray path,
                                                          jlongArray handle, jlongArray meta,
                                                          jobjectArray body) {
    (void)type;
    size_t capacity = (size_t)(*env)->GetArrayLength(env, path) + 1;
    char *name = malloc(capacity);
    if (!name) return VS_UNAVAILABLE;
    vs_host *host = NULL;
    vs_outcome cleanup = {0};
    vs_status status =
        read_text(env, path, name, capacity) ? vs_open_with_rollback(name, &host, &cleanup) : VS_INVALID;
    free(name);
    if (status == VS_OK) {
        publish_handle(env, handle, host);
    } else if (cleanup.action != VS_PENDING && cleanup.action != VS_FULFILLED) {
        // The warning travels independently from the startup error.
        send_reply(env, meta, body, cleanup.action == VS_FAILURE ? VS_FAILED : VS_OK, &cleanup, NULL, NULL,
                   0);
        if ((*env)->ExceptionCheck(env)) (*env)->ExceptionClear(env);
    }
    return status;
}

JNIEXPORT void JNICALL Java_org_streaming_portable_sdk_Bridge_dispatch(JNIEnv *env, jclass type, jlong handle,
                                                              jlongArray stream, jint phase, jobject bridge,
                                                              jlongArray meta, jobjectArray body) {
    (void)type;
    vs_stream s;
    if (!read_stream(env, stream, &s)) return;
    managed context = {0};
    vs_services services = {&context, invoke};
    vs_host *host = (vs_host *)(intptr_t)handle;
    vs_outcome outcome = {0};
    vs_plan plan = {0};
    vs_status status;
    if (bridge && !bind_callbacks(env, &context, bridge)) {
        if ((*env)->ExceptionCheck(env)) return;
        status = failure(&outcome, VS_UNAVAILABLE, "Host services could not be attached");
    } else {
        const vs_services *grants = bridge ? &services : NULL;
        status = phase ? vs_event(host, grants, &s, (uint32_t)phase, &outcome)
                       : vs_prepare(host, grants, &s, &plan, &outcome);
        if (bridge) (*env)->DeleteGlobalRef(env, context.object);
    }
    send_reply(env, meta, body, status, &outcome, phase ? NULL : &plan, NULL, 0);
}

JNIEXPORT void JNICALL Java_org_streaming_portable_sdk_Bridge_invoke(JNIEnv *env, jclass type, jlong target,
                                                            jboolean service, jbyteArray id, jlong major,
                                                            jbyteArray operation, jbyteArray data,
                                                            jlongArray meta, jobjectArray body) {
    (void)type;
    char name[129], op[129];
    vs_outcome outcome = {0};
    size_t size = (size_t)(*env)->GetArrayLength(env, data);
    size_t written = 0;
    vs_status status;
    uint8_t *buffer = NULL;
    if (size > VS_MAX_BYTES || !read_text(env, id, name, sizeof(name)) ||
        !read_text(env, operation, op, sizeof(op))) {
        status = failure(&outcome, VS_INVALID, "The service request exceeds an ABI limit");
    } else if (!(buffer = malloc(size + VS_MAX_BYTES))) {
        status = failure(&outcome, VS_UNAVAILABLE, "A service buffer could not be allocated");
    } else {
        uint8_t *input = buffer + VS_MAX_BYTES;
        if (size) (*env)->GetByteArrayRegion(env, data, 0, (jsize)size, (jbyte *)input);
        if ((*env)->ExceptionCheck(env)) {
            free(buffer);
            return;
        }
        vs_request request = {name, op, (uint32_t)major, size ? input : NULL, size};
        if (service) {
            const vs_services *grants = (const vs_services *)(intptr_t)target;
            status = grants->invoke(grants->context, &request, buffer, VS_MAX_BYTES, &written, &outcome);
        } else {
            status =
                vs_invoke((vs_host *)(intptr_t)target, &request, buffer, VS_MAX_BYTES, &written, &outcome);
        }
    }
    if (!(*env)->ExceptionCheck(env)) send_reply(env, meta, body, status, &outcome, NULL, buffer, written);
    free(buffer);
}

JNIEXPORT void JNICALL Java_org_streaming_portable_sdk_Bridge_observe(JNIEnv *env, jclass type, jlong handle,
                                                             jlongArray stream, jlongArray descriptor,
                                                             jobjectArray buffers, jlongArray meta,
                                                             jobjectArray body) {
    (void)type;
    vs_stream s;
    if (!read_stream(env, stream, &s)) return;
    size_t count = (size_t)(*env)->GetArrayLength(env, buffers);
    vs_outcome outcome = {0};
    vs_status status = failure(&outcome, VS_INVALID, "The media descriptor was invalid");
    if (count == 0 || count > VS_MAX_PLANES) goto done;
    jlong fields[MEDIA_HEADER + PLANE_FIELDS * VS_MAX_PLANES];
    (*env)->GetLongArrayRegion(env, descriptor, 0, (jsize)(MEDIA_HEADER + count * PLANE_FIELDS), fields);
    if ((*env)->ExceptionCheck(env)) return;
    vs_plane planes[VS_MAX_PLANES] = {0};
    for (size_t i = 0; i < count; i++) {
        jlong *p = &fields[MEDIA_HEADER + PLANE_FIELDS * i];
        planes[i] = (vs_plane){NULL, 0, (uint64_t)p[0], (uint64_t)p[1], (uint32_t)p[2], (int32_t)p[3]};
        jobject buffer = (*env)->GetObjectArrayElement(env, buffers, (jsize)i);
        if ((*env)->ExceptionCheck(env)) return;
        if (buffer) {
            jlong size = (*env)->GetDirectBufferCapacity(env, buffer);
            if (size < 0 || size > INT32_MAX) goto done;
            planes[i].size = (size_t)size;
            planes[i].data = (*env)->GetDirectBufferAddress(env, buffer);
            if (!planes[i].data) goto done;
        }
    }
    vs_media media = {(uint32_t)fields[0],
                      (uint32_t)fields[1],
                      (uint64_t)fields[2],
                      (uint64_t)fields[3],
                      (uint32_t)fields[4],
                      (uint32_t)fields[5],
                      (uint32_t)fields[6],
                      (uint32_t)fields[7],
                      (uint64_t)fields[8],
                      planes,
                      count};
    status = vs_observe((vs_host *)(intptr_t)handle, &s, &media, &outcome);
done:
    send_reply(env, meta, body, status, &outcome, NULL, NULL, 0);
}

JNIEXPORT void JNICALL Java_org_streaming_portable_sdk_Bridge_release(JNIEnv *env, jclass type, jlong handle,
                                                             jlongArray meta, jobjectArray body) {
    (void)type;
    vs_outcome outcome = {0};
    vs_status status = vs_close((vs_host *)(intptr_t)handle, &outcome);
    send_reply(env, meta, body, status, &outcome, NULL, NULL, 0);
}
