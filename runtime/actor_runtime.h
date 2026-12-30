// actor_runtime.h — U Multi-Threaded Actor & Async Future Runtime Header
// MIT License — Copyright (c) 2025 Webcien and U contributors
//
// Portable C99 multi-threaded actor & async/await runtime (zero external deps):
// - Thread-safe bounded MPSC ring-buffer mailboxes
// - Slot recycling for terminated actors
// - Multi-threaded worker pool with strict per-actor isolation + cooperative mode
// - Synchronous FIFO request-reply (u_actor_call_sync) with help-while-waiting
// - Condition-variable-based drain (zero busy-spinning)
// - Worker-pooled u_future_t & u_async_spawn with cooperative help-while-waiting
// - Thread-safe runtime telemetry (u_runtime_get_stats)

#ifndef U_ACTOR_RUNTIME_H
#define U_ACTOR_RUNTIME_H

#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

// Configuration constants
#define U_ACTOR_MAX_ACTORS 256
#define U_ACTOR_MAX_MAILBOX_SIZE 4096
#define U_ACTOR_DEFAULT_MAILBOX_SIZE 1024
#define U_ACTOR_MAX_MESSAGE_SIZE 256
#ifndef U_ASYNC_QUEUE_MAX
#define U_ASYNC_QUEUE_MAX 4096
#endif

// Opaque internal synchronization primitive
typedef struct u_mutex u_mutex_t;

// Actor identifier type (0 denotes invalid/no actor)
typedef uint32_t u_actor_id_t;

// Message types
typedef enum {
    U_MSG_INTEGER = 0,
    U_MSG_STRING = 1,
    U_MSG_POINTER = 2,
    U_MSG_CUSTOM = 3,
    U_MSG_CALL_SYNC = 4,
} u_msg_type_t;

// Message structure (fixed size for zero-copy)
typedef struct {
    u_msg_type_t type;
    union {
        int32_t integer;
        const char* string;
        void* pointer;
        uint8_t custom[U_ACTOR_MAX_MESSAGE_SIZE - sizeof(u_msg_type_t) - sizeof(void*)];
    } data;
} u_message_t;

// Thread-safe bounded MPSC ring-buffer mailbox
typedef struct {
    u_message_t* messages;
    size_t capacity;
    size_t head;
    size_t tail;
    size_t count;
    u_mutex_t* lock;
} u_mailbox_t;

// Actor states
typedef enum {
    U_ACTOR_RUNNING = 0,
    U_ACTOR_WAITING = 1,
    U_ACTOR_TERMINATED = 2,
} u_actor_state_t;

// Forward declaration for actor handler typedefs
struct u_actor;

// Actor message and synchronous request-reply handler types
typedef void (*u_actor_handler_t)(struct u_actor* actor, u_message_t msg);
typedef void* (*u_actor_call_handler_t)(void* state, int32_t msg_type, void* payload);

// Actor structure
typedef struct u_actor {
    u_actor_id_t id;
    const char* name;
    u_mailbox_t mailbox;
    u_actor_state_t state;
    u_actor_handler_t handler;
    u_actor_call_handler_t call_handler;
    void* user_data;
    struct u_actor* next; // For ready queue
    bool occupied;        // Slot is in use (false when free/recyclable)
    bool in_queue;        // Currently queued in ready queue
    bool running;         // Currently executing a message on a worker
    bool terminate_pending; // Deferred termination while handler is running
    int cancelled;        // Cooperative cancellation flag (mutex-protected)
} u_actor_t;

// Runtime structure
typedef struct {
    u_actor_t actors[U_ACTOR_MAX_ACTORS];
    uint32_t actor_count;
    uint32_t next_actor_id;
    u_actor_t* ready_queue_head;
    u_actor_t* ready_queue_tail;
    u_actor_t* current_actor;
} u_runtime_t;

// Runtime telemetry snapshot
typedef struct {
    uint32_t active_actors;
    uint64_t messages_processed;
    uint64_t futures_completed;
    uint32_t worker_threads;
} u_runtime_stats_t;

// Opaque future type for async/await
typedef struct u_future u_future_t;

// Global runtime instance
extern u_runtime_t u_runtime;

// Runtime lifecycle, worker pool & telemetry
void u_runtime_init(void);
void u_runtime_init_threads(size_t num_workers);
void u_runtime_start_workers(void);
void u_runtime_drain(void);
void u_runtime_shutdown(void);
void u_runtime_get_stats(u_runtime_stats_t* out_stats);

// Actor management
u_actor_t* u_actor_spawn(const char* name, void (*handler)(u_actor_t*, u_message_t), void* user_data);
u_actor_id_t u_actor_spawn_with_reply(void* initial_state, u_actor_handler_t send_handler, u_actor_call_handler_t call_handler);
void u_actor_terminate(u_actor_t* actor);
void u_actor_cancel(u_actor_t* actor);
int u_actor_is_cancelled(u_actor_t* actor);
u_actor_t* u_actor_find(u_actor_id_t id);

// Message passing & synchronous request-reply
bool u_actor_send(u_actor_t* actor, u_message_t msg);
bool u_actor_send_by_id(u_actor_id_t actor_id, u_message_t msg);
int u_actor_send_timeout_ms(u_actor_t* actor, int32_t msg_id, void* payload, uint64_t timeout_ms);
bool u_actor_call_sync(u_actor_id_t target, int32_t msg_type, void* payload, void** out_reply);
int u_actor_call_timeout_ms(u_actor_t* actor, int32_t msg_id, void* payload, void** out_reply, uint64_t timeout_ms);
u_message_t u_actor_receive(u_actor_t* actor);
bool u_actor_has_messages(u_actor_t* actor);

// Scheduler (cooperative & multi-threaded compatible)
void u_runtime_run(void);
void u_runtime_step(void);
u_actor_t* u_runtime_next_actor(void);
void u_runtime_yield(void);

// Futures & Async/Await primitives
u_future_t* u_future_create(void);
void u_future_resolve(u_future_t* fut, void* value);
void* u_future_await(u_future_t* fut);
bool u_future_is_ready(u_future_t* fut);
void u_future_destroy(u_future_t* fut);
u_future_t* u_async_spawn(void* (*fn)(void*), void* arg);

// Message helpers
u_message_t u_msg_integer(int32_t value);
u_message_t u_msg_string(const char* value);
u_message_t u_msg_pointer(void* value);

// Mailbox operations (thread-safe, NULL-safe)
bool u_mailbox_init(u_mailbox_t* mb, size_t capacity);
void u_mailbox_deinit(u_mailbox_t* mb);
bool u_mailbox_send(u_mailbox_t* mb, u_message_t msg);
bool u_mailbox_recv(u_mailbox_t* mb, u_message_t* msg);
bool u_mailbox_is_empty(u_mailbox_t* mb);
bool u_mailbox_is_full(u_mailbox_t* mb);
size_t u_mailbox_len(u_mailbox_t* mb);

#ifdef __cplusplus
}
#endif

#endif // U_ACTOR_RUNTIME_H
