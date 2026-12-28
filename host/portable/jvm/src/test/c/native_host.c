#include <streaming_portable_jni.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <windows.h>
#else
#include <pthread.h>
#endif

#define CHECK(test)                                                                                          \
    do {                                                                                                     \
        if (!(test)) {                                                                                       \
            fprintf(stderr, "Check failed at %d: %s\n", __LINE__, #test);                                    \
            exit(1);                                                                                         \
        }                                                                                                    \
    } while (0)

static vs_status profile(void *context, const vs_request *req, uint8_t *output, size_t capacity,
                         size_t *written, vs_outcome *outcome) {
    (void)context;
    CHECK(strcmp(req->interface_id, "example.controller") == 0 && req->major == 1);
    CHECK(strcmp(req->operation, "profile") == 0 && req->size == 2);
    CHECK(req->data[0] == 3 && req->data[1] == 4 && capacity >= 1);
    output[0] = 37;
    *written = 1;
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

#ifdef _WIN32
static DWORD WINAPI exercise(void *context) {
#else
static void *exercise(void *context) {
#endif
    vs_host *host = context;
    vs_outcome outcome;
    vs_plan plan;
    const vs_services services = {NULL, profile};
    const vs_stream stream = {.session_id = 42,
                              .generation = 1,
                              .width = 1920,
                              .height = 1080,
                              .fps = 120,
                              .codec = VS_HEVC,
                              .bit_depth = 8,
                              .chroma = 420};
    CHECK(vs_prepare(host, &services, &stream, &plan, &outcome) == VS_OK);
    CHECK(plan.fields == VS_STICK_DEADZONE && plan.stick_deadzone == 37);
    CHECK(vs_event(host, NULL, &stream, VS_CONNECTED, &outcome) == VS_OK);
    const uint8_t packet[] = {1, 2, 3};
    const vs_plane plane = {.data = packet, .size = sizeof(packet)};
    const vs_media media = {.kind = VS_OPUS, .storage = VS_CPU, .planes = &plane, .plane_count = 1};
    CHECK(vs_observe(host, &stream, &media, &outcome) == VS_OK);
    vs_request req = {"example.session", "count", 1, NULL, 0};
    size_t written;
    CHECK(vs_invoke(host, &req, NULL, 0, &written, &outcome) == VS_LIMIT && written == 0);
    uint8_t count = 0;
    CHECK(vs_invoke(host, &req, &count, 1, &written, &outcome) == VS_OK);
    CHECK(count == 1 && written == 1);
    CHECK(vs_close(host, &outcome) == VS_OK);
    return 0;
}

int main(int argc, char **argv) {
    CHECK(argc == 3);
    JavaVM *vm;
    JNIEnv *env;
    JavaVMOption options[] = {{argv[1], NULL}, {argv[2], NULL}, {"-Xcheck:jni", NULL}};
    JavaVMInitArgs args = {JNI_VERSION_1_8, 3, options, JNI_FALSE};
    CHECK(JNI_CreateJavaVM(&vm, (void **)&env, &args) == JNI_OK);
    jclass type = (*env)->FindClass(env, "org/streaming/portable/sdk/EmbeddedPlugin");
    CHECK(type);
    jmethodID ctor = (*env)->GetMethodID(env, type, "<init>", "()V");
    CHECK(ctor);
    jobject plugin = (*env)->NewObject(env, type, ctor);
    CHECK(plugin);
    vs_plugin table;
    CHECK(vs_java_plugin(env, type, &table) == VS_INVALID);
    CHECK(vs_java_plugin(env, plugin, &table) == VS_OK);
    (*env)->DeleteLocalRef(env, plugin);
    vs_host *host;
    CHECK(vs_attach(&table, &host) == VS_OK);
    CHECK(vs_capabilities(host) == (VS_CAP_PREPARE | VS_CAP_EVENT | VS_CAP_INVOKE | VS_CAP_OBSERVE));
#ifdef _WIN32
    HANDLE worker = CreateThread(NULL, 0, exercise, host, 0, NULL);
    CHECK(worker && WaitForSingleObject(worker, 30000) == WAIT_OBJECT_0);
    CloseHandle(worker);
#else
    pthread_t worker;
    CHECK(pthread_create(&worker, NULL, exercise, host) == 0);
    CHECK(pthread_join(worker, NULL) == 0);
#endif
    jmethodID releases = (*env)->GetStaticMethodID(env, type, "releases", "()I");
    CHECK(releases);
    jint released = (*env)->CallStaticIntMethod(env, type, releases);
    CHECK(!(*env)->ExceptionCheck(env) && released == 1);
    // A native owner may be unwinding a pending Java exception. Only clear
    // callback failures, and restore the owner's exact pending object.
    plugin = (*env)->NewObject(env, type, ctor);
    CHECK(plugin && vs_java_plugin(env, plugin, &table) == VS_OK);
    CHECK(vs_attach(&table, &host) == VS_OK);
    jclass exception = (*env)->FindClass(env, "java/lang/IllegalStateException");
    CHECK(exception && (*env)->ThrowNew(env, exception, "original") == JNI_OK);
    jthrowable original = (*env)->ExceptionOccurred(env);
    vs_outcome cleanup;
    CHECK(vs_close(host, &cleanup) == VS_OK);
    jthrowable preserved = (*env)->ExceptionOccurred(env);
    (*env)->ExceptionClear(env);
    CHECK(original && preserved && (*env)->IsSameObject(env, original, preserved));
    released = (*env)->CallStaticIntMethod(env, type, releases);
    CHECK(!(*env)->ExceptionCheck(env) && released == 2);
    CHECK((*vm)->DestroyJavaVM(vm) == JNI_OK);
    return 0;
}
