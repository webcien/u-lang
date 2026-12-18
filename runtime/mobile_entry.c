/* mobile_entry.c — U Language mobile runtime glue
 * MIT License — Copyright (c) 2025 Webcien and U contributors
 *
 * Provides platform entry points that invoke the U program's `main()`:
 *   - Android: JNI bridge (Java_dev_ulang_MainActivity_nativeStart)
 *   - iOS:     C entry point (u_ios_start) callable from Swift/Objective-C
 *
 * The generated U translation unit defines `int main(void)`; this file simply
 * declares and calls it from the platform-specific entry point.
 */

#include <stddef.h>
#include <stdint.h>

extern int main(void);

/* ------------------------------------------------------------------ */
/* Android                                                            */
/* ------------------------------------------------------------------ */
#if defined(__ANDROID__)
#include <jni.h>

JNIEXPORT jint JNICALL
Java_dev_ulang_MainActivity_nativeStart(JNIEnv *env, jobject thiz) {
    (void)env;
    (void)thiz;
    return (jint)main();
}

JNIEXPORT jint JNI_OnLoad(JavaVM *vm, void *reserved) {
    (void)vm;
    (void)reserved;
    return JNI_VERSION_1_6;
}
#endif

/* ------------------------------------------------------------------ */
/* iOS                                                                */
/* ------------------------------------------------------------------ */
#if defined(__APPLE__) && (defined(__arm64__) || defined(__aarch64__) || \
                           defined(__x86_64__))
int u_ios_start(void) {
    return main();
}
#endif

/* ------------------------------------------------------------------ */
/* Fallback (desktop / tests)                                         */
/* ------------------------------------------------------------------ */
#if !defined(__ANDROID__) && !defined(__APPLE__)
int u_mobile_start(void) {
    return main();
}
#endif
