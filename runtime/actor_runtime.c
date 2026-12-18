// actor_runtime.c — U v0.9 Actor Runtime Implementation
// MIT License — Copyright (c) 2025 Webcien and U contributors
//
// Micro-runtime for actor-based concurrency (≤5KB compiled)
// Features:
// - Lightweight mailbox implementation (FIFO, bounded)
// - Cooperative scheduler (round-robin, no OS threads)
// - Message queue management
// - Actor lifecycle management
// - Zero-copy message passing where possible

#include "actor_runtime.h"
#include <stdlib.h>
#include <string.h>
#include <assert.h>

// Global runtime instance
u_runtime_t u_runtime = {0};

// Initialize the runtime
void u_runtime_init(void) {
    u_runtime.actor_count = 0;
    u_runtime.next_actor_id = 1;
    u_runtime.ready_queue_head = NULL;
    u_runtime.ready_queue_tail = NULL;
    u_runtime.current_actor = NULL;
    
    // Initialize all actors to zero
    memset(u_runtime.actors, 0, sizeof(u_runtime.actors));
}

// Initialize a mailbox
bool u_mailbox_init(u_mailbox_t* mb, size_t capacity) {
    if (capacity == 0 || capacity > U_ACTOR_MAX_MAILBOX_SIZE) {
        return false;
    }
    
    mb->messages = (u_message_t*)calloc(capacity, sizeof(u_message_t));
    if (!mb->messages) {
        return false;
    }
    
    mb->capacity = capacity;
    mb->head = 0;
    mb->tail = 0;
    mb->count = 0;
    return true;
}

// Deinitialize a mailbox
void u_mailbox_deinit(u_mailbox_t* mb) {
    if (mb->messages) {
        free(mb->messages);
        mb->messages = NULL;
    }
    mb->capacity = 0;
    mb->head = 0;
    mb->tail = 0;
    mb->count = 0;
}

// Send a message to a mailbox
bool u_mailbox_send(u_mailbox_t* mb, u_message_t msg) {
    if (mb->count >= mb->capacity) {
        return false; // Mailbox full
    }
    
    mb->messages[mb->tail] = msg;
    mb->tail = (mb->tail + 1) % mb->capacity;
    mb->count++;
    return true;
}

// Receive a message from a mailbox
bool u_mailbox_recv(u_mailbox_t* mb, u_message_t* msg) {
    if (mb->count == 0) {
        return false; // Mailbox empty
    }
    
    *msg = mb->messages[mb->head];
    mb->head = (mb->head + 1) % mb->capacity;
    mb->count--;
    return true;
}

// Check if mailbox is empty
bool u_mailbox_is_empty(u_mailbox_t* mb) {
    return mb->count == 0;
}

// Check if mailbox is full
bool u_mailbox_is_full(u_mailbox_t* mb) {
    return mb->count >= mb->capacity;
}

// Get mailbox length
size_t u_mailbox_len(u_mailbox_t* mb) {
    return mb->count;
}

// Spawn a new actor
u_actor_t* u_actor_spawn(const char* name, void (*handler)(u_actor_t*, u_message_t), void* user_data) {
    if (u_runtime.actor_count >= U_ACTOR_MAX_ACTORS) {
        return NULL;
    }
    
    u_actor_t* actor = &u_runtime.actors[u_runtime.actor_count];
    actor->id = u_runtime.next_actor_id++;
    actor->name = name ? name : "anonymous";
    actor->state = U_ACTOR_RUNNING;
    actor->handler = handler;
    actor->user_data = user_data;
    actor->next = NULL;
    
    // Initialize mailbox with default capacity
    if (!u_mailbox_init(&actor->mailbox, 64)) {
        return NULL;
    }
    
    // Add to ready queue
    if (u_runtime.ready_queue_tail) {
        u_runtime.ready_queue_tail->next = actor;
        u_runtime.ready_queue_tail = actor;
    } else {
        u_runtime.ready_queue_head = actor;
        u_runtime.ready_queue_tail = actor;
    }
    
    u_runtime.actor_count++;
    return actor;
}

// Terminate an actor
void u_actor_terminate(u_actor_t* actor) {
    if (!actor) return;
    
    actor->state = U_ACTOR_TERMINATED;
    u_mailbox_deinit(&actor->mailbox);
    
    // Remove from ready queue (simplified - in production would need proper removal)
    // For now, the scheduler will skip terminated actors
}

// Find actor by ID
u_actor_t* u_actor_find(uint32_t id) {
    for (uint32_t i = 0; i < u_runtime.actor_count; i++) {
        if (u_runtime.actors[i].id == id && u_runtime.actors[i].state != U_ACTOR_TERMINATED) {
            return &u_runtime.actors[i];
        }
    }
    return NULL;
}

// Send message to actor
bool u_actor_send(u_actor_t* actor, u_message_t msg) {
    if (!actor || actor->state == U_ACTOR_TERMINATED) {
        return false;
    }
    
    bool result = u_mailbox_send(&actor->mailbox, msg);
    
    // If actor was waiting and now has messages, add to ready queue
    if (result && actor->state == U_ACTOR_WAITING) {
        actor->state = U_ACTOR_RUNNING;
        if (u_runtime.ready_queue_tail) {
            u_runtime.ready_queue_tail->next = actor;
            u_runtime.ready_queue_tail = actor;
        } else {
            u_runtime.ready_queue_head = actor;
            u_runtime.ready_queue_tail = actor;
        }
        actor->next = NULL;
    }
    
    return result;
}

// Send message by actor ID
bool u_actor_send_by_id(uint32_t actor_id, u_message_t msg) {
    u_actor_t* actor = u_actor_find(actor_id);
    if (!actor) {
        return false;
    }
    return u_actor_send(actor, msg);
}

// Receive message from actor's mailbox
u_message_t u_actor_receive(u_actor_t* actor) {
    u_message_t msg = {0};
    if (actor && actor->state != U_ACTOR_TERMINATED) {
        u_mailbox_recv(&actor->mailbox, &msg);
    }
    return msg;
}

// Check if actor has messages
bool u_actor_has_messages(u_actor_t* actor) {
    return actor && !u_mailbox_is_empty(&actor->mailbox);
}

static void u_runtime_enqueue(u_actor_t* actor) {
    if (!actor || actor->state != U_ACTOR_RUNNING) return;
    actor->next = NULL;
    if (u_runtime.ready_queue_tail) {
        u_runtime.ready_queue_tail->next = actor;
        u_runtime.ready_queue_tail = actor;
    } else {
        u_runtime.ready_queue_head = actor;
        u_runtime.ready_queue_tail = actor;
    }
}

// Get next runnable actor with pending messages (bounded round-robin; never busy-loops)
u_actor_t* u_runtime_next_actor(void) {
    size_t scanned = 0;
    size_t max_scan = u_runtime.actor_count + 1;
    while (u_runtime.ready_queue_head && scanned < max_scan) {
        scanned++;
        u_actor_t* actor = u_runtime.ready_queue_head;
        u_runtime.ready_queue_head = actor->next;
        if (!u_runtime.ready_queue_head) {
            u_runtime.ready_queue_tail = NULL;
        }
        actor->next = NULL;

        if (actor->state == U_ACTOR_RUNNING && u_actor_has_messages(actor)) {
            u_runtime.current_actor = actor;
            return actor;
        } else if (actor->state == U_ACTOR_RUNNING) {
            u_runtime_enqueue(actor);
        }
    }

    u_runtime.current_actor = NULL;
    return NULL;
}

static void u_runtime_dispatch(u_actor_t* actor) {
    if (actor && actor->handler) {
        u_message_t msg = u_actor_receive(actor);
        actor->handler(actor, msg);
        if (actor->state == U_ACTOR_RUNNING) {
            u_runtime_enqueue(actor);
        }
    }
    u_runtime.current_actor = NULL;
}

// Process one message for next runnable actor
void u_runtime_step(void) {
    u_actor_t* actor = u_runtime_next_actor();
    if (actor) {
        u_runtime_dispatch(actor);
    }
}

// Run scheduler until no runnable actors have pending messages
void u_runtime_run(void) {
    u_actor_t* actor = NULL;
    while ((actor = u_runtime_next_actor()) != NULL) {
        u_runtime_dispatch(actor);
    }
}

// Yield current actor (put back in ready queue)
void u_runtime_yield(void) {
    if (u_runtime.current_actor) {
        u_actor_t* actor = u_runtime.current_actor;
        if (actor->state == U_ACTOR_RUNNING) {
            if (u_runtime.ready_queue_tail) {
                u_runtime.ready_queue_tail->next = actor;
                u_runtime.ready_queue_tail = actor;
            } else {
                u_runtime.ready_queue_head = actor;
                u_runtime.ready_queue_tail = actor;
            }
            actor->next = NULL;
        }
        u_runtime.current_actor = NULL;
    }
}

// Message helpers
u_message_t u_msg_integer(int32_t value) {
    u_message_t msg = {0};
    msg.type = U_MSG_INTEGER;
    msg.data.integer = value;
    return msg;
}

u_message_t u_msg_string(const char* value) {
    u_message_t msg = {0};
    msg.type = U_MSG_STRING;
    msg.data.string = value;
    return msg;
}

u_message_t u_msg_pointer(void* value) {
    u_message_t msg = {0};
    msg.type = U_MSG_POINTER;
    msg.data.pointer = value;
    return msg;
}