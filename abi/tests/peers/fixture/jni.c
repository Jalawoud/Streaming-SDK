#include "slots.h"
#include <jni.h>
#include <stdint.h>

/* Expose host-owned storage to the JVM tests. */
JNIEXPORT jobject JNICALL Java_Consumer_slot(JNIEnv *env, jclass cls, jint index) {
    const PeerSlot *slot = peer_slot((size_t)index);
    if (!slot) return NULL;
    jmethodID init = (*env)->GetMethodID(env, cls, "<init>", "(Ljava/lang/String;Ljava/lang/String;JJ)V");
    if (!init) return NULL;
    jstring name = (*env)->NewStringUTF(env, slot->name);
    if (!name) return NULL;
    jstring kind = (*env)->NewStringUTF(env, slot->kind);
    if (!kind) return NULL;
    return (*env)->NewObject(env, cls, init, name, kind,
                             (jlong)(uintptr_t)slot->address, (jlong)slot->length);
}
