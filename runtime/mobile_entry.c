/* mobile_entry.c — U Language mobile runtime glue
 * MIT License — Copyright (c) 2025 Webcien and U contributors
 *
 * Provides platform entry points that invoke the U program's entry function:
 *   - Android: JNI bridge (Java_dev_ulang_MainActivity_nativeStart)
 *   - iOS:     C entry point (u_ios_start) callable from Swift/Objective-C
 *   - Desktop: Fallback entry point (u_mobile_start) for desktop/host builds
 *
 * By default the generated U translation unit defines `int main(void)`.
 * Platforms whose host runtime already provides `main` (e.g. Swift `@main`
 * on iOS) can compile the generated U file with `-Dmain=u_program_main` and
 * this file with `-DU_PROGRAM_MAIN=u_program_main`.
 */

#include <stddef.h>
#include <stdint.h>

#ifdef __APPLE__
#include <TargetConditionals.h>
#endif

#ifndef U_PROGRAM_MAIN
#define U_PROGRAM_MAIN main
#endif

extern int U_PROGRAM_MAIN(void);

/* Idempotency / re-entry guard so Activity recreation or repeated calls
 * do not re-execute the U program's entry point. */
static int u_mobile_started = 0;
static int u_mobile_exit_code = 0;

static int u_mobile_invoke_once(void) {
    if (u_mobile_started) {
        return u_mobile_exit_code;
    }
    u_mobile_started = 1;
    u_mobile_exit_code = U_PROGRAM_MAIN();
    return u_mobile_exit_code;
}

/* ------------------------------------------------------------------ */
/* Android                                                            */
/* ------------------------------------------------------------------ */
#if defined(__ANDROID__)
#include <android/log.h>
#include <jni.h>

#define U_LOG_TAG "ULang"

JNIEXPORT jint JNICALL
Java_dev_ulang_MainActivity_nativeStart(JNIEnv *env, jobject thiz) {
    (void)env;
    (void)thiz;
    if (u_mobile_started) {
        __android_log_print(ANDROID_LOG_INFO, U_LOG_TAG,
                            "U program already started (exit=%d)",
                            u_mobile_exit_code);
        return (jint)u_mobile_exit_code;
    }
    __android_log_print(ANDROID_LOG_INFO, U_LOG_TAG, "Starting U program");
    int rc = u_mobile_invoke_once();
    __android_log_print(ANDROID_LOG_INFO, U_LOG_TAG,
                        "U program finished with exit code %d", rc);
    return (jint)rc;
}

JNIEXPORT jint JNI_OnLoad(JavaVM *vm, void *reserved) {
    (void)vm;
    (void)reserved;
    return JNI_VERSION_1_6;
}

/* ------------------------------------------------------------------ */
/* iOS (device and simulator only — excludes macOS desktop)           */
/* ------------------------------------------------------------------ */
#elif defined(__APPLE__) && defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE

int u_ios_start(void);

int u_ios_start(void) {
    return u_mobile_invoke_once();
}

/* ------------------------------------------------------------------ */
/* Fallback (Linux, Windows, and macOS desktop / tests)               */
/* ------------------------------------------------------------------ */
#else

int u_mobile_start(void);

int u_mobile_start(void) {
    return u_mobile_invoke_once();
}

#endif
