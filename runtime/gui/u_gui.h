/* u_gui.h — U-Lang Portable Native GUI Runtime (ISO C99)
 *
 * Provides a zero-dependency C99 immediate-mode rendering API backed by:
 *   - Software RGB24 framebuffer + P6 PPM export (all platforms & headless CI)
 *   - Native Win32 HWND/GDI desktop window + event loop on Windows (_WIN32)
 *   - Dynamic libX11.so.6 desktop window + event loop on Linux (__linux__)
 *   - Dynamic Cocoa/AppKit desktop window + event loop on macOS (__APPLE__)
 */

#ifndef U_GUI_H
#define U_GUI_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct u_gui_color {
    uint8_t r;
    uint8_t g;
    uint8_t b;
    uint8_t a;
} u_gui_color_t;

typedef void (*u_gui_callback_t)(void);

typedef struct u_gui_ctx u_gui_ctx_t;

u_gui_ctx_t* u_gui_create(const char* title, int32_t width, int32_t height);
void u_gui_clear(u_gui_ctx_t* ctx, u_gui_color_t bg);
void u_gui_draw_rect(u_gui_ctx_t* ctx, int32_t x, int32_t y, int32_t w, int32_t h, u_gui_color_t color);
void u_gui_draw_text(u_gui_ctx_t* ctx, int32_t x, int32_t y, const char* text, int32_t font_size, u_gui_color_t color);
void u_gui_draw_button(u_gui_ctx_t* ctx, int32_t x, int32_t y, int32_t w, int32_t h, const char* label, u_gui_color_t bg, u_gui_callback_t on_click);
void u_gui_draw_textfield(u_gui_ctx_t* ctx, int32_t x, int32_t y, int32_t w, int32_t h, const char* placeholder);

/* Interactive TextField API */
void u_gui_draw_textfield_id(u_gui_ctx_t* ctx, int32_t id, int32_t x, int32_t y, int32_t w, int32_t h, const char* placeholder);
const char* u_gui_get_textfield_text(const u_gui_ctx_t* ctx, int32_t id);
void u_gui_inject_char(u_gui_ctx_t* ctx, char ch);
void u_gui_focus_textfield(u_gui_ctx_t* ctx, int32_t id);

/* ScrollView Clipping & Scrolling API */
void u_gui_begin_scroll(u_gui_ctx_t* ctx, int32_t x, int32_t y, int32_t w, int32_t h, int32_t content_height);
void u_gui_end_scroll(u_gui_ctx_t* ctx);
void u_gui_scroll_by(u_gui_ctx_t* ctx, int32_t delta_y);

/* Reactive Dynamic State API */
#define U_GUI_MAX_STATE_SLOTS 32

void u_gui_set_state_text(u_gui_ctx_t* ctx, int32_t slot, const char* text);
const char* u_gui_get_state_text(const u_gui_ctx_t* ctx, int32_t slot);
void u_gui_set_state_int(u_gui_ctx_t* ctx, int32_t slot, int32_t value);
int32_t u_gui_get_state_int(const u_gui_ctx_t* ctx, int32_t slot);
void u_gui_draw_dynamic_text(u_gui_ctx_t* ctx,
                             int32_t slot,
                             int32_t x,
                             int32_t y,
                             int32_t font_size,
                             u_gui_color_t color,
                             const char* fallback);
void u_gui_sync_textfield_to_state(u_gui_ctx_t* ctx, int32_t textfield_id, int32_t state_slot);
void u_gui_request_redraw(u_gui_ctx_t* ctx);

/* Active Context & Callback State Helpers */
u_gui_ctx_t *u_gui_active_ctx(void);
const char *u_gui_active_get_state(int32_t slot);
void u_gui_active_set_state(int32_t slot, const char *text);
const char *u_gui_active_get_textfield(int32_t id);
void u_gui_active_set_textfield(int32_t id, const char *text);
void u_gui_active_set_textfield_readonly(int32_t id, int32_t readonly);
void u_gui_active_set_on_change(void (*cb)(void));

int32_t u_gui_save_ppm(const u_gui_ctx_t* ctx, const char* path);
int32_t u_gui_run(u_gui_ctx_t* ctx, void (*render_fn)(u_gui_ctx_t*));
void u_gui_destroy(u_gui_ctx_t* ctx);

#ifdef __cplusplus
}
#endif

#endif /* U_GUI_H */
