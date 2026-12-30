/* mobile_entry.c — U Language mobile runtime glue & bidirectional ABI bridge
 * MIT License — Copyright (c) 2025 Webcien and U contributors
 *
 * Provides platform entry points that invoke the U program's entry function:
 *   - Android: JNI bridge (Java_dev_ulang_MainActivity_nativeStart +
 *              bidirectional nativeCall / nativeOnEvent / nativeOnLifecycle /
 *              nativeOnPermissionResult / nativeRegisterHostBridge)
 *   - iOS:     C entry point (u_ios_start) callable from Swift/Objective-C
 *   - Desktop: Fallback entry point (u_mobile_start) for desktop/host builds
 *
 * By default the generated U translation unit defines `int main(void)`.
 * Platforms whose host runtime already provides `main` (e.g. Swift `@main`
 * on iOS) can compile the generated U file with `-Dmain=u_program_main` and
 * this file with `-DU_PROGRAM_MAIN=u_program_main`.
 */

#include "mobile_bridge.h"

#include <limits.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#ifdef __APPLE__
#include <TargetConditionals.h>
#endif

#ifndef U_PROGRAM_MAIN
#define U_PROGRAM_MAIN main
#endif

extern int U_PROGRAM_MAIN(void);

/* ------------------------------------------------------------------ */
/* Lightweight portable mutex (zero external dependencies)            */
/* ------------------------------------------------------------------ */
#if defined(U_MOBILE_NO_THREADS)

typedef int u_mobile_mutex_t;
#define U_MOBILE_MUTEX_INIT 0
static void u_mobile_lock(u_mobile_mutex_t *m) { (void)m; }
static void u_mobile_unlock(u_mobile_mutex_t *m) { (void)m; }

#elif defined(_WIN32)

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>

typedef struct {
    INIT_ONCE once;
    CRITICAL_SECTION cs;
} u_mobile_mutex_t;

#define U_MOBILE_MUTEX_INIT { INIT_ONCE_STATIC_INIT, { 0 } }

static BOOL CALLBACK u_mobile_mutex_init_cb(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    CRITICAL_SECTION *cs = (CRITICAL_SECTION *)param;
    (void)once;
    (void)ctx;
    InitializeCriticalSection(cs);
    return TRUE;
}

static void u_mobile_lock(u_mobile_mutex_t *m) {
    InitOnceExecuteOnce(&m->once, u_mobile_mutex_init_cb, &m->cs, NULL);
    EnterCriticalSection(&m->cs);
}

static void u_mobile_unlock(u_mobile_mutex_t *m) {
    LeaveCriticalSection(&m->cs);
}

#elif defined(__unix__) || defined(__APPLE__) || defined(__ANDROID__)

#include <pthread.h>

typedef pthread_mutex_t u_mobile_mutex_t;
#define U_MOBILE_MUTEX_INIT PTHREAD_MUTEX_INITIALIZER
static void u_mobile_lock(u_mobile_mutex_t *m) { (void)pthread_mutex_lock(m); }
static void u_mobile_unlock(u_mobile_mutex_t *m) { (void)pthread_mutex_unlock(m); }

#else

typedef int u_mobile_mutex_t;
#define U_MOBILE_MUTEX_INIT 0
static void u_mobile_lock(u_mobile_mutex_t *m) { (void)m; }
static void u_mobile_unlock(u_mobile_mutex_t *m) { (void)m; }

#endif

/* ------------------------------------------------------------------ */
/* Idempotent entry point guard                                       */
/* ------------------------------------------------------------------ */
static u_mobile_mutex_t u_mobile_start_lock = U_MOBILE_MUTEX_INIT;
static int u_mobile_started = 0;
static int u_mobile_exit_code = 0;

static int u_mobile_invoke_once(void) {
    int rc;
    u_mobile_lock(&u_mobile_start_lock);
    if (u_mobile_started) {
        rc = u_mobile_exit_code;
        u_mobile_unlock(&u_mobile_start_lock);
        return rc;
    }
    rc = U_PROGRAM_MAIN();
    u_mobile_exit_code = rc;
    u_mobile_started = 1;
    u_mobile_unlock(&u_mobile_start_lock);
    return rc;
}

#if defined(__ANDROID__)
static int u_mobile_get_started_state(int *out_exit_code) {
    int started;
    u_mobile_lock(&u_mobile_start_lock);
    started = u_mobile_started;
    if (out_exit_code != NULL) {
        *out_exit_code = u_mobile_exit_code;
    }
    u_mobile_unlock(&u_mobile_start_lock);
    return started;
}
#endif

/* ------------------------------------------------------------------ */
/* Bidirectional bridge state                                         */
/* ------------------------------------------------------------------ */
static u_mobile_mutex_t u_mobile_bridge_lock = U_MOBILE_MUTEX_INIT;

static u_mobile_call_handler_t u_mobile_guest_handler = NULL;
static void *u_mobile_guest_user_data = NULL;
static u_mobile_free_fn_t u_mobile_guest_free_fn = NULL;

static u_mobile_call_handler_t u_mobile_host_handler = NULL;
static void *u_mobile_host_user_data = NULL;
static u_mobile_free_fn_t u_mobile_host_free_fn = NULL;

static u_mobile_event_handler_t u_mobile_event_handler = NULL;
static void *u_mobile_event_user_data = NULL;

static u_mobile_lifecycle_handler_t u_mobile_lifecycle_handler = NULL;
static void *u_mobile_lifecycle_user_data = NULL;

static u_mobile_permission_handler_t u_mobile_permission_handler = NULL;
static void *u_mobile_permission_user_data = NULL;

#if defined(__ANDROID__)
#include <android/log.h>
#include <jni.h>

#define U_LOG_TAG "ULang"

static JavaVM *u_mobile_jvm = NULL;
static jobject u_mobile_host_bridge_ref = NULL;
static jmethodID u_mobile_host_call_mid = NULL;

static int32_t u_mobile_android_host_call(
    const char *op,
    const uint8_t *in_data,
    size_t in_len,
    uint8_t **out_data,
    size_t *out_len);
#endif

static void u_mobile_default_free(uint8_t *ptr) {
    free(ptr);
}

/* Normalizes a handler's output buffer so the caller can always safely free
 * it with u_mobile_free_buffer() (standard free()). */
static int32_t u_mobile_finalize_output(
    uint8_t *raw_out,
    size_t raw_len,
    u_mobile_free_fn_t free_fn,
    uint8_t **out_data,
    size_t *out_len) {
    if (raw_out == NULL || raw_len == 0) {
        if (raw_out != NULL) {
            if (free_fn != NULL) {
                free_fn(raw_out);
            } else {
                u_mobile_default_free(raw_out);
            }
        }
        *out_data = NULL;
        *out_len = 0;
        return U_MOBILE_OK;
    }

    if (free_fn != NULL && free_fn != u_mobile_default_free) {
        uint8_t *copy = (uint8_t *)malloc(raw_len);
        if (copy == NULL) {
            free_fn(raw_out);
            *out_data = NULL;
            *out_len = 0;
            return U_MOBILE_ERR_BUFFER;
        }
        memcpy(copy, raw_out, raw_len);
        free_fn(raw_out);
        *out_data = copy;
        *out_len = raw_len;
        return U_MOBILE_OK;
    }

    *out_data = raw_out;
    *out_len = raw_len;
    return U_MOBILE_OK;
}

static int32_t u_mobile_invoke_call_handler(
    u_mobile_call_handler_t handler,
    void *user_data,
    u_mobile_free_fn_t free_fn,
    const char *op,
    const uint8_t *in_data,
    size_t in_len,
    uint8_t **out_data,
    size_t *out_len) {
    uint8_t *raw_out = NULL;
    size_t raw_len = 0;
    int32_t rc = handler(op, in_data, in_len, &raw_out, &raw_len, user_data);
    int32_t fin_rc = u_mobile_finalize_output(raw_out, raw_len, free_fn, out_data, out_len);
    if (fin_rc != U_MOBILE_OK) {
        return fin_rc;
    }
    return rc;
}

/* ------------------------------------------------------------------ */
/* Public bidirectional ABI implementation                            */
/* ------------------------------------------------------------------ */
void u_mobile_register_handler(
    u_mobile_call_handler_t handler,
    void *user_data,
    u_mobile_free_fn_t free_fn) {
    u_mobile_lock(&u_mobile_bridge_lock);
    u_mobile_guest_handler = handler;
    u_mobile_guest_user_data = (handler != NULL) ? user_data : NULL;
    u_mobile_guest_free_fn = (handler != NULL) ? free_fn : NULL;
    u_mobile_unlock(&u_mobile_bridge_lock);
}

void u_mobile_register_host_call(
    u_mobile_call_handler_t handler,
    void *user_data,
    u_mobile_free_fn_t free_fn) {
    u_mobile_lock(&u_mobile_bridge_lock);
    u_mobile_host_handler = handler;
    u_mobile_host_user_data = (handler != NULL) ? user_data : NULL;
    u_mobile_host_free_fn = (handler != NULL) ? free_fn : NULL;
    u_mobile_unlock(&u_mobile_bridge_lock);
}

void u_mobile_register_event_handler(
    u_mobile_event_handler_t handler,
    void *user_data) {
    u_mobile_lock(&u_mobile_bridge_lock);
    u_mobile_event_handler = handler;
    u_mobile_event_user_data = (handler != NULL) ? user_data : NULL;
    u_mobile_unlock(&u_mobile_bridge_lock);
}

void u_mobile_register_lifecycle_handler(
    u_mobile_lifecycle_handler_t handler,
    void *user_data) {
    u_mobile_lock(&u_mobile_bridge_lock);
    u_mobile_lifecycle_handler = handler;
    u_mobile_lifecycle_user_data = (handler != NULL) ? user_data : NULL;
    u_mobile_unlock(&u_mobile_bridge_lock);
}

void u_mobile_register_permission_handler(
    u_mobile_permission_handler_t handler,
    void *user_data) {
    u_mobile_lock(&u_mobile_bridge_lock);
    u_mobile_permission_handler = handler;
    u_mobile_permission_user_data = (handler != NULL) ? user_data : NULL;
    u_mobile_unlock(&u_mobile_bridge_lock);
}

int32_t u_mobile_dispatch_call(
    const char *op,
    const uint8_t *in_data,
    size_t in_len,
    uint8_t **out_data,
    size_t *out_len) {
    u_mobile_call_handler_t handler;
    void *user_data;
    u_mobile_free_fn_t free_fn;

    if (out_data != NULL) {
        *out_data = NULL;
    }
    if (out_len != NULL) {
        *out_len = 0;
    }
    if (op == NULL || out_data == NULL || out_len == NULL) {
        return U_MOBILE_ERR_INVALID_ARG;
    }
    if (in_len > 0 && in_data == NULL) {
        return U_MOBILE_ERR_INVALID_ARG;
    }

    u_mobile_lock(&u_mobile_bridge_lock);
    handler = u_mobile_guest_handler;
    user_data = u_mobile_guest_user_data;
    free_fn = u_mobile_guest_free_fn;
    u_mobile_unlock(&u_mobile_bridge_lock);

    if (handler == NULL) {
        return U_MOBILE_ERR_UNHANDLED;
    }

    return u_mobile_invoke_call_handler(
        handler, user_data, free_fn, op, in_data, in_len, out_data, out_len);
}

int32_t u_mobile_host_call(
    const char *op,
    const uint8_t *in_data,
    size_t in_len,
    uint8_t **out_data,
    size_t *out_len) {
    u_mobile_call_handler_t handler;
    void *user_data;
    u_mobile_free_fn_t free_fn;

    if (out_data != NULL) {
        *out_data = NULL;
    }
    if (out_len != NULL) {
        *out_len = 0;
    }
    if (op == NULL || out_data == NULL || out_len == NULL) {
        return U_MOBILE_ERR_INVALID_ARG;
    }
    if (in_len > 0 && in_data == NULL) {
        return U_MOBILE_ERR_INVALID_ARG;
    }

    u_mobile_lock(&u_mobile_bridge_lock);
    handler = u_mobile_host_handler;
    user_data = u_mobile_host_user_data;
    free_fn = u_mobile_host_free_fn;
    u_mobile_unlock(&u_mobile_bridge_lock);

    if (handler != NULL) {
        return u_mobile_invoke_call_handler(
            handler, user_data, free_fn, op, in_data, in_len, out_data, out_len);
    }

#if defined(__ANDROID__)
    return u_mobile_android_host_call(op, in_data, in_len, out_data, out_len);
#else
    return U_MOBILE_ERR_NO_HOST;
#endif
}

void u_mobile_dispatch_event(
    const char *event_name,
    const uint8_t *data,
    size_t len) {
    u_mobile_event_handler_t handler;
    void *user_data;

    if (event_name == NULL || (len > 0 && data == NULL)) {
        return;
    }

    u_mobile_lock(&u_mobile_bridge_lock);
    handler = u_mobile_event_handler;
    user_data = u_mobile_event_user_data;
    u_mobile_unlock(&u_mobile_bridge_lock);

    if (handler != NULL) {
        handler(event_name, data, len, user_data);
    }
}

void u_mobile_notify_lifecycle(int32_t state) {
    u_mobile_lifecycle_handler_t handler;
    void *user_data;

    u_mobile_lock(&u_mobile_bridge_lock);
    handler = u_mobile_lifecycle_handler;
    user_data = u_mobile_lifecycle_user_data;
    u_mobile_unlock(&u_mobile_bridge_lock);

    if (handler != NULL) {
        handler(state, user_data);
    }
}

void u_mobile_notify_permission_result(
    int32_t request_code,
    const char *permission,
    int32_t granted) {
    u_mobile_permission_handler_t handler;
    void *user_data;

    if (permission == NULL) {
        return;
    }

    u_mobile_lock(&u_mobile_bridge_lock);
    handler = u_mobile_permission_handler;
    user_data = u_mobile_permission_user_data;
    u_mobile_unlock(&u_mobile_bridge_lock);

    if (handler != NULL) {
        handler(request_code, permission, granted ? 1 : 0, user_data);
    }
}

void u_mobile_free_buffer(uint8_t *ptr) {
    u_mobile_default_free(ptr);
}

/* ------------------------------------------------------------------ */
/* Android JNI                                                        */
/* ------------------------------------------------------------------ */
#if defined(__ANDROID__)

JNIEXPORT jint JNI_OnLoad(JavaVM *vm, void *reserved) {
    (void)reserved;
    u_mobile_lock(&u_mobile_bridge_lock);
    u_mobile_jvm = vm;
    u_mobile_unlock(&u_mobile_bridge_lock);
    return JNI_VERSION_1_6;
}

JNIEXPORT jint JNICALL
Java_dev_ulang_MainActivity_nativeStart(JNIEnv *env, jobject thiz) {
    int prev_exit = 0;
    int rc;
    (void)env;
    (void)thiz;
    if (u_mobile_get_started_state(&prev_exit)) {
        __android_log_print(ANDROID_LOG_INFO, U_LOG_TAG,
                            "U program already started (exit=%d)",
                            prev_exit);
        return (jint)prev_exit;
    }
    __android_log_print(ANDROID_LOG_INFO, U_LOG_TAG, "Starting U program");
    rc = u_mobile_invoke_once();
    __android_log_print(ANDROID_LOG_INFO, U_LOG_TAG,
                        "U program finished with exit code %d", rc);
    return (jint)rc;
}

JNIEXPORT void JNICALL
Java_dev_ulang_MainActivity_nativeRegisterHostBridge(
    JNIEnv *env,
    jobject thiz,
    jobject bridge) {
    JavaVM *vm = NULL;
    jobject new_global = NULL;
    jmethodID new_mid = NULL;
    jobject old_global = NULL;
    (void)thiz;

    if (env == NULL) {
        return;
    }

    if ((*env)->GetJavaVM(env, &vm) == JNI_OK && vm != NULL) {
        u_mobile_lock(&u_mobile_bridge_lock);
        if (u_mobile_jvm == NULL) {
            u_mobile_jvm = vm;
        }
        u_mobile_unlock(&u_mobile_bridge_lock);
    }

    if (bridge != NULL) {
        jclass cls = (*env)->GetObjectClass(env, bridge);
        if (cls == NULL) {
            if ((*env)->ExceptionCheck(env)) {
                (*env)->ExceptionClear(env);
            }
            __android_log_print(ANDROID_LOG_ERROR, U_LOG_TAG,
                                "nativeRegisterHostBridge: failed to get bridge class");
            return;
        }

        new_mid = (*env)->GetMethodID(
            env, cls, "onHostCall", "(Ljava/lang/String;[B)[B");
        (*env)->DeleteLocalRef(env, cls);
        if (new_mid == NULL) {
            if ((*env)->ExceptionCheck(env)) {
                (*env)->ExceptionClear(env);
            }
            __android_log_print(ANDROID_LOG_ERROR, U_LOG_TAG,
                                "nativeRegisterHostBridge: missing onHostCall(String, byte[]) -> byte[]");
            return;
        }

        new_global = (*env)->NewGlobalRef(env, bridge);
        if (new_global == NULL) {
            if ((*env)->ExceptionCheck(env)) {
                (*env)->ExceptionClear(env);
            }
            __android_log_print(ANDROID_LOG_ERROR, U_LOG_TAG,
                                "nativeRegisterHostBridge: failed to create global ref");
            return;
        }
    }

    u_mobile_lock(&u_mobile_bridge_lock);
    old_global = u_mobile_host_bridge_ref;
    u_mobile_host_bridge_ref = new_global;
    u_mobile_host_call_mid = (new_global != NULL) ? new_mid : NULL;
    u_mobile_unlock(&u_mobile_bridge_lock);

    if (old_global != NULL) {
        (*env)->DeleteGlobalRef(env, old_global);
    }
}

JNIEXPORT jbyteArray JNICALL
Java_dev_ulang_MainActivity_nativeCall(
    JNIEnv *env,
    jobject thiz,
    jstring op,
    jbyteArray payload) {
    const char *op_c;
    jbyte *in_bytes = NULL;
    jsize in_len = 0;
    uint8_t *out_data = NULL;
    size_t out_len = 0;
    int32_t rc;
    jbyteArray result = NULL;
    (void)thiz;

    if (env == NULL || op == NULL) {
        return NULL;
    }

    op_c = (*env)->GetStringUTFChars(env, op, NULL);
    if (op_c == NULL) {
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        return NULL;
    }

    if (payload != NULL) {
        in_len = (*env)->GetArrayLength(env, payload);
        if (in_len > 0) {
            in_bytes = (*env)->GetByteArrayElements(env, payload, NULL);
            if (in_bytes == NULL) {
                if ((*env)->ExceptionCheck(env)) {
                    (*env)->ExceptionClear(env);
                }
                (*env)->ReleaseStringUTFChars(env, op, op_c);
                return NULL;
            }
        }
    }

    rc = u_mobile_dispatch_call(
        op_c,
        (const uint8_t *)in_bytes,
        (size_t)in_len,
        &out_data,
        &out_len);

    if (in_bytes != NULL) {
        (*env)->ReleaseByteArrayElements(env, payload, in_bytes, JNI_ABORT);
    }
    (*env)->ReleaseStringUTFChars(env, op, op_c);

    if (rc != U_MOBILE_OK || out_len > (size_t)INT_MAX) {
        u_mobile_free_buffer(out_data);
        return NULL;
    }

    result = (*env)->NewByteArray(env, (jsize)out_len);
    if (result == NULL) {
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        u_mobile_free_buffer(out_data);
        return NULL;
    }

    if (out_len > 0 && out_data != NULL) {
        (*env)->SetByteArrayRegion(
            env, result, 0, (jsize)out_len, (const jbyte *)out_data);
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
            (*env)->DeleteLocalRef(env, result);
            result = NULL;
        }
    }

    u_mobile_free_buffer(out_data);
    return result;
}

JNIEXPORT void JNICALL
Java_dev_ulang_MainActivity_nativeOnEvent(
    JNIEnv *env,
    jobject thiz,
    jstring event,
    jbyteArray payload) {
    const char *event_c;
    jbyte *in_bytes = NULL;
    jsize in_len = 0;
    (void)thiz;

    if (env == NULL || event == NULL) {
        return;
    }

    event_c = (*env)->GetStringUTFChars(env, event, NULL);
    if (event_c == NULL) {
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        return;
    }

    if (payload != NULL) {
        in_len = (*env)->GetArrayLength(env, payload);
        if (in_len > 0) {
            in_bytes = (*env)->GetByteArrayElements(env, payload, NULL);
            if (in_bytes == NULL) {
                if ((*env)->ExceptionCheck(env)) {
                    (*env)->ExceptionClear(env);
                }
                (*env)->ReleaseStringUTFChars(env, event, event_c);
                return;
            }
        }
    }

    u_mobile_dispatch_event(event_c, (const uint8_t *)in_bytes, (size_t)in_len);

    if (in_bytes != NULL) {
        (*env)->ReleaseByteArrayElements(env, payload, in_bytes, JNI_ABORT);
    }
    (*env)->ReleaseStringUTFChars(env, event, event_c);
}

JNIEXPORT void JNICALL
Java_dev_ulang_MainActivity_nativeOnLifecycle(
    JNIEnv *env,
    jobject thiz,
    jint state) {
    (void)env;
    (void)thiz;
    u_mobile_notify_lifecycle((int32_t)state);
}

JNIEXPORT void JNICALL
Java_dev_ulang_MainActivity_nativeOnPermissionResult(
    JNIEnv *env,
    jobject thiz,
    jint req_code,
    jstring permission,
    jboolean granted) {
    const char *perm_c;
    (void)thiz;

    if (env == NULL || permission == NULL) {
        return;
    }

    perm_c = (*env)->GetStringUTFChars(env, permission, NULL);
    if (perm_c == NULL) {
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        return;
    }

    u_mobile_notify_permission_result(
        (int32_t)req_code, perm_c, (granted == JNI_TRUE) ? 1 : 0);
    (*env)->ReleaseStringUTFChars(env, permission, perm_c);
}

static int32_t u_mobile_android_host_call(
    const char *op,
    const uint8_t *in_data,
    size_t in_len,
    uint8_t **out_data,
    size_t *out_len) {
    JavaVM *vm = NULL;
    JNIEnv *env = NULL;
    int did_attach = 0;
    jint env_status;
    jobject local_bridge = NULL;
    jmethodID mid = NULL;
    jstring jop = NULL;
    jbyteArray jpayload = NULL;
    jbyteArray jres = NULL;
    int32_t rc = U_MOBILE_OK;

    if (in_len > (size_t)INT_MAX) {
        return U_MOBILE_ERR_BUFFER;
    }

    u_mobile_lock(&u_mobile_bridge_lock);
    vm = u_mobile_jvm;
    if (vm == NULL || u_mobile_host_bridge_ref == NULL || u_mobile_host_call_mid == NULL) {
        u_mobile_unlock(&u_mobile_bridge_lock);
        return U_MOBILE_ERR_NO_HOST;
    }
    u_mobile_unlock(&u_mobile_bridge_lock);

    env_status = (*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6);
    if (env_status == JNI_EDETACHED) {
        if ((*vm)->AttachCurrentThread(vm, &env, NULL) != JNI_OK || env == NULL) {
            return U_MOBILE_ERR_INTERNAL;
        }
        did_attach = 1;
    } else if (env_status != JNI_OK || env == NULL) {
        return U_MOBILE_ERR_INTERNAL;
    }

    u_mobile_lock(&u_mobile_bridge_lock);
    if (u_mobile_host_bridge_ref != NULL && u_mobile_host_call_mid != NULL) {
        local_bridge = (*env)->NewLocalRef(env, u_mobile_host_bridge_ref);
        mid = u_mobile_host_call_mid;
    }
    u_mobile_unlock(&u_mobile_bridge_lock);

    if (local_bridge == NULL || mid == NULL) {
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        rc = U_MOBILE_ERR_NO_HOST;
        goto cleanup;
    }

    jop = (*env)->NewStringUTF(env, op);
    if (jop == NULL) {
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        rc = U_MOBILE_ERR_INTERNAL;
        goto cleanup;
    }

    jpayload = (*env)->NewByteArray(env, (jsize)in_len);
    if (jpayload == NULL) {
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        rc = U_MOBILE_ERR_BUFFER;
        goto cleanup;
    }
    if (in_len > 0) {
        (*env)->SetByteArrayRegion(
            env, jpayload, 0, (jsize)in_len, (const jbyte *)in_data);
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
            rc = U_MOBILE_ERR_INTERNAL;
            goto cleanup;
        }
    }

    jres = (jbyteArray)(*env)->CallObjectMethod(
        env, local_bridge, mid, jop, jpayload);
    if ((*env)->ExceptionCheck(env)) {
        (*env)->ExceptionClear(env);
        rc = U_MOBILE_ERR_INTERNAL;
        goto cleanup;
    }

    if (jres == NULL) {
        rc = U_MOBILE_ERR_UNHANDLED;
        goto cleanup;
    }

    {
        jsize res_len = (*env)->GetArrayLength(env, jres);
        if (res_len > 0) {
            uint8_t *buf = (uint8_t *)malloc((size_t)res_len);
            if (buf == NULL) {
                rc = U_MOBILE_ERR_BUFFER;
                goto cleanup;
            }
            (*env)->GetByteArrayRegion(env, jres, 0, res_len, (jbyte *)buf);
            if ((*env)->ExceptionCheck(env)) {
                (*env)->ExceptionClear(env);
                free(buf);
                rc = U_MOBILE_ERR_INTERNAL;
                goto cleanup;
            }
            *out_data = buf;
            *out_len = (size_t)res_len;
        } else {
            *out_data = NULL;
            *out_len = 0;
        }
    }

cleanup:
    if (jres != NULL) {
        (*env)->DeleteLocalRef(env, jres);
    }
    if (jpayload != NULL) {
        (*env)->DeleteLocalRef(env, jpayload);
    }
    if (jop != NULL) {
        (*env)->DeleteLocalRef(env, jop);
    }
    if (local_bridge != NULL) {
        (*env)->DeleteLocalRef(env, local_bridge);
    }
    if (did_attach) {
        (*vm)->DetachCurrentThread(vm);
    }
    return rc;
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
