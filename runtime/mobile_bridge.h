/* mobile_bridge.h — U Language stable bidirectional mobile ABI bridge
 * MIT License — Copyright (c) 2025 Webcien and U contributors
 *
 * Pure ISO C99 header defining the bidirectional command, event, lifecycle,
 * and permission ABI between a compiled U-Lang module and its host runtime
 * (Android JNI, iOS Swift/Objective-C, or desktop host test harness).
 *
 * Buffer ownership contract:
 *   - Input buffers passed into dispatch/host calls are borrowed for the
 *     duration of the call only.
 *   - Output buffers returned via *out_data / *out_len from
 *     u_mobile_dispatch_call() and u_mobile_host_call() MUST be released by
 *     the caller with u_mobile_free_buffer(*out_data).
 *   - Handlers registered with free_fn == NULL must allocate *out_data with
 *     standard malloc(). Handlers registered with a non-NULL free_fn may use
 *     any allocator; the bridge copies the payload into malloc()-owned memory
 *     and immediately releases the original pointer via free_fn.
 */

#ifndef U_MOBILE_BRIDGE_H
#define U_MOBILE_BRIDGE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ------------------------------------------------------------------ */
/* Lifecycle states                                                   */
/* ------------------------------------------------------------------ */
#define U_MOBILE_ON_CREATE   0
#define U_MOBILE_ON_START    1
#define U_MOBILE_ON_RESUME   2
#define U_MOBILE_ON_PAUSE    3
#define U_MOBILE_ON_STOP     4
#define U_MOBILE_ON_DESTROY  5

/* ------------------------------------------------------------------ */
/* Status codes                                                       */
/* ------------------------------------------------------------------ */
#define U_MOBILE_OK               0
#define U_MOBILE_ERR_UNHANDLED   -1
#define U_MOBILE_ERR_INVALID_ARG -2
#define U_MOBILE_ERR_NO_HOST     -3
#define U_MOBILE_ERR_BUFFER      -4
#define U_MOBILE_ERR_INTERNAL    -5

/* ------------------------------------------------------------------ */
/* Callback typedefs                                                  */
/* ------------------------------------------------------------------ */
typedef int32_t (*u_mobile_call_handler_t)(
    const char *op,
    const uint8_t *in_data,
    size_t in_len,
    uint8_t **out_data,
    size_t *out_len,
    void *user_data);

typedef void (*u_mobile_event_handler_t)(
    const char *event_name,
    const uint8_t *data,
    size_t len,
    void *user_data);

typedef void (*u_mobile_lifecycle_handler_t)(
    int32_t state,
    void *user_data);

typedef void (*u_mobile_permission_handler_t)(
    int32_t request_code,
    const char *permission,
    int32_t granted,
    void *user_data);

typedef void (*u_mobile_free_fn_t)(uint8_t *ptr);

/* ------------------------------------------------------------------ */
/* Handler registration (thread-safe)                                 */
/* ------------------------------------------------------------------ */

/* Registers the guest (U-Lang) handler invoked by u_mobile_dispatch_call().
 * Passing handler == NULL clears the registration. */
void u_mobile_register_handler(
    u_mobile_call_handler_t handler,
    void *user_data,
    u_mobile_free_fn_t free_fn);

/* Registers the host handler invoked by u_mobile_host_call().
 * On Android, when no C host handler is registered, u_mobile_host_call()
 * falls back to the JNI bridge object registered via nativeRegisterHostBridge.
 * Passing handler == NULL clears the C host handler registration. */
void u_mobile_register_host_call(
    u_mobile_call_handler_t handler,
    void *user_data,
    u_mobile_free_fn_t free_fn);

/* Registers the handler invoked by u_mobile_dispatch_event(). */
void u_mobile_register_event_handler(
    u_mobile_event_handler_t handler,
    void *user_data);

/* Registers the handler invoked by u_mobile_notify_lifecycle(). */
void u_mobile_register_lifecycle_handler(
    u_mobile_lifecycle_handler_t handler,
    void *user_data);

/* Registers the handler invoked by u_mobile_notify_permission_result(). */
void u_mobile_register_permission_handler(
    u_mobile_permission_handler_t handler,
    void *user_data);

/* ------------------------------------------------------------------ */
/* Bidirectional dispatch (thread-safe)                               */
/* ------------------------------------------------------------------ */

/* Host -> Guest synchronous request/response call.
 * Always initializes *out_data = NULL and *out_len = 0 when pointers are valid.
 * Returns U_MOBILE_OK on success or a negative U_MOBILE_ERR_* status code. */
int32_t u_mobile_dispatch_call(
    const char *op,
    const uint8_t *in_data,
    size_t in_len,
    uint8_t **out_data,
    size_t *out_len);

/* Guest -> Host synchronous request/response call.
 * Always initializes *out_data = NULL and *out_len = 0 when pointers are valid.
 * Returns U_MOBILE_OK on success or a negative U_MOBILE_ERR_* status code.
 * On Android JNI fallback, a null return from byte[] onHostCall(String, byte[])
 * maps to U_MOBILE_ERR_UNHANDLED; an empty byte[0] maps to U_MOBILE_OK. */
int32_t u_mobile_host_call(
    const char *op,
    const uint8_t *in_data,
    size_t in_len,
    uint8_t **out_data,
    size_t *out_len);

/* Dispatches an asynchronous host -> guest event notification. */
void u_mobile_dispatch_event(
    const char *event_name,
    const uint8_t *data,
    size_t len);

/* Notifies the registered lifecycle handler of a state transition
 * (U_MOBILE_ON_CREATE .. U_MOBILE_ON_DESTROY). */
void u_mobile_notify_lifecycle(int32_t state);

/* Notifies the registered permission handler of a runtime permission result.
 * Non-zero granted is normalized to 1; zero to 0. */
void u_mobile_notify_permission_result(
    int32_t request_code,
    const char *permission,
    int32_t granted);

/* Frees an output buffer returned by u_mobile_dispatch_call() or
 * u_mobile_host_call(). Safe to call with NULL. */
void u_mobile_free_buffer(uint8_t *ptr);

#ifdef __cplusplus
}
#endif

#endif /* U_MOBILE_BRIDGE_H */
