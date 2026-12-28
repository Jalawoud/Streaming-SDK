/* Shared by both example libraries. One JVM per process, one fresh managed
 * controller per successful call to the portable plugin factory. */
#include <streaming_portable_jni.h>
#include <pthread.h>
#include <stdlib.h>

static pthread_once_t once = PTHREAD_ONCE_INIT;
static JavaVM *vm;

static void start_vm(void) {
    /* A process already hosting Java should register its own plugin with
     * vs_java_plugin. Never take ownership of a foreign JVM or class path. */
    jsize count;
    JavaVM *existing;
    if (JNI_GetCreatedJavaVMs(&existing, 1, &count) != JNI_OK || count != 0) return;
    if (getenv("JAVA_TOOL_OPTIONS") || getenv("_JAVA_OPTIONS") || getenv("JDK_JAVA_OPTIONS")) return;

    JavaVMOption options[] = {
        {"-Djava.class.path=" CONTROLLER_CLASSPATH, NULL},
        {"-Djava.library.path=" CONTROLLER_JNI, NULL},
        {"-Xrs", NULL},
        {"-XX:+UseSerialGC", NULL},
        {"-Xmx128m", NULL},
        {"-XX:TieredStopAtLevel=1", NULL},
#ifdef CHECK_JNI
        {"-Xcheck:jni", NULL},
#endif
    };
    JavaVMInitArgs args = {JNI_VERSION_1_8, sizeof(options) / sizeof(options[0]), options, JNI_FALSE};
    JavaVM *started;
    JNIEnv *env;
    if (JNI_CreateJavaVM(&started, (void **)&env, &args) != JNI_OK) return;
    (*started)->DetachCurrentThread(started);
    vm = started;
}

VS_EXPORT vs_status create_controller(const char *name, vs_plugin *out) {
    if (pthread_once(&once, start_vm) || !vm) return VS_UNAVAILABLE;

    JNIEnv *env;
    jint rc = (*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_8);
    int attach = rc == JNI_EDETACHED;
    if (attach) rc = (*vm)->AttachCurrentThread(vm, (void **)&env, NULL);
    if (rc != JNI_OK) return VS_UNAVAILABLE;

    vs_status result = VS_UNAVAILABLE;
    if ((*env)->PushLocalFrame(env, 8) == JNI_OK) {
        jclass type = (*env)->FindClass(env, name);
        jmethodID factory = type ? (*env)->GetStaticMethodID(env, type, "create",
            "()Lorg/streaming/portable/sdk/Plugin;") : NULL;
        jobject controller = factory ? (*env)->CallStaticObjectMethod(env, type, factory) : NULL;
        if (!(*env)->ExceptionCheck(env) && controller)
            result = vs_java_plugin(env, controller, out);
        (*env)->PopLocalFrame(env, NULL);
    }
    if ((*env)->ExceptionCheck(env)) (*env)->ExceptionClear(env);
    if (attach) (*vm)->DetachCurrentThread(vm);
    return result;
}
