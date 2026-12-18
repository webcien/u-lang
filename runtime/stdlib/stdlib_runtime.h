/* stdlib_runtime.h — U Language Standard Library C Runtime
 * MIT License — Copyright (c) 2025 Webcien and U contributors
 *
 * Provides real implementations for U standard library functions.
 * This is automatically compiled and linked by the U compiler.
 */

#ifndef U_STDLIB_RUNTIME_H
#define U_STDLIB_RUNTIME_H

#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdarg.h>
#include <time.h>
#include <sched.h>
#include <math.h>

/* ============================================================================
 * Type Definitions (matching U types)
 * ============================================================================ */

typedef int8_t  i8;
typedef int16_t i16;
typedef int32_t i32;
typedef int64_t i64;
typedef uint8_t  u8;
typedef uint16_t u16;
typedef uint32_t u32;
typedef uint64_t u64;
typedef float    f32;
typedef double   f64;
typedef char*    str;
typedef void*    ptr;
typedef _Bool    u_bool;

/* ============================================================================
 * Option<T> / Result<T, E>
 * ============================================================================ */

typedef struct {
    int64_t value;
    int is_some;
} U_Option;

typedef struct {
    int64_t value;
    int is_ok;
} U_Result;

/* ============================================================================
 * Vec<T> — Dynamic Array
 * ============================================================================ */

typedef struct {
    void* data;
    size_t len;
    size_t cap;
    size_t elem_size;
} U_Vec;

/* Create a new vector */
U_Vec* u_vec_new(size_t elem_size) {
    U_Vec* vec = (U_Vec*)malloc(sizeof(U_Vec));
    if (!vec) return NULL;
    vec->data = NULL;
    vec->len = 0;
    vec->cap = 0;
    vec->elem_size = elem_size;
    return vec;
}

/* Create vector with initial capacity */
U_Vec* u_vec_with_capacity(size_t elem_size, size_t cap) {
    U_Vec* vec = (U_Vec*)malloc(sizeof(U_Vec));
    if (!vec) return NULL;
    vec->data = cap > 0 ? malloc(cap * elem_size) : NULL;
    vec->len = 0;
    vec->cap = cap;
    vec->elem_size = elem_size;
    return vec;
}

/* Free vector and its data */
void u_vec_drop(U_Vec* vec) {
    if (vec) {
        free(vec->data);
        free(vec);
    }
}

/* Get length */
size_t u_vec_len(const U_Vec* vec) {
    return vec ? vec->len : 0;
}

/* Get capacity */
size_t u_vec_capacity(const U_Vec* vec) {
    return vec ? vec->cap : 0;
}

/* Check if empty */
bool u_vec_is_empty(const U_Vec* vec) {
    return vec ? vec->len == 0 : true;
}

/* Push element */
U_Vec* u_vec_push(U_Vec* vec, const void* elem) {
    if (!vec) return NULL;
    
    if (vec->len >= vec->cap) {
        size_t new_cap = vec->cap == 0 ? 4 : vec->cap * 2;
        void* new_data = realloc(vec->data, new_cap * vec->elem_size);
        if (!new_data) return NULL;
        vec->data = new_data;
        vec->cap = new_cap;
    }
    
    memcpy((char*)vec->data + vec->len * vec->elem_size, elem, vec->elem_size);
    vec->len++;
    return vec;
}

/* Pop element */
int u_vec_pop(U_Vec* vec, void* out_elem) {
    if (!vec || vec->len == 0) return -1;
    vec->len--;
    if (out_elem) {
        memcpy(out_elem, (char*)vec->data + vec->len * vec->elem_size, vec->elem_size);
    }
    return 0;
}

/* Get element pointer */
void* u_vec_get(const U_Vec* vec, size_t index) {
    if (!vec || index >= vec->len) return NULL;
    return (char*)vec->data + index * vec->elem_size;
}

/* Clear vector */
void u_vec_clear(U_Vec* vec) {
    if (vec) vec->len = 0;
}

/* ============================================================================
 * HashMap<K, V> — Hash Table (simplified string-key only for now)
 * ============================================================================ */

typedef struct U_HashMapEntry {
    char* key;
    void* value;
    struct U_HashMapEntry* next;
} U_HashMapEntry;

typedef struct {
    U_HashMapEntry** buckets;
    size_t num_buckets;
    size_t len;
    size_t value_size;
} U_HashMap;

static uint32_t u_hash_string(const char* s) {
    uint32_t hash = 5381;
    int c;
    while ((c = *s++))
        hash = ((hash << 5) + hash) + c; /* hash * 33 + c */
    return hash;
}

U_HashMap* u_hashmap_new(size_t value_size, size_t initial_buckets) {
    U_HashMap* map = (U_HashMap*)malloc(sizeof(U_HashMap));
    if (!map) return NULL;
    
    size_t buckets = initial_buckets ? initial_buckets : 16;
    map->buckets = (U_HashMapEntry**)calloc(buckets, sizeof(U_HashMapEntry*));
    if (!map->buckets) {
        free(map);
        return NULL;
    }
    map->num_buckets = buckets;
    map->len = 0;
    map->value_size = value_size;
    return map;
}

void u_hashmap_drop(U_HashMap* map) {
    if (!map) return;
    for (size_t i = 0; i < map->num_buckets; i++) {
        U_HashMapEntry* entry = map->buckets[i];
        while (entry) {
            U_HashMapEntry* next = entry->next;
            free(entry->key);
            free(entry->value);
            free(entry);
            entry = next;
        }
    }
    free(map->buckets);
    free(map);
}

size_t u_hashmap_len(const U_HashMap* map) {
    return map ? map->len : 0;
}

bool u_hashmap_is_empty(const U_HashMap* map) {
    return map ? map->len == 0 : true;
}

U_HashMap* u_hashmap_insert(U_HashMap* map, const char* key, const void* value) {
    if (!map) return NULL;
    
    uint32_t hash = u_hash_string(key);
    size_t bucket = hash % map->num_buckets;
    
    U_HashMapEntry* entry = map->buckets[bucket];
    while (entry) {
        if (strcmp(entry->key, key) == 0) {
            /* Update existing */
            memcpy(entry->value, value, map->value_size);
            return map;
        }
        entry = entry->next;
    }
    
    /* Insert new */
    U_HashMapEntry* new_entry = (U_HashMapEntry*)malloc(sizeof(U_HashMapEntry));
    if (!new_entry) return NULL;
    new_entry->key = strdup(key);
    if (!new_entry->key) {
        free(new_entry);
        return NULL;
    }
    new_entry->value = malloc(map->value_size);
    if (!new_entry->value) {
        free(new_entry->key);
        free(new_entry);
        return NULL;
    }
    memcpy(new_entry->value, value, map->value_size);
    new_entry->next = map->buckets[bucket];
    map->buckets[bucket] = new_entry;
    map->len++;
    return map;
}

void* u_hashmap_get(const U_HashMap* map, const char* key) {
    if (!map) return NULL;
    
    uint32_t hash = u_hash_string(key);
    size_t bucket = hash % map->num_buckets;
    
    U_HashMapEntry* entry = map->buckets[bucket];
    while (entry) {
        if (strcmp(entry->key, key) == 0) {
            return entry->value;
        }
        entry = entry->next;
    }
    return NULL;
}

bool u_hashmap_contains_key(const U_HashMap* map, const char* key) {
    return u_hashmap_get(map, key) != NULL;
}

/* Get integer value from hashmap (for i32 values) */
int64_t u_hashmap_get_int(const U_HashMap* map, const char* key) {
    void* value = u_hashmap_get(map, key);
    if (!value) return 0;
    return *(int64_t*)value;
}

int u_hashmap_remove(U_HashMap* map, const char* key) {
    if (!map) return -1;
    
    uint32_t hash = u_hash_string(key);
    size_t bucket = hash % map->num_buckets;
    
    U_HashMapEntry* entry = map->buckets[bucket];
    U_HashMapEntry* prev = NULL;
    while (entry) {
        if (strcmp(entry->key, key) == 0) {
            if (prev) prev->next = entry->next;
            else map->buckets[bucket] = entry->next;
            free(entry->key);
            free(entry->value);
            free(entry);
            map->len--;
            return 0;
        }
        prev = entry;
        entry = entry->next;
    }
    return -1;
}

void u_hashmap_clear(U_HashMap* map) {
    if (!map) return;
    for (size_t i = 0; i < map->num_buckets; i++) {
        U_HashMapEntry* entry = map->buckets[i];
        while (entry) {
            U_HashMapEntry* next = entry->next;
            free(entry->key);
            free(entry->value);
            free(entry);
            entry = next;
        }
        map->buckets[i] = NULL;
    }
    map->len = 0;
}

/* ============================================================================
 * String Operations
 * ============================================================================ */

size_t u_strlen(const char* s) {
    return s ? strlen(s) : 0;
}

int u_strcmp(const char* a, const char* b) {
    if (!a && !b) return 0;
    if (!a) return -1;
    if (!b) return 1;
    return strcmp(a, b);
}

char* u_strcpy(char* dest, const char* src) {
    return strcpy(dest, src);
}

char* u_strdup(const char* s) {
    return s ? strdup(s) : NULL;
}

/* ============================================================================
 * Memory Operations
 * ============================================================================ */

void* u_malloc(size_t size) {
    return malloc(size);
}

void u_free(void* ptr) {
    free(ptr);
}

void u_memcpy(void* dest, const void* src, size_t n) {
    memcpy(dest, src, n);
}

void u_memset(void* ptr, int value, size_t n) {
    memset(ptr, value, n);
}

/* ============================================================================
 * I/O Operations
 * ============================================================================ */

int u_printf(const char* format, ...) {
    va_list args;
    va_start(args, format);
    int result = vprintf(format, args);
    va_end(args);
    return result;
}

int u_puts(const char* s) {
    return puts(s);
}

int u_putchar(int c) {
    return putchar(c);
}

int u_scanf(const char* format, ...) {
    va_list args;
    va_start(args, format);
    int result = vscanf(format, args);
    va_end(args);
    return result;
}

int u_getchar() {
    return getchar();
}

/* ============================================================================
 * Time Functions
 * ============================================================================ */

typedef struct {
    int64_t secs;
    int64_t nanos;
} U_Duration;

typedef struct {
    int64_t secs;
    int64_t nanos;
} U_Instant;

U_Instant u_instant_now() {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (U_Instant){ .secs = ts.tv_sec, .nanos = ts.tv_nsec };
}

U_Duration u_elapsed(U_Instant start) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    U_Instant now = { .secs = ts.tv_sec, .nanos = ts.tv_nsec };
    int64_t secs = now.secs - start.secs;
    int64_t nanos = now.nanos - start.nanos;
    if (nanos < 0) {
        secs--;
        nanos += 1000000000;
    }
    return (U_Duration){ .secs = secs, .nanos = nanos };
}

int64_t u_duration_as_millis(U_Duration d) {
    return d.secs * 1000 + d.nanos / 1000000;
}

int64_t u_duration_as_micros(U_Duration d) {
    return d.secs * 1000000 + d.nanos / 1000;
}

void u_sleep(U_Duration d) {
    struct timespec ts = { .tv_sec = d.secs, .tv_nsec = d.nanos };
    nanosleep(&ts, NULL);
}

void u_yield() {
    sched_yield();
}

/* ============================================================================
 * Synchronization Primitives
 * ============================================================================ */

#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
typedef CRITICAL_SECTION u_mutex_t;
typedef CONDITION_VARIABLE u_condvar_t;

int u_mutex_init(u_mutex_t* m) {
    InitializeCriticalSection(m);
    return 0;
}
void u_mutex_destroy(u_mutex_t* m) {
    DeleteCriticalSection(m);
}
int u_mutex_lock(u_mutex_t* m) {
    EnterCriticalSection(m);
    return 0;
}
int u_mutex_unlock(u_mutex_t* m) {
    LeaveCriticalSection(m);
    return 0;
}

int u_condvar_init(u_condvar_t* cv) {
    InitializeConditionVariable(cv);
    return 0;
}
void u_condvar_destroy(u_condvar_t* cv) {
    (void)cv; /* No-op on Windows */
}
int u_condvar_wait(u_condvar_t* cv, u_mutex_t* m) {
    SleepConditionVariableCS(cv, m, INFINITE);
    return 0;
}
int u_condvar_signal(u_condvar_t* cv) {
    WakeConditionVariable(cv);
    return 0;
}
int u_condvar_broadcast(u_condvar_t* cv) {
    WakeAllConditionVariable(cv);
    return 0;
}
#else
#include <pthread.h>
typedef pthread_mutex_t u_mutex_t;
typedef pthread_cond_t u_condvar_t;

int u_mutex_init(u_mutex_t* m) {
    return pthread_mutex_init(m, NULL);
}
void u_mutex_destroy(u_mutex_t* m) {
    pthread_mutex_destroy(m);
}
int u_mutex_lock(u_mutex_t* m) {
    return pthread_mutex_lock(m);
}
int u_mutex_unlock(u_mutex_t* m) {
    return pthread_mutex_unlock(m);
}

int u_condvar_init(u_condvar_t* cv) {
    return pthread_cond_init(cv, NULL);
}
void u_condvar_destroy(u_condvar_t* cv) {
    pthread_cond_destroy(cv);
}
int u_condvar_wait(u_condvar_t* cv, u_mutex_t* m) {
    return pthread_cond_wait(cv, m);
}
int u_condvar_signal(u_condvar_t* cv) {
    return pthread_cond_signal(cv);
}
int u_condvar_broadcast(u_condvar_t* cv) {
    return pthread_cond_broadcast(cv);
}
#endif

/* ============================================================================
 * Threading
 * ============================================================================ */

#ifdef _WIN32
typedef HANDLE u_thread_t;
typedef DWORD u_thread_id_t;

int u_thread_spawn(u_thread_t* thread, void (*fn)(void*), void* arg) {
    *thread = CreateThread(NULL, 0, (LPTHREAD_START_ROUTINE)fn, arg, 0, NULL);
    return *thread ? 0 : -1;
}
int u_thread_join(u_thread_t thread) {
    WaitForSingleObject(thread, INFINITE);
    CloseHandle(thread);
    return 0;
}
u_thread_id_t u_thread_current_id() {
    return GetCurrentThreadId();
}
void u_sleep_ms(uint32_t ms) {
    Sleep(ms);
}
#else
typedef pthread_t u_thread_t;
typedef pthread_t u_thread_id_t;

int u_thread_spawn(u_thread_t* thread, void (*fn)(void*), void* arg) {
    return pthread_create(thread, NULL, (void*(*)(void*))fn, arg);
}
int u_thread_join(u_thread_t thread) {
    return pthread_join(thread, NULL);
}
u_thread_id_t u_thread_current_id() {
    return pthread_self();
}
void u_sleep_ms(uint32_t ms) {
    usleep(ms * 1000);
}
#endif

/* ============================================================================
 * File I/O
 * ============================================================================ */

typedef FILE* u_file_t;

u_file_t u_fopen(const char* path, const char* mode) {
    return fopen(path, mode);
}

int u_fclose(u_file_t file) {
    return fclose(file);
}

size_t u_fread(void* ptr, size_t size, size_t nmemb, u_file_t stream) {
    return fread(ptr, size, nmemb, stream);
}

size_t u_fwrite(const void* ptr, size_t size, size_t nmemb, u_file_t stream) {
    return fwrite(ptr, size, nmemb, stream);
}

int u_fseek(u_file_t stream, long offset, int whence) {
    return fseek(stream, offset, whence);
}

long u_ftell(u_file_t stream) {
    return ftell(stream);
}

int u_fflush(u_file_t stream) {
    return fflush(stream);
}

/* ============================================================================
 * Network (basic socket wrappers)
 * ============================================================================ */

#ifdef _WIN32
#include <ws2tcpip.h>
typedef SOCKET u_socket_t;
#define U_SOCKET_INVALID INVALID_SOCKET
int u_socket_init() {
    WSADATA wsa;
    return WSAStartup(MAKEWORD(2,2), &wsa);
}
void u_socket_cleanup() { WSACleanup(); }
#else
#include <sys/socket.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#include <unistd.h>
typedef int u_socket_t;
#define U_SOCKET_INVALID -1
int u_socket_init() { return 0; }
void u_socket_cleanup() {}
#endif

u_socket_t u_socket(int domain, int type, int protocol) {
    return socket(domain, type, protocol);
}

int u_connect(u_socket_t sock, const struct sockaddr* addr, socklen_t addrlen) {
    return connect(sock, addr, addrlen);
}

int u_bind(u_socket_t sock, const struct sockaddr* addr, socklen_t addrlen) {
    return bind(sock, addr, addrlen);
}

int u_listen(u_socket_t sock, int backlog) {
    return listen(sock, backlog);
}

u_socket_t u_accept(u_socket_t sock, struct sockaddr* addr, socklen_t* addrlen) {
    return accept(sock, addr, addrlen);
}

ssize_t u_send(u_socket_t sock, const void* buf, size_t len, int flags) {
    return send(sock, buf, len, flags);
}

ssize_t u_recv(u_socket_t sock, void* buf, size_t len, int flags) {
    return recv(sock, buf, len, flags);
}

int u_close_socket(u_socket_t sock) {
#ifdef _WIN32
    return closesocket(sock);
#else
    return close(sock);
#endif
}

/* ============================================================================
 * Math Functions (if not provided by libc)
 * ============================================================================ */

double u_sqrt(double x) { return sqrt(x); }
double u_pow(double x, double y) { return pow(x, y); }
double u_sin(double x) { return sin(x); }
double u_cos(double x) { return cos(x); }
double u_tan(double x) { return tan(x); }
double u_asin(double x) { return asin(x); }
double u_acos(double x) { return acos(x); }
double u_atan(double x) { return atan(x); }
double u_atan2(double y, double x) { return atan2(y, x); }
double u_exp(double x) { return exp(x); }
double u_log(double x) { return log(x); }
double u_log10(double x) { return log10(x); }
double u_floor(double x) { return floor(x); }
double u_ceil(double x) { return ceil(x); }
double u_fabs(double x) { return fabs(x); }

int64_t u_abs(int64_t x) { return x < 0 ? -x : x; }
int64_t u_min(int64_t a, int64_t b) { return a < b ? a : b; }
int64_t u_max(int64_t a, int64_t b) { return a > b ? a : b; }

/* ============================================================================
 * Random
 * ============================================================================ */

static uint64_t u_rng_state = 0x9e3779b97f4a7c15;

uint32_t u_random_u32() {
    u_rng_state ^= u_rng_state >> 12;
    u_rng_state ^= u_rng_state << 25;
    u_rng_state ^= u_rng_state >> 27;
    return (uint32_t)(u_rng_state * 0x2545F4914F6CDD1DULL);
}

double u_random_f64() {
    return (double)u_random_u32() / (double)UINT32_MAX;
}

void u_random_seed(uint64_t seed) {
    u_rng_state = seed;
}

#endif /* U_STDLIB_RUNTIME_H */
