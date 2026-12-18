// actor_runtime.c — U Multi-Threaded Actor & Async Future Runtime Implementation
// MIT License — Copyright (c) 2025 Webcien and U contributors
//
// Portable C99 multi-threaded actor & async/await runtime (zero external deps):
// - Portable synchronization layer: Win32 (CRITICAL_SECTION / CONDITION_VARIABLE /
//   CreateThread / Interlocked*) and POSIX (pthread_mutex_t / pthread_cond_t / pthread_t)
// - Thread-safe bounded MPSC ring-buffer mailboxes (NULL-safe, zero div-by-zero)
// - Slot recycling for terminated actors
// - Multi-threaded worker pool with strict per-actor single-message-at-a-time isolation
// - Condition-variable-based u_runtime_drain() (zero busy-spinning)
// - Reference-counted u_future_t & u_async_spawn() primitives for async/await

#ifndef _WIN32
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
#include <pthread.h>
#include <sched.h>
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

static void u_cond_deinit(u_cond_t* cv) {
#ifdef _WIN32
    (void)cv;
#else
    pthread_cond_destroy(&cv->cv);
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

static bool u_thread_spawn_detached(void (*fn)(void*), void* arg) {
    u_thread_t t;
    if (!u_thread_create(&t, fn, arg)) {
        return false;
    }
#ifdef _WIN32
    CloseHandle(t.handle);
#else
    pthread_detach(t.handle);
#endif
    return true;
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
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    if (n > 0) {
        count = (size_t)n;
    }
#endif
    if (count < 1) {
        count = 1;
    } else if (count > 64) {
        count = 64;
    }
    return count;
}

#ifdef _WIN32
typedef volatile LONG u_atomic_long_t;

static long u_atomic_inc(u_atomic_long_t* v) {
    return (long)InterlockedIncrement(v);
}

static long u_atomic_dec(u_atomic_long_t* v) {
    return (long)InterlockedDecrement(v);
}
#endif

// ============================================================================
// Global Runtime State
// ============================================================================

u_runtime_t u_runtime;

typedef struct {
    bool sync_initialized;
    u_mutex_t lock;
    u_cond_t work_cv;
    u_cond_t drain_cv;

    u_thread_t* workers;
    size_t configured_workers;
    size_t worker_count;
    bool workers_running;
    bool shutdown_requested;

    size_t pending_messages;
    size_t active_handlers;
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
    rt_state.sync_initialized = true;
}

static void u_runtime_ensure_sync(void) {
    pthread_once(&rt_init_once, u_runtime_init_sync_cb);
}
#endif

// ============================================================================
// Internal Ready Queue Helpers (caller MUST hold rt_state.lock)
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

static void u_actor_finalize_slot_locked(u_actor_t* actor) {
    size_t dropped = u_mailbox_len(&actor->mailbox);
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
    actor->user_data = NULL;
    actor->next = NULL;
    actor->state = U_ACTOR_TERMINATED;
    actor->occupied = false;
    actor->in_queue = false;
    actor->running = false;
    actor->terminate_pending = false;
    if (u_runtime.actor_count > 0) {
        u_runtime.actor_count--;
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
    actor->running = false;

    if (actor->terminate_pending || actor->state == U_ACTOR_TERMINATED) {
        u_actor_finalize_slot_locked(actor);
    } else if (actor->occupied && !u_mailbox_is_empty(&actor->mailbox)) {
        u_ready_queue_push_locked(actor);
        if (rt_state.workers_running) {
            u_cond_signal(&rt_state.work_cv);
        }
    }

    if (rt_state.pending_messages == 0 && rt_state.active_handlers == 0) {
        u_cond_broadcast(&rt_state.drain_cv);
    }
}

static void u_worker_loop(void* unused) {
    (void)unused;
    u_mutex_lock(&rt_state.lock);
    for (;;) {
        u_actor_t* actor = NULL;
        u_message_t msg;
        memset(&msg, 0, sizeof(msg));

        if (u_runtime_claim_work_locked(&actor, &msg)) {
            void (*handler)(u_actor_t*, u_message_t) = actor->handler;
            u_mutex_unlock(&rt_state.lock);

            if (handler) {
                handler(actor, msg);
            }

            u_mutex_lock(&rt_state.lock);
            u_runtime_finish_work_locked(actor);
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
// Runtime Lifecycle & Worker Pool
// ============================================================================

void u_runtime_shutdown(void) {
    u_runtime_ensure_sync();

    u_thread_t* workers_to_join = NULL;
    size_t count_to_join = 0;

    u_mutex_lock(&rt_state.lock);
    if (rt_state.workers_running) {
        rt_state.shutdown_requested = true;
        u_cond_broadcast(&rt_state.work_cv);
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
            u_mailbox_deinit(&slot->mailbox);
        }
        memset(slot, 0, sizeof(*slot));
        slot->state = U_ACTOR_TERMINATED;
    }
    u_runtime.actor_count = 0;
    u_runtime.ready_queue_head = NULL;
    u_runtime.ready_queue_tail = NULL;
    u_runtime.current_actor = NULL;
    rt_state.pending_messages = 0;
    rt_state.active_handlers = 0;
    rt_state.shutdown_requested = false;
    u_cond_broadcast(&rt_state.drain_cv);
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
    rt_state.shutdown_requested = false;
    u_mutex_unlock(&rt_state.lock);
}

void u_runtime_start_workers(void) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);

    if (rt_state.workers_running) {
        u_mutex_unlock(&rt_state.lock);
        return;
    }

    size_t n = rt_state.configured_workers;
    if (n == 0) {
        n = u_default_worker_count();
        rt_state.configured_workers = n;
    }

    u_thread_t* workers = (u_thread_t*)calloc(n, sizeof(u_thread_t));
    if (!workers) {
        u_mutex_unlock(&rt_state.lock);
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
    } else if (u_runtime.ready_queue_head != NULL) {
        u_cond_broadcast(&rt_state.work_cv);
    }

    u_mutex_unlock(&rt_state.lock);
}

void u_runtime_init_threads(size_t num_workers) {
    u_runtime_init();

    u_mutex_lock(&rt_state.lock);
    rt_state.configured_workers = (num_workers > 0) ? num_workers : u_default_worker_count();
    u_mutex_unlock(&rt_state.lock);

    u_runtime_start_workers();
}

void u_runtime_drain(void) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);

    if (!rt_state.workers_running) {
        u_mutex_unlock(&rt_state.lock);
        u_runtime_run();
        return;
    }

    while ((rt_state.pending_messages > 0 || rt_state.active_handlers > 0) &&
           !rt_state.shutdown_requested) {
        u_cond_wait(&rt_state.drain_cv, &rt_state.lock);
    }

    u_mutex_unlock(&rt_state.lock);
}

// ============================================================================
// Actor Management (with Slot Recycling)
// ============================================================================

u_actor_t* u_actor_spawn(const char* name, void (*handler)(u_actor_t*, u_message_t), void* user_data) {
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

    uint32_t id = u_runtime.next_actor_id++;
    if (id == 0) {
        id = u_runtime.next_actor_id++;
    }

    actor->id = id;
    actor->name = name ? name : "anonymous";
    actor->state = U_ACTOR_RUNNING;
    actor->handler = handler;
    actor->user_data = user_data;
    actor->next = NULL;
    actor->occupied = true;
    actor->in_queue = false;
    actor->running = false;
    actor->terminate_pending = false;

    u_runtime.actor_count++;

    u_mutex_unlock(&rt_state.lock);
    return actor;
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
        if (rt_state.pending_messages == 0 && rt_state.active_handlers == 0) {
            u_cond_broadcast(&rt_state.drain_cv);
        }
    }

    u_mutex_unlock(&rt_state.lock);
}

static u_actor_t* u_actor_find_locked(uint32_t id) {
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

u_actor_t* u_actor_find(uint32_t id) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    u_actor_t* found = u_actor_find_locked(id);
    u_mutex_unlock(&rt_state.lock);
    return found;
}

// ============================================================================
// Message Passing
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
        if (rt_state.workers_running) {
            u_cond_signal(&rt_state.work_cv);
        }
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

bool u_actor_send_by_id(uint32_t actor_id, u_message_t msg) {
    u_runtime_ensure_sync();
    u_mutex_lock(&rt_state.lock);
    u_actor_t* actor = u_actor_find_locked(actor_id);
    bool ok = actor ? u_actor_send_locked(actor, msg) : false;
    u_mutex_unlock(&rt_state.lock);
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
            if (rt_state.pending_messages == 0 && rt_state.active_handlers == 0) {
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

    u_actor_t* actor = NULL;
    u_message_t msg;
    memset(&msg, 0, sizeof(msg));

    if (u_runtime_claim_work_locked(&actor, &msg)) {
        void (*handler)(u_actor_t*, u_message_t) = actor->handler;
        u_runtime.current_actor = actor;
        u_mutex_unlock(&rt_state.lock);

        if (handler) {
            handler(actor, msg);
        }

        u_mutex_lock(&rt_state.lock);
        u_runtime.current_actor = NULL;
        u_runtime_finish_work_locked(actor);
    }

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

    for (;;) {
        u_actor_t* actor = NULL;
        u_message_t msg;
        memset(&msg, 0, sizeof(msg));

        if (!u_runtime_claim_work_locked(&actor, &msg)) {
            break;
        }

        void (*handler)(u_actor_t*, u_message_t) = actor->handler;
        u_runtime.current_actor = actor;
        u_mutex_unlock(&rt_state.lock);

        if (handler) {
            handler(actor, msg);
        }

        u_mutex_lock(&rt_state.lock);
        u_runtime.current_actor = NULL;
        u_runtime_finish_work_locked(actor);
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
// Futures & Async/Await Primitives
// ============================================================================

struct u_future {
    u_mutex_t lock;
    u_cond_t cv;
    void* value;
    bool resolved;
#ifdef _WIN32
    u_atomic_long_t refcount;
#else
    long refcount;
#endif
};

typedef struct {
    void* (*fn)(void*);
    void* arg;
    u_future_t* fut;
} u_async_task_t;

static void u_future_retain(u_future_t* fut) {
    if (!fut) {
        return;
    }
#ifdef _WIN32
    u_atomic_inc(&fut->refcount);
#else
    u_mutex_lock(&fut->lock);
    fut->refcount++;
    u_mutex_unlock(&fut->lock);
#endif
}

static void u_future_release(u_future_t* fut) {
    if (!fut) {
        return;
    }
#ifdef _WIN32
    if (u_atomic_dec(&fut->refcount) == 0) {
        u_cond_deinit(&fut->cv);
        u_mutex_deinit(&fut->lock);
        free(fut);
    }
#else
    u_mutex_lock(&fut->lock);
    long remaining = --fut->refcount;
    u_mutex_unlock(&fut->lock);
    if (remaining == 0) {
        u_cond_deinit(&fut->cv);
        u_mutex_deinit(&fut->lock);
        free(fut);
    }
#endif
}

u_future_t* u_future_create(void) {
    u_future_t* fut = (u_future_t*)calloc(1, sizeof(u_future_t));
    if (!fut) {
        return NULL;
    }
    u_mutex_init(&fut->lock);
    u_cond_init(&fut->cv);
    fut->value = NULL;
    fut->resolved = false;
    fut->refcount = 1;
    return fut;
}

void u_future_resolve(u_future_t* fut, void* value) {
    if (!fut) {
        return;
    }
    u_mutex_lock(&fut->lock);
    if (!fut->resolved) {
        fut->value = value;
        fut->resolved = true;
        u_cond_broadcast(&fut->cv);
    }
    u_mutex_unlock(&fut->lock);
}

void* u_future_await(u_future_t* fut) {
    if (!fut) {
        return NULL;
    }
    u_mutex_lock(&fut->lock);
    while (!fut->resolved) {
        u_cond_wait(&fut->cv, &fut->lock);
    }
    void* result = fut->value;
    u_mutex_unlock(&fut->lock);
    return result;
}

bool u_future_is_ready(u_future_t* fut) {
    if (!fut) {
        return false;
    }
    u_mutex_lock(&fut->lock);
    bool ready = fut->resolved;
    u_mutex_unlock(&fut->lock);
    return ready;
}

void u_future_destroy(u_future_t* fut) {
    u_future_release(fut);
}

static void u_async_task_runner(void* raw) {
    u_async_task_t* task = (u_async_task_t*)raw;
    void* (*fn)(void*) = task->fn;
    void* arg = task->arg;
    u_future_t* fut = task->fut;
    free(task);

    void* result = fn(arg);
    u_future_resolve(fut, result);
    u_future_release(fut);
}

u_future_t* u_async_spawn(void* (*fn)(void*), void* arg) {
    if (!fn) {
        return NULL;
    }

    u_future_t* fut = u_future_create();
    if (!fut) {
        return NULL;
    }

    u_async_task_t* task = (u_async_task_t*)malloc(sizeof(u_async_task_t));
    if (!task) {
        u_future_destroy(fut);
        return NULL;
    }

    u_future_retain(fut);
    task->fn = fn;
    task->arg = arg;
    task->fut = fut;

    if (!u_thread_spawn_detached(u_async_task_runner, task)) {
        free(task);
        u_future_release(fut);
        u_future_destroy(fut);
        return NULL;
    }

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
