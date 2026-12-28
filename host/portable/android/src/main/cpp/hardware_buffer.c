#include <android/hardware_buffer_jni.h>
#include <stdint.h>

JNIEXPORT jlong JNICALL
Java_org_streaming_portable_sdk_AndroidMedia_acquire(JNIEnv *env, jclass type, jobject object) {
    (void)type;
    AHardwareBuffer *buffer = AHardwareBuffer_fromHardwareBuffer(env, object);
    if (!buffer || (*env)->ExceptionCheck(env)) return 0;
    AHardwareBuffer_acquire(buffer);
    return (jlong)(uintptr_t)buffer;
}

JNIEXPORT void JNICALL
Java_org_streaming_portable_sdk_AndroidMedia_release(JNIEnv *env, jclass type, jlong handle) {
    (void)env;
    (void)type;
    AHardwareBuffer_release((AHardwareBuffer *)(uintptr_t)handle);
}

JNIEXPORT jobject JNICALL
Java_org_streaming_portable_sdk_AndroidMedia_wrap(JNIEnv *env, jclass type, jlong handle) {
    (void)type;
    // This Java object owns a distinct reference. The wrapper closes it on every exit.
    return AHardwareBuffer_toHardwareBuffer(env, (AHardwareBuffer *)(uintptr_t)handle);
}
