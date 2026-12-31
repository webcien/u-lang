// actor_runtime.c — U Multi-Threaded Actor & Async Future Runtime Implementation
// MIT License — Copyright (c) 2025 Webcien and U contributors
//
// Portable C99 multi-threaded actor & async/await runtime (zero external deps):
// - Portable synchronization layer: Win32 (CRITICAL_SECTION / CONDITION_VARIABLE /
//   CreateThread / TLS) and POSIX (pthread_mutex_t / pthread_cond_t / pthread_t / pthread_key_t)
// - Thread-safe bounded MPSC ring-buffer mailboxes (NULL-safe, zero div-by-zero)
// - Slot recycling for terminated actors
// - Multi-threaded worker pool with strict per-actor single-message-at-a-time isolation
// - Synchronous FIFO request-reply (u_actor_call_sync) with help-while-waiting & cycle guard
// - Worker-pooled u_async_spawn & cooperative help-while-waiting in u_future_await
// - Condition-variable-based u_runtime_drain() (zero busy-spinning)
// - Thread-safe runtime telemetry via u_runtime_get_stats()

#ifndef _WIN32
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif
#endif

#include "actor_runtime.h"

#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0600
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#else
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <time.h>
#include <unistd.h>
#endif

// ============================================================================
// Portable Synchronization & Threading Abstraction
// ============================================================================

struct u_mutex {
#ifdef _WIN32
    CRITICAL_SECTION cs;
#else
    pthread_mutex_t mtx;
#endif
};

typedef struct {
#ifdef _WIN32
    CONDITION_VARIABLE cv;
#else
    pthread_cond_t cv;
#endif
} u_cond_t;

typedef struct {
#ifdef _WIN32
    HANDLE handle;
#else
    pthread_t handle;
#endif
} u_thread_t;

typedef struct {
    void (*fn)(void*);
    void* arg;
} u_thread_start_t;

static void u_mutex_init(u_mutex_t* m) {
#ifdef _WIN32
    InitializeCriticalSection(&m->cs);
#else
    pthread_mutex_init(&m->mtx, NULL);
#endif
}

static void u_mutex_deinit(u_mutex_t* m) {
#ifdef _WIN32
    DeleteCriticalSection(&m->cs);
#else
    pthread_mutex_destroy(&m->mtx);
#endif
}

static void u_mutex_lock(u_mutex_t* m) {
#ifdef _WIN32
    EnterCriticalSection(&m->cs);
#else
    pthread_mutex_lock(&m->mtx);
#endif
}

static void u_mutex_unlock(u_mutex_t* m) {
#ifdef _WIN32
    LeaveCriticalSection(&m->cs);
#else
    pthread_mutex_unlock(&m->mtx);
#endif
}

static u_mutex_t* u_mutex_create(void) {
    u_mutex_t* m = (u_mutex_t*)malloc(sizeof(u_mutex_t));
    if (!m) {
        return NULL;
    }
    u_mutex_init(m);
    return m;
}

static void u_mutex_destroy(u_mutex_t* m) {
    if (!m) {
        return;
    }
    u_mutex_deinit(m);
    free(m);
}

static void u_cond_init(u_cond_t* cv) {
#ifdef _WIN32
    InitializeConditionVariable(&cv->cv);
#else
    pthread_cond_init(&cv->cv, NULL);
#endif
}

static void u_cond_wait(u_cond_t* cv, u_mutex_t* m) {
#ifdef _WIN32
    SleepConditionVariableCS(&cv->cv, &m->cs, INFINITE);
#else
    pthread_cond_wait(&cv->cv, &m->mtx);
#endif
}

static void u_cond_signal(u_cond_t* cv) {
#ifdef _WIN32
    WakeConditionVariable(&cv->cv);
#else
    pthread_cond_signal(&cv->cv);
#endif
}

static void u_cond_broadcast(u_cond_t* cv) {
#ifdef _WIN32
    WakeAllConditionVariable(&cv->cv);
#else
    pthread_cond_broadcast(&cv->cv);
#endif
}

typedef struct {
#ifdef _WIN32
    ULONGLONG end_ms;
#else
    struct timespec end_ts;
#endif
} u_deadline_t;

static void u_deadline_init(u_deadline_t* dl, uint64_t timeout_ms) {
#ifdef _WIN32
    ULONGLONG now = GetTickCount64();
    if ((ULONGLONG)timeout_ms > ((ULONGLONG)UINT64_MAX - now)) {
        dl->end_ms = (ULONGLONG)UINT64_MAX;
    } else {
        dl->end_ms = now + (ULONGLONG)timeout_ms;
    }
#else
    clock_gettime(CLOCK_REALTIME, &dl->end_ts);
    dl->end_ts.tv_sec += (time_t)(timeout_ms / 1000ULL);
    dl->end_ts.tv_nsec += (long)((timeout_ms % 1000ULL) * 1000000ULL);
    if (dl->end_ts.tv_nsec >= 1000000000L) {
        dl->end_ts.tv_sec += 1;
        dl->end_ts.tv_nsec -= 1000000000L;
    }
#endif
}

static bool u_deadline_expired(const u_deadline_t* dl) {
#ifdef _WIN32
    return GetTickCount64() >= dl->end_ms;
#else
    struct timespec now;
    clock_gettime(CLOCK_REALTIME, &now);
    if (now.tv_sec != dl->end_ts.tv_sec) {
        return now.tv_sec > dl->end_ts.tv_sec;
    }
    return now.tv_nsec >= dl->end_ts.tv_nsec;
#endif
}

// Returns true if signalled/spurious wakeup before deadline, false on timeout.
static bool u_cond_timedwait(u_cond_t* cv, u_mutex_t* m, const u_deadline_t* dl) {
#ifdef _WIN32
    ULONGLONG now = GetTickCount64();
    if (now >= dl->end_ms) {
        return false;
    }
    ULONGLONG diff = dl->end_ms - now;
    DWORD ms = (diff > (ULONGLONG)0xFFFFFFFEUL) ? (DWORD)0xFFFFFFFEUL : (DWORD)diff;
    if (!SleepConditionVariableCS(&cv->cv, &m->cs, ms)) {
        if (GetLastError() == ERROR_TIMEOUT) {
            return false;
        }
    }
    return true;
#else
    int rc = pthread_cond_timedwait(&cv->cv, &m->mtx, &dl->end_ts);
    return rc != ETIMEDOUT;
#endif
}

#ifdef _WIN32
static DWORD WINAPI u_thread_trampoline(LPVOID raw) {
    u_thread_start_t* start = (u_thread_start_t*)raw;
    void (*fn)(void*) = start->fn;
    void* arg = start->arg;
    free(start);
    fn(arg);
    return 0;
}
#else
static void* u_thread_trampoline(void* raw) {
    u_thread_start_t* start = (u_thread_start_t*)raw;
    void (*fn)(void*) = start->fn;
    void* arg = start->arg;
    free(start);
    fn(arg);
    return NULL;
}
#endif

static bool u_thread_create(u_thread_t* t, void (*fn)(void*), void* arg) {
    u_thread_start_t* start = (u_thread_start_t*)malloc(sizeof(u_thread_start_t));
    if (!start) {
        return false;
    }
    start->fn = fn;
    start->arg = arg;

#ifdef _WIN32
    HANDLE h = CreateThread(NULL, 0, u_thread_trampoline, start, 0, NULL);
    if (!h) {
        free(start);
        return false;
    }
    t->handle = h;
    return true;
#else
    if (pthread_create(&t->handle, NULL, u_thread_trampoline, start) != 0) {
        free(start);
        return false;
    }
    return true;
#endif
}

static void u_thread_join(u_thread_t t) {
#ifdef _WIN32
    WaitForSingleObject(t.handle, INFINITE);
    CloseHandle(t.handle);
#else
    pthread_join(t.handle, NULL);
#endif
}

static void u_thread_yield(void) {
#ifdef _WIN32
    SwitchToThread();
#else
    sched_yield();
#endif
}

static size_t u_default_worker_count(void) {
    size_t count = 4;
#ifdef _WIN32
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    if (si.dwNumberOfProcessors > 0) {
        count = (size_t)si.dwNumberOfProcessors;
    }
#else
#ifdef _SC_NPROCESSORS_ONLN
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    if (n > 0) {
        count = (size_t)n;
    }
#endif
#endif
    if (count < 1) {
        count = 1;
    } else if (count > 64) {
        count = 64;
    }
    return count;
}

// ============================================================================
// Internal Future, Async Task & Synchronous Call Structures
// ============================================================================

struct u_future {
    void* value;
    bool resolved;
    size_t refcount;
};

typedef struct u_async_task {
    void* (*fn)(void*);
    void* arg;
    u_future_t* fut;
    struct u_async_task* next;
} u_async_task_t;

typedef struct u_sync_call {
    int32_t msg_type;
    void* payload;
    void* reply;
    bool ok;
    bool done;
    size_t refcount;
} u_sync_call_t;

typedef struct u_actor_frame {
    const u_actor_t* actor;
    struct u_actor_frame* prev;
} u_actor_frame_t;

typedef enum {
    U_WORK_NONE = 0,
    U_WORK_ACTOR = 1,
    U_WORK_ASYNC = 2,
} u_work_kind_t;

// ============================================================================
// Global Runtime State
// ============================================================================

u_runtime_t u_runtime;

typedef struct {
    bool sync_initialized;
    u_mutex_t lock;
    u_cond_t work_cv;
    u_cond_t drain_cv;
    u_cond_t help_cv;

#ifdef _WIN32
    DWORD tls_actor_stack_key;
#else
    pthread_key_t tls_actor_stack_key;
#endif
    bool tls_key_valid;

    u_thread_t* workers;
    size_t configured_workers;
    size_t worker_count;
    bool workers_running;
    bool shutdown_requested;

    size_t pending_messages;
    size_t active_handlers;

    u_async_task_t* async_queue_head;
    u_async_task_t* async_queue_tail;
    size_t pending_async_tasks;
    size_t active_async_tasks;

    size_t help_waiters;
    size_t full_mailbox_waiters;
    bool prefer_async;

    uint64_t messages_processed;
    uint64_t futures_completed;
} u_runtime_internal_t;

static u_runtime_internal_t rt_state;

#ifdef _WIN32
static INIT_ONCE rt_init_once = INIT_ONCE_STATIC_INIT;

static BOOL CALLBACK u_runtime_init_sync_cb(PINIT_ONCE init_once, PVOID param, PVOID* ctx) {
    (void)init_once;
    (void)param;
    (void)ctx;
    u_mutex_init(&rt_state.lock);
    u_cond_init(&rt_state.work_cv);
    u_cond_init(&rt_state.drain_cv);
    u_cond_init(&rt_state.help_cv);
    rt_state.tls_actor_stack_key = TlsAlloc();
    rt_state.tls_key_valid = (rt_state.tls_actor_stack_key != TLS_OUT_OF_INDEXES);
    rt_state.sync_initialized = true;
    return TRUE;
}

static void u_runtime_ensure_sync(void) {
    InitOnceExecuteOnce(&rt_init_once, u_runtime_init_sync_cb, NULL, NULL);
}
#else
static pthread_once_t rt_init_once = PTHREAD_ONCE_INIT;

static void u_runtime_init_sync_cb(void) {
    u_mutex_init(&rt_state.lock);
    u_cond_init(&rt_state.work_cv);
    u_cond_init(&rt_state.drain_cv);
    u_cond_init(&rt_state.help_cv);
    rt_state.tls_key_valid = (pthread_key_create(&rt_state.tls_actor_stack_key, NULL) == 0);
    rt_state.sync_initialized = true;
}

static void u_runtime_ensure_sync(void) {
    pthread_once(&rt_init_once, u_runtime_init_sync_cb);
}
#endif

static u_actor_frame_t* u_tls_get_actor_stack(void) {
    if (!rt_state.tls_key_valid) {
        return NULL;
    }
#ifdef _WIN32
    return (u_actor_frame_t*)TlsGetValue(rt_state.tls_actor_stack_key);
#else
    return (u_actor_frame_t*)pthread_getspecific(rt_state.tls_actor_stack_key);
#endif
}

static void u_tls_set_actor_stack(u_actor_frame_t* frame) {
    if (!rt_state.tls_key_valid) {
        return;
    }
#ifdef _WIN32
    TlsSetValue(rt_state.tls_actor_stack_key, frame);
#else
    pthread_setspecific(rt_state.tls_actor_stack_key, frame);
#endif
}

static bool u_is_actor_on_current_thread(const u_actor_t* target) {
    u_actor_frame_t* cur = u_tls_get_actor_stack();
    while (cur) {
        if (cur->actor == target) {
            return true;
        }
        cur = cur->prev;
    }
    return false;
}

// ============================================================================
// Internal Refcount & Synchronization Helpers (caller MUST hold rt_state.lock)
// ============================================================================

static void u_future_retain_locked(u_future_t* fut) {
    if (fut) {
        fut->refcount++;
    }
}

static void u_future_release_locked(u_future_t* fut) {
    if (!fut) {
        return;
    }
    if (fut->refcount > 0) {
        fut->refcount--;
    }
    if (fut->refcount == 0) {
        free(fut);
    }
}

static void u_future_resolve_locked(u_future_t* fut, void* value) {
    if (!fut || fut->resolved) {
        return;
    }
    fut->value = value;
    fut->resolved = true;
    rt_state.futures_completed++;
    if (rt_state.help_waiters > 0) {
        u_cond_broadcast(&rt_state.help_cv);
    }
}

static void u_sync_call_release_locked(u_sync_call_t* req) {
    if (!req) {
        return;
    }
    if (req->refcount > 0) {
        req->refcount--;
    }
    if (req->refcount == 0) {
        free(req);
    }
}

static bool u_runtime_is_idle_locked(void) {
    return rt_state.pending_messages == 0 &&
           rt_state.active_handlers == 0 &&
           rt_state.pending_async_tasks == 0 &&
           rt_state.active_async_tasks == 0;
}

static void u_runtime_notify_work_locked(void) {
    if (rt_state.workers_running) {
        u_cond_signal(&rt_state.work_cv);
    }
    if (rt_state.help_waiters > 0) {
        u_cond_signal(&rt_state.help_cv);
    }
}

// ============================================================================
// Internal Ready Queue & Async Task Queue Helpers (caller MUST hold rt_state.lock)
// ============================================================================

static void u_ready_queue_push_locked(u_actor_t* actor) {
    if (!actor || !actor->occupied || actor->state == U_ACTOR_TERMINATED ||
        actor->terminate_pending || actor->in_queue || actor->running) {
        return;
    }
    actor->next = NULL;
    if (u_runtime.ready_queue_tail) {
        u_runtime.ready_queue_tail->next = actor;
        u_runtime.ready_queue_tail = actor;
    } else {
        u_runtime.ready_queue_head = actor;
        u_runtime.ready_queue_tail = actor;
    }
    actor->in_queue = true;
}

static u_actor_t* u_ready_queue_pop_locked(void) {
    u_actor_t* actor = u_runtime.ready_queue_head;
    if (!actor) {
        return NULL;
    }
    u_runtime.ready_queue_head = actor->next;
    if (!u_runtime.ready_queue_head) {
        u_runtime.ready_queue_tail = NULL;
    }
    actor->next = NULL;
    actor->in_queue = false;
    return actor;
}

static void u_ready_queue_remove_locked(u_actor_t* target) {
    if (!target || !target->in_queue) {
        return;
    }
    u_actor_t* prev = NULL;
    u_actor_t* cur = u_runtime.ready_queue_head;
    while (cur) {
        if (cur == target) {
            if (prev) {
                prev->next = cur->next;
            } else {
                u_runtime.ready_queue_head = cur->next;
            }
            if (u_runtime.ready_queue_tail == cur) {
                u_runtime.ready_queue_tail = prev;
            }
            cur->next = NULL;
            cur->in_queue = false;
            return;
        }
        prev = cur;
        cur = cur->next;
    }
    target->in_queue = false;
}

static void u_async_queue_push_locked(u_async_task_t* task) {
    task->next = NULL;
    if (rt_state.async_queue_tail) {
        rt_state.async_queue_tail->next = task;
        rt_state.async_queue_tail = task;
    } else {
        rt_state.async_queue_head = task;
        rt_state.async_queue_tail = task;
    }
    rt_state.pending_async_tasks++;
}

static bool u_runtime_claim_async_locked(u_async_task_t** out_task) {
    u_async_task_t* task = rt_state.async_queue_head;
    if (!task) {
        return false;
    }
    rt_state.async_queue_head = task->next;
    if (!rt_state.async_queue_head) {
        rt_state.async_queue_tail = NULL;
    }
    task->next = NULL;
    rt_state.active_async_tasks++;
    *out_task = task;
    return true;
}

static void u_runtime_finish_async_locked(void) {
    if (rt_state.active_async_tasks > 0) {
        rt_state.active_async_tasks--;
    }
    if (rt_state.pending_async_tasks > 0) {
        rt_state.pending_async_tasks--;
    }
    if (u_runtime_is_idle_locked()) {
        u_cond_broadcast(&rt_state.drain_cv);
    }
}

static size_t u_mailbox_drain_and_fail_sync_calls_locked(u_mailbox_t* mb) {
    size_t dropped = 0;
    u_message_t msg;
    while (u_mailbox_recv(mb, &msg)) {
        dropped++;
        if (msg.type == U_MSG_CALL_SYNC && msg.data.pointer != NULL) {
            u_sync_call_t* req = (u_sync_call_t*)msg.data.pointer;
            req->reply = NULL;
            req->ok = false;
            req->done = true;
            if (rt_state.help_waiters > 0) {
                u_cond_broadcast(&rt_state.help_cv);
            }
            u_sync_call_release_locked(req);
        }
    }
    return dropped;
}

static void u_actor_finalize_slot_locked(u_actor_t* actor) {
    size_t dropped = u_mailbox_drain_and_fail_sync_calls_locked(&actor->mailbox);
    if (dropped > 0) {
        if (rt_state.pending_messages >= dropped) {
            rt_state.pending_messages -= dropped;
        } else {
            rt_state.pending_messages = 0;
        }
    }
    u_mailbox_deinit(&actor->mailbox);
    actor->id = 0;
    actor->name = NULL;
    actor->handler = NULL;
    actor->call_handler = NULL;
    actor->user_data = NULL;
    actor->next = NULL;
    actor->state = U_ACTOR_TERMINATED;
    actor->occupied = false;
    actor->in_queue = false;
    actor->running = false;
    actor->terminate_pending = false;
    actor->cancelled = 0;
    if (u_runtime.actor_count > 0) {
        u_runtime.actor_count--;
    }
    if (rt_state.full_mailbox_waiters > 0) {
        u_cond_broadcast(&rt_state.help_cv);
    }
}

static bool u_runtime_claim_work_locked(u_actor_t** out_actor, u_message_t* out_msg) {
    while (u_runtime.ready_queue_head != NULL) {
        u_actor_t* actor = u_ready_queue_pop_locked();
        if (!actor || !actor->occupied || actor->state == U_ACTOR_TERMINATED ||
            actor->terminate_pending || actor->running) {
            continue;
        }
        if (u_mailbox_recv(&actor->mailbox, out_msg)) {
            actor->running = true;
            rt_state.active_handlers++;
            if (rt_state.full_mailbox_waiters > 0) {
                u_cond_broadcast(&rt_state.help_cv);
            }
            *out_actor = actor;
            return true;
        }
    }
    return false;
}

static void u_runtime_finish_work_locked(u_actor_t* actor) {
    if (rt_state.active_handlers > 0) {
        rt_state.active_handlers--;
    }
    if (rt_state.pending_messages > 0) {
        rt_state.pending_messages--;
    }
    rt_state.messages_processed++;
    actor->running = false;

    if (actor->terminate_pending || actor->state == U_ACTOR_TERMINATED) {
        u_actor_finalize_slot_locked(actor);
    } else if (actor->occupied && !u_mailbox_is_empty(&actor->mailbox)) {
        u_ready_queue_push_locked(actor);
        u_runtime_notify_work_locked();
    }

    if (rt_state.full_mailbox_waiters > 0) {
        u_cond_broadcast(&rt_state.help_cv);
    }

    if (u_runtime_is_idle_locked()) {
        u_cond_broadcast(&rt_state.drain_cv);
    }
}

static u_work_kind_t u_runtime_claim_any_locked(
    u_actor_t** out_actor,
    u_message_t* out_msg,
    u_async_task_t** out_task
) {
    bool try_async_first = rt_state.prefer_async;
    rt_state.prefer_async = !rt_state.prefer_async;

    if (try_async_first) {
        if (u_runtime_claim_async_locked(out_task)) {
            return U_WORK_ASYNC;
        }
        if (u_runtime_claim_work_locked(out_actor, out_msg)) {
            return U_WORK_ACTOR;
        }
    } else {
        if (u_runtime_claim_work_locked(out_actor, out_msg)) {
            return U_WORK_ACTOR;
        }
        if (u_runtime_claim_async_locked(out_task)) {
            return U_WORK_ASYNC;
        }
    }

    return U_WORK_NONE;
}

// Execute a single claimed actor message or async task.
// Caller MUST hold rt_state.lock; returns with rt_state.lock held.
static bool u_runtime_execute_one_locked(void) {
    u_actor_t* actor = NULL;
    u_message_t msg;
    memset(&msg, 0, sizeof(msg));
    u_async_task_t* task = NULL;

    u_work_kind_t kind = u_runtime_claim_any_locked(&actor, &msg, &task);
    if (kind == U_WORK_NONE) {
        return false;
    }

    if (kind == U_WORK_ACTOR) {
        u_actor_handler_t send_handler = actor->handler;
        u_actor_call_handler_t call_handler = actor->call_handler;
        void* user_data = actor->user_data;
        bool cooperative = !rt_state.workers_running;
        u_actor_t* prev_current = u_runtime.current_actor;
        if (cooperative) {
            u_runtime.current_actor = actor;
        }
        u_mutex_unlock(&rt_state.lock);

        u_actor_frame_t frame;
        frame.actor = actor;
        frame.prev = u_tls_get_actor_stack();
        u_tls_set_actor_stack(&frame);

        if (msg.type == U_MSG_CALL_SYNC) {
            u_sync_call_t* req = (u_sync_call_t*)msg.data.pointer;
            void* reply = NULL;
            bool ok = false;
            if (req && call_handler) {
                reply = call_handler(user_data, req->msg_type, req->payload);
                ok = true;
            }
            u_tls_set_actor_stack(frame.prev);

            u_mutex_lock(&rt_state.lock);
            if (req) {
                req->reply = reply;
                req->ok = ok;
                req->done = true;
                if (rt_state.help_waiters > 0) {
                    u_cond_broadcast(&rt_state.help_cv);
                }
                u_sync_call_release_locked(req);
            }
        } else {
            if (send_handler) {
                send_handler(actor, msg);
            }
            u_tls_set_actor_stack(frame.prev);

            u_mutex_lock(&rt_state.lock);
        }

        if (cooperative) {
            u_runtime.current_actor = prev_current;
        }
        u_runtime_finish_work_locked(actor);
        return true;
    }

    // U_WORK_ASYNC
    void* (*fn)(void*) = task->fn;
    void* arg = task->arg;
    u_future_t* fut = task->fut;
    free(task);
    u_mutex_unlock(&rt_state.lock);

    void* result = fn(arg);

    u_mutex_lock(&rt_state.lock);
    u_future_resolve_locked(fut, result);
    u_future_release_locked(fut);
    u_runtime_finish_async_locked();
    return true;
}

static void u_worker_loop(void* unused) {
    (void)unused;
    u_mutex_lock(&rt_state.lock);
    for (;;) {
        if (u_runtime_execute_one_locked()) {
            continue;
        }

        if (rt_state.shutdown_requested) {
            break;
        }

        u_cond_wait(&rt_state.work_cv, &rt_state.lock);
    }
    u_mutex_unlock(&rt_state.lock);
}

// ============================================================================
// Mailbox Operations (Thread-Safe Bounded MPSC Ring Buffer)
// ============================================================================

bool u_mailbox_init(u_mailbox_t* mb, size_t capacity) {
    if (!mb || capacity == 0 || capacity > U_ACTOR_MAX_MAILBOX_SIZE) {
        return false;
    }

    u_message_t* messages = (u_message_t*)calloc(capacity, sizeof(u_message_t));
    if (!messages) {
        return false;
    }

    u_mutex_t* lock = u_mutex_create();
    if (!lock) {
        free(messages);
        return false;
    }

    mb->messages = messages;
    mb->capacity = capacity;
    mb->head = 0;
    mb->tail = 0;
    mb->count = 0;
    mb->lock = lock;
    return true;
}

void u_mailbox_deinit(u_mailbox_t* mb) {
    if (!mb) {
        return;
    }

    u_mutex_t* lock = mb->lock;
    if (lock) {
        u_mutex_lock(lock);
    }

    if (mb->messages) {
        free(mb->messages);
        mb->messages = NULL;
    }
    mb->capacity = 0;
    mb->head = 0;
    mb->tail = 0;
    mb->count = 0;
    mb->lock = NULL;

    if (lock) {
        u_mutex_unlock(lock);
        u_mutex_destroy(lock);
    }
}

bool u_mailbox_send(u_mailbox_t* mb, u_message_t msg) {
    if (!mb) {
        return false;
    }

    u_mutex_t* lock = mb->lock;
    if (lock) {
        u_mutex_lock(lock);
    }

    if (!mb->messages || mb->capacity == 0 || mb->count >= mb->capacity) {
        if (lock) {
            u_mutex_unlock(lock);
        }
        return false;
    }

    mb->messages[mb->tail] = msg;
    mb->tail = (mb->tail + 1) % mb->capacity;
    mb->count++;

    if (lock) {
        u_mutex_unlock(lock);
    }
    return true;
}

bool u_mailbox_recv(u_mailbox_t* mb, u_message_t* msg) {
    if (!mb || !msg) {
        return false;
    }

    u_mutex_t* lock = mb->lock;
    if (lock) {
        u_mutex_lock(lock);
    }

    if (!mb->messages || mb->capacity == 0 || mb->count == 0) {
        if (lock) {
            u_mutex_unlock(lock);
        }
        return false;
    }

    *msg = mb->messages[mb->head];
    mb->head = (mb->head + 1) % mb->capacity;
    mb->count--;

    if (lock) {
        u_mutex_unlock(lock);
    }
    return true;
}

bool u_mailbox_is_empty(u_mailbox_t* mb) {
    if (!mb) {
        return true;
    }

    u_mutex_t* lock = mb->lock;
    if (lock) {
        u_mutex_lock(lock);
    }

    bool empty = (!mb->messages || mb->capacity == 0 || mb->count == 0);

    if (lock) {
        u_mutex_unlock(lock);
    }
    return empty;
}

bool u_mailbox_is_full(u_mailbox_t* mb) {
    if (!mb) {
        return true;
    }

    u_mutex_t* lock = mb->lock;
    if (lock) {
        u_mutex_lock(lock);
    }

    bool full = (!mb->messages || mb->capacity == 0 || mb->count >= mb->capacity);

    if (lock) {
        u_mutex_unlock(lock);
    }
    return full;
}

size_t u_mailbox_len(u_mailbox_t* mb) {
    if (!mb) {
        return 0;
    }

    u_mutex_t* lock = mb->lock;
    if (lock) {
        u_mutex_lock(lock);
    }

    size_t len = (mb->messages && mb->capacity > 0) ? mb->count : 0;

    if (lock) {
        u_mutex_unlock(lock);
    }
    return len;
}

// ============================================================================
// Runtime Lifecycle, Worker Pool & Telemetry
// ============================================================================

static void u_runtime_start_workers_locked(void) {
    if (rt_state.workers_running) {
        return;
    }

    size_t n = rt_state.configured_workers;
    if (n == 0) {
        n = u_default_worker_count();
        rt_state.configured_workers = n;
    }

    u_thread_t* workers = (u_thread_t*)calloc(n, sizeof(u_thread_t));
    if (!workers) {
        return;
    }

    rt_state.shutdown_requested = false;
    rt_state.workers = workers;
    rt_state.worker_count = 0;
    rt_state.workers_running = true;

    for (size_t i = 0; i < n; i++) {
        if (u_thread_create(&workers[rt_state.worker_count], u_worker_loop, NULL)) {
            rt_state.worker_count++;
        }
    }

    if (rt_state.worker_count == 0) {
        free(workers);
        rt_state.workers = NULL;
        rt_state.workers_running = false;
    } else if (u_runtime.ready_queue_head != NULL || rt_state.async_queue_head != NULL) {
        u_cond_broadcast(&rt_state.work_cv);
    }
}

void u_runtime_shutdown(void) {
    u_runtime_ensure_sync();

    u_thread_t* workers_to_join = NULL;
    size_t count_to_join = 0;

    u_mutex_lock(&rt_state.lock);
    if (rt_state.workers_running) {
        rt_state.shutdown_requested = true;
        u_cond_broadcast(&rt_state.work_cv);
        u_cond_broadcast(&rt_state.help_cv);
        workers_to_join = rt_state.workers;
        count_to_join = rt_state.worker_count;
        rt_state.workers = NULL;
        rt_state.worker_count = 0;
        rt_state.workers_running = false;
    }
    u_mutex_unlock(&rt_state.lock);

    for (size_t i = 0; i < count_to_join; i++) {
        u_thread_join(workers_to_join[i]);
    }
    if (workers_to_join) {
        free(workers_to_join);
    }

    u_mutex_lock(&rt_state.lock);
    for (size_t i = 0; i < U_ACTOR_MAX_ACTORS; i++) {
        u_actor_t* slot = &u_runtime.actors[i];
        if (slot->occupied || slot->mailbox.messages || slot->mailbox.lock) {
            (void)u_mailbox_drain_and_fail_sync_calls_locked(&slot->mailbox);
            u_mailbox_deinit(&slot->mailbox);
        }
        memset(slot, 0, sizeof(*slot));
        slot->state = U_ACTOR_TERMINATED;
    }

    while (rt_state.async_queue_head != NULL) {
        u_async_task_t* task = rt_state.async_queue_head;
        rt_state.async_queue_head = task->next;
        u_future_resolve_locked(task->fut, NULL);
        u_future_release_locked(task->fut);
        free(task);
    }
    rt_state.async_queue_tail = NULL;

    u_runtime.actor_count = 0;
    u_runtime.ready_queue_head = NULL;
    u_runtime.ready_queue_tail = NULL;
    u_runtime.current_actor = NULL;
    rt_state.pending_messages = 0;
    rt_state.active_handlers = 0;
    rt_state.pending_async_tasks = 0;
    rt_state.active_async_tasks = 0;
    rt_state.shutdown_requested = false;
    u_cond_broadcast(&rt_state.drain_cv);
    u_cond_broadcast(&rt_state.help_cv);
    u_mutex_unlock(&rt_state.lock);
}

void u_runtime_init(void) {
    u_runtime_ensure_sync();
    u_runtime_shutdown();

    u_mutex_lock(&rt_state.lock);
    memset(&u_runtime, 0, sizeof(u_runtime));
    for (size_t i = 0; i < U_ACTOR_MAX_ACTORS; i++) {
        u_runtime.actors[i].state = U_ACTOR_TERMINATED;
        u_runtime.actors[i].occupied = false;
    }
    u_runtime.next_actor_id = 1;
    rt_state.configured_workers = 0;
    rt_state.pending_messages = 0;
    rt_state.active_handlers = 0;
    rt_state.pending_async_tasks = 0;
    rt_state.active_async_tasks = 0;
    rt_state.messages_processed = 0;
    rt_state.futures_completed = 0;
    rt_state.shutdown_requested = false;
    u_mutex_unlock(&rt_state.lock);
}

void u_runtime_start_workers(void) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    u_runtime_start_workers_locked();
    u_mutex_unlock(&rt_state.lock);
}

void u_runtime_init_threads(size_t num_workers) {
    u_runtime_init();

    u_mutex_lock(&rt_state.lock);
    rt_state.configured_workers = (num_workers > 0) ? num_workers : u_default_worker_count();
    u_runtime_start_workers_locked();
    u_mutex_unlock(&rt_state.lock);
}

void u_runtime_drain(void) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);

    if (!rt_state.workers_running) {
        u_mutex_unlock(&rt_state.lock);
        u_runtime_run();
        return;
    }

    while (!u_runtime_is_idle_locked() && !rt_state.shutdown_requested) {
        u_cond_wait(&rt_state.drain_cv, &rt_state.lock);
    }

    u_mutex_unlock(&rt_state.lock);
}

void u_runtime_get_stats(u_runtime_stats_t* out_stats) {
    if (!out_stats) {
        return;
    }
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    out_stats->active_actors = u_runtime.actor_count;
    out_stats->messages_processed = rt_state.messages_processed;
    out_stats->futures_completed = rt_state.futures_completed;
    out_stats->worker_threads = (uint32_t)rt_state.worker_count;
    u_mutex_unlock(&rt_state.lock);
}

// ============================================================================
// Actor Management (with Slot Recycling)
// ============================================================================

static u_actor_t* u_actor_spawn_internal(
    const char* name,
    u_actor_handler_t send_handler,
    u_actor_call_handler_t call_handler,
    void* user_data
) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);

    // Find a free or recycled slot across the entire actor table
    u_actor_t* actor = NULL;
    for (size_t i = 0; i < U_ACTOR_MAX_ACTORS; i++) {
        u_actor_t* candidate = &u_runtime.actors[i];
        if (!candidate->occupied && !candidate->running && !candidate->in_queue) {
            actor = candidate;
            break;
        }
    }

    if (!actor) {
        u_mutex_unlock(&rt_state.lock);
        return NULL;
    }

    if (!u_mailbox_init(&actor->mailbox, U_ACTOR_DEFAULT_MAILBOX_SIZE)) {
        u_mutex_unlock(&rt_state.lock);
        return NULL;
    }

    u_actor_id_t id = u_runtime.next_actor_id++;
    if (id == 0) {
        id = u_runtime.next_actor_id++;
    }

    actor->id = id;
    actor->name = name ? name : "anonymous";
    actor->state = U_ACTOR_RUNNING;
    actor->handler = send_handler;
    actor->call_handler = call_handler;
    actor->user_data = user_data;
    actor->next = NULL;
    actor->occupied = true;
    actor->in_queue = false;
    actor->running = false;
    actor->terminate_pending = false;
    actor->cancelled = 0;

    u_runtime.actor_count++;

    u_mutex_unlock(&rt_state.lock);
    return actor;
}

u_actor_t* u_actor_spawn(const char* name, void (*handler)(u_actor_t*, u_message_t), void* user_data) {
    return u_actor_spawn_internal(name, handler, NULL, user_data);
}

u_actor_id_t u_actor_spawn_with_reply(
    void* initial_state,
    u_actor_handler_t send_handler,
    u_actor_call_handler_t call_handler
) {
    u_actor_t* actor = u_actor_spawn_internal("reply_actor", send_handler, call_handler, initial_state);
    return actor ? actor->id : 0;
}

void u_actor_terminate(u_actor_t* actor) {
    if (!actor) {
        return;
    }
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);

    if (!actor->occupied || actor->state == U_ACTOR_TERMINATED) {
        u_mutex_unlock(&rt_state.lock);
        return;
    }

    actor->state = U_ACTOR_TERMINATED;
    u_ready_queue_remove_locked(actor);

    if (actor->running) {
        // Defer mailbox teardown and slot reclamation until the in-flight handler returns
        actor->terminate_pending = true;
    } else {
        u_actor_finalize_slot_locked(actor);
        if (u_runtime_is_idle_locked()) {
            u_cond_broadcast(&rt_state.drain_cv);
        }
    }

    u_mutex_unlock(&rt_state.lock);
}

void u_actor_cancel(u_actor_t* actor) {
    if (!actor) {
        return;
    }
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    if (actor->occupied && actor->state != U_ACTOR_TERMINATED) {
        actor->cancelled = 1;
        u_cond_broadcast(&rt_state.help_cv);
        u_cond_broadcast(&rt_state.work_cv);
    }
    u_mutex_unlock(&rt_state.lock);
}

int u_actor_is_cancelled(u_actor_t* actor) {
    if (!actor) {
        return 0;
    }
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    int cancelled = actor->cancelled;
    u_mutex_unlock(&rt_state.lock);
    return cancelled;
}

static u_actor_t* u_actor_find_locked(u_actor_id_t id) {
    if (id == 0) {
        return NULL;
    }
    for (size_t i = 0; i < U_ACTOR_MAX_ACTORS; i++) {
        u_actor_t* a = &u_runtime.actors[i];
        if (a->occupied && a->state != U_ACTOR_TERMINATED && !a->terminate_pending && a->id == id) {
            return a;
        }
    }
    return NULL;
}

u_actor_t* u_actor_find(u_actor_id_t id) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    u_actor_t* found = u_actor_find_locked(id);
    u_mutex_unlock(&rt_state.lock);
    return found;
}

// ============================================================================
// Message Passing & Synchronous Request-Reply
// ============================================================================

static bool u_actor_send_locked(u_actor_t* actor, u_message_t msg) {
    if (!actor || !actor->occupied || actor->state == U_ACTOR_TERMINATED ||
        actor->terminate_pending) {
        return false;
    }

    if (!u_mailbox_send(&actor->mailbox, msg)) {
        return false;
    }

    rt_state.pending_messages++;
    if (actor->state == U_ACTOR_WAITING) {
        actor->state = U_ACTOR_RUNNING;
    }

    if (!actor->in_queue && !actor->running) {
        u_ready_queue_push_locked(actor);
        u_runtime_notify_work_locked();
    }

    return true;
}

bool u_actor_send(u_actor_t* actor, u_message_t msg) {
    if (!actor) {
        return false;
    }
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    bool ok = u_actor_send_locked(actor, msg);
    u_mutex_unlock(&rt_state.lock);
    return ok;
}

bool u_actor_send_by_id(u_actor_id_t actor_id, u_message_t msg) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    u_actor_t* actor = u_actor_find_locked(actor_id);
    bool ok = actor ? u_actor_send_locked(actor, msg) : false;
    u_mutex_unlock(&rt_state.lock);
    return ok;
}

int u_actor_send_timeout_ms(u_actor_t* actor, int32_t msg_id, void* payload, uint64_t timeout_ms) {
    if (!actor) {
        return -1;
    }

    u_runtime_ensure_sync();

    u_message_t msg;
    memset(&msg, 0, sizeof(msg));
    msg.type = U_MSG_CUSTOM;
    memcpy(msg.data.custom, &msg_id, sizeof(msg_id));
    memcpy(msg.data.custom + sizeof(msg_id), &payload, sizeof(payload));

    u_deadline_t dl;
    u_deadline_init(&dl, timeout_ms);

    u_mutex_lock(&rt_state.lock);
    for (;;) {
        if (!actor->occupied || actor->state == U_ACTOR_TERMINATED ||
            actor->terminate_pending || actor->cancelled) {
            u_mutex_unlock(&rt_state.lock);
            return -1;
        }
        if (u_actor_send_locked(actor, msg)) {
            u_mutex_unlock(&rt_state.lock);
            return 0;
        }
        if (timeout_ms == 0 || u_deadline_expired(&dl)) {
            u_mutex_unlock(&rt_state.lock);
            return -2;
        }

        rt_state.help_waiters++;
        rt_state.full_mailbox_waiters++;
        (void)u_cond_timedwait(&rt_state.help_cv, &rt_state.lock, &dl);
        rt_state.full_mailbox_waiters--;
        rt_state.help_waiters--;
    }
}

int u_actor_call_timeout_ms(
    u_actor_t* actor,
    int32_t msg_id,
    void* payload,
    void** out_reply,
    uint64_t timeout_ms
) {
    if (!actor) {
        return -1;
    }

    u_runtime_ensure_sync();

    u_sync_call_t* req = (u_sync_call_t*)calloc(1, sizeof(u_sync_call_t));
    if (!req) {
        return -1;
    }
    req->msg_type = msg_id;
    req->payload = payload;
    req->reply = NULL;
    req->ok = false;
    req->done = false;
    req->refcount = 2; // Caller + enqueued mailbox message

    u_message_t msg;
    memset(&msg, 0, sizeof(msg));
    msg.type = U_MSG_CALL_SYNC;
    msg.data.pointer = req;

    u_deadline_t dl;
    u_deadline_init(&dl, timeout_ms);

    u_mutex_lock(&rt_state.lock);

    // Phase 1: enqueue onto actor's mailbox with deadline
    for (;;) {
        if (!actor->occupied || actor->state == U_ACTOR_TERMINATED ||
            actor->terminate_pending || actor->cancelled ||
            actor->call_handler == NULL) {
            free(req);
            u_mutex_unlock(&rt_state.lock);
            return -1;
        }
        if (u_is_actor_on_current_thread(actor)) {
            // Re-entrant self/cycle synchronous call on the same thread would deadlock
            free(req);
            u_mutex_unlock(&rt_state.lock);
            return -1;
        }
        if (u_actor_send_locked(actor, msg)) {
            break;
        }
        if (timeout_ms == 0 || u_deadline_expired(&dl)) {
            free(req);
            u_mutex_unlock(&rt_state.lock);
            return -2;
        }

        rt_state.help_waiters++;
        rt_state.full_mailbox_waiters++;
        (void)u_cond_timedwait(&rt_state.help_cv, &rt_state.lock, &dl);
        rt_state.full_mailbox_waiters--;
        rt_state.help_waiters--;
    }

    // Phase 2: wait for synchronous reply until done, cancelled/closed, or timeout
    while (!req->done) {
        if (!actor->occupied || actor->state == U_ACTOR_TERMINATED ||
            actor->terminate_pending || actor->cancelled) {
            u_sync_call_release_locked(req);
            u_mutex_unlock(&rt_state.lock);
            return -1;
        }
        if (timeout_ms == 0 || u_deadline_expired(&dl)) {
            u_sync_call_release_locked(req);
            u_mutex_unlock(&rt_state.lock);
            return -2;
        }

        rt_state.help_waiters++;
        (void)u_cond_timedwait(&rt_state.help_cv, &rt_state.lock, &dl);
        rt_state.help_waiters--;
    }

    bool ok = req->ok;
    void* reply = req->reply;
    u_sync_call_release_locked(req);
    u_mutex_unlock(&rt_state.lock);

    if (ok) {
        if (out_reply != NULL) {
            *out_reply = reply;
        }
        return 0;
    }
    return -1;
}

bool u_actor_call_sync(u_actor_id_t target, int32_t msg_type, void* payload, void** out_reply) {
    if (target == 0) {
        return false;
    }

    u_runtime_ensure_sync();

    u_sync_call_t* req = (u_sync_call_t*)calloc(1, sizeof(u_sync_call_t));
    if (!req) {
        return false;
    }
    req->msg_type = msg_type;
    req->payload = payload;
    req->reply = NULL;
    req->ok = false;
    req->done = false;
    req->refcount = 2; // Caller + enqueued mailbox message

    u_message_t msg;
    memset(&msg, 0, sizeof(msg));
    msg.type = U_MSG_CALL_SYNC;
    msg.data.pointer = req;

    u_mutex_lock(&rt_state.lock);

    // Enqueue onto target actor's FIFO mailbox (helping drain if momentarily full)
    bool enqueued = false;
    for (;;) {
        u_actor_t* actor = u_actor_find_locked(target);
        if (!actor || actor->call_handler == NULL) {
            break;
        }
        if (u_is_actor_on_current_thread(actor)) {
            // Re-entrant self/cycle synchronous call on the same thread would deadlock
            break;
        }
        if (u_actor_send_locked(actor, msg)) {
            enqueued = true;
            break;
        }

        // Mailbox is momentarily full: help execute pending work before waiting
        if (u_runtime_execute_one_locked()) {
            continue;
        }

        if (!rt_state.workers_running && rt_state.active_handlers == 0 &&
            rt_state.active_async_tasks == 0) {
            break;
        }

        rt_state.help_waiters++;
        rt_state.full_mailbox_waiters++;
        u_cond_wait(&rt_state.help_cv, &rt_state.lock);
        rt_state.full_mailbox_waiters--;
        rt_state.help_waiters--;
    }

    if (!enqueued) {
        free(req);
        u_mutex_unlock(&rt_state.lock);
        return false;
    }

    // Cooperatively help execute queued work while waiting for the synchronous reply
    while (!req->done) {
        if (u_runtime_execute_one_locked()) {
            continue;
        }
        if (req->done) {
            break;
        }
        if (!rt_state.workers_running && rt_state.active_handlers == 0 &&
            rt_state.active_async_tasks == 0 && u_runtime.ready_queue_head == NULL &&
            rt_state.async_queue_head == NULL) {
            break;
        }
        rt_state.help_waiters++;
        u_cond_wait(&rt_state.help_cv, &rt_state.lock);
        rt_state.help_waiters--;
    }

    bool ok = req->done && req->ok;
    void* reply = req->reply;
    u_sync_call_release_locked(req);
    u_mutex_unlock(&rt_state.lock);

    if (ok && out_reply != NULL) {
        *out_reply = reply;
    }
    return ok;
}

u_message_t u_actor_receive(u_actor_t* actor) {
    u_message_t msg;
    memset(&msg, 0, sizeof(msg));
    if (!actor) {
        return msg;
    }

    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    if (actor->occupied && actor->state != U_ACTOR_TERMINATED) {
        if (u_mailbox_recv(&actor->mailbox, &msg)) {
            if (rt_state.pending_messages > 0) {
                rt_state.pending_messages--;
            }
            rt_state.messages_processed++;
            if (rt_state.full_mailbox_waiters > 0) {
                u_cond_broadcast(&rt_state.help_cv);
            }
            if (u_runtime_is_idle_locked()) {
                u_cond_broadcast(&rt_state.drain_cv);
            }
        }
    }
    u_mutex_unlock(&rt_state.lock);
    return msg;
}

bool u_actor_has_messages(u_actor_t* actor) {
    if (!actor) {
        return false;
    }
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    bool has = actor->occupied && actor->state != U_ACTOR_TERMINATED &&
               !u_mailbox_is_empty(&actor->mailbox);
    u_mutex_unlock(&rt_state.lock);
    return has;
}

// ============================================================================
// Scheduler (Cooperative & Multi-Threaded Compatible)
// ============================================================================

u_actor_t* u_runtime_next_actor(void) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);

    while (u_runtime.ready_queue_head != NULL) {
        u_actor_t* actor = u_ready_queue_pop_locked();
        if (actor && actor->occupied && actor->state == U_ACTOR_RUNNING &&
            !actor->terminate_pending && !actor->running &&
            !u_mailbox_is_empty(&actor->mailbox)) {
            u_runtime.current_actor = actor;
            u_mutex_unlock(&rt_state.lock);
            return actor;
        }
    }

    u_runtime.current_actor = NULL;
    u_mutex_unlock(&rt_state.lock);
    return NULL;
}

void u_runtime_step(void) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    (void)u_runtime_execute_one_locked();
    u_mutex_unlock(&rt_state.lock);
}

void u_runtime_run(void) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);

    if (rt_state.workers_running) {
        u_mutex_unlock(&rt_state.lock);
        u_runtime_drain();
        return;
    }

    while (u_runtime_execute_one_locked()) {
        // Drain all queued actor messages and async tasks cooperatively
    }

    u_mutex_unlock(&rt_state.lock);
}

void u_runtime_yield(void) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    bool threaded = rt_state.workers_running;
    if (!threaded && u_runtime.current_actor) {
        u_actor_t* actor = u_runtime.current_actor;
        if (actor->occupied && actor->state == U_ACTOR_RUNNING &&
            !actor->terminate_pending && !u_mailbox_is_empty(&actor->mailbox)) {
            u_ready_queue_push_locked(actor);
        }
        u_runtime.current_actor = NULL;
    }
    u_mutex_unlock(&rt_state.lock);

    if (threaded) {
        u_thread_yield();
    }
}

// ============================================================================
// Futures & Async/Await Primitives (Worker-Pooled + Help-While-Waiting)
// ============================================================================

u_future_t* u_future_create(void) {
    u_future_t* fut = (u_future_t*)calloc(1, sizeof(u_future_t));
    if (!fut) {
        return NULL;
    }
    fut->value = NULL;
    fut->resolved = false;
    fut->refcount = 1;
    return fut;
}

void u_future_resolve(u_future_t* fut, void* value) {
    if (!fut) {
        return;
    }
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    u_future_resolve_locked(fut, value);
    u_mutex_unlock(&rt_state.lock);
}

void* u_future_await(u_future_t* fut) {
    if (!fut) {
        return NULL;
    }
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    u_future_retain_locked(fut);

    while (!fut->resolved) {
        if (u_runtime_execute_one_locked()) {
            continue;
        }
        if (fut->resolved) {
            break;
        }
        rt_state.help_waiters++;
        u_cond_wait(&rt_state.help_cv, &rt_state.lock);
        rt_state.help_waiters--;
    }

    void* result = fut->value;
    u_future_release_locked(fut);
    u_mutex_unlock(&rt_state.lock);
    return result;
}

bool u_future_is_ready(u_future_t* fut) {
    if (!fut) {
        return false;
    }
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    bool ready = fut->resolved;
    u_mutex_unlock(&rt_state.lock);
    return ready;
}

void u_future_destroy(u_future_t* fut) {
    if (!fut) {
        return;
    }
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    u_future_release_locked(fut);
    u_mutex_unlock(&rt_state.lock);
}

u_future_t* u_async_spawn(void* (*fn)(void*), void* arg) {
    if (!fn) {
        return NULL;
    }

    u_runtime_ensure_sync();

    u_future_t* fut = u_future_create();
    if (!fut) {
        return NULL;
    }

    u_async_task_t* task = (u_async_task_t*)malloc(sizeof(u_async_task_t));
    if (!task) {
        u_future_destroy(fut);
        return NULL;
    }

    task->fn = fn;
    task->arg = arg;
    task->fut = fut;
    task->next = NULL;

    u_mutex_lock(&rt_state.lock);
    // Bound queued + in-flight async tasks; run inline (caller-runs fallback) when saturated
    if (rt_state.pending_async_tasks >= U_ASYNC_QUEUE_MAX) {
        u_mutex_unlock(&rt_state.lock);
        void* result = fn(arg);
        free(task);
        u_mutex_lock(&rt_state.lock);
        u_future_resolve_locked(fut, result);
        u_mutex_unlock(&rt_state.lock);
        return fut;
    }

    u_future_retain_locked(fut);
    u_async_queue_push_locked(task);

    // Auto-initialize the worker pool on first async task if not running
    if (!rt_state.workers_running && !rt_state.shutdown_requested) {
        u_runtime_start_workers_locked();
    }

    u_runtime_notify_work_locked();
    u_mutex_unlock(&rt_state.lock);

    return fut;
}

// ============================================================================
// Message Helpers
// ============================================================================

u_message_t u_msg_integer(int32_t value) {
    u_message_t msg;
    memset(&msg, 0, sizeof(msg));
    msg.type = U_MSG_INTEGER;
    msg.data.integer = value;
    return msg;
}

u_message_t u_msg_string(const char* value) {
    u_message_t msg;
    memset(&msg, 0, sizeof(msg));
    msg.type = U_MSG_STRING;
    msg.data.string = value;
    return msg;
}

u_message_t u_msg_pointer(void* value) {
    u_message_t msg;
    memset(&msg, 0, sizeof(msg));
    msg.type = U_MSG_POINTER;
    msg.data.pointer = value;
    return msg;
}
