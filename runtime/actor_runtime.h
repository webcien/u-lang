// actor_runtime.h — U Multi-Threaded Actor & Async Future Runtime Header
// MIT License — Copyright (c) 2025 Webcien and U contributors
//
// Portable C99 multi-threaded actor & async/await runtime (zero external deps):
// - Thread-safe bounded MPSC ring-buffer mailboxes
// - Slot recycling for terminated actors
// - Multi-threaded worker pool with strict per-actor isolation + cooperative mode
// - Condition-variable-based drain (zero busy-spinning)
// - Thread-safe u_future_t & u_async_spawn primitives for async/await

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
#define U_ACTOR_MAX_MAILBOX_SIZE 1024
#define U_ACTOR_DEFAULT_MAILBOX_SIZE 512
#define U_ACTOR_MAX_MESSAGE_SIZE 256

// Opaque internal synchronization primitive
typedef struct u_mutex u_mutex_t;

// Message types
typedef enum {
    U_MSG_INTEGER = 0,
    U_MSG_STRING = 1,
    U_MSG_POINTER = 2,
    U_MSG_CUSTOM = 3,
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

// Actor structure
typedef struct u_actor {
    uint32_t id;
    const char* name;
    u_mailbox_t mailbox;
    u_actor_state_t state;
    void (*handler)(struct u_actor*, u_message_t);
    void* user_data;
    struct u_actor* next; // For ready queue
    bool occupied;        // Slot is in use (false when free/recyclable)
    bool in_queue;        // Currently queued in ready queue
    bool running;         // Currently executing a message on a worker
    bool terminate_pending; // Deferred termination while handler is running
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

// Opaque future type for async/await
typedef struct u_future u_future_t;

// Global runtime instance
extern u_runtime_t u_runtime;

// Runtime lifecycle & worker pool
void u_runtime_init(void);
void u_runtime_init_threads(size_t num_workers);
void u_runtime_start_workers(void);
void u_runtime_drain(void);
void u_runtime_shutdown(void);

// Actor management
u_actor_t* u_actor_spawn(const char* name, void (*handler)(u_actor_t*, u_message_t), void* user_data);
void u_actor_terminate(u_actor_t* actor);
u_actor_t* u_actor_find(uint32_t id);

// Message passing
bool u_actor_send(u_actor_t* actor, u_message_t msg);
bool u_actor_send_by_id(uint32_t actor_id, u_message_t msg);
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
