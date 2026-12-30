/* u_gui_native.c — U-Lang Portable Native GUI Runtime (ISO C99)
 *
 * Self-contained C99 implementation:
 *   - Software RGB24 framebuffer with alpha blending, clip rect, scroll offset,
 *     and embedded 5x7 bitmap font
 *   - Interactive TextField buffers, focus management, caret rendering, and ASCII input
 *   - ScrollView clipping and clamped vertical scrolling
 *   - Real binary P6 PPM image exporter (u_gui_save_ppm)
 *   - Headless rendering mode via U_GUI_HEADLESS / U_GUI_OUTPUT_PPM / U_GUI_SUMMARY
 *   - Native Win32 HWND + GDI desktop window, StretchDIBits blit, ClearType GDI text,
 *     button/textfield hit-testing, WM_CHAR input, and WM_MOUSEWHEEL scrolling (_WIN32)
 *   - Dynamic libwayland-client.so.0 (xdg-shell + wl_shm) desktop window via dlopen/dlsym
 *     with automatic fallback to dynamic libX11.so.6 and headless PPM (__linux__)
 *   - Dynamic Cocoa/AppKit/CoreGraphics desktop window via dlopen/dlsym with automatic headless fallback (macOS)
 *   - Headless fallback stub on iOS / iOS Simulator until native UIKit backend is implemented
 *   - Fixed-capacity reactive dynamic state slots (U_GUI_MAX_STATE_SLOTS) and redraw invalidation
 */

#if defined(__linux__) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif

#include "u_gui.h"

#include <inttypes.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#ifndef WM_DPICHANGED
#define WM_DPICHANGED 0x02E0
#endif
#elif defined(__linux__)
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/types.h>
#include <unistd.h>
#elif defined(__APPLE__)
#include <TargetConditionals.h>
#if !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE)
#include <dlfcn.h>
#endif
#endif

/* ==================== Internal Data Structures ==================== */

typedef struct u_gui_button_region {
    int32_t x;
    int32_t y;
    int32_t w;
    int32_t h;
    u_gui_callback_t on_click;
} u_gui_button_region_t;

typedef struct u_gui_text_cmd {
    int32_t x;
    int32_t y;
    int32_t font_size;
    u_gui_color_t color;
    int32_t clip_x;
    int32_t clip_y;
    int32_t clip_w;
    int32_t clip_h;
    char* text;
} u_gui_text_cmd_t;

typedef struct u_gui_textfield {
    int32_t id;
    int32_t x;
    int32_t y;
    int32_t w;
    int32_t h;
    char text[256];
    size_t len;
    int visible;
    uint32_t draw_order;
} u_gui_textfield_t;

typedef struct u_gui_state_slot {
    char text[256];
    int32_t int_val;
    bool has_text;
    bool has_int;
} u_gui_state_slot_t;

struct u_gui_ctx {
    char* title;
    int32_t width;
    int32_t height;
    uint8_t* pixels; /* RGB24, row-major top-to-bottom, size = width * height * 3 */

    u_gui_button_region_t* buttons;
    size_t button_count;
    size_t button_cap;

    u_gui_text_cmd_t* texts;
    size_t text_count;
    size_t text_cap;

    u_gui_textfield_t* textfields;
    size_t textfield_count;
    size_t textfield_cap;
    int32_t focused_textfield_id;
    int32_t next_auto_textfield_id;
    uint32_t textfield_draw_seq;
    bool tf_readonly[32];
    void (*on_change_cb)(void);
    bool in_on_change;

    u_gui_state_slot_t state_slots[U_GUI_MAX_STATE_SLOTS];
    bool needs_redraw;
    bool is_rendering;

    int32_t clip_x;
    int32_t clip_y;
    int32_t clip_w;
    int32_t clip_h;
    int32_t scroll_y;
    int32_t scroll_view_x;
    int32_t scroll_view_y;
    int32_t scroll_view_w;
    int32_t scroll_view_h;
    int32_t scroll_content_height;
    int scroll_active;

    int use_gdi_text;
    void (*render_fn)(u_gui_ctx_t*);

#ifdef _WIN32
    uint8_t* dib_buf;
    int32_t dib_stride;
    HWND hwnd;
#endif
};

static u_gui_ctx_t* g_u_gui_active_ctx = NULL;

/* ==================== Embedded 5x7 ASCII Bitmap Font (32..126) ====================
 * Each character has 5 vertical columns; bit 0 is top row, bit 6 is bottom row.
 */
static const uint8_t u_gui_font5x7[95][5] = {
    {0x00, 0x00, 0x00, 0x00, 0x00}, /* ' ' (32) */
    {0x00, 0x00, 0x5F, 0x00, 0x00}, /* '!' */
    {0x00, 0x07, 0x00, 0x07, 0x00}, /* '"' */
    {0x14, 0x7F, 0x14, 0x7F, 0x14}, /* '#' */
    {0x24, 0x2A, 0x7F, 0x2A, 0x12}, /* '$' */
    {0x23, 0x13, 0x08, 0x64, 0x62}, /* '%' */
    {0x36, 0x49, 0x55, 0x22, 0x50}, /* '&' */
    {0x00, 0x05, 0x03, 0x00, 0x00}, /* '\'' */
    {0x00, 0x1C, 0x22, 0x41, 0x00}, /* '(' */
    {0x00, 0x41, 0x22, 0x1C, 0x00}, /* ')' */
    {0x14, 0x08, 0x3E, 0x08, 0x14}, /* '*' */
    {0x08, 0x08, 0x3E, 0x08, 0x08}, /* '+' */
    {0x00, 0x50, 0x30, 0x00, 0x00}, /* ',' */
    {0x08, 0x08, 0x08, 0x08, 0x08}, /* '-' */
    {0x00, 0x60, 0x60, 0x00, 0x00}, /* '.' */
    {0x20, 0x10, 0x08, 0x04, 0x02}, /* '/' */
    {0x3E, 0x51, 0x49, 0x45, 0x3E}, /* '0' */
    {0x00, 0x42, 0x7F, 0x40, 0x00}, /* '1' */
    {0x42, 0x61, 0x51, 0x49, 0x46}, /* '2' */
    {0x21, 0x41, 0x45, 0x4B, 0x31}, /* '3' */
    {0x18, 0x14, 0x12, 0x7F, 0x10}, /* '4' */
    {0x27, 0x45, 0x45, 0x45, 0x39}, /* '5' */
    {0x3C, 0x4A, 0x49, 0x49, 0x30}, /* '6' */
    {0x01, 0x71, 0x09, 0x05, 0x03}, /* '7' */
    {0x36, 0x49, 0x49, 0x49, 0x36}, /* '8' */
    {0x06, 0x49, 0x49, 0x29, 0x1E}, /* '9' */
    {0x00, 0x36, 0x36, 0x00, 0x00}, /* ':' */
    {0x00, 0x56, 0x36, 0x00, 0x00}, /* ';' */
    {0x08, 0x14, 0x22, 0x41, 0x00}, /* '<' */
    {0x14, 0x14, 0x14, 0x14, 0x14}, /* '=' */
    {0x00, 0x41, 0x22, 0x14, 0x08}, /* '>' */
    {0x02, 0x01, 0x51, 0x09, 0x06}, /* '?' */
    {0x32, 0x49, 0x79, 0x41, 0x3E}, /* '@' */
    {0x7E, 0x11, 0x11, 0x11, 0x7E}, /* 'A' */
    {0x7F, 0x49, 0x49, 0x49, 0x36}, /* 'B' */
    {0x3E, 0x41, 0x41, 0x41, 0x22}, /* 'C' */
    {0x7F, 0x41, 0x41, 0x22, 0x1C}, /* 'D' */
    {0x7F, 0x49, 0x49, 0x49, 0x41}, /* 'E' */
    {0x7F, 0x09, 0x09, 0x09, 0x01}, /* 'F' */
    {0x3E, 0x41, 0x49, 0x49, 0x7A}, /* 'G' */
    {0x7F, 0x08, 0x08, 0x08, 0x7F}, /* 'H' */
    {0x00, 0x41, 0x7F, 0x41, 0x00}, /* 'I' */
    {0x20, 0x40, 0x41, 0x3F, 0x01}, /* 'J' */
    {0x7F, 0x08, 0x14, 0x22, 0x41}, /* 'K' */
    {0x7F, 0x40, 0x40, 0x40, 0x40}, /* 'L' */
    {0x7F, 0x02, 0x0C, 0x02, 0x7F}, /* 'M' */
    {0x7F, 0x04, 0x08, 0x10, 0x7F}, /* 'N' */
    {0x3E, 0x41, 0x41, 0x41, 0x3E}, /* 'O' */
    {0x7F, 0x09, 0x09, 0x09, 0x06}, /* 'P' */
    {0x3E, 0x41, 0x51, 0x21, 0x5E}, /* 'Q' */
    {0x7F, 0x09, 0x19, 0x29, 0x46}, /* 'R' */
    {0x46, 0x49, 0x49, 0x49, 0x31}, /* 'S' */
    {0x01, 0x01, 0x7F, 0x01, 0x01}, /* 'T' */
    {0x3F, 0x40, 0x40, 0x40, 0x3F}, /* 'U' */
    {0x1F, 0x20, 0x40, 0x20, 0x1F}, /* 'V' */
    {0x3F, 0x40, 0x38, 0x40, 0x3F}, /* 'W' */
    {0x63, 0x14, 0x08, 0x14, 0x63}, /* 'X' */
    {0x07, 0x08, 0x70, 0x08, 0x07}, /* 'Y' */
    {0x61, 0x51, 0x49, 0x45, 0x43}, /* 'Z' */
    {0x00, 0x7F, 0x41, 0x41, 0x00}, /* '[' */
    {0x02, 0x04, 0x08, 0x10, 0x20}, /* '\\' */
    {0x00, 0x41, 0x41, 0x7F, 0x00}, /* ']' */
    {0x04, 0x02, 0x01, 0x02, 0x04}, /* '^' */
    {0x40, 0x40, 0x40, 0x40, 0x40}, /* '_' */
    {0x00, 0x01, 0x02, 0x04, 0x00}, /* '`' */
    {0x20, 0x54, 0x54, 0x54, 0x78}, /* 'a' */
    {0x7F, 0x48, 0x44, 0x44, 0x38}, /* 'b' */
    {0x38, 0x44, 0x44, 0x44, 0x20}, /* 'c' */
    {0x38, 0x44, 0x44, 0x48, 0x7F}, /* 'd' */
    {0x38, 0x54, 0x54, 0x54, 0x18}, /* 'e' */
    {0x08, 0x7E, 0x09, 0x01, 0x02}, /* 'f' */
    {0x0C, 0x52, 0x52, 0x52, 0x3E}, /* 'g' */
    {0x7F, 0x08, 0x04, 0x04, 0x78}, /* 'h' */
    {0x00, 0x44, 0x7D, 0x40, 0x00}, /* 'i' */
    {0x20, 0x40, 0x44, 0x3D, 0x00}, /* 'j' */
    {0x7F, 0x10, 0x28, 0x44, 0x00}, /* 'k' */
    {0x00, 0x41, 0x7F, 0x40, 0x00}, /* 'l' */
    {0x7C, 0x04, 0x18, 0x04, 0x78}, /* 'm' */
    {0x7C, 0x08, 0x04, 0x04, 0x78}, /* 'n' */
    {0x38, 0x44, 0x44, 0x44, 0x38}, /* 'o' */
    {0x7C, 0x14, 0x14, 0x14, 0x08}, /* 'p' */
    {0x08, 0x14, 0x14, 0x18, 0x7C}, /* 'q' */
    {0x7C, 0x08, 0x04, 0x04, 0x08}, /* 'r' */
    {0x48, 0x54, 0x54, 0x54, 0x20}, /* 's' */
    {0x04, 0x3F, 0x44, 0x40, 0x20}, /* 't' */
    {0x3C, 0x40, 0x40, 0x20, 0x7C}, /* 'u' */
    {0x1C, 0x20, 0x40, 0x20, 0x1C}, /* 'v' */
    {0x3C, 0x40, 0x30, 0x40, 0x3C}, /* 'w' */
    {0x44, 0x28, 0x10, 0x28, 0x44}, /* 'x' */
    {0x0C, 0x50, 0x50, 0x50, 0x3C}, /* 'y' */
    {0x44, 0x64, 0x54, 0x4C, 0x44}, /* 'z' */
    {0x00, 0x08, 0x36, 0x41, 0x00}, /* '{' */
    {0x00, 0x00, 0x7F, 0x00, 0x00}, /* '|' */
    {0x00, 0x41, 0x36, 0x08, 0x00}, /* '}' */
    {0x08, 0x04, 0x08, 0x10, 0x08}  /* '~' (126) */
};

/* ==================== Internal Helpers ==================== */

static char* u_gui_strdup(const char* src) {
    const char* s = src ? src : "";
    size_t len = strlen(s);
    char* copy = (char*)malloc(len + 1u);
    if (!copy) {
        return NULL;
    }
    memcpy(copy, s, len + 1u);
    return copy;
}

static size_t u_gui_copy_utf8(char* dst, size_t dst_size, const char* src) {
    if (!dst || dst_size == 0u) {
        return 0u;
    }
    if (!src || src[0] == '\0') {
        dst[0] = '\0';
        return 0u;
    }
    size_t len = strlen(src);
    if (len >= dst_size) {
        len = dst_size - 1u;
        while (len > 0u && (((unsigned char)src[len]) & 0xC0u) == 0x80u) {
            len--;
        }
    }
    memcpy(dst, src, len);
    dst[len] = '\0';
    return len;
}

static size_t u_gui_utf8_char_count(const char* src) {
    if (!src) {
        return 0u;
    }
    size_t count = 0u;
    for (const unsigned char* p = (const unsigned char*)src; *p != '\0'; ++p) {
        if ((*p & 0xC0u) != 0x80u) {
            count++;
        }
    }
    return count;
}

static uint8_t u_gui_clamp_u8(int32_t v) {
    if (v < 0) {
        return 0u;
    }
    if (v > 255) {
        return 255u;
    }
    return (uint8_t)v;
}

static u_gui_color_t u_gui_shade_color(u_gui_color_t c, int32_t delta) {
    u_gui_color_t out;
    out.r = u_gui_clamp_u8((int32_t)c.r + delta);
    out.g = u_gui_clamp_u8((int32_t)c.g + delta);
    out.b = u_gui_clamp_u8((int32_t)c.b + delta);
    out.a = c.a;
    return out;
}

static void u_gui_reset_clip(u_gui_ctx_t* ctx) {
    if (!ctx) {
        return;
    }
    ctx->clip_x = 0;
    ctx->clip_y = 0;
    ctx->clip_w = ctx->width;
    ctx->clip_h = ctx->height;
    ctx->scroll_active = 0;
}

static void u_gui_clamp_scroll(u_gui_ctx_t* ctx) {
    if (!ctx) {
        return;
    }
    int32_t max_scroll = ctx->scroll_content_height - ctx->scroll_view_h;
    if (max_scroll < 0) {
        max_scroll = 0;
    }
    if (ctx->scroll_y < 0) {
        ctx->scroll_y = 0;
    }
    if (ctx->scroll_y > max_scroll) {
        ctx->scroll_y = max_scroll;
    }
}

static int u_gui_clip_widget_rect(const u_gui_ctx_t* ctx,
                                  int32_t x,
                                  int32_t y,
                                  int32_t w,
                                  int32_t h,
                                  int32_t* out_x,
                                  int32_t* out_y,
                                  int32_t* out_w,
                                  int32_t* out_h) {
    if (!ctx || w <= 0 || h <= 0) {
        return 0;
    }
    int64_t sx0 = (int64_t)x;
    int64_t sy0 = (int64_t)y - (ctx->scroll_active ? (int64_t)ctx->scroll_y : 0);
    int64_t sx1 = sx0 + (int64_t)w;
    int64_t sy1 = sy0 + (int64_t)h;

    int64_t cx0 = (int64_t)ctx->clip_x;
    int64_t cy0 = (int64_t)ctx->clip_y;
    int64_t cx1 = cx0 + (int64_t)ctx->clip_w;
    int64_t cy1 = cy0 + (int64_t)ctx->clip_h;
    if (cx0 < 0) {
        cx0 = 0;
    }
    if (cy0 < 0) {
        cy0 = 0;
    }
    if (cx1 > (int64_t)ctx->width) {
        cx1 = (int64_t)ctx->width;
    }
    if (cy1 > (int64_t)ctx->height) {
        cy1 = (int64_t)ctx->height;
    }

    if (sx0 < cx0) {
        sx0 = cx0;
    }
    if (sy0 < cy0) {
        sy0 = cy0;
    }
    if (sx1 > cx1) {
        sx1 = cx1;
    }
    if (sy1 > cy1) {
        sy1 = cy1;
    }
    if (sx0 >= sx1 || sy0 >= sy1) {
        return 0;
    }

    *out_x = (int32_t)sx0;
    *out_y = (int32_t)sy0;
    *out_w = (int32_t)(sx1 - sx0);
    *out_h = (int32_t)(sy1 - sy0);
    return 1;
}

static bool u_gui_is_textfield_readonly(const u_gui_ctx_t* ctx, int32_t id) {
    return ctx && id >= 0 && id < 32 && ctx->tf_readonly[id];
}

static void u_gui_fire_on_change(u_gui_ctx_t* ctx) {
    if (!ctx || !ctx->on_change_cb || ctx->in_on_change) {
        return;
    }
    u_gui_ctx_t* prev_active = g_u_gui_active_ctx;
    g_u_gui_active_ctx = ctx;
    ctx->in_on_change = true;
    ctx->on_change_cb();
    ctx->in_on_change = false;
    g_u_gui_active_ctx = prev_active;
    u_gui_request_redraw(ctx);
}

static u_gui_textfield_t* u_gui_find_textfield_mut(u_gui_ctx_t* ctx, int32_t id) {
    if (!ctx) {
        return NULL;
    }
    for (size_t i = 0u; i < ctx->textfield_count; ++i) {
        if (ctx->textfields[i].id == id) {
            return &ctx->textfields[i];
        }
    }
    return NULL;
}

static const u_gui_textfield_t* u_gui_find_textfield(const u_gui_ctx_t* ctx, int32_t id) {
    if (!ctx) {
        return NULL;
    }
    for (size_t i = 0u; i < ctx->textfield_count; ++i) {
        if (ctx->textfields[i].id == id) {
            return &ctx->textfields[i];
        }
    }
    return NULL;
}

static u_gui_textfield_t* u_gui_find_or_create_textfield(u_gui_ctx_t* ctx, int32_t id) {
    u_gui_textfield_t* existing = u_gui_find_textfield_mut(ctx, id);
    if (existing) {
        return existing;
    }
    if (!ctx) {
        return NULL;
    }
    if (ctx->textfield_count >= ctx->textfield_cap) {
        size_t new_cap = (ctx->textfield_cap == 0u) ? 8u : (ctx->textfield_cap * 2u);
        u_gui_textfield_t* next = (u_gui_textfield_t*)realloc(
            ctx->textfields, new_cap * sizeof(u_gui_textfield_t));
        if (!next) {
            return NULL;
        }
        ctx->textfields = next;
        ctx->textfield_cap = new_cap;
    }
    u_gui_textfield_t* tf = &ctx->textfields[ctx->textfield_count++];
    memset(tf, 0, sizeof(*tf));
    tf->id = id;
    return tf;
}

static void u_gui_reset_frame_lists(u_gui_ctx_t* ctx) {
    if (!ctx) {
        return;
    }
    ctx->button_count = 0u;
    for (size_t i = 0u; i < ctx->text_count; ++i) {
        free(ctx->texts[i].text);
        ctx->texts[i].text = NULL;
    }
    ctx->text_count = 0u;
    ctx->next_auto_textfield_id = 0;
    ctx->textfield_draw_seq = 0u;
    for (size_t i = 0u; i < ctx->textfield_count; ++i) {
        ctx->textfields[i].visible = 0;
    }
    u_gui_reset_clip(ctx);
}

static void u_gui_register_button(u_gui_ctx_t* ctx,
                                  int32_t x,
                                  int32_t y,
                                  int32_t w,
                                  int32_t h,
                                  u_gui_callback_t on_click) {
    if (!ctx) {
        return;
    }
    int32_t rx = 0, ry = 0, rw = 0, rh = 0;
    if (!u_gui_clip_widget_rect(ctx, x, y, w, h, &rx, &ry, &rw, &rh)) {
        return;
    }
    if (ctx->button_count >= ctx->button_cap) {
        size_t new_cap = (ctx->button_cap == 0u) ? 16u : (ctx->button_cap * 2u);
        u_gui_button_region_t* next = (u_gui_button_region_t*)realloc(
            ctx->buttons, new_cap * sizeof(u_gui_button_region_t));
        if (!next) {
            return;
        }
        ctx->buttons = next;
        ctx->button_cap = new_cap;
    }
    ctx->buttons[ctx->button_count].x = rx;
    ctx->buttons[ctx->button_count].y = ry;
    ctx->buttons[ctx->button_count].w = rw;
    ctx->buttons[ctx->button_count].h = rh;
    ctx->buttons[ctx->button_count].on_click = on_click;
    ctx->button_count++;
}

static void u_gui_record_text(u_gui_ctx_t* ctx,
                              int32_t x,
                              int32_t y,
                              const char* text,
                              int32_t font_size,
                              u_gui_color_t color) {
    if (!ctx || !text) {
        return;
    }
    if (ctx->clip_w <= 0 || ctx->clip_h <= 0) {
        return;
    }
    if (ctx->text_count >= ctx->text_cap) {
        size_t new_cap = (ctx->text_cap == 0u) ? 32u : (ctx->text_cap * 2u);
        u_gui_text_cmd_t* next = (u_gui_text_cmd_t*)realloc(
            ctx->texts, new_cap * sizeof(u_gui_text_cmd_t));
        if (!next) {
            return;
        }
        ctx->texts = next;
        ctx->text_cap = new_cap;
    }
    char* copy = u_gui_strdup(text);
    if (!copy) {
        return;
    }
    int32_t sy = y - (ctx->scroll_active ? ctx->scroll_y : 0);
    ctx->texts[ctx->text_count].x = x;
    ctx->texts[ctx->text_count].y = sy;
    ctx->texts[ctx->text_count].font_size = font_size;
    ctx->texts[ctx->text_count].color = color;
    ctx->texts[ctx->text_count].clip_x = ctx->clip_x;
    ctx->texts[ctx->text_count].clip_y = ctx->clip_y;
    ctx->texts[ctx->text_count].clip_w = ctx->clip_w;
    ctx->texts[ctx->text_count].clip_h = ctx->clip_h;
    ctx->texts[ctx->text_count].text = copy;
    ctx->text_count++;
}

static void u_gui_put_pixel(u_gui_ctx_t* ctx, int32_t x, int32_t y, u_gui_color_t color) {
    if (!ctx || !ctx->pixels) {
        return;
    }
    if (x < 0 || y < 0 || x >= ctx->width || y >= ctx->height || color.a == 0u) {
        return;
    }
    if (x < ctx->clip_x || y < ctx->clip_y ||
        x >= ctx->clip_x + ctx->clip_w || y >= ctx->clip_y + ctx->clip_h) {
        return;
    }
    size_t idx = ((size_t)y * (size_t)ctx->width + (size_t)x) * 3u;
    if (color.a == 255u) {
        ctx->pixels[idx + 0u] = color.r;
        ctx->pixels[idx + 1u] = color.g;
        ctx->pixels[idx + 2u] = color.b;
    } else {
        uint32_t a = (uint32_t)color.a;
        uint32_t inv_a = 255u - a;
        ctx->pixels[idx + 0u] = (uint8_t)(((uint32_t)color.r * a + (uint32_t)ctx->pixels[idx + 0u] * inv_a) / 255u);
        ctx->pixels[idx + 1u] = (uint8_t)(((uint32_t)color.g * a + (uint32_t)ctx->pixels[idx + 1u] * inv_a) / 255u);
        ctx->pixels[idx + 2u] = (uint8_t)(((uint32_t)color.b * a + (uint32_t)ctx->pixels[idx + 2u] * inv_a) / 255u);
    }
}

#if defined(_WIN32) || defined(__linux__) || (defined(__APPLE__) && !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE))
static int u_gui_handle_mouse_down(u_gui_ctx_t* ctx, int32_t mx, int32_t my) {
    if (!ctx) {
        return 0;
    }
    int need_repaint = 0;

    int found_tf = 0;
    int32_t hit_tf_id = -1;
    uint32_t best_order = 0u;
    for (size_t i = 0u; i < ctx->textfield_count; ++i) {
        const u_gui_textfield_t* tf = &ctx->textfields[i];
        if (!tf->visible || u_gui_is_textfield_readonly(ctx, tf->id)) {
            continue;
        }
        if (mx >= tf->x && mx < tf->x + tf->w &&
            my >= tf->y && my < tf->y + tf->h) {
            if (!found_tf || tf->draw_order >= best_order) {
                found_tf = 1;
                hit_tf_id = tf->id;
                best_order = tf->draw_order;
            }
        }
    }

    if (found_tf) {
        if (ctx->focused_textfield_id != hit_tf_id) {
            ctx->focused_textfield_id = hit_tf_id;
            need_repaint = 1;
        }
    } else if (ctx->focused_textfield_id >= 0) {
        ctx->focused_textfield_id = -1;
        need_repaint = 1;
    }

    u_gui_ctx_t* prev_active = g_u_gui_active_ctx;
    g_u_gui_active_ctx = ctx;

    for (size_t i = ctx->button_count; i > 0u; --i) {
        const u_gui_button_region_t* btn = &ctx->buttons[i - 1u];
        if (mx >= btn->x && mx < btn->x + btn->w &&
            my >= btn->y && my < btn->y + btn->h) {
            if (btn->on_click) {
                btn->on_click();
            }
            need_repaint = 1;
            break;
        }
    }

    g_u_gui_active_ctx = prev_active;
    return need_repaint;
}
#endif

static void u_gui_draw_rect_outline(u_gui_ctx_t* ctx,
                                    int32_t x,
                                    int32_t y,
                                    int32_t w,
                                    int32_t h,
                                    u_gui_color_t color) {
    if (!ctx || w <= 0 || h <= 0) {
        return;
    }
    u_gui_draw_rect(ctx, x, y, w, 1, color);
    u_gui_draw_rect(ctx, x, y + h - 1, w, 1, color);
    u_gui_draw_rect(ctx, x, y, 1, h, color);
    u_gui_draw_rect(ctx, x + w - 1, y, 1, h, color);
}

static void u_gui_draw_bitmap_text(u_gui_ctx_t* ctx,
                                   int32_t x,
                                   int32_t y,
                                   const char* text,
                                   int32_t font_size,
                                   u_gui_color_t color) {
    if (!ctx || !text) {
        return;
    }
    int32_t scale = font_size / 8;
    if (scale < 1) {
        scale = 1;
    }
    if (scale > 12) {
        scale = 12;
    }
    int32_t pen_x = x;
    int32_t pen_y = y;

    for (const unsigned char* p = (const unsigned char*)text; *p != '\0'; ++p) {
        unsigned char ch = *p;
        if (ch == '\n') {
            pen_x = x;
            pen_y += 9 * scale;
            continue;
        }
        if (ch < 32u || ch > 126u) {
            ch = '?';
        }
        const uint8_t* glyph = u_gui_font5x7[ch - 32u];
        for (int32_t col = 0; col < 5; ++col) {
            uint8_t bits = glyph[col];
            for (int32_t row = 0; row < 7; ++row) {
                if ((bits >> row) & 1u) {
                    u_gui_draw_rect(ctx,
                                    pen_x + col * scale,
                                    pen_y + row * scale,
                                    scale,
                                    scale,
                                    color);
                }
            }
        }
        pen_x += 6 * scale;
    }
}

/* ==================== Public API ==================== */

u_gui_ctx_t* u_gui_create(const char* title, int32_t width, int32_t height) {
    if (width <= 0 || height <= 0 || width > 16384 || height > 16384) {
        return NULL;
    }
    u_gui_ctx_t* ctx = (u_gui_ctx_t*)calloc(1u, sizeof(u_gui_ctx_t));
    if (!ctx) {
        return NULL;
    }
    ctx->title = u_gui_strdup(title ? title : "U-Lang App");
    if (!ctx->title) {
        free(ctx);
        return NULL;
    }
    ctx->width = width;
    ctx->height = height;
    ctx->focused_textfield_id = -1;
    ctx->clip_x = 0;
    ctx->clip_y = 0;
    ctx->clip_w = width;
    ctx->clip_h = height;

    size_t fb_bytes = (size_t)width * (size_t)height * 3u;
    ctx->pixels = (uint8_t*)calloc(fb_bytes, 1u);
    if (!ctx->pixels) {
        free(ctx->title);
        free(ctx);
        return NULL;
    }

#ifdef _WIN32
    ctx->dib_stride = ((width * 3) + 3) & ~3;
    ctx->dib_buf = (uint8_t*)calloc((size_t)ctx->dib_stride * (size_t)height, 1u);
    if (!ctx->dib_buf) {
        free(ctx->pixels);
        free(ctx->title);
        free(ctx);
        return NULL;
    }
#endif

    return ctx;
}

void u_gui_clear(u_gui_ctx_t* ctx, u_gui_color_t bg) {
    if (!ctx || !ctx->pixels) {
        return;
    }
    u_gui_reset_frame_lists(ctx);
    size_t pixel_count = (size_t)ctx->width * (size_t)ctx->height;
    for (size_t i = 0u; i < pixel_count; ++i) {
        size_t idx = i * 3u;
        ctx->pixels[idx + 0u] = bg.r;
        ctx->pixels[idx + 1u] = bg.g;
        ctx->pixels[idx + 2u] = bg.b;
    }
}

void u_gui_draw_rect(u_gui_ctx_t* ctx,
                     int32_t x,
                     int32_t y,
                     int32_t w,
                     int32_t h,
                     u_gui_color_t color) {
    if (!ctx || !ctx->pixels || w <= 0 || h <= 0 || color.a == 0u) {
        return;
    }
    int64_t sy = (int64_t)y - (ctx->scroll_active ? (int64_t)ctx->scroll_y : 0);
    int64_t min_x = ctx->clip_x > 0 ? (int64_t)ctx->clip_x : 0;
    int64_t min_y = ctx->clip_y > 0 ? (int64_t)ctx->clip_y : 0;
    int64_t max_x = (int64_t)ctx->clip_x + (int64_t)ctx->clip_w;
    int64_t max_y = (int64_t)ctx->clip_y + (int64_t)ctx->clip_h;
    if (max_x > (int64_t)ctx->width) {
        max_x = (int64_t)ctx->width;
    }
    if (max_y > (int64_t)ctx->height) {
        max_y = (int64_t)ctx->height;
    }

    int64_t rx0 = (int64_t)x < min_x ? min_x : (int64_t)x;
    int64_t ry0 = sy < min_y ? min_y : sy;
    int64_t rx1 = ((int64_t)x + (int64_t)w > max_x) ? max_x : ((int64_t)x + (int64_t)w);
    int64_t ry1 = (sy + (int64_t)h > max_y) ? max_y : (sy + (int64_t)h);
    if (rx0 >= rx1 || ry0 >= ry1) {
        return;
    }

    int32_t x0 = (int32_t)rx0;
    int32_t y0 = (int32_t)ry0;
    int32_t x1 = (int32_t)rx1;
    int32_t y1 = (int32_t)ry1;

    if (color.a == 255u) {
        for (int32_t py = y0; py < y1; ++py) {
            uint8_t* row = ctx->pixels + ((size_t)py * (size_t)ctx->width + (size_t)x0) * 3u;
            for (int32_t px = x0; px < x1; ++px) {
                row[0] = color.r;
                row[1] = color.g;
                row[2] = color.b;
                row += 3;
            }
        }
    } else {
        for (int32_t py = y0; py < y1; ++py) {
            for (int32_t px = x0; px < x1; ++px) {
                u_gui_put_pixel(ctx, px, py, color);
            }
        }
    }
}

void u_gui_draw_text(u_gui_ctx_t* ctx,
                     int32_t x,
                     int32_t y,
                     const char* text,
                     int32_t font_size,
                     u_gui_color_t color) {
    if (!ctx || !text) {
        return;
    }
    if (font_size <= 0) {
        font_size = 14;
    }
    if (ctx->use_gdi_text) {
        u_gui_record_text(ctx, x, y, text, font_size, color);
    } else {
        u_gui_draw_bitmap_text(ctx, x, y, text, font_size, color);
    }
}

void u_gui_draw_button(u_gui_ctx_t* ctx,
                       int32_t x,
                       int32_t y,
                       int32_t w,
                       int32_t h,
                       const char* label,
                       u_gui_color_t bg,
                       u_gui_callback_t on_click) {
    if (!ctx || w <= 0 || h <= 0) {
        return;
    }
    u_gui_draw_rect(ctx, x, y, w, h, bg);
    u_gui_draw_rect(ctx, x + 1, y + 1, w > 2 ? w - 2 : 0, 1, u_gui_shade_color(bg, 26));
    u_gui_draw_rect_outline(ctx, x, y, w, h, u_gui_shade_color(bg, -38));

    if (label && label[0] != '\0') {
        int32_t lum = ((int32_t)bg.r * 299 + (int32_t)bg.g * 587 + (int32_t)bg.b * 114) / 1000;
        u_gui_color_t fg = (lum < 140)
                               ? (u_gui_color_t){255u, 255u, 255u, 255u}
                               : (u_gui_color_t){24u, 24u, 28u, 255u};
        int32_t font_size = 14;
        int32_t scale = font_size / 8;
        if (scale < 1) {
            scale = 1;
        }
        int32_t text_w = (int32_t)strlen(label) * (6 * scale);
        int32_t text_h = 7 * scale;
        int32_t tx = x + (w - text_w) / 2;
        int32_t ty = y + (h - text_h) / 2;
        if (tx < x + 6) {
            tx = x + 6;
        }
        if (ty < y + 4) {
            ty = y + 4;
        }
        u_gui_draw_text(ctx, tx, ty, label, font_size, fg);
    }

    u_gui_register_button(ctx, x, y, w, h, on_click);
}

void u_gui_draw_textfield_id(u_gui_ctx_t* ctx,
                             int32_t id,
                             int32_t x,
                             int32_t y,
                             int32_t w,
                             int32_t h,
                             const char* placeholder) {
    if (!ctx || w <= 0 || h <= 0) {
        return;
    }
    u_gui_textfield_t* tf = u_gui_find_or_create_textfield(ctx, id);
    if (tf) {
        int32_t rx = 0, ry = 0, rw = 0, rh = 0;
        if (u_gui_clip_widget_rect(ctx, x, y, w, h, &rx, &ry, &rw, &rh)) {
            tf->x = rx;
            tf->y = ry;
            tf->w = rw;
            tf->h = rh;
            tf->visible = 1;
            tf->draw_order = ctx->textfield_draw_seq++;
        } else {
            tf->visible = 0;
        }
    }

    bool is_readonly = u_gui_is_textfield_readonly(ctx, id);
    int is_focused = (!is_readonly && ctx->focused_textfield_id == id);
    u_gui_color_t bg = is_readonly
                           ? (u_gui_color_t){17u, 24u, 39u, 255u}
                           : (u_gui_color_t){255u, 255u, 255u, 255u};
    u_gui_color_t border = is_readonly
                               ? (u_gui_color_t){51u, 65u, 85u, 255u}
                               : (is_focused
                                      ? (u_gui_color_t){37u, 99u, 235u, 255u}
                                      : (u_gui_color_t){148u, 163u, 184u, 255u});
    u_gui_color_t inner_shadow = is_readonly
                                     ? (u_gui_color_t){15u, 23u, 42u, 255u}
                                     : (u_gui_color_t){226u, 232u, 240u, 255u};
    u_gui_color_t ph_color = {100u, 116u, 139u, 255u};
    u_gui_color_t text_color = is_readonly
                                   ? (u_gui_color_t){203u, 213u, 225u, 255u}
                                   : (u_gui_color_t){15u, 23u, 42u, 255u};
    u_gui_color_t caret_color = {37u, 99u, 235u, 255u};

    u_gui_draw_rect(ctx, x, y, w, h, bg);
    if (w > 2 && h > 2) {
        u_gui_draw_rect(ctx, x + 1, y + 1, w - 2, 1, inner_shadow);
    }
    u_gui_draw_rect_outline(ctx, x, y, w, h, border);
    if (is_focused && w > 4 && h > 4) {
        u_gui_draw_rect_outline(ctx, x + 1, y + 1, w - 2, h - 2, (u_gui_color_t){96u, 165u, 250u, 255u});
    }

    /* Clip text & caret cleanly to the inner bounds of the textfield (intersected with active clip) */
    int32_t saved_clip_x = ctx->clip_x;
    int32_t saved_clip_y = ctx->clip_y;
    int32_t saved_clip_w = ctx->clip_w;
    int32_t saved_clip_h = ctx->clip_h;

    int32_t ix = 0, iy = 0, iw = 0, ih = 0;
    if (w > 4 && h > 4 && u_gui_clip_widget_rect(ctx, x + 2, y + 2, w - 4, h - 4, &ix, &iy, &iw, &ih)) {
        ctx->clip_x = ix;
        ctx->clip_y = iy;
        ctx->clip_w = iw;
        ctx->clip_h = ih;

        int32_t font_size = 14;
        int32_t ty = y + (h - 14) / 2;
        if (ty < y + 4) {
            ty = y + 4;
        }

        size_t text_len = tf ? tf->len : 0u;
        if (tf && text_len > 0u) {
            u_gui_draw_text(ctx, x + 8, ty, tf->text, font_size, text_color);
        } else if (placeholder && placeholder[0] != '\0') {
            u_gui_draw_text(ctx, x + 8, ty, placeholder, font_size, ph_color);
        }

        if (is_focused) {
            int32_t scale = font_size / 8;
            if (scale < 1) {
                scale = 1;
            }
            int32_t char_adv = ctx->use_gdi_text ? 7 : (6 * scale);
            size_t disp_len = (ctx->use_gdi_text && tf) ? u_gui_utf8_char_count(tf->text) : text_len;
            int32_t caret_x = x + 8 + (int32_t)disp_len * char_adv;
            if (caret_x > x + w - 5) {
                caret_x = x + w - 5;
            }
            if (caret_x < x + 4) {
                caret_x = x + 4;
            }
            int32_t caret_y = y + 5;
            int32_t caret_h = h - 10;
            if (caret_h < 8) {
                caret_y = y + 2;
                caret_h = h > 4 ? h - 4 : h;
            }
            u_gui_draw_rect(ctx, caret_x, caret_y, 2, caret_h, caret_color);
        }
    }

    ctx->clip_x = saved_clip_x;
    ctx->clip_y = saved_clip_y;
    ctx->clip_w = saved_clip_w;
    ctx->clip_h = saved_clip_h;
}

void u_gui_draw_textfield(u_gui_ctx_t* ctx,
                          int32_t x,
                          int32_t y,
                          int32_t w,
                          int32_t h,
                          const char* placeholder) {
    if (!ctx) {
        return;
    }
    int32_t id = ctx->next_auto_textfield_id++;
    u_gui_draw_textfield_id(ctx, id, x, y, w, h, placeholder);
}

const char* u_gui_get_textfield_text(const u_gui_ctx_t* ctx, int32_t id) {
    const u_gui_textfield_t* tf = u_gui_find_textfield(ctx, id);
    return tf ? tf->text : "";
}

void u_gui_focus_textfield(u_gui_ctx_t* ctx, int32_t id) {
    if (!ctx) {
        return;
    }
    if (id < 0) {
        ctx->focused_textfield_id = -1;
        return;
    }
    if (u_gui_is_textfield_readonly(ctx, id)) {
        return;
    }
    if (u_gui_find_or_create_textfield(ctx, id)) {
        ctx->focused_textfield_id = id;
    }
}

void u_gui_inject_char(u_gui_ctx_t* ctx, char ch) {
    if (!ctx || ctx->focused_textfield_id < 0) {
        return;
    }
    if (u_gui_is_textfield_readonly(ctx, ctx->focused_textfield_id)) {
        return;
    }
    u_gui_textfield_t* tf = u_gui_find_or_create_textfield(ctx, ctx->focused_textfield_id);
    if (!tf) {
        return;
    }
    bool changed = false;
    unsigned char uch = (unsigned char)ch;
    if (uch == '\b' || uch == 127u) {
        if (tf->len > 0u) {
            tf->len--;
            while (tf->len > 0u && (((unsigned char)tf->text[tf->len]) & 0xC0u) == 0x80u) {
                tf->len--;
            }
            tf->text[tf->len] = '\0';
            changed = true;
        }
    } else if (uch >= 32u && uch <= 126u) {
        if (tf->len + 1u < sizeof(tf->text)) {
            tf->text[tf->len++] = ch;
            tf->text[tf->len] = '\0';
            changed = true;
        }
    }
    if (changed) {
        u_gui_fire_on_change(ctx);
    }
}

void u_gui_begin_scroll(u_gui_ctx_t* ctx,
                        int32_t x,
                        int32_t y,
                        int32_t w,
                        int32_t h,
                        int32_t content_height) {
    if (!ctx) {
        return;
    }
    ctx->scroll_view_x = x;
    ctx->scroll_view_y = y;
    ctx->scroll_view_w = w > 0 ? w : 0;
    ctx->scroll_view_h = h > 0 ? h : 0;
    ctx->scroll_content_height = content_height > 0 ? content_height : 0;
    ctx->scroll_active = 1;
    u_gui_clamp_scroll(ctx);

    int64_t cx0 = (int64_t)x;
    int64_t cy0 = (int64_t)y;
    int64_t cx1 = cx0 + (int64_t)(w > 0 ? w : 0);
    int64_t cy1 = cy0 + (int64_t)(h > 0 ? h : 0);
    if (cx0 < 0) {
        cx0 = 0;
    }
    if (cy0 < 0) {
        cy0 = 0;
    }
    if (cx1 > (int64_t)ctx->width) {
        cx1 = (int64_t)ctx->width;
    }
    if (cy1 > (int64_t)ctx->height) {
        cy1 = (int64_t)ctx->height;
    }
    if (cx0 >= cx1 || cy0 >= cy1) {
        ctx->clip_x = 0;
        ctx->clip_y = 0;
        ctx->clip_w = 0;
        ctx->clip_h = 0;
    } else {
        ctx->clip_x = (int32_t)cx0;
        ctx->clip_y = (int32_t)cy0;
        ctx->clip_w = (int32_t)(cx1 - cx0);
        ctx->clip_h = (int32_t)(cy1 - cy0);
    }
}

void u_gui_end_scroll(u_gui_ctx_t* ctx) {
    if (!ctx) {
        return;
    }
    u_gui_reset_clip(ctx);
}

void u_gui_scroll_by(u_gui_ctx_t* ctx, int32_t delta_y) {
    if (!ctx) {
        return;
    }
    int64_t next = (int64_t)ctx->scroll_y + (int64_t)delta_y;
    int32_t max_scroll = ctx->scroll_content_height - ctx->scroll_view_h;
    if (max_scroll < 0) {
        max_scroll = 0;
    }
    if (next < 0) {
        next = 0;
    }
    if (next > (int64_t)max_scroll) {
        next = (int64_t)max_scroll;
    }
    ctx->scroll_y = (int32_t)next;
}

/* ==================== Reactive Dynamic State API ==================== */

void u_gui_request_redraw(u_gui_ctx_t* ctx) {
    if (!ctx) {
        return;
    }
    ctx->needs_redraw = true;
#ifdef _WIN32
    if (ctx->hwnd && !ctx->is_rendering) {
        InvalidateRect(ctx->hwnd, NULL, FALSE);
    }
#endif
}

void u_gui_set_state_text(u_gui_ctx_t* ctx, int32_t slot, const char* text) {
    if (!ctx || slot < 0 || slot >= U_GUI_MAX_STATE_SLOTS) {
        return;
    }
    u_gui_state_slot_t* s = &ctx->state_slots[slot];
    char new_buf[sizeof(s->text)];
    size_t new_len = u_gui_copy_utf8(new_buf, sizeof(new_buf), text);
    bool new_has_text = (new_len > 0u);
    if (s->has_text == new_has_text && strcmp(s->text, new_buf) == 0) {
        return;
    }
    memcpy(s->text, new_buf, new_len + 1u);
    s->has_text = new_has_text;
    u_gui_request_redraw(ctx);
}

const char* u_gui_get_state_text(const u_gui_ctx_t* ctx, int32_t slot) {
    if (!ctx || slot < 0 || slot >= U_GUI_MAX_STATE_SLOTS) {
        return "";
    }
    const u_gui_state_slot_t* s = &ctx->state_slots[slot];
    return s->has_text ? s->text : "";
}

void u_gui_set_state_int(u_gui_ctx_t* ctx, int32_t slot, int32_t value) {
    if (!ctx || slot < 0 || slot >= U_GUI_MAX_STATE_SLOTS) {
        return;
    }
    u_gui_state_slot_t* s = &ctx->state_slots[slot];
    if (s->has_int && s->int_val == value) {
        return;
    }
    s->int_val = value;
    s->has_int = true;
    u_gui_request_redraw(ctx);
}

int32_t u_gui_get_state_int(const u_gui_ctx_t* ctx, int32_t slot) {
    if (!ctx || slot < 0 || slot >= U_GUI_MAX_STATE_SLOTS) {
        return 0;
    }
    const u_gui_state_slot_t* s = &ctx->state_slots[slot];
    return s->has_int ? s->int_val : 0;
}

void u_gui_draw_dynamic_text(u_gui_ctx_t* ctx,
                             int32_t slot,
                             int32_t x,
                             int32_t y,
                             int32_t font_size,
                             u_gui_color_t color,
                             const char* fallback) {
    if (!ctx) {
        return;
    }
    if (slot >= 0 && slot < U_GUI_MAX_STATE_SLOTS) {
        const u_gui_state_slot_t* s = &ctx->state_slots[slot];
        if (s->has_text) {
            u_gui_draw_text(ctx, x, y, s->text, font_size, color);
            return;
        }
        if (s->has_int) {
            char num_buf[32];
            snprintf(num_buf, sizeof(num_buf), "%" PRId32, s->int_val);
            u_gui_draw_text(ctx, x, y, num_buf, font_size, color);
            return;
        }
    }
    if (fallback) {
        u_gui_draw_text(ctx, x, y, fallback, font_size, color);
    }
}

void u_gui_sync_textfield_to_state(u_gui_ctx_t* ctx, int32_t textfield_id, int32_t state_slot) {
    if (!ctx || state_slot < 0 || state_slot >= U_GUI_MAX_STATE_SLOTS) {
        return;
    }
    const char* tf_text = u_gui_get_textfield_text(ctx, textfield_id);
    const u_gui_state_slot_t* s = &ctx->state_slots[state_slot];
    bool new_has_text = (tf_text && tf_text[0] != '\0');
    const char* cur_text = s->has_text ? s->text : "";
    if (s->has_text == new_has_text && strcmp(cur_text, tf_text ? tf_text : "") == 0) {
        return;
    }
    u_gui_set_state_text(ctx, state_slot, tf_text);
}

/* ==================== Active Context & Callback State Helpers ==================== */

u_gui_ctx_t* u_gui_active_ctx(void) {
    return g_u_gui_active_ctx;
}

const char* u_gui_active_get_state(int32_t slot) {
    return u_gui_get_state_text(g_u_gui_active_ctx, slot);
}

void u_gui_active_set_state(int32_t slot, const char* text) {
    u_gui_set_state_text(g_u_gui_active_ctx, slot, text);
}

const char* u_gui_active_get_textfield(int32_t id) {
    return u_gui_get_textfield_text(g_u_gui_active_ctx, id);
}

void u_gui_active_set_textfield(int32_t id, const char* text) {
    u_gui_ctx_t* ctx = g_u_gui_active_ctx;
    if (!ctx || id < 0) {
        return;
    }
    u_gui_textfield_t* tf = u_gui_find_or_create_textfield(ctx, id);
    if (!tf) {
        return;
    }
    char new_buf[sizeof(tf->text)];
    size_t new_len = u_gui_copy_utf8(new_buf, sizeof(new_buf), text);
    if (tf->len == new_len && memcmp(tf->text, new_buf, new_len + 1u) == 0) {
        return;
    }
    memcpy(tf->text, new_buf, new_len + 1u);
    tf->len = new_len;
    u_gui_request_redraw(ctx);
}

void u_gui_active_set_textfield_readonly(int32_t id, int32_t readonly) {
    u_gui_ctx_t* ctx = g_u_gui_active_ctx;
    if (!ctx || id < 0 || id >= 32) {
        return;
    }
    bool next_ro = (readonly != 0);
    bool changed = (ctx->tf_readonly[id] != next_ro);
    ctx->tf_readonly[id] = next_ro;
    if (next_ro && ctx->focused_textfield_id == id) {
        ctx->focused_textfield_id = -1;
        changed = true;
    }
    if (changed) {
        u_gui_request_redraw(ctx);
    }
}

void u_gui_active_set_on_change(void (*cb)(void)) {
    u_gui_ctx_t* ctx = g_u_gui_active_ctx;
    if (!ctx) {
        return;
    }
    ctx->on_change_cb = cb;
}

int32_t u_gui_save_ppm(const u_gui_ctx_t* ctx, const char* path) {
    if (!ctx || !ctx->pixels || !path || path[0] == '\0' || ctx->width <= 0 || ctx->height <= 0) {
        return -1;
    }
    FILE* fp = fopen(path, "wb");
    if (!fp) {
        return -1;
    }
    if (fprintf(fp, "P6\n%d %d\n255\n", (int)ctx->width, (int)ctx->height) < 0) {
        fclose(fp);
        return -1;
    }
    size_t total_bytes = (size_t)ctx->width * (size_t)ctx->height * 3u;
    size_t written = fwrite(ctx->pixels, 1u, total_bytes, fp);
    if (fclose(fp) != 0 || written != total_bytes) {
        return -1;
    }
    return 0;
}

/* ==================== Headless Framebuffer Runner ==================== */

static int u_gui_is_truthy_env(const char* val) {
    return val != NULL && val[0] != '\0' && strcmp(val, "0") != 0;
}

static int32_t u_gui_run_headless(u_gui_ctx_t* ctx, const char* headless_env) {
    u_gui_ctx_t* prev_active = g_u_gui_active_ctx;
    g_u_gui_active_ctx = ctx;
    u_gui_reset_frame_lists(ctx);
    ctx->use_gdi_text = 0;
    ctx->is_rendering = true;
    ctx->needs_redraw = false;
    if (ctx->render_fn) {
        ctx->render_fn(ctx);
    }
    ctx->is_rendering = false;
    g_u_gui_active_ctx = prev_active;

    const char* ppm_path = getenv("U_GUI_OUTPUT_PPM");
    int32_t save_rc = 0;
    int saved = 0;
    if (ppm_path && ppm_path[0] != '\0') {
        save_rc = u_gui_save_ppm(ctx, ppm_path);
        saved = (save_rc == 0);
    }

    const char* summary_env = getenv("U_GUI_SUMMARY");
    int want_summary = u_gui_is_truthy_env(summary_env) ||
                       (headless_env && strcmp(headless_env, "verbose") == 0);
    if (want_summary) {
        if (saved) {
            printf("[u_gui] rendered \"%s\" (%dx%d, %lu button(s)) -> %s\n",
                   ctx->title ? ctx->title : "",
                   (int)ctx->width,
                   (int)ctx->height,
                   (unsigned long)ctx->button_count,
                   ppm_path);
        } else {
            printf("[u_gui] rendered \"%s\" (%dx%d, %lu button(s))\n",
                   ctx->title ? ctx->title : "",
                   (int)ctx->width,
                   (int)ctx->height,
                   (unsigned long)ctx->button_count);
        }
    }

    return save_rc;
}

/* ==================== Win32 Native Window Backend ==================== */

#ifdef _WIN32

static int u_utf8_to_wide(const char* src, WCHAR* dst, int dst_cap) {
    if (!dst || dst_cap <= 0) {
        return 0;
    }
    if (!src || src[0] == '\0') {
        dst[0] = L'\0';
        return 0;
    }
    int written = MultiByteToWideChar(CP_UTF8, 0, src, -1, dst, dst_cap);
    if (written > 0) {
        return written - 1;
    }
    if (GetLastError() == ERROR_INSUFFICIENT_BUFFER && dst_cap > 1) {
        int needed = MultiByteToWideChar(CP_UTF8, 0, src, -1, NULL, 0);
        if (needed > 0) {
            WCHAR* tmp = (WCHAR*)malloc((size_t)needed * sizeof(WCHAR));
            if (tmp) {
                int got = MultiByteToWideChar(CP_UTF8, 0, src, -1, tmp, needed);
                if (got > 0) {
                    int copy_len = got - 1;
                    if (copy_len >= dst_cap) {
                        copy_len = dst_cap - 1;
                    }
                    memcpy(dst, tmp, (size_t)copy_len * sizeof(WCHAR));
                    dst[copy_len] = L'\0';
                    free(tmp);
                    return copy_len;
                }
                free(tmp);
            }
        }
    }
    dst[0] = L'\0';
    return 0;
}

static int u_gui_win32_append_utf16_char(u_gui_ctx_t* ctx, WCHAR ch) {
    if (!ctx || ctx->focused_textfield_id < 0) {
        return 0;
    }
    if (u_gui_is_textfield_readonly(ctx, ctx->focused_textfield_id)) {
        return 0;
    }
    if (ch >= 0xD800u && ch <= 0xDFFFu) {
        return 0;
    }
    u_gui_textfield_t* tf = u_gui_find_or_create_textfield(ctx, ctx->focused_textfield_id);
    if (!tf) {
        return 0;
    }
    char utf8[8];
    int n = WideCharToMultiByte(CP_UTF8, 0, &ch, 1, utf8, (int)sizeof(utf8), NULL, NULL);
    if (n <= 0 || tf->len + (size_t)n >= sizeof(tf->text)) {
        return 0;
    }
    memcpy(tf->text + tf->len, utf8, (size_t)n);
    tf->len += (size_t)n;
    tf->text[tf->len] = '\0';
    return 1;
}

static void u_gui_win32_blit_and_paint(u_gui_ctx_t* ctx, HDC hdc, HWND hwnd) {
    if (!ctx || !ctx->pixels || !ctx->dib_buf) {
        return;
    }

    u_gui_ctx_t* prev_active = g_u_gui_active_ctx;
    g_u_gui_active_ctx = ctx;
    u_gui_reset_frame_lists(ctx);
    ctx->use_gdi_text = 1;
    ctx->is_rendering = true;
    ctx->needs_redraw = false;
    if (ctx->render_fn) {
        ctx->render_fn(ctx);
    }
    ctx->is_rendering = false;
    ctx->use_gdi_text = 0;
    g_u_gui_active_ctx = prev_active;

    RECT client_rc;
    int32_t buf_w = ctx->width;
    int32_t buf_h = ctx->height;
    if (hwnd && GetClientRect(hwnd, &client_rc)) {
        int32_t cw = (int32_t)(client_rc.right - client_rc.left);
        int32_t ch = (int32_t)(client_rc.bottom - client_rc.top);
        if (cw > 0 && ch > 0) {
            buf_w = cw;
            buf_h = ch;
        }
    }
    if (buf_w <= 0 || buf_h <= 0) {
        return;
    }

    HDC mem_dc = CreateCompatibleDC(hdc);
    HBITMAP mem_bmp = mem_dc ? CreateCompatibleBitmap(hdc, buf_w, buf_h) : NULL;
    HGDIOBJ old_bmp = (mem_dc && mem_bmp) ? SelectObject(mem_dc, mem_bmp) : NULL;
    HDC draw_dc = (mem_dc && mem_bmp && old_bmp) ? mem_dc : hdc;

    if (buf_w > ctx->width || buf_h > ctx->height) {
        HBRUSH bg_brush = CreateSolidBrush(RGB(ctx->pixels[0], ctx->pixels[1], ctx->pixels[2]));
        if (bg_brush) {
            RECT fill_rc = {0, 0, buf_w, buf_h};
            FillRect(draw_dc, &fill_rc, bg_brush);
            DeleteObject(bg_brush);
        }
    }

    for (int32_t y = 0; y < ctx->height; ++y) {
        const uint8_t* src = ctx->pixels + (size_t)y * (size_t)ctx->width * 3u;
        uint8_t* dst = ctx->dib_buf + (size_t)y * (size_t)ctx->dib_stride;
        for (int32_t x = 0; x < ctx->width; ++x) {
            dst[0] = src[2]; /* B */
            dst[1] = src[1]; /* G */
            dst[2] = src[0]; /* R */
            src += 3;
            dst += 3;
        }
    }

    BITMAPINFO bmi;
    memset(&bmi, 0, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = ctx->width;
    bmi.bmiHeader.biHeight = -ctx->height; /* top-down DIB */
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 24;
    bmi.bmiHeader.biCompression = BI_RGB;

    StretchDIBits(draw_dc,
                  0,
                  0,
                  ctx->width,
                  ctx->height,
                  0,
                  0,
                  ctx->width,
                  ctx->height,
                  ctx->dib_buf,
                  &bmi,
                  DIB_RGB_COLORS,
                  SRCCOPY);

    SetBkMode(draw_dc, TRANSPARENT);
    HFONT cur_font = NULL;
    HGDIOBJ old_font = NULL;
    int cur_font_height = 0;

    for (size_t i = 0u; i < ctx->text_count; ++i) {
        const u_gui_text_cmd_t* tc = &ctx->texts[i];
        if (!tc->text || tc->text[0] == '\0' || tc->clip_w <= 0 || tc->clip_h <= 0) {
            continue;
        }
        int font_height = (tc->font_size > 0) ? -tc->font_size : -14;
        if (!cur_font || cur_font_height != font_height) {
            if (old_font) {
                SelectObject(draw_dc, old_font);
                old_font = NULL;
            }
            if (cur_font) {
                DeleteObject(cur_font);
                cur_font = NULL;
            }
            cur_font = CreateFontW(font_height,
                                   0,
                                   0,
                                   0,
                                   FW_NORMAL,
                                   FALSE,
                                   FALSE,
                                   FALSE,
                                   DEFAULT_CHARSET,
                                   OUT_DEFAULT_PRECIS,
                                   CLIP_DEFAULT_PRECIS,
                                   CLEARTYPE_QUALITY,
                                   DEFAULT_PITCH | FF_SWISS,
                                   L"Segoe UI");
            cur_font_height = font_height;
            old_font = cur_font ? SelectObject(draw_dc, cur_font) : NULL;
        }

        SetTextColor(draw_dc, RGB(tc->color.r, tc->color.g, tc->color.b));
        RECT clip_rc;
        clip_rc.left = tc->clip_x;
        clip_rc.top = tc->clip_y;
        clip_rc.right = tc->clip_x + tc->clip_w;
        clip_rc.bottom = tc->clip_y + tc->clip_h;

        WCHAR wstack[512];
        WCHAR* wptr = wstack;
        int wlen = 0;
        int needed = MultiByteToWideChar(CP_UTF8, 0, tc->text, -1, NULL, 0);
        if (needed > 0) {
            if (needed <= (int)(sizeof(wstack) / sizeof(wstack[0]))) {
                wlen = u_utf8_to_wide(tc->text, wstack, (int)(sizeof(wstack) / sizeof(wstack[0])));
            } else {
                WCHAR* heap_buf = (WCHAR*)malloc((size_t)needed * sizeof(WCHAR));
                if (heap_buf) {
                    wlen = u_utf8_to_wide(tc->text, heap_buf, needed);
                    wptr = heap_buf;
                } else {
                    wlen = u_utf8_to_wide(tc->text, wstack, (int)(sizeof(wstack) / sizeof(wstack[0])));
                }
            }
            if (wlen > 0) {
                ExtTextOutW(draw_dc,
                            tc->x,
                            tc->y,
                            ETO_CLIPPED,
                            &clip_rc,
                            wptr,
                            (UINT)wlen,
                            NULL);
            }
            if (wptr != wstack) {
                free(wptr);
            }
        }
    }

    if (old_font) {
        SelectObject(draw_dc, old_font);
    }
    if (cur_font) {
        DeleteObject(cur_font);
    }

    if (draw_dc == mem_dc) {
        BitBlt(hdc, 0, 0, buf_w, buf_h, mem_dc, 0, 0, SRCCOPY);
    }
    if (old_bmp) {
        SelectObject(mem_dc, old_bmp);
    }
    if (mem_bmp) {
        DeleteObject(mem_bmp);
    }
    if (mem_dc) {
        DeleteDC(mem_dc);
    }
}

static int u_gui_win32_resize_buffers(u_gui_ctx_t* ctx, int32_t new_w, int32_t new_h) {
    if (!ctx) {
        return 0;
    }
    if (new_w < 1) {
        new_w = 1;
    } else if (new_w > 16384) {
        new_w = 16384;
    }
    if (new_h < 1) {
        new_h = 1;
    } else if (new_h > 16384) {
        new_h = 16384;
    }
    if (new_w == ctx->width && new_h == ctx->height) {
        return 0;
    }

    int32_t new_stride = ((new_w * 3) + 3) & ~3;
    size_t fb_bytes = (size_t)new_w * (size_t)new_h * 3u;
    size_t dib_bytes = (size_t)new_stride * (size_t)new_h;

    uint8_t* new_pixels = (uint8_t*)calloc(fb_bytes, 1u);
    if (!new_pixels) {
        return 0;
    }
    uint8_t* new_dib = (uint8_t*)calloc(dib_bytes, 1u);
    if (!new_dib) {
        free(new_pixels);
        return 0;
    }

    free(ctx->pixels);
    free(ctx->dib_buf);
    ctx->pixels = new_pixels;
    ctx->dib_buf = new_dib;
    ctx->width = new_w;
    ctx->height = new_h;
    ctx->dib_stride = new_stride;
    u_gui_reset_clip(ctx);
    u_gui_clamp_scroll(ctx);
    return 1;
}

static int u_gui_win32_cycle_textfield_focus(u_gui_ctx_t* ctx, int reverse) {
    if (!ctx || ctx->textfield_count == 0u) {
        return 0;
    }

    int has_cur = 0;
    uint32_t cur_order = 0u;
    for (size_t i = 0u; i < ctx->textfield_count; ++i) {
        const u_gui_textfield_t* tf = &ctx->textfields[i];
        if (!tf->visible || u_gui_is_textfield_readonly(ctx, tf->id)) {
            continue;
        }
        if (tf->id == ctx->focused_textfield_id) {
            has_cur = 1;
            cur_order = tf->draw_order;
            break;
        }
    }

    int found_next = 0;
    int32_t next_id = -1;
    uint32_t next_order = 0u;

    int found_wrap = 0;
    int32_t wrap_id = -1;
    uint32_t wrap_order = 0u;

    for (size_t i = 0u; i < ctx->textfield_count; ++i) {
        const u_gui_textfield_t* tf = &ctx->textfields[i];
        if (!tf->visible || u_gui_is_textfield_readonly(ctx, tf->id)) {
            continue;
        }

        if (!reverse) {
            if (!found_wrap || tf->draw_order < wrap_order) {
                found_wrap = 1;
                wrap_id = tf->id;
                wrap_order = tf->draw_order;
            }
            if (has_cur && tf->draw_order > cur_order) {
                if (!found_next || tf->draw_order < next_order) {
                    found_next = 1;
                    next_id = tf->id;
                    next_order = tf->draw_order;
                }
            }
        } else {
            if (!found_wrap || tf->draw_order > wrap_order) {
                found_wrap = 1;
                wrap_id = tf->id;
                wrap_order = tf->draw_order;
            }
            if (has_cur && tf->draw_order < cur_order) {
                if (!found_next || tf->draw_order > next_order) {
                    found_next = 1;
                    next_id = tf->id;
                    next_order = tf->draw_order;
                }
            }
        }
    }

    int32_t target_id = found_next ? next_id : (found_wrap ? wrap_id : -1);
    if (target_id < 0 || ctx->focused_textfield_id == target_id) {
        return 0;
    }
    ctx->focused_textfield_id = target_id;
    return 1;
}

static void u_gui_win32_copy_to_clipboard(HWND hwnd, const char* utf8) {
    if (!hwnd || !utf8 || utf8[0] == '\0') {
        return;
    }
    int needed = MultiByteToWideChar(CP_UTF8, 0, utf8, -1, NULL, 0);
    if (needed <= 0) {
        return;
    }
    HGLOBAL hmem = GlobalAlloc(GMEM_MOVEABLE, (size_t)needed * sizeof(WCHAR));
    if (!hmem) {
        return;
    }
    WCHAR* dst = (WCHAR*)GlobalLock(hmem);
    if (!dst) {
        GlobalFree(hmem);
        return;
    }
    int written = MultiByteToWideChar(CP_UTF8, 0, utf8, -1, dst, needed);
    GlobalUnlock(hmem);
    if (written <= 0) {
        GlobalFree(hmem);
        return;
    }
    if (!OpenClipboard(hwnd)) {
        GlobalFree(hmem);
        return;
    }
    EmptyClipboard();
    if (!SetClipboardData(CF_UNICODETEXT, hmem)) {
        GlobalFree(hmem);
    }
    CloseClipboard();
}

static int u_gui_win32_paste_from_clipboard(HWND hwnd, u_gui_ctx_t* ctx) {
    if (!hwnd || !ctx || ctx->focused_textfield_id < 0) {
        return 0;
    }
    if (u_gui_is_textfield_readonly(ctx, ctx->focused_textfield_id)) {
        return 0;
    }
    u_gui_textfield_t* tf = u_gui_find_or_create_textfield(ctx, ctx->focused_textfield_id);
    if (!tf || tf->len + 1u >= sizeof(tf->text)) {
        return 0;
    }
    if (!IsClipboardFormatAvailable(CF_UNICODETEXT) || !OpenClipboard(hwnd)) {
        return 0;
    }

    int changed = 0;
    HANDLE hdata = GetClipboardData(CF_UNICODETEXT);
    const WCHAR* wtext = hdata ? (const WCHAR*)GlobalLock(hdata) : NULL;
    if (wtext) {
        for (size_t i = 0u; wtext[i] != L'\0'; ++i) {
            WCHAR ch = wtext[i];
            if (ch == L'\r' || ch == L'\n' || ch < 0x20u || ch == 0x7Fu) {
                continue;
            }
            WCHAR pair[2];
            int pair_len = 1;
            pair[0] = ch;
            if (ch >= 0xD800u && ch <= 0xDBFFu) {
                WCHAR next = wtext[i + 1u];
                if (next >= 0xDC00u && next <= 0xDFFFu) {
                    pair[1] = next;
                    pair_len = 2;
                    i++;
                } else {
                    continue;
                }
            } else if (ch >= 0xDC00u && ch <= 0xDFFFu) {
                continue;
            }
            char utf8[8];
            int n = WideCharToMultiByte(CP_UTF8, 0, pair, pair_len, utf8, (int)sizeof(utf8), NULL, NULL);
            if (n <= 0) {
                continue;
            }
            if (tf->len + (size_t)n >= sizeof(tf->text)) {
                break;
            }
            memcpy(tf->text + tf->len, utf8, (size_t)n);
            tf->len += (size_t)n;
            tf->text[tf->len] = '\0';
            changed = 1;
        }
        GlobalUnlock(hdata);
    }

    CloseClipboard();
    return changed;
}

static LRESULT CALLBACK u_gui_win32_wndproc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    if (msg == WM_NCCREATE) {
        CREATESTRUCTW* cs = (CREATESTRUCTW*)lParam;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (LONG_PTR)cs->lpCreateParams);
        return DefWindowProcW(hwnd, msg, wParam, lParam);
    }

    u_gui_ctx_t* ctx = (u_gui_ctx_t*)GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    switch (msg) {
        case WM_ERASEBKGND:
            return 1;

        case WM_SIZE: {
            if (ctx && wParam != SIZE_MINIMIZED) {
                int32_t new_w = (int32_t)(uint16_t)LOWORD(lParam);
                int32_t new_h = (int32_t)(uint16_t)HIWORD(lParam);
                if (new_w < 1) {
                    new_w = 1;
                }
                if (new_h < 1) {
                    new_h = 1;
                }
                if (u_gui_win32_resize_buffers(ctx, new_w, new_h)) {
                    InvalidateRect(hwnd, NULL, FALSE);
                }
            }
            return 0;
        }

        case WM_DPICHANGED: {
            const RECT* suggested = (const RECT*)lParam;
            if (suggested) {
                int32_t win_w = (int32_t)(suggested->right - suggested->left);
                int32_t win_h = (int32_t)(suggested->bottom - suggested->top);
                if (win_w < 1) {
                    win_w = 1;
                }
                if (win_h < 1) {
                    win_h = 1;
                }
                SetWindowPos(hwnd,
                             NULL,
                             suggested->left,
                             suggested->top,
                             win_w,
                             win_h,
                             SWP_NOZORDER | SWP_NOACTIVATE);
                InvalidateRect(hwnd, NULL, FALSE);
            }
            return 0;
        }

        case WM_PAINT: {
            PAINTSTRUCT ps;
            HDC hdc = BeginPaint(hwnd, &ps);
            if (ctx) {
                u_gui_win32_blit_and_paint(ctx, hdc, hwnd);
            }
            EndPaint(hwnd, &ps);
            return 0;
        }

        case WM_LBUTTONDOWN: {
            if (ctx) {
                int32_t mx = (int32_t)(int16_t)(LOWORD(lParam));
                int32_t my = (int32_t)(int16_t)(HIWORD(lParam));
                int repaint = u_gui_handle_mouse_down(ctx, mx, my);
                if (repaint || ctx->needs_redraw) {
                    InvalidateRect(hwnd, NULL, FALSE);
                }
            }
            return 0;
        }

        case WM_KEYDOWN: {
            if (ctx) {
                int ctrl = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
                int shift = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
                if (wParam == VK_TAB) {
                    if (u_gui_win32_cycle_textfield_focus(ctx, shift)) {
                        InvalidateRect(hwnd, NULL, FALSE);
                    }
                    return 0;
                }
                if (wParam == VK_ESCAPE) {
                    if (ctx->focused_textfield_id >= 0) {
                        ctx->focused_textfield_id = -1;
                        InvalidateRect(hwnd, NULL, FALSE);
                    }
                    return 0;
                }
                if (wParam == VK_RETURN) {
                    if (ctx->focused_textfield_id >= 0) {
                        ctx->focused_textfield_id = -1;
                        u_gui_fire_on_change(ctx);
                        InvalidateRect(hwnd, NULL, FALSE);
                    }
                    return 0;
                }
                if (ctrl && wParam == 'C') {
                    if (ctx->focused_textfield_id >= 0) {
                        const u_gui_textfield_t* tf =
                            u_gui_find_textfield(ctx, ctx->focused_textfield_id);
                        if (tf && tf->len > 0u) {
                            u_gui_win32_copy_to_clipboard(hwnd, tf->text);
                        }
                    }
                    return 0;
                }
                if (ctrl && wParam == 'V') {
                    if (ctx->focused_textfield_id >= 0 &&
                        !u_gui_is_textfield_readonly(ctx, ctx->focused_textfield_id)) {
                        if (u_gui_win32_paste_from_clipboard(hwnd, ctx)) {
                            u_gui_fire_on_change(ctx);
                            InvalidateRect(hwnd, NULL, FALSE);
                        }
                    }
                    return 0;
                }
            }
            return DefWindowProcW(hwnd, msg, wParam, lParam);
        }

        case WM_CHAR: {
            if (ctx && ctx->focused_textfield_id >= 0 &&
                !u_gui_is_textfield_readonly(ctx, ctx->focused_textfield_id)) {
                int32_t focused_id = ctx->focused_textfield_id;
                const u_gui_textfield_t* tf = u_gui_find_textfield(ctx, focused_id);
                size_t old_len = tf ? tf->len : 0u;
                int changed = 0;
                if (wParam <= 127u) {
                    u_gui_inject_char(ctx, (char)(wParam & 0x7Fu));
                    tf = u_gui_find_textfield(ctx, focused_id);
                    changed = (tf && tf->len != old_len);
                } else if (wParam <= 0xFFFFu) {
                    changed = u_gui_win32_append_utf16_char(ctx, (WCHAR)wParam);
                    if (changed) {
                        u_gui_fire_on_change(ctx);
                    }
                }
                if (changed) {
                    InvalidateRect(hwnd, NULL, FALSE);
                }
            }
            return 0;
        }

        case WM_MOUSEWHEEL: {
            if (ctx) {
                int32_t wheel_delta = (int32_t)(int16_t)(HIWORD(wParam));
                int32_t step = -(wheel_delta * 40) / 120;
                if (wheel_delta != 0 && step == 0) {
                    step = (wheel_delta > 0) ? -1 : 1;
                }
                int32_t old_y = ctx->scroll_y;
                u_gui_scroll_by(ctx, step);
                if (ctx->scroll_y != old_y) {
                    InvalidateRect(hwnd, NULL, FALSE);
                }
            }
            return 0;
        }

        case WM_DESTROY:
            if (g_u_gui_active_ctx == ctx) {
                g_u_gui_active_ctx = NULL;
            }
            PostQuitMessage(0);
            return 0;

        default:
            return DefWindowProcW(hwnd, msg, wParam, lParam);
    }
}

static int32_t u_gui_run_win32(u_gui_ctx_t* ctx) {
    static const WCHAR kClassName[] = L"ULangNativeGuiWindowClass";
    HINSTANCE hinst = GetModuleHandleA(NULL);
    HICON app_icon = LoadIconA(hinst, "IDI_ICON1");

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = u_gui_win32_wndproc;
    wc.hInstance = hinst;
    wc.hIcon = app_icon;
    wc.hIconSm = app_icon;
    wc.hCursor = LoadCursorA(NULL, IDC_ARROW);
    wc.hbrBackground = NULL;
    wc.lpszClassName = kClassName;

    if (!RegisterClassExW(&wc) && GetLastError() != ERROR_CLASS_ALREADY_EXISTS) {
        return -1;
    }

    DWORD style = WS_OVERLAPPEDWINDOW;
    RECT rc;
    rc.left = 0;
    rc.top = 0;
    rc.right = ctx->width;
    rc.bottom = ctx->height;
    AdjustWindowRect(&rc, style, FALSE);

    WCHAR title_w[256];
    u_utf8_to_wide(ctx->title ? ctx->title : "U-Lang App",
                   title_w,
                   (int)(sizeof(title_w) / sizeof(title_w[0])));

    HWND hwnd = CreateWindowExW(0,
                                kClassName,
                                title_w,
                                style,
                                CW_USEDEFAULT,
                                CW_USEDEFAULT,
                                rc.right - rc.left,
                                rc.bottom - rc.top,
                                NULL,
                                NULL,
                                hinst,
                                ctx);
    if (!hwnd) {
        return -1;
    }

    if (app_icon) {
        SendMessageW(hwnd, WM_SETICON, ICON_BIG, (LPARAM)app_icon);
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL, (LPARAM)app_icon);
    }

    u_gui_ctx_t* prev_active = g_u_gui_active_ctx;
    g_u_gui_active_ctx = ctx;
    ctx->hwnd = hwnd;
    ShowWindow(hwnd, SW_SHOWDEFAULT);
    UpdateWindow(hwnd);

    MSG msg;
    while (GetMessageW(&msg, NULL, 0u, 0u) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    ctx->hwnd = NULL;
    g_u_gui_active_ctx = prev_active;
    return 0;
}

#elif defined(__linux__)

/* ==================== Dynamic Linux Wayland Window Backend ==================== */

typedef struct u_wl_interface u_wl_interface_t;

typedef struct u_wl_message {
    const char* name;
    const char* signature;
    const u_wl_interface_t** types;
} u_wl_message_t;

struct u_wl_interface {
    const char* name;
    int version;
    int method_count;
    const u_wl_message_t* methods;
    int event_count;
    const u_wl_message_t* events;
};

typedef int32_t u_wl_fixed_t;

typedef struct u_wl_array {
    size_t size;
    size_t alloc;
    void* data;
} u_wl_array_t;

enum {
    U_WL_DISPLAY_GET_REGISTRY         = 1,
    U_WL_REGISTRY_BIND                = 0,
    U_WL_COMPOSITOR_CREATE_SURFACE    = 0,
    U_WL_SURFACE_DESTROY              = 0,
    U_WL_SURFACE_ATTACH               = 1,
    U_WL_SURFACE_DAMAGE               = 2,
    U_WL_SURFACE_COMMIT               = 6,
    U_WL_SHM_CREATE_POOL              = 0,
    U_WL_SHM_FORMAT_XRGB8888          = 1,
    U_WL_SHM_POOL_CREATE_BUFFER       = 0,
    U_WL_SHM_POOL_DESTROY             = 1,
    U_WL_BUFFER_DESTROY               = 0,
    U_WL_SEAT_GET_POINTER             = 0,
    U_WL_SEAT_GET_KEYBOARD            = 1,
    U_WL_SEAT_CAP_POINTER             = 1,
    U_WL_SEAT_CAP_KEYBOARD            = 2,
    U_WL_POINTER_BUTTON_STATE_PRESSED = 1,
    U_WL_POINTER_AXIS_VERTICAL_SCROLL = 0,
    U_WL_KEYBOARD_KEY_STATE_PRESSED   = 1,
    U_WL_BTN_LEFT                     = 0x110,
    U_XDG_WM_BASE_DESTROY             = 0,
    U_XDG_WM_BASE_GET_XDG_SURFACE     = 2,
    U_XDG_WM_BASE_PONG                = 3,
    U_XDG_SURFACE_DESTROY             = 0,
    U_XDG_SURFACE_GET_TOPLEVEL        = 1,
    U_XDG_SURFACE_ACK_CONFIGURE       = 4,
    U_XDG_TOPLEVEL_DESTROY            = 0,
    U_XDG_TOPLEVEL_SET_TITLE          = 2,
    U_XDG_TOPLEVEL_SET_APP_ID         = 3
};

enum {
    U_WL_KEY_ESC        = 1,
    U_WL_KEY_BACKSPACE  = 14,
    U_WL_KEY_ENTER      = 28,
    U_WL_KEY_LEFTCTRL   = 29,
    U_WL_KEY_LEFTSHIFT  = 42,
    U_WL_KEY_RIGHTSHIFT = 54,
    U_WL_KEY_LEFTALT    = 56,
    U_WL_KEY_CAPSLOCK   = 58,
    U_WL_KEY_KPENTER    = 96,
    U_WL_KEY_RIGHTCTRL  = 97,
    U_WL_KEY_RIGHTALT   = 100,
    U_WL_KEY_UP         = 103,
    U_WL_KEY_PAGEUP     = 104,
    U_WL_KEY_DOWN       = 108,
    U_WL_KEY_PAGEDOWN   = 109,
    U_WL_KEY_DELETE     = 111
};

typedef void* (*u_wl_display_connect_fn)(const char*);
typedef void (*u_wl_display_disconnect_fn)(void*);
typedef int (*u_wl_display_roundtrip_fn)(void*);
typedef int (*u_wl_display_dispatch_fn)(void*);
typedef int (*u_wl_display_dispatch_pending_fn)(void*);
typedef int (*u_wl_display_flush_fn)(void*);
typedef int (*u_wl_display_get_fd_fn)(void*);
typedef void* (*u_wl_proxy_marshal_constructor_fn)(void*, uint32_t, const u_wl_interface_t*, ...);
typedef void* (*u_wl_proxy_marshal_constructor_versioned_fn)(void*,
                                                             uint32_t,
                                                             const u_wl_interface_t*,
                                                             uint32_t,
                                                             ...);
typedef void (*u_wl_proxy_marshal_fn)(void*, uint32_t, ...);
typedef int (*u_wl_proxy_add_listener_fn)(void*, void (**)(void), void*);
typedef void (*u_wl_proxy_destroy_fn)(void*);

typedef struct u_wl_api {
    void* lib;

    u_wl_display_connect_fn wl_display_connect;
    u_wl_display_disconnect_fn wl_display_disconnect;
    u_wl_display_roundtrip_fn wl_display_roundtrip;
    u_wl_display_dispatch_fn wl_display_dispatch;
    u_wl_display_dispatch_pending_fn wl_display_dispatch_pending;
    u_wl_display_flush_fn wl_display_flush;
    u_wl_display_get_fd_fn wl_display_get_fd;

    u_wl_proxy_marshal_constructor_fn wl_proxy_marshal_constructor;
    u_wl_proxy_marshal_constructor_versioned_fn wl_proxy_marshal_constructor_versioned;
    u_wl_proxy_marshal_fn wl_proxy_marshal;
    u_wl_proxy_add_listener_fn wl_proxy_add_listener;
    u_wl_proxy_destroy_fn wl_proxy_destroy;

    const u_wl_interface_t* wl_display_interface;
    const u_wl_interface_t* wl_registry_interface;
    const u_wl_interface_t* wl_compositor_interface;
    const u_wl_interface_t* wl_surface_interface;
    const u_wl_interface_t* wl_shm_interface;
    const u_wl_interface_t* wl_shm_pool_interface;
    const u_wl_interface_t* wl_buffer_interface;
    const u_wl_interface_t* wl_seat_interface;
    const u_wl_interface_t* wl_pointer_interface;
    const u_wl_interface_t* wl_keyboard_interface;

    /* ABI-compatible xdg-shell stable (v1) interface tables */
    const u_wl_interface_t* null_types[4];
    const u_wl_interface_t* types_create_positioner[1];
    const u_wl_interface_t* types_get_xdg_surface[2];
    const u_wl_interface_t* types_get_toplevel[1];
    const u_wl_interface_t* types_get_popup[3];
    const u_wl_interface_t* types_set_parent[1];
    const u_wl_interface_t* types_seat_args[4];

    u_wl_message_t xdg_wm_base_methods[4];
    u_wl_message_t xdg_wm_base_events[1];
    u_wl_message_t xdg_surface_methods[5];
    u_wl_message_t xdg_surface_events[1];
    u_wl_message_t xdg_toplevel_methods[14];
    u_wl_message_t xdg_toplevel_events[2];

    u_wl_interface_t xdg_positioner_interface;
    u_wl_interface_t xdg_popup_interface;
    u_wl_interface_t xdg_wm_base_interface;
    u_wl_interface_t xdg_surface_interface;
    u_wl_interface_t xdg_toplevel_interface;
} u_wl_api_t;

typedef struct u_wl_registry_listener {
    void (*global)(void* data, void* registry, uint32_t name, const char* interface, uint32_t version);
    void (*global_remove)(void* data, void* registry, uint32_t name);
} u_wl_registry_listener_t;

typedef struct u_wl_buffer_listener {
    void (*release)(void* data, void* buffer);
} u_wl_buffer_listener_t;

typedef struct u_wl_seat_listener {
    void (*capabilities)(void* data, void* seat, uint32_t capabilities);
    void (*name)(void* data, void* seat, const char* name);
} u_wl_seat_listener_t;

typedef struct u_wl_pointer_listener {
    void (*enter)(void* data, void* pointer, uint32_t serial, void* surface, u_wl_fixed_t sx, u_wl_fixed_t sy);
    void (*leave)(void* data, void* pointer, uint32_t serial, void* surface);
    void (*motion)(void* data, void* pointer, uint32_t time, u_wl_fixed_t sx, u_wl_fixed_t sy);
    void (*button)(void* data, void* pointer, uint32_t serial, uint32_t time, uint32_t button, uint32_t state);
    void (*axis)(void* data, void* pointer, uint32_t time, uint32_t axis, u_wl_fixed_t value);
    void (*frame)(void* data, void* pointer);
    void (*axis_source)(void* data, void* pointer, uint32_t axis_source);
    void (*axis_stop)(void* data, void* pointer, uint32_t time, uint32_t axis);
    void (*axis_discrete)(void* data, void* pointer, uint32_t axis, int32_t discrete);
    void (*axis_value120)(void* data, void* pointer, uint32_t axis, int32_t value120);
    void (*axis_relative_direction)(void* data, void* pointer, uint32_t axis, uint32_t direction);
} u_wl_pointer_listener_t;

typedef struct u_wl_keyboard_listener {
    void (*keymap)(void* data, void* keyboard, uint32_t format, int32_t fd, uint32_t size);
    void (*enter)(void* data, void* keyboard, uint32_t serial, void* surface, u_wl_array_t* keys);
    void (*leave)(void* data, void* keyboard, uint32_t serial, void* surface);
    void (*key)(void* data, void* keyboard, uint32_t serial, uint32_t time, uint32_t key, uint32_t state);
    void (*modifiers)(void* data,
                      void* keyboard,
                      uint32_t serial,
                      uint32_t mods_depressed,
                      uint32_t mods_latched,
                      uint32_t mods_locked,
                      uint32_t group);
    void (*repeat_info)(void* data, void* keyboard, int32_t rate, int32_t delay);
} u_wl_keyboard_listener_t;

typedef struct u_xdg_wm_base_listener {
    void (*ping)(void* data, void* xdg_wm_base, uint32_t serial);
} u_xdg_wm_base_listener_t;

typedef struct u_xdg_surface_listener {
    void (*configure)(void* data, void* xdg_surface, uint32_t serial);
} u_xdg_surface_listener_t;

typedef struct u_xdg_toplevel_listener {
    void (*configure)(void* data, void* xdg_toplevel, int32_t width, int32_t height, u_wl_array_t* states);
    void (*close)(void* data, void* xdg_toplevel);
} u_xdg_toplevel_listener_t;

typedef struct u_wl_state {
    u_gui_ctx_t* ctx;
    u_wl_api_t api;

    void* display;
    void* registry;
    void* compositor;
    void* shm;
    void* xdg_wm_base;
    void* seat;
    void* pointer;
    void* keyboard;
    void* surface;
    void* xdg_surface;
    void* xdg_toplevel;

    int shm_fd;
    uint8_t* shm_data;
    size_t shm_size;
    size_t frame_bytes;
    void* shm_pool;
    void* buffers[2];
    int buffer_busy[2];

    int configured;
    int running;
    int dirty;

    int32_t pointer_x;
    int32_t pointer_y;

    int has_mods_event;
    uint32_t mods_depressed;
    uint32_t mods_locked;
    int key_shift_l;
    int key_shift_r;
    int key_ctrl_l;
    int key_ctrl_r;
    int key_alt_l;
    int key_alt_r;
    int key_caps_lock;
} u_wl_state_t;

static int u_wl_load_sym(void* lib, void* fn_dst, size_t fn_size, const char* name) {
    void* sym = dlsym(lib, name);
    if (!sym) {
        return 0;
    }
    memcpy(fn_dst, &sym, fn_size);
    return 1;
}

static int u_wl_load_iface(void* lib, const u_wl_interface_t** iface_dst, const char* name) {
    void* sym = dlsym(lib, name);
    if (!sym) {
        return 0;
    }
    *iface_dst = (const u_wl_interface_t*)sym;
    return 1;
}

static void u_wl_init_xdg_interfaces(u_wl_api_t* api) {
    api->null_types[0] = NULL;
    api->null_types[1] = NULL;
    api->null_types[2] = NULL;
    api->null_types[3] = NULL;

    api->types_create_positioner[0] = &api->xdg_positioner_interface;

    api->types_get_xdg_surface[0] = &api->xdg_surface_interface;
    api->types_get_xdg_surface[1] = api->wl_surface_interface;

    api->types_get_toplevel[0] = &api->xdg_toplevel_interface;

    api->types_get_popup[0] = &api->xdg_popup_interface;
    api->types_get_popup[1] = &api->xdg_surface_interface;
    api->types_get_popup[2] = &api->xdg_positioner_interface;

    api->types_set_parent[0] = &api->xdg_toplevel_interface;

    api->types_seat_args[0] = api->wl_seat_interface;
    api->types_seat_args[1] = NULL;
    api->types_seat_args[2] = NULL;
    api->types_seat_args[3] = NULL;

    api->xdg_positioner_interface.name = "xdg_positioner";
    api->xdg_positioner_interface.version = 1;
    api->xdg_positioner_interface.method_count = 0;
    api->xdg_positioner_interface.methods = NULL;
    api->xdg_positioner_interface.event_count = 0;
    api->xdg_positioner_interface.events = NULL;

    api->xdg_popup_interface.name = "xdg_popup";
    api->xdg_popup_interface.version = 1;
    api->xdg_popup_interface.method_count = 0;
    api->xdg_popup_interface.methods = NULL;
    api->xdg_popup_interface.event_count = 0;
    api->xdg_popup_interface.events = NULL;

    /* xdg_wm_base (stable v1) */
    api->xdg_wm_base_methods[0].name = "destroy";
    api->xdg_wm_base_methods[0].signature = "";
    api->xdg_wm_base_methods[0].types = api->null_types;

    api->xdg_wm_base_methods[1].name = "create_positioner";
    api->xdg_wm_base_methods[1].signature = "n";
    api->xdg_wm_base_methods[1].types = api->types_create_positioner;

    api->xdg_wm_base_methods[2].name = "get_xdg_surface";
    api->xdg_wm_base_methods[2].signature = "no";
    api->xdg_wm_base_methods[2].types = api->types_get_xdg_surface;

    api->xdg_wm_base_methods[3].name = "pong";
    api->xdg_wm_base_methods[3].signature = "u";
    api->xdg_wm_base_methods[3].types = api->null_types;

    api->xdg_wm_base_events[0].name = "ping";
    api->xdg_wm_base_events[0].signature = "u";
    api->xdg_wm_base_events[0].types = api->null_types;

    api->xdg_wm_base_interface.name = "xdg_wm_base";
    api->xdg_wm_base_interface.version = 1;
    api->xdg_wm_base_interface.method_count = 4;
    api->xdg_wm_base_interface.methods = api->xdg_wm_base_methods;
    api->xdg_wm_base_interface.event_count = 1;
    api->xdg_wm_base_interface.events = api->xdg_wm_base_events;

    /* xdg_surface (stable v1) */
    api->xdg_surface_methods[0].name = "destroy";
    api->xdg_surface_methods[0].signature = "";
    api->xdg_surface_methods[0].types = api->null_types;

    api->xdg_surface_methods[1].name = "get_toplevel";
    api->xdg_surface_methods[1].signature = "n";
    api->xdg_surface_methods[1].types = api->types_get_toplevel;

    api->xdg_surface_methods[2].name = "get_popup";
    api->xdg_surface_methods[2].signature = "n?oo";
    api->xdg_surface_methods[2].types = api->types_get_popup;

    api->xdg_surface_methods[3].name = "set_window_geometry";
    api->xdg_surface_methods[3].signature = "iiii";
    api->xdg_surface_methods[3].types = api->null_types;

    api->xdg_surface_methods[4].name = "ack_configure";
    api->xdg_surface_methods[4].signature = "u";
    api->xdg_surface_methods[4].types = api->null_types;

    api->xdg_surface_events[0].name = "configure";
    api->xdg_surface_events[0].signature = "u";
    api->xdg_surface_events[0].types = api->null_types;

    api->xdg_surface_interface.name = "xdg_surface";
    api->xdg_surface_interface.version = 1;
    api->xdg_surface_interface.method_count = 5;
    api->xdg_surface_interface.methods = api->xdg_surface_methods;
    api->xdg_surface_interface.event_count = 1;
    api->xdg_surface_interface.events = api->xdg_surface_events;

    /* xdg_toplevel (stable v1) */
    api->xdg_toplevel_methods[0].name = "destroy";
    api->xdg_toplevel_methods[0].signature = "";
    api->xdg_toplevel_methods[0].types = api->null_types;

    api->xdg_toplevel_methods[1].name = "set_parent";
    api->xdg_toplevel_methods[1].signature = "?o";
    api->xdg_toplevel_methods[1].types = api->types_set_parent;

    api->xdg_toplevel_methods[2].name = "set_title";
    api->xdg_toplevel_methods[2].signature = "s";
    api->xdg_toplevel_methods[2].types = api->null_types;

    api->xdg_toplevel_methods[3].name = "set_app_id";
    api->xdg_toplevel_methods[3].signature = "s";
    api->xdg_toplevel_methods[3].types = api->null_types;

    api->xdg_toplevel_methods[4].name = "show_window_menu";
    api->xdg_toplevel_methods[4].signature = "ouii";
    api->xdg_toplevel_methods[4].types = api->types_seat_args;

    api->xdg_toplevel_methods[5].name = "move";
    api->xdg_toplevel_methods[5].signature = "ou";
    api->xdg_toplevel_methods[5].types = api->types_seat_args;

    api->xdg_toplevel_methods[6].name = "resize";
    api->xdg_toplevel_methods[6].signature = "ouu";
    api->xdg_toplevel_methods[6].types = api->types_seat_args;

    api->xdg_toplevel_methods[7].name = "set_max_size";
    api->xdg_toplevel_methods[7].signature = "ii";
    api->xdg_toplevel_methods[7].types = api->null_types;

    api->xdg_toplevel_methods[8].name = "set_min_size";
    api->xdg_toplevel_methods[8].signature = "ii";
    api->xdg_toplevel_methods[8].types = api->null_types;

    api->xdg_toplevel_methods[9].name = "set_maximized";
    api->xdg_toplevel_methods[9].signature = "";
    api->xdg_toplevel_methods[9].types = api->null_types;

    api->xdg_toplevel_methods[10].name = "unset_maximized";
    api->xdg_toplevel_methods[10].signature = "";
    api->xdg_toplevel_methods[10].types = api->null_types;

    api->xdg_toplevel_methods[11].name = "set_fullscreen";
    api->xdg_toplevel_methods[11].signature = "?o";
    api->xdg_toplevel_methods[11].types = api->null_types;

    api->xdg_toplevel_methods[12].name = "unset_fullscreen";
    api->xdg_toplevel_methods[12].signature = "";
    api->xdg_toplevel_methods[12].types = api->null_types;

    api->xdg_toplevel_methods[13].name = "set_minimized";
    api->xdg_toplevel_methods[13].signature = "";
    api->xdg_toplevel_methods[13].types = api->null_types;

    api->xdg_toplevel_events[0].name = "configure";
    api->xdg_toplevel_events[0].signature = "iia";
    api->xdg_toplevel_events[0].types = api->null_types;

    api->xdg_toplevel_events[1].name = "close";
    api->xdg_toplevel_events[1].signature = "";
    api->xdg_toplevel_events[1].types = api->null_types;

    api->xdg_toplevel_interface.name = "xdg_toplevel";
    api->xdg_toplevel_interface.version = 1;
    api->xdg_toplevel_interface.method_count = 14;
    api->xdg_toplevel_interface.methods = api->xdg_toplevel_methods;
    api->xdg_toplevel_interface.event_count = 2;
    api->xdg_toplevel_interface.events = api->xdg_toplevel_events;
}

static int u_wl_load_api(u_wl_api_t* api) {
    memset(api, 0, sizeof(*api));
    api->lib = dlopen("libwayland-client.so.0", RTLD_LAZY);
    if (!api->lib) {
        api->lib = dlopen("libwayland-client.so", RTLD_LAZY);
    }
    if (!api->lib) {
        return 0;
    }

    int ok = 1;
    ok &= u_wl_load_sym(api->lib, &api->wl_display_connect, sizeof(api->wl_display_connect), "wl_display_connect");
    ok &= u_wl_load_sym(api->lib, &api->wl_display_disconnect, sizeof(api->wl_display_disconnect), "wl_display_disconnect");
    ok &= u_wl_load_sym(api->lib, &api->wl_display_roundtrip, sizeof(api->wl_display_roundtrip), "wl_display_roundtrip");
    ok &= u_wl_load_sym(api->lib, &api->wl_display_dispatch, sizeof(api->wl_display_dispatch), "wl_display_dispatch");
    ok &= u_wl_load_sym(api->lib, &api->wl_display_dispatch_pending, sizeof(api->wl_display_dispatch_pending), "wl_display_dispatch_pending");
    ok &= u_wl_load_sym(api->lib, &api->wl_display_flush, sizeof(api->wl_display_flush), "wl_display_flush");
    ok &= u_wl_load_sym(api->lib, &api->wl_display_get_fd, sizeof(api->wl_display_get_fd), "wl_display_get_fd");
    ok &= u_wl_load_sym(api->lib,
                        &api->wl_proxy_marshal_constructor,
                        sizeof(api->wl_proxy_marshal_constructor),
                        "wl_proxy_marshal_constructor");
    ok &= u_wl_load_sym(api->lib,
                        &api->wl_proxy_marshal_constructor_versioned,
                        sizeof(api->wl_proxy_marshal_constructor_versioned),
                        "wl_proxy_marshal_constructor_versioned");
    ok &= u_wl_load_sym(api->lib, &api->wl_proxy_marshal, sizeof(api->wl_proxy_marshal), "wl_proxy_marshal");
    ok &= u_wl_load_sym(api->lib, &api->wl_proxy_add_listener, sizeof(api->wl_proxy_add_listener), "wl_proxy_add_listener");
    ok &= u_wl_load_sym(api->lib, &api->wl_proxy_destroy, sizeof(api->wl_proxy_destroy), "wl_proxy_destroy");

    ok &= u_wl_load_iface(api->lib, &api->wl_display_interface, "wl_display_interface");
    ok &= u_wl_load_iface(api->lib, &api->wl_registry_interface, "wl_registry_interface");
    ok &= u_wl_load_iface(api->lib, &api->wl_compositor_interface, "wl_compositor_interface");
    ok &= u_wl_load_iface(api->lib, &api->wl_surface_interface, "wl_surface_interface");
    ok &= u_wl_load_iface(api->lib, &api->wl_shm_interface, "wl_shm_interface");
    ok &= u_wl_load_iface(api->lib, &api->wl_shm_pool_interface, "wl_shm_pool_interface");
    ok &= u_wl_load_iface(api->lib, &api->wl_buffer_interface, "wl_buffer_interface");
    ok &= u_wl_load_iface(api->lib, &api->wl_seat_interface, "wl_seat_interface");
    ok &= u_wl_load_iface(api->lib, &api->wl_pointer_interface, "wl_pointer_interface");
    ok &= u_wl_load_iface(api->lib, &api->wl_keyboard_interface, "wl_keyboard_interface");

    if (!ok) {
        dlclose(api->lib);
        memset(api, 0, sizeof(*api));
        return 0;
    }

    u_wl_init_xdg_interfaces(api);
    return 1;
}

static int u_wl_create_shm_file(size_t size) {
    char path_buf[256];
    const char* runtime_dir = getenv("XDG_RUNTIME_DIR");
    int fd = -1;

    if (runtime_dir && runtime_dir[0] != '\0') {
        int n = snprintf(path_buf, sizeof(path_buf), "%s/u_gui_wl_XXXXXX", runtime_dir);
        if (n > 0 && (size_t)n < sizeof(path_buf)) {
            fd = mkstemp(path_buf);
            if (fd >= 0) {
                unlink(path_buf);
            }
        }
    }

    if (fd < 0) {
        int n = snprintf(path_buf, sizeof(path_buf), "/tmp/u_gui_wl_XXXXXX");
        if (n <= 0 || (size_t)n >= sizeof(path_buf)) {
            return -1;
        }
        fd = mkstemp(path_buf);
        if (fd < 0) {
            return -1;
        }
        unlink(path_buf);
    }

    int flags = fcntl(fd, F_GETFD);
    if (flags >= 0) {
        (void)fcntl(fd, F_SETFD, flags | FD_CLOEXEC);
    }

    int rc = 0;
    do {
        rc = ftruncate(fd, (off_t)size);
    } while (rc < 0 && errno == EINTR);

    if (rc < 0) {
        close(fd);
        return -1;
    }

    return fd;
}

static char u_wl_keycode_to_ascii(uint32_t key, int shift, int caps_lock) {
    int upper = (shift != 0) ^ (caps_lock != 0);
    switch (key) {
        case 2u:  return shift ? '!' : '1';
        case 3u:  return shift ? '@' : '2';
        case 4u:  return shift ? '#' : '3';
        case 5u:  return shift ? '$' : '4';
        case 6u:  return shift ? '%' : '5';
        case 7u:  return shift ? '^' : '6';
        case 8u:  return shift ? '&' : '7';
        case 9u:  return shift ? '*' : '8';
        case 10u: return shift ? '(' : '9';
        case 11u: return shift ? ')' : '0';
        case 12u: return shift ? '_' : '-';
        case 13u: return shift ? '+' : '=';

        case 16u: return upper ? 'Q' : 'q';
        case 17u: return upper ? 'W' : 'w';
        case 18u: return upper ? 'E' : 'e';
        case 19u: return upper ? 'R' : 'r';
        case 20u: return upper ? 'T' : 't';
        case 21u: return upper ? 'Y' : 'y';
        case 22u: return upper ? 'U' : 'u';
        case 23u: return upper ? 'I' : 'i';
        case 24u: return upper ? 'O' : 'o';
        case 25u: return upper ? 'P' : 'p';
        case 26u: return shift ? '{' : '[';
        case 27u: return shift ? '}' : ']';

        case 30u: return upper ? 'A' : 'a';
        case 31u: return upper ? 'S' : 's';
        case 32u: return upper ? 'D' : 'd';
        case 33u: return upper ? 'F' : 'f';
        case 34u: return upper ? 'G' : 'g';
        case 35u: return upper ? 'H' : 'h';
        case 36u: return upper ? 'J' : 'j';
        case 37u: return upper ? 'K' : 'k';
        case 38u: return upper ? 'L' : 'l';
        case 39u: return shift ? ':' : ';';
        case 40u: return shift ? '"' : '\'';
        case 41u: return shift ? '~' : '`';
        case 43u: return shift ? '|' : '\\';

        case 44u: return upper ? 'Z' : 'z';
        case 45u: return upper ? 'X' : 'x';
        case 46u: return upper ? 'C' : 'c';
        case 47u: return upper ? 'V' : 'v';
        case 48u: return upper ? 'B' : 'b';
        case 49u: return upper ? 'N' : 'n';
        case 50u: return upper ? 'M' : 'm';
        case 51u: return shift ? '<' : ',';
        case 52u: return shift ? '>' : '.';
        case 53u: return shift ? '?' : '/';
        case 55u: return '*';
        case 57u: return ' ';

        case 71u: return '7';
        case 72u: return '8';
        case 73u: return '9';
        case 74u: return '-';
        case 75u: return '4';
        case 76u: return '5';
        case 77u: return '6';
        case 78u: return '+';
        case 79u: return '1';
        case 80u: return '2';
        case 81u: return '3';
        case 82u: return '0';
        case 83u: return '.';
        case 98u: return '/';
        default:  return '\0';
    }
}

static void u_wl_buffer_release(void* data, void* buffer) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    if (!st) {
        return;
    }
    if (buffer == st->buffers[0]) {
        st->buffer_busy[0] = 0;
    } else if (buffer == st->buffers[1]) {
        st->buffer_busy[1] = 0;
    }
}

static u_wl_buffer_listener_t u_wl_buffer_listener = {
    u_wl_buffer_release
};

static void u_wl_pointer_enter(void* data,
                               void* pointer,
                               uint32_t serial,
                               void* surface,
                               u_wl_fixed_t sx,
                               u_wl_fixed_t sy) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    (void)pointer;
    (void)serial;
    (void)surface;
    if (!st) {
        return;
    }
    st->pointer_x = sx / 256;
    st->pointer_y = sy / 256;
}

static void u_wl_pointer_leave(void* data, void* pointer, uint32_t serial, void* surface) {
    (void)data;
    (void)pointer;
    (void)serial;
    (void)surface;
}

static void u_wl_pointer_motion(void* data,
                                void* pointer,
                                uint32_t time,
                                u_wl_fixed_t sx,
                                u_wl_fixed_t sy) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    (void)pointer;
    (void)time;
    if (!st) {
        return;
    }
    st->pointer_x = sx / 256;
    st->pointer_y = sy / 256;
}

static void u_wl_pointer_button(void* data,
                                void* pointer,
                                uint32_t serial,
                                uint32_t time,
                                uint32_t button,
                                uint32_t btn_state) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    (void)pointer;
    (void)serial;
    (void)time;
    if (!st || !st->ctx) {
        return;
    }
    if (button == (uint32_t)U_WL_BTN_LEFT &&
        btn_state == (uint32_t)U_WL_POINTER_BUTTON_STATE_PRESSED) {
        int repaint = u_gui_handle_mouse_down(st->ctx, st->pointer_x, st->pointer_y);
        if (repaint || st->ctx->needs_redraw) {
            st->dirty = 1;
        }
    }
}

static void u_wl_pointer_axis(void* data,
                              void* pointer,
                              uint32_t time,
                              uint32_t axis,
                              u_wl_fixed_t value) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    (void)pointer;
    (void)time;
    if (!st || !st->ctx) {
        return;
    }
    if (axis == (uint32_t)U_WL_POINTER_AXIS_VERTICAL_SCROLL && value != 0) {
        int32_t step = (value * 4) / 256;
        if (step == 0) {
            step = (value > 0) ? 1 : -1;
        }
        int32_t old_y = st->ctx->scroll_y;
        u_gui_scroll_by(st->ctx, step);
        if (st->ctx->scroll_y != old_y) {
            st->dirty = 1;
        }
    }
}

static void u_wl_pointer_frame(void* data, void* pointer) {
    (void)data;
    (void)pointer;
}

static void u_wl_pointer_axis_source(void* data, void* pointer, uint32_t axis_source) {
    (void)data;
    (void)pointer;
    (void)axis_source;
}

static void u_wl_pointer_axis_stop(void* data, void* pointer, uint32_t time, uint32_t axis) {
    (void)data;
    (void)pointer;
    (void)time;
    (void)axis;
}

static void u_wl_pointer_axis_discrete(void* data, void* pointer, uint32_t axis, int32_t discrete) {
    (void)data;
    (void)pointer;
    (void)axis;
    (void)discrete;
}

static void u_wl_pointer_axis_value120(void* data, void* pointer, uint32_t axis, int32_t value120) {
    (void)data;
    (void)pointer;
    (void)axis;
    (void)value120;
}

static void u_wl_pointer_axis_rel_dir(void* data, void* pointer, uint32_t axis, uint32_t direction) {
    (void)data;
    (void)pointer;
    (void)axis;
    (void)direction;
}

static u_wl_pointer_listener_t u_wl_pointer_listener = {
    u_wl_pointer_enter,
    u_wl_pointer_leave,
    u_wl_pointer_motion,
    u_wl_pointer_button,
    u_wl_pointer_axis,
    u_wl_pointer_frame,
    u_wl_pointer_axis_source,
    u_wl_pointer_axis_stop,
    u_wl_pointer_axis_discrete,
    u_wl_pointer_axis_value120,
    u_wl_pointer_axis_rel_dir
};

static void u_wl_keyboard_keymap(void* data,
                                 void* keyboard,
                                 uint32_t format,
                                 int32_t fd,
                                 uint32_t size) {
    (void)data;
    (void)keyboard;
    (void)format;
    (void)size;
    if (fd >= 0) {
        close(fd);
    }
}

static void u_wl_keyboard_enter(void* data,
                                void* keyboard,
                                uint32_t serial,
                                void* surface,
                                u_wl_array_t* keys) {
    (void)data;
    (void)keyboard;
    (void)serial;
    (void)surface;
    (void)keys;
}

static void u_wl_keyboard_leave(void* data, void* keyboard, uint32_t serial, void* surface) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    (void)keyboard;
    (void)serial;
    (void)surface;
    if (!st) {
        return;
    }
    st->key_shift_l = 0;
    st->key_shift_r = 0;
    st->key_ctrl_l = 0;
    st->key_ctrl_r = 0;
    st->key_alt_l = 0;
    st->key_alt_r = 0;
}

static void u_wl_keyboard_modifiers(void* data,
                                    void* keyboard,
                                    uint32_t serial,
                                    uint32_t mods_depressed,
                                    uint32_t mods_latched,
                                    uint32_t mods_locked,
                                    uint32_t group) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    (void)keyboard;
    (void)serial;
    (void)mods_latched;
    (void)group;
    if (!st) {
        return;
    }
    st->has_mods_event = 1;
    st->mods_depressed = mods_depressed;
    st->mods_locked = mods_locked;
}

static void u_wl_keyboard_repeat_info(void* data, void* keyboard, int32_t rate, int32_t delay) {
    (void)data;
    (void)keyboard;
    (void)rate;
    (void)delay;
}

static void u_wl_keyboard_key(void* data,
                              void* keyboard,
                              uint32_t serial,
                              uint32_t time,
                              uint32_t key,
                              uint32_t key_state) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    (void)keyboard;
    (void)serial;
    (void)time;
    if (!st || !st->ctx) {
        return;
    }

    int pressed = (key_state == (uint32_t)U_WL_KEYBOARD_KEY_STATE_PRESSED);
    if (key == (uint32_t)U_WL_KEY_LEFTSHIFT) {
        st->key_shift_l = pressed;
        return;
    }
    if (key == (uint32_t)U_WL_KEY_RIGHTSHIFT) {
        st->key_shift_r = pressed;
        return;
    }
    if (key == (uint32_t)U_WL_KEY_LEFTCTRL) {
        st->key_ctrl_l = pressed;
        return;
    }
    if (key == (uint32_t)U_WL_KEY_RIGHTCTRL) {
        st->key_ctrl_r = pressed;
        return;
    }
    if (key == (uint32_t)U_WL_KEY_LEFTALT) {
        st->key_alt_l = pressed;
        return;
    }
    if (key == (uint32_t)U_WL_KEY_RIGHTALT) {
        st->key_alt_r = pressed;
        return;
    }
    if (key == (uint32_t)U_WL_KEY_CAPSLOCK) {
        if (pressed) {
            st->key_caps_lock = !st->key_caps_lock;
        }
        return;
    }

    if (!pressed) {
        return;
    }

    if (key == (uint32_t)U_WL_KEY_ESC) {
        if (st->ctx->focused_textfield_id >= 0) {
            u_gui_focus_textfield(st->ctx, -1);
            st->dirty = 1;
        } else {
            st->running = 0;
        }
        return;
    }

    if (key == (uint32_t)U_WL_KEY_BACKSPACE || key == (uint32_t)U_WL_KEY_DELETE) {
        if (st->ctx->focused_textfield_id >= 0) {
            u_gui_inject_char(st->ctx, '\b');
            st->dirty = 1;
        }
        return;
    }

    if (key == (uint32_t)U_WL_KEY_ENTER || key == (uint32_t)U_WL_KEY_KPENTER) {
        if (st->ctx->focused_textfield_id >= 0) {
            u_gui_inject_char(st->ctx, '\r');
            st->dirty = 1;
        }
        return;
    }

    if (st->ctx->focused_textfield_id < 0) {
        int32_t scroll_delta = 0;
        if (key == (uint32_t)U_WL_KEY_UP) {
            scroll_delta = -40;
        } else if (key == (uint32_t)U_WL_KEY_DOWN) {
            scroll_delta = 40;
        } else if (key == (uint32_t)U_WL_KEY_PAGEUP) {
            scroll_delta = -160;
        } else if (key == (uint32_t)U_WL_KEY_PAGEDOWN) {
            scroll_delta = 160;
        }
        if (scroll_delta != 0) {
            int32_t old_y = st->ctx->scroll_y;
            u_gui_scroll_by(st->ctx, scroll_delta);
            if (st->ctx->scroll_y != old_y) {
                st->dirty = 1;
            }
        }
        return;
    }

    int shift = st->has_mods_event
                    ? (((st->mods_depressed & 1u) != 0u) || st->key_shift_l || st->key_shift_r)
                    : (st->key_shift_l || st->key_shift_r);
    int caps = st->has_mods_event ? ((st->mods_locked & 2u) != 0u) : st->key_caps_lock;
    int ctrl = st->has_mods_event
                   ? (((st->mods_depressed & 4u) != 0u) || st->key_ctrl_l || st->key_ctrl_r)
                   : (st->key_ctrl_l || st->key_ctrl_r);
    int alt = st->has_mods_event
                  ? (((st->mods_depressed & 8u) != 0u) || st->key_alt_l || st->key_alt_r)
                  : (st->key_alt_l || st->key_alt_r);

    if (ctrl || alt) {
        return;
    }

    char ch = u_wl_keycode_to_ascii(key, shift, caps);
    if (ch != '\0') {
        u_gui_inject_char(st->ctx, ch);
        st->dirty = 1;
    }
}

static u_wl_keyboard_listener_t u_wl_keyboard_listener = {
    u_wl_keyboard_keymap,
    u_wl_keyboard_enter,
    u_wl_keyboard_leave,
    u_wl_keyboard_key,
    u_wl_keyboard_modifiers,
    u_wl_keyboard_repeat_info
};

static void u_wl_seat_capabilities(void* data, void* seat, uint32_t capabilities) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    if (!st) {
        return;
    }

    if ((capabilities & (uint32_t)U_WL_SEAT_CAP_POINTER) != 0u && !st->pointer) {
        st->pointer = st->api.wl_proxy_marshal_constructor(
            seat, (uint32_t)U_WL_SEAT_GET_POINTER, st->api.wl_pointer_interface, (void*)NULL);
        if (st->pointer) {
            st->api.wl_proxy_add_listener(
                st->pointer, (void (**)(void))(void*)&u_wl_pointer_listener, st);
        }
    } else if ((capabilities & (uint32_t)U_WL_SEAT_CAP_POINTER) == 0u && st->pointer) {
        st->api.wl_proxy_destroy(st->pointer);
        st->pointer = NULL;
    }

    if ((capabilities & (uint32_t)U_WL_SEAT_CAP_KEYBOARD) != 0u && !st->keyboard) {
        st->keyboard = st->api.wl_proxy_marshal_constructor(
            seat, (uint32_t)U_WL_SEAT_GET_KEYBOARD, st->api.wl_keyboard_interface, (void*)NULL);
        if (st->keyboard) {
            st->api.wl_proxy_add_listener(
                st->keyboard, (void (**)(void))(void*)&u_wl_keyboard_listener, st);
        }
    } else if ((capabilities & (uint32_t)U_WL_SEAT_CAP_KEYBOARD) == 0u && st->keyboard) {
        st->api.wl_proxy_destroy(st->keyboard);
        st->keyboard = NULL;
    }
}

static void u_wl_seat_name(void* data, void* seat, const char* name) {
    (void)data;
    (void)seat;
    (void)name;
}

static u_wl_seat_listener_t u_wl_seat_listener = {
    u_wl_seat_capabilities,
    u_wl_seat_name
};

static void u_xdg_wm_base_ping(void* data, void* xdg_wm_base, uint32_t serial) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    if (!st) {
        return;
    }
    st->api.wl_proxy_marshal(xdg_wm_base, (uint32_t)U_XDG_WM_BASE_PONG, serial);
    if (st->display) {
        st->api.wl_display_flush(st->display);
    }
}

static u_xdg_wm_base_listener_t u_xdg_wm_base_listener = {
    u_xdg_wm_base_ping
};

static void u_xdg_surface_configure(void* data, void* xdg_surface, uint32_t serial) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    if (!st) {
        return;
    }
    st->api.wl_proxy_marshal(xdg_surface, (uint32_t)U_XDG_SURFACE_ACK_CONFIGURE, serial);
    st->configured = 1;
    st->dirty = 1;
}

static u_xdg_surface_listener_t u_xdg_surface_listener = {
    u_xdg_surface_configure
};

static void u_xdg_toplevel_configure(void* data,
                                     void* xdg_toplevel,
                                     int32_t width,
                                     int32_t height,
                                     u_wl_array_t* states) {
    (void)data;
    (void)xdg_toplevel;
    (void)width;
    (void)height;
    (void)states;
}

static void u_xdg_toplevel_close(void* data, void* xdg_toplevel) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    (void)xdg_toplevel;
    if (!st) {
        return;
    }
    st->running = 0;
}

static u_xdg_toplevel_listener_t u_xdg_toplevel_listener = {
    u_xdg_toplevel_configure,
    u_xdg_toplevel_close
};

static void u_wl_registry_global(void* data,
                                 void* registry,
                                 uint32_t name,
                                 const char* interface,
                                 uint32_t version) {
    u_wl_state_t* st = (u_wl_state_t*)data;
    (void)version;
    if (!st || !interface) {
        return;
    }

    if (strcmp(interface, "wl_compositor") == 0 && !st->compositor) {
        st->compositor = st->api.wl_proxy_marshal_constructor_versioned(
            registry,
            (uint32_t)U_WL_REGISTRY_BIND,
            st->api.wl_compositor_interface,
            1u,
            name,
            st->api.wl_compositor_interface->name,
            1u,
            (void*)NULL);
    } else if (strcmp(interface, "wl_shm") == 0 && !st->shm) {
        st->shm = st->api.wl_proxy_marshal_constructor_versioned(
            registry,
            (uint32_t)U_WL_REGISTRY_BIND,
            st->api.wl_shm_interface,
            1u,
            name,
            st->api.wl_shm_interface->name,
            1u,
            (void*)NULL);
    } else if (strcmp(interface, "xdg_wm_base") == 0 && !st->xdg_wm_base) {
        st->xdg_wm_base = st->api.wl_proxy_marshal_constructor_versioned(
            registry,
            (uint32_t)U_WL_REGISTRY_BIND,
            &st->api.xdg_wm_base_interface,
            1u,
            name,
            st->api.xdg_wm_base_interface.name,
            1u,
            (void*)NULL);
    } else if (strcmp(interface, "wl_seat") == 0 && !st->seat) {
        st->seat = st->api.wl_proxy_marshal_constructor_versioned(
            registry,
            (uint32_t)U_WL_REGISTRY_BIND,
            st->api.wl_seat_interface,
            1u,
            name,
            st->api.wl_seat_interface->name,
            1u,
            (void*)NULL);
    }
}

static void u_wl_registry_global_remove(void* data, void* registry, uint32_t name) {
    (void)data;
    (void)registry;
    (void)name;
}

static u_wl_registry_listener_t u_wl_registry_listener = {
    u_wl_registry_global,
    u_wl_registry_global_remove
};

static void u_wl_render_and_commit(u_wl_state_t* st) {
    if (!st || !st->ctx || !st->shm_data || !st->surface) {
        return;
    }
    u_gui_ctx_t* ctx = st->ctx;

    u_gui_reset_frame_lists(ctx);
    ctx->use_gdi_text = 0;
    ctx->needs_redraw = false;
    st->dirty = 0;
    if (ctx->render_fn) {
        ctx->render_fn(ctx);
    }

    int slot = (!st->buffer_busy[0]) ? 0 : ((!st->buffer_busy[1]) ? 1 : 0);
    if (!st->buffers[slot]) {
        return;
    }

    uint32_t* dst = (uint32_t*)(void*)(st->shm_data + (size_t)slot * st->frame_bytes);
    size_t pixel_count = (size_t)ctx->width * (size_t)ctx->height;
    for (size_t i = 0u; i < pixel_count; ++i) {
        const uint8_t* src = ctx->pixels + i * 3u;
        dst[i] = 0xFF000000u |
                 ((uint32_t)src[0] << 16) |
                 ((uint32_t)src[1] << 8) |
                 (uint32_t)src[2];
    }

    st->buffer_busy[slot] = 1;
    st->api.wl_proxy_marshal(
        st->surface, (uint32_t)U_WL_SURFACE_ATTACH, st->buffers[slot], (int32_t)0, (int32_t)0);
    st->api.wl_proxy_marshal(
        st->surface, (uint32_t)U_WL_SURFACE_DAMAGE, (int32_t)0, (int32_t)0, ctx->width, ctx->height);
    st->api.wl_proxy_marshal(st->surface, (uint32_t)U_WL_SURFACE_COMMIT);
    st->api.wl_display_flush(st->display);
}

static void u_wl_cleanup(u_wl_state_t* st) {
    if (!st) {
        return;
    }

    if (st->pointer) {
        st->api.wl_proxy_destroy(st->pointer);
        st->pointer = NULL;
    }
    if (st->keyboard) {
        st->api.wl_proxy_destroy(st->keyboard);
        st->keyboard = NULL;
    }
    if (st->seat) {
        st->api.wl_proxy_destroy(st->seat);
        st->seat = NULL;
    }
    for (int i = 0; i < 2; ++i) {
        if (st->buffers[i]) {
            st->api.wl_proxy_marshal(st->buffers[i], (uint32_t)U_WL_BUFFER_DESTROY);
            st->api.wl_proxy_destroy(st->buffers[i]);
            st->buffers[i] = NULL;
        }
    }
    if (st->shm_pool) {
        st->api.wl_proxy_marshal(st->shm_pool, (uint32_t)U_WL_SHM_POOL_DESTROY);
        st->api.wl_proxy_destroy(st->shm_pool);
        st->shm_pool = NULL;
    }
    if (st->shm_data && st->shm_data != (uint8_t*)MAP_FAILED) {
        munmap(st->shm_data, st->shm_size);
        st->shm_data = NULL;
    }
    if (st->shm_fd >= 0) {
        close(st->shm_fd);
        st->shm_fd = -1;
    }
    if (st->xdg_toplevel) {
        st->api.wl_proxy_marshal(st->xdg_toplevel, (uint32_t)U_XDG_TOPLEVEL_DESTROY);
        st->api.wl_proxy_destroy(st->xdg_toplevel);
        st->xdg_toplevel = NULL;
    }
    if (st->xdg_surface) {
        st->api.wl_proxy_marshal(st->xdg_surface, (uint32_t)U_XDG_SURFACE_DESTROY);
        st->api.wl_proxy_destroy(st->xdg_surface);
        st->xdg_surface = NULL;
    }
    if (st->surface) {
        st->api.wl_proxy_marshal(st->surface, (uint32_t)U_WL_SURFACE_DESTROY);
        st->api.wl_proxy_destroy(st->surface);
        st->surface = NULL;
    }
    if (st->xdg_wm_base) {
        st->api.wl_proxy_marshal(st->xdg_wm_base, (uint32_t)U_XDG_WM_BASE_DESTROY);
        st->api.wl_proxy_destroy(st->xdg_wm_base);
        st->xdg_wm_base = NULL;
    }
    if (st->shm) {
        st->api.wl_proxy_destroy(st->shm);
        st->shm = NULL;
    }
    if (st->compositor) {
        st->api.wl_proxy_destroy(st->compositor);
        st->compositor = NULL;
    }
    if (st->registry) {
        st->api.wl_proxy_destroy(st->registry);
        st->registry = NULL;
    }
    if (st->display) {
        st->api.wl_display_flush(st->display);
        st->api.wl_display_disconnect(st->display);
        st->display = NULL;
    }
    if (st->api.lib) {
        dlclose(st->api.lib);
        st->api.lib = NULL;
    }
}

/* Returns 0 when Wayland ran and closed cleanly, or 1 if Wayland is unavailable (fallback to X11/headless). */
static int32_t u_gui_run_wayland(u_gui_ctx_t* ctx) {
    const char* wayland_env = getenv("WAYLAND_DISPLAY");
    if (!wayland_env || wayland_env[0] == '\0') {
        return 1;
    }

    int64_t stride64 = (int64_t)ctx->width * 4;
    int64_t frame_bytes64 = stride64 * (int64_t)ctx->height;
    int64_t pool_size64 = frame_bytes64 * 2;
    if (stride64 <= 0 || frame_bytes64 <= 0 || pool_size64 > 0x7FFFFFFFLL) {
        return 1;
    }

    u_wl_state_t st;
    memset(&st, 0, sizeof(st));
    st.ctx = ctx;
    st.shm_fd = -1;
    st.running = 1;
    st.frame_bytes = (size_t)frame_bytes64;
    st.shm_size = (size_t)pool_size64;

    if (!u_wl_load_api(&st.api)) {
        return 1;
    }

    st.display = st.api.wl_display_connect(NULL);
    if (!st.display || st.api.wl_display_get_fd(st.display) < 0) {
        u_wl_cleanup(&st);
        return 1;
    }

    st.registry = st.api.wl_proxy_marshal_constructor(
        st.display, (uint32_t)U_WL_DISPLAY_GET_REGISTRY, st.api.wl_registry_interface, (void*)NULL);
    if (!st.registry) {
        u_wl_cleanup(&st);
        return 1;
    }

    st.api.wl_proxy_add_listener(
        st.registry, (void (**)(void))(void*)&u_wl_registry_listener, &st);
    if (st.api.wl_display_roundtrip(st.display) < 0) {
        u_wl_cleanup(&st);
        return 1;
    }

    if (!st.compositor || !st.shm || !st.xdg_wm_base) {
        u_wl_cleanup(&st);
        return 1;
    }

    st.api.wl_proxy_add_listener(
        st.xdg_wm_base, (void (**)(void))(void*)&u_xdg_wm_base_listener, &st);
    if (st.seat) {
        st.api.wl_proxy_add_listener(
            st.seat, (void (**)(void))(void*)&u_wl_seat_listener, &st);
        if (st.api.wl_display_roundtrip(st.display) < 0) {
            u_wl_cleanup(&st);
            return 1;
        }
    }

    st.shm_fd = u_wl_create_shm_file(st.shm_size);
    if (st.shm_fd < 0) {
        u_wl_cleanup(&st);
        return 1;
    }

    void* mapped = mmap(NULL, st.shm_size, PROT_READ | PROT_WRITE, MAP_SHARED, st.shm_fd, 0);
    if (mapped == MAP_FAILED) {
        u_wl_cleanup(&st);
        return 1;
    }
    st.shm_data = (uint8_t*)mapped;

    st.shm_pool = st.api.wl_proxy_marshal_constructor(
        st.shm,
        (uint32_t)U_WL_SHM_CREATE_POOL,
        st.api.wl_shm_pool_interface,
        (void*)NULL,
        (int32_t)st.shm_fd,
        (int32_t)pool_size64);
    if (!st.shm_pool) {
        u_wl_cleanup(&st);
        return 1;
    }

    for (int i = 0; i < 2; ++i) {
        int32_t offset = (int32_t)((int64_t)i * frame_bytes64);
        st.buffers[i] = st.api.wl_proxy_marshal_constructor(
            st.shm_pool,
            (uint32_t)U_WL_SHM_POOL_CREATE_BUFFER,
            st.api.wl_buffer_interface,
            (void*)NULL,
            offset,
            ctx->width,
            ctx->height,
            (int32_t)stride64,
            (uint32_t)U_WL_SHM_FORMAT_XRGB8888);
        if (!st.buffers[i]) {
            u_wl_cleanup(&st);
            return 1;
        }
        st.api.wl_proxy_add_listener(
            st.buffers[i], (void (**)(void))(void*)&u_wl_buffer_listener, &st);
    }

    st.surface = st.api.wl_proxy_marshal_constructor(
        st.compositor,
        (uint32_t)U_WL_COMPOSITOR_CREATE_SURFACE,
        st.api.wl_surface_interface,
        (void*)NULL);
    if (!st.surface) {
        u_wl_cleanup(&st);
        return 1;
    }

    st.xdg_surface = st.api.wl_proxy_marshal_constructor(
        st.xdg_wm_base,
        (uint32_t)U_XDG_WM_BASE_GET_XDG_SURFACE,
        &st.api.xdg_surface_interface,
        (void*)NULL,
        st.surface);
    if (!st.xdg_surface) {
        u_wl_cleanup(&st);
        return 1;
    }
    st.api.wl_proxy_add_listener(
        st.xdg_surface, (void (**)(void))(void*)&u_xdg_surface_listener, &st);

    st.xdg_toplevel = st.api.wl_proxy_marshal_constructor(
        st.xdg_surface,
        (uint32_t)U_XDG_SURFACE_GET_TOPLEVEL,
        &st.api.xdg_toplevel_interface,
        (void*)NULL);
    if (!st.xdg_toplevel) {
        u_wl_cleanup(&st);
        return 1;
    }
    st.api.wl_proxy_add_listener(
        st.xdg_toplevel, (void (**)(void))(void*)&u_xdg_toplevel_listener, &st);

    st.api.wl_proxy_marshal(
        st.xdg_toplevel, (uint32_t)U_XDG_TOPLEVEL_SET_TITLE, ctx->title ? ctx->title : "U-Lang App");
    st.api.wl_proxy_marshal(st.xdg_toplevel, (uint32_t)U_XDG_TOPLEVEL_SET_APP_ID, "u-lang");

    /* Initial empty commit required by xdg-shell before attaching any buffer */
    st.api.wl_proxy_marshal(st.surface, (uint32_t)U_WL_SURFACE_COMMIT);
    st.api.wl_display_flush(st.display);

    while (st.running && !st.configured) {
        if (st.api.wl_display_dispatch(st.display) < 0) {
            st.running = 0;
            break;
        }
    }

    if (!st.configured) {
        u_wl_cleanup(&st);
        return 1;
    }

    u_wl_render_and_commit(&st);

    while (st.running) {
        if (st.api.wl_display_dispatch(st.display) < 0) {
            break;
        }
        if (st.api.wl_display_dispatch_pending(st.display) < 0) {
            break;
        }
        if (st.running && (st.dirty || ctx->needs_redraw)) {
            u_wl_render_and_commit(&st);
        }
    }

    u_wl_cleanup(&st);
    return 0;
}

/* ==================== Dynamic Linux X11 Window Backend ==================== */

typedef unsigned long u_x11_id_t;

typedef struct u_x11_key_event {
    int type;
    unsigned long serial;
    int send_event;
    void* display;
    u_x11_id_t window;
    u_x11_id_t root;
    u_x11_id_t subwindow;
    u_x11_id_t time;
    int x;
    int y;
    int x_root;
    int y_root;
    unsigned int state;
    unsigned int keycode;
    int same_screen;
} u_x11_key_event_t;

typedef struct u_x11_button_event {
    int type;
    unsigned long serial;
    int send_event;
    void* display;
    u_x11_id_t window;
    u_x11_id_t root;
    u_x11_id_t subwindow;
    u_x11_id_t time;
    int x;
    int y;
    int x_root;
    int y_root;
    unsigned int state;
    unsigned int button;
    int same_screen;
} u_x11_button_event_t;

typedef struct u_x11_expose_event {
    int type;
    unsigned long serial;
    int send_event;
    void* display;
    u_x11_id_t window;
    int x;
    int y;
    int width;
    int height;
    int count;
} u_x11_expose_event_t;

typedef struct u_x11_client_message_event {
    int type;
    unsigned long serial;
    int send_event;
    void* display;
    u_x11_id_t window;
    u_x11_id_t message_type;
    int format;
    union {
        char b[20];
        short s[10];
        long l[5];
    } data;
} u_x11_client_message_event_t;

typedef union u_x11_event {
    int type;
    u_x11_key_event_t xkey;
    u_x11_button_event_t xbutton;
    u_x11_expose_event_t xexpose;
    u_x11_client_message_event_t xclient;
    long pad[24];
} u_x11_event_t;

enum {
    U_X11_KEY_PRESS = 2,
    U_X11_BUTTON_PRESS = 4,
    U_X11_EXPOSE = 12,
    U_X11_CLIENT_MESSAGE = 33,
    U_X11_ZPIXMAP = 2
};

#define U_X11_KEY_PRESS_MASK    (1L << 0)
#define U_X11_BUTTON_PRESS_MASK (1L << 2)
#define U_X11_EXPOSURE_MASK     (1L << 15)
#define U_X11_XK_BACKSPACE      0xFF08UL

typedef void* (*u_x11_open_display_fn)(const char*);
typedef int (*u_x11_close_display_fn)(void*);
typedef int (*u_x11_default_screen_fn)(void*);
typedef u_x11_id_t (*u_x11_root_window_fn)(void*, int);
typedef unsigned long (*u_x11_pixel_fn)(void*, int);
typedef void* (*u_x11_default_visual_fn)(void*, int);
typedef int (*u_x11_default_depth_fn)(void*, int);
typedef void* (*u_x11_default_gc_fn)(void*, int);
typedef u_x11_id_t (*u_x11_create_simple_window_fn)(void*,
                                                    u_x11_id_t,
                                                    int,
                                                    int,
                                                    unsigned int,
                                                    unsigned int,
                                                    unsigned int,
                                                    unsigned long,
                                                    unsigned long);
typedef int (*u_x11_destroy_window_fn)(void*, u_x11_id_t);
typedef int (*u_x11_store_name_fn)(void*, u_x11_id_t, const char*);
typedef int (*u_x11_select_input_fn)(void*, u_x11_id_t, long);
typedef int (*u_x11_map_window_fn)(void*, u_x11_id_t);
typedef u_x11_id_t (*u_x11_intern_atom_fn)(void*, const char*, int);
typedef int (*u_x11_set_wm_protocols_fn)(void*, u_x11_id_t, u_x11_id_t*, int);
typedef void* (*u_x11_create_image_fn)(void*,
                                       void*,
                                       unsigned int,
                                       int,
                                       int,
                                       char*,
                                       unsigned int,
                                       unsigned int,
                                       int,
                                       int);
typedef int (*u_x11_put_image_fn)(void*,
                                  u_x11_id_t,
                                  void*,
                                  void*,
                                  int,
                                  int,
                                  int,
                                  int,
                                  unsigned int,
                                  unsigned int);
typedef int (*u_x11_destroy_image_fn)(void*);
typedef int (*u_x11_free_fn)(void*);
typedef int (*u_x11_next_event_fn)(void*, u_x11_event_t*);
typedef int (*u_x11_lookup_string_fn)(u_x11_key_event_t*,
                                      char*,
                                      int,
                                      u_x11_id_t*,
                                      void*);
typedef int (*u_x11_flush_fn)(void*);

typedef struct u_x11_api {
    void* lib;
    u_x11_open_display_fn XOpenDisplay;
    u_x11_close_display_fn XCloseDisplay;
    u_x11_default_screen_fn XDefaultScreen;
    u_x11_root_window_fn XRootWindow;
    u_x11_pixel_fn XBlackPixel;
    u_x11_pixel_fn XWhitePixel;
    u_x11_default_visual_fn XDefaultVisual;
    u_x11_default_depth_fn XDefaultDepth;
    u_x11_default_gc_fn XDefaultGC;
    u_x11_create_simple_window_fn XCreateSimpleWindow;
    u_x11_destroy_window_fn XDestroyWindow;
    u_x11_store_name_fn XStoreName;
    u_x11_select_input_fn XSelectInput;
    u_x11_map_window_fn XMapWindow;
    u_x11_intern_atom_fn XInternAtom;
    u_x11_set_wm_protocols_fn XSetWMProtocols;
    u_x11_create_image_fn XCreateImage;
    u_x11_put_image_fn XPutImage;
    u_x11_destroy_image_fn XDestroyImage;
    u_x11_free_fn XFree;
    u_x11_next_event_fn XNextEvent;
    u_x11_lookup_string_fn XLookupString;
    u_x11_flush_fn XFlush;
} u_x11_api_t;

static int u_x11_load_sym(void* lib, void* fn_dst, size_t fn_size, const char* name) {
    void* sym = dlsym(lib, name);
    if (!sym) {
        return 0;
    }
    memcpy(fn_dst, &sym, fn_size);
    return 1;
}

static int u_x11_load_api(u_x11_api_t* api) {
    memset(api, 0, sizeof(*api));
    api->lib = dlopen("libX11.so.6", RTLD_LAZY);
    if (!api->lib) {
        api->lib = dlopen("libX11.so", RTLD_LAZY);
    }
    if (!api->lib) {
        return 0;
    }

    int ok = 1;
    ok &= u_x11_load_sym(api->lib, &api->XOpenDisplay, sizeof(api->XOpenDisplay), "XOpenDisplay");
    ok &= u_x11_load_sym(api->lib, &api->XCloseDisplay, sizeof(api->XCloseDisplay), "XCloseDisplay");
    ok &= u_x11_load_sym(api->lib, &api->XDefaultScreen, sizeof(api->XDefaultScreen), "XDefaultScreen");
    ok &= u_x11_load_sym(api->lib, &api->XRootWindow, sizeof(api->XRootWindow), "XRootWindow");
    ok &= u_x11_load_sym(api->lib, &api->XBlackPixel, sizeof(api->XBlackPixel), "XBlackPixel");
    ok &= u_x11_load_sym(api->lib, &api->XWhitePixel, sizeof(api->XWhitePixel), "XWhitePixel");
    ok &= u_x11_load_sym(api->lib, &api->XDefaultVisual, sizeof(api->XDefaultVisual), "XDefaultVisual");
    ok &= u_x11_load_sym(api->lib, &api->XDefaultDepth, sizeof(api->XDefaultDepth), "XDefaultDepth");
    ok &= u_x11_load_sym(api->lib, &api->XDefaultGC, sizeof(api->XDefaultGC), "XDefaultGC");
    ok &= u_x11_load_sym(api->lib, &api->XCreateSimpleWindow, sizeof(api->XCreateSimpleWindow), "XCreateSimpleWindow");
    ok &= u_x11_load_sym(api->lib, &api->XDestroyWindow, sizeof(api->XDestroyWindow), "XDestroyWindow");
    ok &= u_x11_load_sym(api->lib, &api->XSelectInput, sizeof(api->XSelectInput), "XSelectInput");
    ok &= u_x11_load_sym(api->lib, &api->XMapWindow, sizeof(api->XMapWindow), "XMapWindow");
    ok &= u_x11_load_sym(api->lib, &api->XCreateImage, sizeof(api->XCreateImage), "XCreateImage");
    ok &= u_x11_load_sym(api->lib, &api->XPutImage, sizeof(api->XPutImage), "XPutImage");
    ok &= u_x11_load_sym(api->lib, &api->XNextEvent, sizeof(api->XNextEvent), "XNextEvent");
    ok &= u_x11_load_sym(api->lib, &api->XLookupString, sizeof(api->XLookupString), "XLookupString");
    ok &= u_x11_load_sym(api->lib, &api->XFlush, sizeof(api->XFlush), "XFlush");

    /* Optional symbols */
    (void)u_x11_load_sym(api->lib, &api->XStoreName, sizeof(api->XStoreName), "XStoreName");
    (void)u_x11_load_sym(api->lib, &api->XInternAtom, sizeof(api->XInternAtom), "XInternAtom");
    (void)u_x11_load_sym(api->lib, &api->XSetWMProtocols, sizeof(api->XSetWMProtocols), "XSetWMProtocols");
    (void)u_x11_load_sym(api->lib, &api->XDestroyImage, sizeof(api->XDestroyImage), "XDestroyImage");
    (void)u_x11_load_sym(api->lib, &api->XFree, sizeof(api->XFree), "XFree");

    if (!ok) {
        dlclose(api->lib);
        memset(api, 0, sizeof(*api));
        return 0;
    }
    return 1;
}

static void u_gui_x11_render_and_blit(u_gui_ctx_t* ctx,
                                      const u_x11_api_t* api,
                                      void* dpy,
                                      u_x11_id_t win,
                                      void* gc,
                                      void* ximage,
                                      uint8_t* xbuf,
                                      int depth) {
    u_gui_reset_frame_lists(ctx);
    ctx->use_gdi_text = 0;
    ctx->needs_redraw = false;
    if (ctx->render_fn) {
        ctx->render_fn(ctx);
    }

    size_t pixel_count = (size_t)ctx->width * (size_t)ctx->height;
    if (depth == 16) {
        uint16_t* dst = (uint16_t*)xbuf;
        for (size_t i = 0u; i < pixel_count; ++i) {
            const uint8_t* src = ctx->pixels + i * 3u;
            dst[i] = (uint16_t)((((uint16_t)src[0] >> 3) << 11) |
                                (((uint16_t)src[1] >> 2) << 5) |
                                ((uint16_t)src[2] >> 3));
        }
    } else {
        for (size_t i = 0u; i < pixel_count; ++i) {
            const uint8_t* src = ctx->pixels + i * 3u;
            uint8_t* dst = xbuf + i * 4u;
            dst[0] = src[2]; /* B */
            dst[1] = src[1]; /* G */
            dst[2] = src[0]; /* R */
            dst[3] = 255u;   /* X/A */
        }
    }

    api->XPutImage(dpy,
                   win,
                   gc,
                   ximage,
                   0,
                   0,
                   0,
                   0,
                   (unsigned int)ctx->width,
                   (unsigned int)ctx->height);
    api->XFlush(dpy);
}

static int32_t u_gui_run_x11(u_gui_ctx_t* ctx) {
    const char* display_env = getenv("DISPLAY");
    if (!display_env || display_env[0] == '\0') {
        return u_gui_run_headless(ctx, NULL);
    }

    u_x11_api_t api;
    if (!u_x11_load_api(&api)) {
        return u_gui_run_headless(ctx, NULL);
    }

    void* dpy = api.XOpenDisplay(NULL);
    if (!dpy) {
        dlclose(api.lib);
        return u_gui_run_headless(ctx, NULL);
    }

    int screen = api.XDefaultScreen(dpy);
    u_x11_id_t root = api.XRootWindow(dpy, screen);
    void* visual = api.XDefaultVisual(dpy, screen);
    int depth = api.XDefaultDepth(dpy, screen);
    void* gc = api.XDefaultGC(dpy, screen);

    if (depth != 24 && depth != 32 && depth != 16) {
        api.XCloseDisplay(dpy);
        dlclose(api.lib);
        return u_gui_run_headless(ctx, NULL);
    }

    int bpp_bytes = (depth == 16) ? 2 : 4;
    int bitmap_pad = (depth == 16) ? 16 : 32;
    size_t xbuf_bytes = (size_t)ctx->width * (size_t)ctx->height * (size_t)bpp_bytes;
    uint8_t* xbuf = (uint8_t*)calloc(xbuf_bytes, 1u);
    if (!xbuf) {
        api.XCloseDisplay(dpy);
        dlclose(api.lib);
        return -1;
    }

    void* ximage = api.XCreateImage(dpy,
                                    visual,
                                    (unsigned int)depth,
                                    U_X11_ZPIXMAP,
                                    0,
                                    (char*)xbuf,
                                    (unsigned int)ctx->width,
                                    (unsigned int)ctx->height,
                                    bitmap_pad,
                                    ctx->width * bpp_bytes);
    if (!ximage) {
        free(xbuf);
        api.XCloseDisplay(dpy);
        dlclose(api.lib);
        return u_gui_run_headless(ctx, NULL);
    }

    u_x11_id_t win = api.XCreateSimpleWindow(dpy,
                                             root,
                                             0,
                                             0,
                                             (unsigned int)ctx->width,
                                             (unsigned int)ctx->height,
                                             1u,
                                             api.XBlackPixel(dpy, screen),
                                             api.XWhitePixel(dpy, screen));
    if (api.XStoreName) {
        api.XStoreName(dpy, win, ctx->title ? ctx->title : "U-Lang App");
    }

    u_x11_id_t wm_delete = 0u;
    if (api.XInternAtom && api.XSetWMProtocols) {
        wm_delete = api.XInternAtom(dpy, "WM_DELETE_WINDOW", 0);
        if (wm_delete != 0u) {
            api.XSetWMProtocols(dpy, win, &wm_delete, 1);
        }
    }

    api.XSelectInput(dpy,
                     win,
                     U_X11_EXPOSURE_MASK | U_X11_BUTTON_PRESS_MASK | U_X11_KEY_PRESS_MASK);
    api.XMapWindow(dpy, win);
    u_gui_x11_render_and_blit(ctx, &api, dpy, win, gc, ximage, xbuf, depth);

    int running = 1;
    u_x11_event_t ev;
    while (running) {
        memset(&ev, 0, sizeof(ev));
        api.XNextEvent(dpy, &ev);

        switch (ev.type) {
            case U_X11_EXPOSE:
                if (ev.xexpose.count == 0) {
                    u_gui_x11_render_and_blit(ctx, &api, dpy, win, gc, ximage, xbuf, depth);
                }
                break;

            case U_X11_BUTTON_PRESS: {
                int repaint = 0;
                if (ev.xbutton.button == 1u) {
                    repaint = u_gui_handle_mouse_down(ctx, ev.xbutton.x, ev.xbutton.y);
                } else if (ev.xbutton.button == 4u) {
                    int32_t old_y = ctx->scroll_y;
                    u_gui_scroll_by(ctx, -40);
                    repaint = (ctx->scroll_y != old_y);
                } else if (ev.xbutton.button == 5u) {
                    int32_t old_y = ctx->scroll_y;
                    u_gui_scroll_by(ctx, 40);
                    repaint = (ctx->scroll_y != old_y);
                }
                if (repaint || ctx->needs_redraw) {
                    u_gui_x11_render_and_blit(ctx, &api, dpy, win, gc, ximage, xbuf, depth);
                }
                break;
            }

            case U_X11_KEY_PRESS: {
                char key_buf[16];
                u_x11_id_t keysym = 0u;
                int n = api.XLookupString(&ev.xkey, key_buf, (int)sizeof(key_buf), &keysym, NULL);
                if (ctx->focused_textfield_id >= 0) {
                    int repaint = 0;
                    if (keysym == U_X11_XK_BACKSPACE) {
                        u_gui_inject_char(ctx, '\b');
                        repaint = 1;
                    } else if (n > 0) {
                        for (int i = 0; i < n; ++i) {
                            u_gui_inject_char(ctx, key_buf[i]);
                        }
                        repaint = 1;
                    }
                    if (repaint) {
                        u_gui_x11_render_and_blit(ctx, &api, dpy, win, gc, ximage, xbuf, depth);
                    }
                }
                break;
            }

            case U_X11_CLIENT_MESSAGE:
                if (wm_delete != 0u && (u_x11_id_t)ev.xclient.data.l[0] == wm_delete) {
                    running = 0;
                }
                break;

            default:
                break;
        }
    }

    if (api.XDestroyImage) {
        api.XDestroyImage(ximage);
    } else {
        if (api.XFree) {
            api.XFree(ximage);
        }
        free(xbuf);
    }
    api.XDestroyWindow(dpy, win);
    api.XCloseDisplay(dpy);
    dlclose(api.lib);
    return 0;
}

#elif defined(__APPLE__) && !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE)

/* ==================== Dynamic macOS Cocoa Window Backend ==================== */

typedef double u_cg_float_t;

typedef struct u_cg_point {
    u_cg_float_t x;
    u_cg_float_t y;
} u_cg_point_t;

typedef struct u_cg_size {
    u_cg_float_t width;
    u_cg_float_t height;
} u_cg_size_t;

typedef struct u_cg_rect {
    u_cg_point_t origin;
    u_cg_size_t size;
} u_cg_rect_t;

enum {
    U_COCOA_WINDOW_STYLE_TITLED         = 1 << 0,
    U_COCOA_WINDOW_STYLE_CLOSABLE       = 1 << 1,
    U_COCOA_WINDOW_STYLE_MINIATURIZABLE = 1 << 2,
    U_COCOA_WINDOW_STYLE_RESIZABLE      = 1 << 3,
    U_COCOA_BACKING_STORE_BUFFERED      = 2,
    U_COCOA_EVENT_LEFT_MOUSE_DOWN       = 1,
    U_COCOA_EVENT_KEY_DOWN              = 10,
    U_COCOA_EVENT_SCROLL_WHEEL          = 22,
    U_COCOA_CG_ALPHA_NONE_SKIP_LAST     = 5
};

#define U_COCOA_EVENT_MASK_ANY          (~(uint64_t)0)
#define U_COCOA_MODIFIER_FLAG_COMMAND   (1UL << 20)

typedef void* (*u_objc_get_class_fn)(const char*);
typedef void* (*u_objc_sel_register_fn)(const char*);
typedef void* (*u_objc_pool_push_fn)(void);
typedef void (*u_objc_pool_pop_fn)(void*);

typedef void* (*u_objc_msg_id_fn)(void*, void*);
typedef void (*u_objc_msg_void_fn)(void*, void*);
typedef void (*u_objc_msg_void_id_fn)(void*, void*, void*);
typedef void (*u_objc_msg_void_bool_fn)(void*, void*, unsigned char);
typedef unsigned char (*u_objc_msg_bool_fn)(void*, void*);
typedef unsigned char (*u_objc_msg_bool_long_fn)(void*, void*, long);
typedef unsigned long (*u_objc_msg_ulong_fn)(void*, void*);
typedef void* (*u_objc_msg_id_cstr_fn)(void*, void*, const char*);
typedef const char* (*u_objc_msg_cstr_fn)(void*, void*);
typedef void* (*u_objc_msg_id_rect_fn)(void*, void*, u_cg_rect_t);
typedef void* (*u_objc_msg_init_window_fn)(void*, void*, u_cg_rect_t, unsigned long, unsigned long, unsigned char);
typedef void* (*u_objc_msg_init_cgimage_fn)(void*, void*, void*, u_cg_size_t);
typedef void* (*u_objc_msg_next_event_fn)(void*, void*, uint64_t, void*, void*, unsigned char);
typedef u_cg_point_t (*u_objc_msg_point_fn)(void*, void*);
typedef u_cg_float_t (*u_objc_msg_float_fn)(void*, void*);

typedef uint32_t (*u_cg_main_display_id_fn)(void);
typedef void* (*u_cg_colorspace_rgb_fn)(void);
typedef void (*u_cg_colorspace_release_fn)(void*);
typedef void* (*u_cg_data_provider_fn)(void*, const void*, size_t, void (*)(void*, const void*, size_t));
typedef void (*u_cg_data_provider_release_fn)(void*);
typedef void* (*u_cg_image_create_fn)(size_t,
                                      size_t,
                                      size_t,
                                      size_t,
                                      size_t,
                                      void*,
                                      uint32_t,
                                      void*,
                                      const u_cg_float_t*,
                                      int,
                                      int);
typedef void (*u_cg_image_release_fn)(void*);

typedef struct u_cocoa_api {
    void* lib_objc;
    void* lib_foundation;
    void* lib_appkit;
    void* lib_cg;

    u_objc_get_class_fn objc_getClass;
    u_objc_sel_register_fn sel_registerName;
    u_objc_pool_push_fn pool_push;
    u_objc_pool_pop_fn pool_pop;

    u_objc_msg_id_fn msg_id;
    u_objc_msg_void_fn msg_void;
    u_objc_msg_void_id_fn msg_void_id;
    u_objc_msg_void_bool_fn msg_void_bool;
    u_objc_msg_bool_fn msg_bool;
    u_objc_msg_bool_long_fn msg_bool_long;
    u_objc_msg_ulong_fn msg_ulong;
    u_objc_msg_id_cstr_fn msg_id_cstr;
    u_objc_msg_cstr_fn msg_cstr;
    u_objc_msg_id_rect_fn msg_id_rect;
    u_objc_msg_init_window_fn msg_init_window;
    u_objc_msg_init_cgimage_fn msg_init_cgimage;
    u_objc_msg_next_event_fn msg_next_event;
    u_objc_msg_point_fn msg_point;
    u_objc_msg_float_fn msg_float;

    u_cg_main_display_id_fn CGMainDisplayID;
    u_cg_colorspace_rgb_fn CGColorSpaceCreateDeviceRGB;
    u_cg_colorspace_release_fn CGColorSpaceRelease;
    u_cg_data_provider_fn CGDataProviderCreateWithData;
    u_cg_data_provider_release_fn CGDataProviderRelease;
    u_cg_image_create_fn CGImageCreate;
    u_cg_image_release_fn CGImageRelease;
} u_cocoa_api_t;

static int u_cocoa_load_sym(void* lib, void* fn_dst, size_t fn_size, const char* name) {
    void* sym = dlsym(lib, name);
    if (!sym) {
        return 0;
    }
    memcpy(fn_dst, &sym, fn_size);
    return 1;
}

static void u_cocoa_bind_msg(void* msg_sym, void* fn_dst, size_t fn_size) {
    memcpy(fn_dst, &msg_sym, fn_size);
}

static void u_cocoa_unload_api(u_cocoa_api_t* api) {
    if (!api) {
        return;
    }
    if (api->lib_cg) {
        dlclose(api->lib_cg);
    }
    if (api->lib_appkit) {
        dlclose(api->lib_appkit);
    }
    if (api->lib_foundation) {
        dlclose(api->lib_foundation);
    }
    if (api->lib_objc) {
        dlclose(api->lib_objc);
    }
    memset(api, 0, sizeof(*api));
}

static int u_cocoa_load_api(u_cocoa_api_t* api) {
    memset(api, 0, sizeof(*api));

    api->lib_objc = dlopen("/usr/lib/libobjc.A.dylib", RTLD_LAZY | RTLD_GLOBAL);
    if (!api->lib_objc) {
        api->lib_objc = dlopen("libobjc.dylib", RTLD_LAZY | RTLD_GLOBAL);
    }
    api->lib_foundation = dlopen("/System/Library/Frameworks/Foundation.framework/Foundation",
                                 RTLD_LAZY | RTLD_GLOBAL);
    api->lib_appkit = dlopen("/System/Library/Frameworks/AppKit.framework/AppKit",
                             RTLD_LAZY | RTLD_GLOBAL);
    api->lib_cg = dlopen("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics",
                         RTLD_LAZY);

    if (!api->lib_objc || !api->lib_foundation || !api->lib_appkit || !api->lib_cg) {
        u_cocoa_unload_api(api);
        return 0;
    }

    void* msg_send = dlsym(api->lib_objc, "objc_msgSend");
    int ok = (msg_send != NULL);
    ok &= u_cocoa_load_sym(api->lib_objc, &api->objc_getClass, sizeof(api->objc_getClass), "objc_getClass");
    ok &= u_cocoa_load_sym(api->lib_objc, &api->sel_registerName, sizeof(api->sel_registerName), "sel_registerName");
    ok &= u_cocoa_load_sym(api->lib_cg,
                           &api->CGColorSpaceCreateDeviceRGB,
                           sizeof(api->CGColorSpaceCreateDeviceRGB),
                           "CGColorSpaceCreateDeviceRGB");
    ok &= u_cocoa_load_sym(api->lib_cg,
                           &api->CGColorSpaceRelease,
                           sizeof(api->CGColorSpaceRelease),
                           "CGColorSpaceRelease");
    ok &= u_cocoa_load_sym(api->lib_cg,
                           &api->CGDataProviderCreateWithData,
                           sizeof(api->CGDataProviderCreateWithData),
                           "CGDataProviderCreateWithData");
    ok &= u_cocoa_load_sym(api->lib_cg,
                           &api->CGDataProviderRelease,
                           sizeof(api->CGDataProviderRelease),
                           "CGDataProviderRelease");
    ok &= u_cocoa_load_sym(api->lib_cg, &api->CGImageCreate, sizeof(api->CGImageCreate), "CGImageCreate");
    ok &= u_cocoa_load_sym(api->lib_cg, &api->CGImageRelease, sizeof(api->CGImageRelease), "CGImageRelease");

    /* Optional runtime helpers */
    (void)u_cocoa_load_sym(api->lib_objc, &api->pool_push, sizeof(api->pool_push), "objc_autoreleasePoolPush");
    (void)u_cocoa_load_sym(api->lib_objc, &api->pool_pop, sizeof(api->pool_pop), "objc_autoreleasePoolPop");
    (void)u_cocoa_load_sym(api->lib_cg, &api->CGMainDisplayID, sizeof(api->CGMainDisplayID), "CGMainDisplayID");

    if (!ok) {
        u_cocoa_unload_api(api);
        return 0;
    }

    u_cocoa_bind_msg(msg_send, &api->msg_id, sizeof(api->msg_id));
    u_cocoa_bind_msg(msg_send, &api->msg_void, sizeof(api->msg_void));
    u_cocoa_bind_msg(msg_send, &api->msg_void_id, sizeof(api->msg_void_id));
    u_cocoa_bind_msg(msg_send, &api->msg_void_bool, sizeof(api->msg_void_bool));
    u_cocoa_bind_msg(msg_send, &api->msg_bool, sizeof(api->msg_bool));
    u_cocoa_bind_msg(msg_send, &api->msg_bool_long, sizeof(api->msg_bool_long));
    u_cocoa_bind_msg(msg_send, &api->msg_ulong, sizeof(api->msg_ulong));
    u_cocoa_bind_msg(msg_send, &api->msg_id_cstr, sizeof(api->msg_id_cstr));
    u_cocoa_bind_msg(msg_send, &api->msg_cstr, sizeof(api->msg_cstr));
    u_cocoa_bind_msg(msg_send, &api->msg_id_rect, sizeof(api->msg_id_rect));
    u_cocoa_bind_msg(msg_send, &api->msg_init_window, sizeof(api->msg_init_window));
    u_cocoa_bind_msg(msg_send, &api->msg_init_cgimage, sizeof(api->msg_init_cgimage));
    u_cocoa_bind_msg(msg_send, &api->msg_next_event, sizeof(api->msg_next_event));
    u_cocoa_bind_msg(msg_send, &api->msg_point, sizeof(api->msg_point));
    u_cocoa_bind_msg(msg_send, &api->msg_float, sizeof(api->msg_float));

    return 1;
}

static void u_gui_cocoa_render_and_blit(u_gui_ctx_t* ctx,
                                        const u_cocoa_api_t* api,
                                        void* window,
                                        void* image_view,
                                        void* colorspace,
                                        uint8_t* rgba_buf) {
    u_gui_reset_frame_lists(ctx);
    ctx->use_gdi_text = 0;
    ctx->needs_redraw = false;
    if (ctx->render_fn) {
        ctx->render_fn(ctx);
    }

    size_t pixel_count = (size_t)ctx->width * (size_t)ctx->height;
    for (size_t i = 0u; i < pixel_count; ++i) {
        const uint8_t* src = ctx->pixels + i * 3u;
        uint8_t* dst = rgba_buf + i * 4u;
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
        dst[3] = 255u;
    }

    size_t row_bytes = (size_t)ctx->width * 4u;
    size_t total_bytes = row_bytes * (size_t)ctx->height;
    void* provider = api->CGDataProviderCreateWithData(NULL, rgba_buf, total_bytes, NULL);
    if (!provider) {
        return;
    }

    void* cg_img = api->CGImageCreate((size_t)ctx->width,
                                      (size_t)ctx->height,
                                      8u,
                                      32u,
                                      row_bytes,
                                      colorspace,
                                      (uint32_t)U_COCOA_CG_ALPHA_NONE_SKIP_LAST,
                                      provider,
                                      NULL,
                                      0,
                                      0);
    if (cg_img) {
        void* cls_ns_image = api->objc_getClass("NSImage");
        if (cls_ns_image) {
            void* img_alloc = api->msg_id(cls_ns_image, api->sel_registerName("alloc"));
            if (img_alloc) {
                u_cg_size_t sz;
                sz.width = (u_cg_float_t)ctx->width;
                sz.height = (u_cg_float_t)ctx->height;
                void* ns_img = api->msg_init_cgimage(img_alloc,
                                                     api->sel_registerName("initWithCGImage:size:"),
                                                     cg_img,
                                                     sz);
                if (ns_img) {
                    api->msg_void_id(image_view, api->sel_registerName("setImage:"), ns_img);
                    api->msg_void(ns_img, api->sel_registerName("release"));
                    api->msg_void(window, api->sel_registerName("displayIfNeeded"));
                }
            }
        }
        api->CGImageRelease(cg_img);
    }

    api->CGDataProviderRelease(provider);
}

static int32_t u_gui_run_cocoa(u_gui_ctx_t* ctx) {
    u_cocoa_api_t api;
    if (!u_cocoa_load_api(&api)) {
        return u_gui_run_headless(ctx, NULL);
    }

    /* Detect headless SSH / CI sessions with no active WindowServer display */
    if (api.CGMainDisplayID && api.CGMainDisplayID() == 0u) {
        u_cocoa_unload_api(&api);
        return u_gui_run_headless(ctx, NULL);
    }

    void* outer_pool = api.pool_push ? api.pool_push() : NULL;

    void* cls_app = api.objc_getClass("NSApplication");
    void* cls_win = api.objc_getClass("NSWindow");
    void* cls_img_view = api.objc_getClass("NSImageView");
    void* cls_str = api.objc_getClass("NSString");
    void* cls_date = api.objc_getClass("NSDate");

    if (!cls_app || !cls_win || !cls_img_view || !cls_str || !cls_date) {
        if (api.pool_pop && outer_pool) {
            api.pool_pop(outer_pool);
        }
        u_cocoa_unload_api(&api);
        return u_gui_run_headless(ctx, NULL);
    }

    void* app = api.msg_id(cls_app, api.sel_registerName("sharedApplication"));
    if (!app) {
        if (api.pool_pop && outer_pool) {
            api.pool_pop(outer_pool);
        }
        u_cocoa_unload_api(&api);
        return u_gui_run_headless(ctx, NULL);
    }

    (void)api.msg_bool_long(app, api.sel_registerName("setActivationPolicy:"), 0L);

    void* colorspace = api.CGColorSpaceCreateDeviceRGB();
    if (!colorspace) {
        if (api.pool_pop && outer_pool) {
            api.pool_pop(outer_pool);
        }
        u_cocoa_unload_api(&api);
        return u_gui_run_headless(ctx, NULL);
    }

    size_t rgba_bytes = (size_t)ctx->width * (size_t)ctx->height * 4u;
    uint8_t* rgba_buf = (uint8_t*)calloc(rgba_bytes, 1u);
    if (!rgba_buf) {
        api.CGColorSpaceRelease(colorspace);
        if (api.pool_pop && outer_pool) {
            api.pool_pop(outer_pool);
        }
        u_cocoa_unload_api(&api);
        return -1;
    }

    u_cg_rect_t frame;
    frame.origin.x = 0.0;
    frame.origin.y = 0.0;
    frame.size.width = (u_cg_float_t)ctx->width;
    frame.size.height = (u_cg_float_t)ctx->height;

    unsigned long style = (unsigned long)(U_COCOA_WINDOW_STYLE_TITLED |
                                          U_COCOA_WINDOW_STYLE_CLOSABLE |
                                          U_COCOA_WINDOW_STYLE_MINIATURIZABLE |
                                          U_COCOA_WINDOW_STYLE_RESIZABLE);

    void* win_alloc = api.msg_id(cls_win, api.sel_registerName("alloc"));
    void* window = win_alloc
                       ? api.msg_init_window(win_alloc,
                                             api.sel_registerName("initWithContentRect:styleMask:backing:defer:"),
                                             frame,
                                             style,
                                             (unsigned long)U_COCOA_BACKING_STORE_BUFFERED,
                                             0u)
                       : NULL;
    void* view_alloc = api.msg_id(cls_img_view, api.sel_registerName("alloc"));
    void* image_view = view_alloc
                           ? api.msg_id_rect(view_alloc, api.sel_registerName("initWithFrame:"), frame)
                           : NULL;

    if (!window || !image_view) {
        if (image_view) {
            api.msg_void(image_view, api.sel_registerName("release"));
        }
        if (window) {
            api.msg_void(window, api.sel_registerName("release"));
        }
        free(rgba_buf);
        api.CGColorSpaceRelease(colorspace);
        if (api.pool_pop && outer_pool) {
            api.pool_pop(outer_pool);
        }
        u_cocoa_unload_api(&api);
        return u_gui_run_headless(ctx, NULL);
    }

    void* title_str = api.msg_id_cstr(cls_str,
                                      api.sel_registerName("stringWithUTF8String:"),
                                      ctx->title ? ctx->title : "U-Lang App");
    if (title_str) {
        api.msg_void_id(window, api.sel_registerName("setTitle:"), title_str);
    }

    api.msg_void_bool(window, api.sel_registerName("setReleasedWhenClosed:"), 0u);
    api.msg_void_id(window, api.sel_registerName("setContentView:"), image_view);
    api.msg_void(window, api.sel_registerName("center"));
    api.msg_void_id(window, api.sel_registerName("makeKeyAndOrderFront:"), NULL);
    api.msg_void(app, api.sel_registerName("finishLaunching"));
    api.msg_void_bool(app, api.sel_registerName("activateIgnoringOtherApps:"), 1u);

    void* run_loop_mode = NULL;
    void** default_mode_sym = (void**)dlsym(api.lib_appkit, "NSDefaultRunLoopMode");
    if (default_mode_sym && *default_mode_sym) {
        run_loop_mode = *default_mode_sym;
    } else {
        run_loop_mode = api.msg_id_cstr(cls_str,
                                        api.sel_registerName("stringWithUTF8String:"),
                                        "kCFRunLoopDefaultMode");
    }

    void* sel_distant_future = api.sel_registerName("distantFuture");
    void* sel_next_event = api.sel_registerName("nextEventMatchingMask:untilDate:inMode:dequeue:");
    void* sel_send_event = api.sel_registerName("sendEvent:");
    void* sel_update_windows = api.sel_registerName("updateWindows");
    void* sel_is_visible = api.sel_registerName("isVisible");
    void* sel_type = api.sel_registerName("type");
    void* sel_location = api.sel_registerName("locationInWindow");
    void* sel_characters = api.sel_registerName("characters");
    void* sel_utf8 = api.sel_registerName("UTF8String");
    void* sel_modifiers = api.sel_registerName("modifierFlags");
    void* sel_scroll_dy = api.sel_registerName("scrollingDeltaY");

    u_gui_cocoa_render_and_blit(ctx, &api, window, image_view, colorspace, rgba_buf);

    while (api.msg_bool(window, sel_is_visible)) {
        void* iter_pool = api.pool_push ? api.pool_push() : NULL;
        void* until_date = api.msg_id(cls_date, sel_distant_future);
        void* event = api.msg_next_event(app,
                                         sel_next_event,
                                         U_COCOA_EVENT_MASK_ANY,
                                         until_date,
                                         run_loop_mode,
                                         1u);
        if (event) {
            unsigned long ev_type = api.msg_ulong(event, sel_type);
            int repaint = 0;

            if (ev_type == (unsigned long)U_COCOA_EVENT_LEFT_MOUSE_DOWN) {
                u_cg_point_t pt = api.msg_point(event, sel_location);
                int32_t mx = (int32_t)pt.x;
                int32_t my = ctx->height - 1 - (int32_t)pt.y;
                repaint = u_gui_handle_mouse_down(ctx, mx, my);
                api.msg_void_id(app, sel_send_event, event);
            } else if (ev_type == (unsigned long)U_COCOA_EVENT_KEY_DOWN) {
                unsigned long mods = api.msg_ulong(event, sel_modifiers);
                if (ctx->focused_textfield_id >= 0 && (mods & U_COCOA_MODIFIER_FLAG_COMMAND) == 0UL) {
                    void* chars_obj = api.msg_id(event, sel_characters);
                    const char* utf8 = chars_obj ? api.msg_cstr(chars_obj, sel_utf8) : NULL;
                    if (utf8) {
                        for (const char* p = utf8; *p != '\0'; ++p) {
                            u_gui_inject_char(ctx, *p);
                            repaint = 1;
                        }
                    }
                } else {
                    api.msg_void_id(app, sel_send_event, event);
                }
            } else if (ev_type == (unsigned long)U_COCOA_EVENT_SCROLL_WHEEL) {
                u_cg_float_t dy = api.msg_float(event, sel_scroll_dy);
                int32_t step = (int32_t)(-dy * 10.0);
                if (dy != 0.0 && step == 0) {
                    step = (dy > 0.0) ? -1 : 1;
                }
                int32_t old_y = ctx->scroll_y;
                u_gui_scroll_by(ctx, step);
                if (ctx->scroll_y != old_y) {
                    repaint = 1;
                }
                api.msg_void_id(app, sel_send_event, event);
            } else {
                api.msg_void_id(app, sel_send_event, event);
            }

            api.msg_void(app, sel_update_windows);
            if ((repaint || ctx->needs_redraw) && api.msg_bool(window, sel_is_visible)) {
                u_gui_cocoa_render_and_blit(ctx, &api, window, image_view, colorspace, rgba_buf);
            }
        }

        if (api.pool_pop && iter_pool) {
            api.pool_pop(iter_pool);
        }
    }

    api.msg_void(image_view, api.sel_registerName("release"));
    api.msg_void(window, api.sel_registerName("release"));
    free(rgba_buf);
    api.CGColorSpaceRelease(colorspace);
    if (api.pool_pop && outer_pool) {
        api.pool_pop(outer_pool);
    }
    u_cocoa_unload_api(&api);
    return 0;
}

#elif defined(__APPLE__) && defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE

/* ==================== iOS Fallback (UIKit Backend Not Implemented) ==================== */

static int32_t u_gui_run_ios_fallback(u_gui_ctx_t* ctx) {
    return u_gui_run_headless(ctx, NULL);
}

#endif /* _WIN32 / __linux__ / macOS / iOS */

/* ==================== Run Loop & Cleanup ==================== */

int32_t u_gui_run(u_gui_ctx_t* ctx, void (*render_fn)(u_gui_ctx_t*)) {
    if (!ctx) {
        return -1;
    }
    ctx->render_fn = render_fn;
    u_gui_ctx_t* prev_active = g_u_gui_active_ctx;
    g_u_gui_active_ctx = ctx;

    int32_t rc = 0;
    const char* headless_env = getenv("U_GUI_HEADLESS");
    if (u_gui_is_truthy_env(headless_env)) {
        rc = u_gui_run_headless(ctx, headless_env);
        g_u_gui_active_ctx = prev_active;
        return rc;
    }

#ifdef _WIN32
    rc = u_gui_run_win32(ctx);
#elif defined(__linux__)
    if (u_gui_run_wayland(ctx) == 0) {
        rc = 0;
    } else {
        rc = u_gui_run_x11(ctx);
    }
#elif defined(__APPLE__) && !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE)
    rc = u_gui_run_cocoa(ctx);
#elif defined(__APPLE__) && defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE
    rc = u_gui_run_ios_fallback(ctx);
#else
    rc = u_gui_run_headless(ctx, NULL);
#endif
    g_u_gui_active_ctx = prev_active;
    return rc;
}

void u_gui_destroy(u_gui_ctx_t* ctx) {
    if (!ctx) {
        return;
    }
    if (g_u_gui_active_ctx == ctx) {
        g_u_gui_active_ctx = NULL;
    }
    u_gui_reset_frame_lists(ctx);
    free(ctx->buttons);
    free(ctx->texts);
    free(ctx->textfields);
    free(ctx->pixels);
    free(ctx->title);
#ifdef _WIN32
    free(ctx->dib_buf);
#endif
    free(ctx);
}
