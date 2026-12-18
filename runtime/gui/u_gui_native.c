/* u_gui_native.c — U-Lang Portable Native GUI Runtime (ISO C99)
 *
 * Self-contained C99 implementation:
 *   - Software RGB24 framebuffer with alpha blending & embedded 5x7 bitmap font
 *   - Real binary P6 PPM image exporter (u_gui_save_ppm)
 *   - Headless rendering mode via U_GUI_HEADLESS / U_GUI_OUTPUT_PPM / U_GUI_SUMMARY
 *   - Native Win32 HWND + GDI desktop window, StretchDIBits blit, ClearType GDI text,
 *     and WM_LBUTTONDOWN button hit-testing on Windows (_WIN32)
 */

#include "u_gui.h"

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
    char* text;
} u_gui_text_cmd_t;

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

    int use_gdi_text;
    void (*render_fn)(u_gui_ctx_t*);

#ifdef _WIN32
    uint8_t* dib_buf;
    int32_t dib_stride;
    HWND hwnd;
#endif
};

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
    ctx->buttons[ctx->button_count].x = x;
    ctx->buttons[ctx->button_count].y = y;
    ctx->buttons[ctx->button_count].w = w;
    ctx->buttons[ctx->button_count].h = h;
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
    ctx->texts[ctx->text_count].x = x;
    ctx->texts[ctx->text_count].y = y;
    ctx->texts[ctx->text_count].font_size = font_size;
    ctx->texts[ctx->text_count].color = color;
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
    int32_t x0 = x < 0 ? 0 : x;
    int32_t y0 = y < 0 ? 0 : y;
    int32_t x1 = (x + w > ctx->width) ? ctx->width : (x + w);
    int32_t y1 = (y + h > ctx->height) ? ctx->height : (y + h);
    if (x0 >= x1 || y0 >= y1) {
        return;
    }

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

void u_gui_draw_textfield(u_gui_ctx_t* ctx,
                          int32_t x,
                          int32_t y,
                          int32_t w,
                          int32_t h,
                          const char* placeholder) {
    if (!ctx || w <= 0 || h <= 0) {
        return;
    }
    u_gui_color_t bg = {255u, 255u, 255u, 255u};
    u_gui_color_t border = {148u, 163u, 184u, 255u};
    u_gui_color_t inner_shadow = {226u, 232u, 240u, 255u};
    u_gui_color_t ph_color = {100u, 116u, 139u, 255u};

    u_gui_draw_rect(ctx, x, y, w, h, bg);
    if (w > 2 && h > 2) {
        u_gui_draw_rect(ctx, x + 1, y + 1, w - 2, 1, inner_shadow);
    }
    u_gui_draw_rect_outline(ctx, x, y, w, h, border);

    if (placeholder && placeholder[0] != '\0') {
        int32_t font_size = 14;
        int32_t ty = y + (h - 14) / 2;
        if (ty < y + 4) {
            ty = y + 4;
        }
        u_gui_draw_text(ctx, x + 8, ty, placeholder, font_size, ph_color);
    }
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

/* ==================== Win32 Native Window Backend ==================== */

#ifdef _WIN32

static void u_gui_win32_blit_and_paint(u_gui_ctx_t* ctx, HDC hdc) {
    if (!ctx || !ctx->pixels || !ctx->dib_buf) {
        return;
    }

    u_gui_reset_frame_lists(ctx);
    ctx->use_gdi_text = 1;
    if (ctx->render_fn) {
        ctx->render_fn(ctx);
    }
    ctx->use_gdi_text = 0;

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

    StretchDIBits(hdc,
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

    SetBkMode(hdc, TRANSPARENT);
    for (size_t i = 0u; i < ctx->text_count; ++i) {
        const u_gui_text_cmd_t* tc = &ctx->texts[i];
        if (!tc->text) {
            continue;
        }
        int font_height = (tc->font_size > 0) ? -tc->font_size : -14;
        HFONT hfont = CreateFontA(font_height,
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
                                  "Segoe UI");
        HGDIOBJ old_font = hfont ? SelectObject(hdc, hfont) : NULL;
        SetTextColor(hdc, RGB(tc->color.r, tc->color.g, tc->color.b));
        TextOutA(hdc, tc->x, tc->y, tc->text, (int)strlen(tc->text));
        if (old_font) {
            SelectObject(hdc, old_font);
        }
        if (hfont) {
            DeleteObject(hfont);
        }
    }
}

static LRESULT CALLBACK u_gui_win32_wndproc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    if (msg == WM_NCCREATE) {
        CREATESTRUCTA* cs = (CREATESTRUCTA*)lParam;
        SetWindowLongPtrA(hwnd, GWLP_USERDATA, (LONG_PTR)cs->lpCreateParams);
        return DefWindowProcA(hwnd, msg, wParam, lParam);
    }

    u_gui_ctx_t* ctx = (u_gui_ctx_t*)GetWindowLongPtrA(hwnd, GWLP_USERDATA);
    switch (msg) {
        case WM_ERASEBKGND:
            return 1;

        case WM_PAINT: {
            PAINTSTRUCT ps;
            HDC hdc = BeginPaint(hwnd, &ps);
            if (ctx) {
                u_gui_win32_blit_and_paint(ctx, hdc);
            }
            EndPaint(hwnd, &ps);
            return 0;
        }

        case WM_LBUTTONDOWN: {
            if (ctx && ctx->button_count > 0u) {
                int32_t mx = (int32_t)(int16_t)(LOWORD(lParam));
                int32_t my = (int32_t)(int16_t)(HIWORD(lParam));
                for (size_t i = ctx->button_count; i > 0u; --i) {
                    const u_gui_button_region_t* btn = &ctx->buttons[i - 1u];
                    if (mx >= btn->x && mx < btn->x + btn->w &&
                        my >= btn->y && my < btn->y + btn->h) {
                        if (btn->on_click) {
                            btn->on_click();
                        }
                        InvalidateRect(hwnd, NULL, FALSE);
                        break;
                    }
                }
            }
            return 0;
        }

        case WM_DESTROY:
            PostQuitMessage(0);
            return 0;

        default:
            return DefWindowProcA(hwnd, msg, wParam, lParam);
    }
}

static int32_t u_gui_run_win32(u_gui_ctx_t* ctx) {
    static const char* const kClassName = "ULangNativeGuiWindowClass";
    HINSTANCE hinst = GetModuleHandleA(NULL);

    WNDCLASSEXA wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = u_gui_win32_wndproc;
    wc.hInstance = hinst;
    wc.hCursor = LoadCursorA(NULL, IDC_ARROW);
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.lpszClassName = kClassName;

    if (!RegisterClassExA(&wc) && GetLastError() != ERROR_CLASS_ALREADY_EXISTS) {
        return -1;
    }

    DWORD style = WS_OVERLAPPEDWINDOW;
    RECT rc;
    rc.left = 0;
    rc.top = 0;
    rc.right = ctx->width;
    rc.bottom = ctx->height;
    AdjustWindowRect(&rc, style, FALSE);

    HWND hwnd = CreateWindowExA(0,
                                kClassName,
                                ctx->title ? ctx->title : "U-Lang App",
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

    ctx->hwnd = hwnd;
    ShowWindow(hwnd, SW_SHOWDEFAULT);
    UpdateWindow(hwnd);

    MSG msg;
    while (GetMessageA(&msg, NULL, 0u, 0u) > 0) {
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }

    ctx->hwnd = NULL;
    return 0;
}

#endif /* _WIN32 */

/* ==================== Run Loop & Cleanup ==================== */

static int u_gui_is_truthy_env(const char* val) {
    return val != NULL && val[0] != '\0' && strcmp(val, "0") != 0;
}

static int32_t u_gui_run_headless(u_gui_ctx_t* ctx, const char* headless_env) {
    u_gui_reset_frame_lists(ctx);
    ctx->use_gdi_text = 0;
    if (ctx->render_fn) {
        ctx->render_fn(ctx);
    }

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

int32_t u_gui_run(u_gui_ctx_t* ctx, void (*render_fn)(u_gui_ctx_t*)) {
    if (!ctx) {
        return -1;
    }
    ctx->render_fn = render_fn;

    const char* headless_env = getenv("U_GUI_HEADLESS");
    if (u_gui_is_truthy_env(headless_env)) {
        return u_gui_run_headless(ctx, headless_env);
    }

#ifdef _WIN32
    return u_gui_run_win32(ctx);
#else
    return u_gui_run_headless(ctx, NULL);
#endif
}

void u_gui_destroy(u_gui_ctx_t* ctx) {
    if (!ctx) {
        return;
    }
    u_gui_reset_frame_lists(ctx);
    free(ctx->buttons);
    free(ctx->texts);
    free(ctx->pixels);
    free(ctx->title);
#ifdef _WIN32
    free(ctx->dib_buf);
#endif
    free(ctx);
}
