#ifndef STREAMING_JNI_H
#define STREAMING_JNI_H

#include <jni.h>
#include <streaming_portable.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Convert a org.streaming.portable.sdk.Plugin to an owned ABI table. Call on a thread
 * with access to the SDK classes and no pending exception. On success pass
 * the table to vs_attach. If attachment fails call its destroy callback once.
 * Close all hosts before shutting down the VM or unloading this library. */
#if defined(_WIN32) && !defined(VS_JNI_IMPLEMENTATION)
__declspec(dllimport)
#else
JNIEXPORT
#endif
vs_status vs_java_plugin(JNIEnv *env, jobject plugin, vs_plugin *out);

#ifdef __cplusplus
}
#endif
#endif
