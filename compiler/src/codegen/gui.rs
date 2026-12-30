//! Native GUI DSL -> ISO C99 code generator for U-Lang `ui` blocks.
//!
//! Translates `Declaration::UiBlock` widget trees into deterministic, zero-warning
//! C99 rendering and launch functions targeting `runtime/gui/u_gui.h`:
//!   - `void u_render_ui_<name>(u_gui_ctx_t* ctx)`
//!   - `int32_t u_launch_ui_<name>(void)`

use crate::ast::{Declaration, Program, Type, UiBlock, Widget, WidgetValue};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

const DEFAULT_WINDOW_WIDTH: i32 = 800;
const DEFAULT_WINDOW_HEIGHT: i32 = 600;
const DEFAULT_SPACING: i32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Color {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

impl Color {
    const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    fn to_c_literal(self) -> String {
        format!(
            "(u_gui_color_t){{ {}u, {}u, {}u, {}u }}",
            self.r, self.g, self.b, self.a
        )
    }
}

const DEFAULT_WINDOW_BG: Color = Color::rgba(245, 247, 250, 255);
const DEFAULT_TEXT_COLOR: Color = Color::rgba(20, 20, 24, 255);
const DEFAULT_BUTTON_BG: Color = Color::rgba(59, 130, 246, 255);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallbackKind {
    /// Declared as `fn name()` returning `void` -> pass resolved C symbol directly.
    DirectVoid,
    /// Declared as `fn name() -> T` (0 params, non-void) -> wrap in static void thunk.
    NeedsThunk,
}

struct GuiEmitter<'a> {
    callbacks: HashMap<String, CallbackKind>,
    exported_fn_names: HashMap<String, String>,
    needed_thunks: BTreeSet<String>,
    ui_blocks: Vec<&'a UiBlock>,
    next_textfield_id: i32,
    has_ui_init: bool,
}

fn exported_fn_symbol_map(program: &Program) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for decl in &program.declarations {
        if let Declaration::Function(f) = decl {
            if f.name != "main" && (f.is_export || f.is_no_mangle) {
                let sym = f.export_name.as_deref().unwrap_or(&f.name).to_string();
                map.insert(f.name.clone(), sym);
            }
        }
    }
    map
}

fn resolve_fn_c_name(fn_map: &HashMap<String, String>, name: &str) -> String {
    fn_map
        .get(name)
        .cloned()
        .unwrap_or_else(|| format!("u_fn_{}", sanitize_c_ident(name)))
}

/// Emits ISO C99 rendering and launch functions for all `Declaration::UiBlock` items
/// in `program`. Returns `None` if the program contains no `ui` blocks.
pub fn emit_ui_blocks(program: &Program) -> Option<String> {
    let ui_blocks: Vec<&UiBlock> = program
        .declarations
        .iter()
        .filter_map(|d| match d {
            Declaration::UiBlock(ui) => Some(ui),
            _ => None,
        })
        .collect();

    if ui_blocks.is_empty() {
        return None;
    }

    let mut callbacks = HashMap::new();
    for decl in &program.declarations {
        if let Declaration::Function(f) = decl {
            if f.params.is_empty() {
                let kind = if f.return_type == Type::Void {
                    CallbackKind::DirectVoid
                } else {
                    CallbackKind::NeedsThunk
                };
                callbacks.insert(f.name.clone(), kind);
            }
        }
    }

    let has_ui_init = program.declarations.iter().any(|d| {
        matches!(
            d,
            Declaration::Function(f)
                if f.name == "ui_init"
                    && !f.is_async
                    && f.type_params.is_empty()
                    && f.params.is_empty()
                    && f.return_type == Type::Void
        )
    });

    let exported_fn_names = exported_fn_symbol_map(program);

    let mut emitter = GuiEmitter {
        callbacks,
        exported_fn_names,
        needed_thunks: BTreeSet::new(),
        ui_blocks,
        next_textfield_id: 0,
        has_ui_init,
    };

    Some(emitter.generate())
}

impl<'a> GuiEmitter<'a> {
    fn generate(&mut self) -> String {
        let mut bodies = String::new();
        let blocks = self.ui_blocks.clone();
        for ui in blocks {
            self.emit_single_ui_block(ui, &mut bodies);
        }

        let mut out = String::new();
        out.push_str("/* ==================== U-Lang Native GUI Codegen ==================== */\n");
        out.push_str("#ifndef U_GUI_H\n");
        out.push_str("#include \"u_gui.h\"\n");
        out.push_str("#endif\n\n");

        for cb in &self.needed_thunks {
            let safe_cb = sanitize_c_ident(cb);
            let target_sym = resolve_fn_c_name(&self.exported_fn_names, cb);
            let _ = writeln!(
                out,
                "static void u_gui_cb_thunk_{}(void) {{\n    (void){}();\n}}\n",
                safe_cb, target_sym
            );
        }

        out.push_str(&bodies);
        out
    }

    fn emit_single_ui_block(&mut self, ui: &UiBlock, out: &mut String) {
        let c_name = sanitize_c_ident(&ui.name);
        let root_w = prop_int(&ui.root, "width")
            .unwrap_or(DEFAULT_WINDOW_WIDTH)
            .max(1);
        let root_h = prop_int(&ui.root, "height")
            .unwrap_or(DEFAULT_WINDOW_HEIGHT)
            .max(1);
        let title = prop_str(&ui.root, "title").unwrap_or(&ui.name);
        let clear_bg = prop_color(&ui.root, &["background", "color"]).unwrap_or(DEFAULT_WINDOW_BG);

        let _ = writeln!(out, "void u_render_ui_{}(u_gui_ctx_t* ctx) {{", c_name);
        out.push_str("    if (!ctx) {\n        return;\n    }\n");
        if self.has_ui_init {
            let init_sym = resolve_fn_c_name(&self.exported_fn_names, "ui_init");
            let _ = writeln!(
                out,
                "    static int __u_gui_init_done_{0} = 0;\n    if (!__u_gui_init_done_{0}) {{\n        __u_gui_init_done_{0} = 1;\n        {1}();\n    }}",
                c_name, init_sym
            );
        }
        let _ = writeln!(out, "    u_gui_clear(ctx, {});", clear_bg.to_c_literal());

        self.next_textfield_id = 0;
        self.emit_widget(&ui.root, 0, 0, root_w, root_h, true, out);

        out.push_str("}\n\n");

        let _ = writeln!(out, "int32_t u_launch_ui_{}(void) {{", c_name);
        let _ = writeln!(
            out,
            "    u_gui_ctx_t* ctx = u_gui_create(\"{}\", {}, {});",
            escape_c_string(title),
            root_w,
            root_h
        );
        out.push_str("    if (!ctx) {\n        return -1;\n    }\n");
        let _ = writeln!(
            out,
            "    int32_t rc = u_gui_run(ctx, u_render_ui_{});",
            c_name
        );
        out.push_str("    u_gui_destroy(ctx);\n");
        out.push_str("    return rc;\n");
        out.push_str("}\n\n");
    }

    fn emit_widget(
        &mut self,
        widget: &Widget,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        is_root: bool,
        out: &mut String,
    ) {
        let wx = prop_int(widget, "x").unwrap_or(x);
        let wy = prop_int(widget, "y").unwrap_or(y);

        match widget.kind.as_str() {
            "Container" => {
                let cw = prop_int(widget, "width").unwrap_or(w).max(0);
                let ch = prop_int(widget, "height").unwrap_or(h).max(0);
                let pad = prop_int(widget, "padding").unwrap_or(0).max(0);
                let bg = prop_color(widget, &["background", "color"]);

                if let Some(color) = bg {
                    let _ = writeln!(
                        out,
                        "    u_gui_draw_rect(ctx, {}, {}, {}, {}, {});",
                        wx,
                        wy,
                        cw,
                        ch,
                        color.to_c_literal()
                    );
                } else if !is_root {
                    let _ = writeln!(
                        out,
                        "    u_gui_draw_rect(ctx, {}, {}, {}, {}, {});",
                        wx,
                        wy,
                        cw,
                        ch,
                        DEFAULT_WINDOW_BG.to_c_literal()
                    );
                }

                let inner_x = wx + pad;
                let inner_y = wy + pad;
                let inner_w = (cw - 2 * pad).max(0);
                let inner_h = (ch - 2 * pad).max(0);

                let children = collect_children(widget);
                if children.len() == 1 {
                    let child = children[0];
                    let (child_w, child_h) = measure_widget(child, inner_w);
                    let final_w = if is_layout_container(&child.kind) {
                        prop_int(child, "width").unwrap_or(inner_w)
                    } else {
                        child_w
                    };
                    let final_h = if is_layout_container(&child.kind) {
                        prop_int(child, "height").unwrap_or(inner_h)
                    } else {
                        child_h
                    };
                    self.emit_widget(child, inner_x, inner_y, final_w, final_h, false, out);
                } else if children.len() > 1 {
                    let spacing = prop_int(widget, "spacing")
                        .unwrap_or(DEFAULT_SPACING)
                        .max(0);
                    let mut cur_y = inner_y;
                    for child in children {
                        let (child_w, child_h) = measure_widget(child, inner_w);
                        self.emit_widget(child, inner_x, cur_y, child_w, child_h, false, out);
                        cur_y += child_h + spacing;
                    }
                }
            }

            "Column" => {
                let cw = prop_int(widget, "width").unwrap_or(w).max(0);
                let ch = prop_int(widget, "height").unwrap_or(h).max(0);
                let pad = prop_int(widget, "padding").unwrap_or(0).max(0);
                let spacing = prop_int(widget, "spacing")
                    .unwrap_or(DEFAULT_SPACING)
                    .max(0);

                if let Some(bg) = prop_color(widget, &["background", "color"]) {
                    let _ = writeln!(
                        out,
                        "    u_gui_draw_rect(ctx, {}, {}, {}, {}, {});",
                        wx,
                        wy,
                        cw,
                        ch,
                        bg.to_c_literal()
                    );
                }

                let inner_x = wx + pad;
                let inner_w = (cw - 2 * pad).max(0);
                let mut cur_y = wy + pad;

                for child in collect_children(widget) {
                    let (child_w, child_h) = measure_widget(child, inner_w);
                    self.emit_widget(child, inner_x, cur_y, child_w, child_h, false, out);
                    cur_y += child_h + spacing;
                }
            }

            "Row" => {
                let rw = prop_int(widget, "width").unwrap_or(w).max(0);
                let rh = prop_int(widget, "height").unwrap_or(h).max(0);
                let pad = prop_int(widget, "padding").unwrap_or(0).max(0);
                let spacing = prop_int(widget, "spacing")
                    .unwrap_or(DEFAULT_SPACING)
                    .max(0);

                if let Some(bg) = prop_color(widget, &["background", "color"]) {
                    let _ = writeln!(
                        out,
                        "    u_gui_draw_rect(ctx, {}, {}, {}, {}, {});",
                        wx,
                        wy,
                        rw,
                        rh,
                        bg.to_c_literal()
                    );
                }

                let inner_y = wy + pad;
                let inner_w = (rw - 2 * pad).max(0);
                let mut cur_x = wx + pad;

                for child in collect_children(widget) {
                    let (child_w, child_h) = measure_widget(child, inner_w);
                    self.emit_widget(child, cur_x, inner_y, child_w, child_h, false, out);
                    cur_x += child_w + spacing;
                }
            }

            "Text" => {
                let text = prop_str(widget, "content")
                    .or_else(|| prop_str(widget, "text"))
                    .unwrap_or("");
                let font_size = prop_int(widget, "fontSize")
                    .or_else(|| prop_int(widget, "size"))
                    .unwrap_or(16)
                    .max(6);
                let color = prop_color(widget, &["color"]).unwrap_or(DEFAULT_TEXT_COLOR);
                if let Some(slot) = prop_int(widget, "stateSlot") {
                    let _ = writeln!(
                        out,
                        "    u_gui_draw_dynamic_text(ctx, {}, {}, {}, {}, {}, \"{}\");",
                        slot,
                        wx,
                        wy,
                        font_size,
                        color.to_c_literal(),
                        escape_c_string(text)
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "    u_gui_draw_text(ctx, {}, {}, \"{}\", {}, {});",
                        wx,
                        wy,
                        escape_c_string(text),
                        font_size,
                        color.to_c_literal()
                    );
                }
            }

            "Button" => {
                let label = prop_str(widget, "label")
                    .or_else(|| prop_str(widget, "text"))
                    .unwrap_or("Button");
                let (default_w, default_h) = measure_button(widget, label);
                let bw = prop_int(widget, "width").unwrap_or(default_w).max(1);
                let bh = prop_int(widget, "height").unwrap_or(default_h).max(1);
                let bg = prop_color(widget, &["color", "background"]).unwrap_or(DEFAULT_BUTTON_BG);
                let cb_expr = self.resolve_callback(widget);

                let _ = writeln!(
                    out,
                    "    u_gui_draw_button(ctx, {}, {}, {}, {}, \"{}\", {}, {});",
                    wx,
                    wy,
                    bw,
                    bh,
                    escape_c_string(label),
                    bg.to_c_literal(),
                    cb_expr
                );
            }

            "TextField" => {
                let placeholder = prop_str(widget, "placeholder").unwrap_or("");
                let tw = prop_int(widget, "width").unwrap_or(220).max(1);
                let th = prop_int(widget, "height").unwrap_or(34).max(1);
                let tf_id = prop_int(widget, "id").unwrap_or_else(|| {
                    let id = self.next_textfield_id;
                    self.next_textfield_id += 1;
                    id
                });
                let _ = writeln!(
                    out,
                    "    u_gui_draw_textfield_id(ctx, {}, {}, {}, {}, {}, \"{}\");",
                    tf_id,
                    wx,
                    wy,
                    tw,
                    th,
                    escape_c_string(placeholder)
                );
                if let Some(sync_slot) = prop_int(widget, "syncSlot") {
                    let _ = writeln!(
                        out,
                        "    u_gui_sync_textfield_to_state(ctx, {}, {});",
                        tf_id, sync_slot
                    );
                }
            }

            "ScrollView" => {
                let sw = prop_int(widget, "width").unwrap_or(w).max(1);
                let sh = prop_int(widget, "height").unwrap_or(h).max(1);
                let pad = prop_int(widget, "padding").unwrap_or(0).max(0);
                let spacing = prop_int(widget, "spacing")
                    .unwrap_or(DEFAULT_SPACING)
                    .max(0);

                if let Some(bg) = prop_color(widget, &["background", "color"]) {
                    let _ = writeln!(
                        out,
                        "    u_gui_draw_rect(ctx, {}, {}, {}, {}, {});",
                        wx,
                        wy,
                        sw,
                        sh,
                        bg.to_c_literal()
                    );
                }

                let inner_x = wx + pad;
                let inner_w = (sw - 2 * pad).max(0);
                let children = collect_children(widget);
                let mut content_h = 2 * pad;
                for (idx, child) in children.iter().enumerate() {
                    let (_, ch) = measure_widget(child, inner_w);
                    content_h += ch;
                    if idx + 1 < children.len() {
                        content_h += spacing;
                    }
                }
                let content_h = prop_int(widget, "contentHeight")
                    .unwrap_or(content_h)
                    .max(sh);

                let _ = writeln!(
                    out,
                    "    u_gui_begin_scroll(ctx, {}, {}, {}, {}, {});",
                    wx, wy, sw, sh, content_h
                );
                let mut cur_y = wy + pad;
                for child in children {
                    let (child_w, child_h) = measure_widget(child, inner_w);
                    self.emit_widget(child, inner_x, cur_y, child_w, child_h, false, out);
                    cur_y += child_h + spacing;
                }
                out.push_str("    u_gui_end_scroll(ctx);\n");
            }

            "Spacer" => {
                // Intentionally occupies layout space without drawing.
            }

            other => {
                let _ = writeln!(out, "    /* Widget: {} */", escape_c_comment(other));
                if let Some(bg) = prop_color(widget, &["background", "color"]) {
                    let _ = writeln!(
                        out,
                        "    u_gui_draw_rect(ctx, {}, {}, {}, {}, {});",
                        wx,
                        wy,
                        w.max(0),
                        h.max(0),
                        bg.to_c_literal()
                    );
                }
                let mut cur_y = wy;
                for child in collect_children(widget) {
                    let (child_w, child_h) = measure_widget(child, w);
                    self.emit_widget(child, wx, cur_y, child_w, child_h, false, out);
                    cur_y += child_h + DEFAULT_SPACING;
                }
            }
        }
    }

    fn resolve_callback(&mut self, widget: &Widget) -> String {
        let raw_name = prop_value(widget, "onClick").and_then(|v| match v {
            WidgetValue::Ident(s) | WidgetValue::String(s) => Some(s.as_str()),
            _ => None,
        });

        let Some(name) = raw_name else {
            return "NULL".to_string();
        };

        match self.callbacks.get(name).copied() {
            Some(CallbackKind::DirectVoid) => resolve_fn_c_name(&self.exported_fn_names, name),
            Some(CallbackKind::NeedsThunk) => {
                self.needed_thunks.insert(name.to_string());
                format!("u_gui_cb_thunk_{}", sanitize_c_ident(name))
            }
            None => format!("NULL /* undeclared callback: {} */", escape_c_comment(name)),
        }
    }
}

/* ==================== Layout Measurement ==================== */

fn is_layout_container(kind: &str) -> bool {
    matches!(kind, "Container" | "Column" | "Row" | "ScrollView")
}

fn measure_button(widget: &Widget, label: &str) -> (i32, i32) {
    let est_w = ((label.chars().count() as i32) * 9 + 28).max(120);
    let w = prop_int(widget, "width").unwrap_or(est_w).max(1);
    let h = prop_int(widget, "height").unwrap_or(36).max(1);
    (w, h)
}

fn measure_widget(widget: &Widget, avail_w: i32) -> (i32, i32) {
    match widget.kind.as_str() {
        "Container" => {
            let pad = prop_int(widget, "padding").unwrap_or(0).max(0);
            let inner_avail = (avail_w - 2 * pad).max(0);
            let children = collect_children(widget);
            let spacing = prop_int(widget, "spacing")
                .unwrap_or(DEFAULT_SPACING)
                .max(0);

            let mut content_w = 0;
            let mut content_h = 0;
            for (idx, child) in children.iter().enumerate() {
                let (cw, ch) = measure_widget(child, inner_avail);
                content_w = content_w.max(cw);
                content_h += ch;
                if idx + 1 < children.len() {
                    content_h += spacing;
                }
            }

            let w = prop_int(widget, "width")
                .unwrap_or_else(|| {
                    if children.is_empty() {
                        avail_w.max(100)
                    } else {
                        content_w + 2 * pad
                    }
                })
                .max(0);
            let h = prop_int(widget, "height")
                .unwrap_or_else(|| {
                    if children.is_empty() {
                        100
                    } else {
                        content_h + 2 * pad
                    }
                })
                .max(0);
            (w, h)
        }

        "Column" => {
            let pad = prop_int(widget, "padding").unwrap_or(0).max(0);
            let spacing = prop_int(widget, "spacing")
                .unwrap_or(DEFAULT_SPACING)
                .max(0);
            let inner_avail = (avail_w - 2 * pad).max(0);
            let children = collect_children(widget);

            let mut max_w = 0;
            let mut total_h = 0;
            for (idx, child) in children.iter().enumerate() {
                let (cw, ch) = measure_widget(child, inner_avail);
                max_w = max_w.max(cw);
                total_h += ch;
                if idx + 1 < children.len() {
                    total_h += spacing;
                }
            }

            let w = prop_int(widget, "width")
                .unwrap_or(max_w + 2 * pad)
                .max(0);
            let h = prop_int(widget, "height")
                .unwrap_or(total_h + 2 * pad)
                .max(0);
            (w, h)
        }

        "Row" => {
            let pad = prop_int(widget, "padding").unwrap_or(0).max(0);
            let spacing = prop_int(widget, "spacing")
                .unwrap_or(DEFAULT_SPACING)
                .max(0);
            let inner_avail = (avail_w - 2 * pad).max(0);
            let children = collect_children(widget);

            let mut total_w = 0;
            let mut max_h = 0;
            for (idx, child) in children.iter().enumerate() {
                let (cw, ch) = measure_widget(child, inner_avail);
                total_w += cw;
                max_h = max_h.max(ch);
                if idx + 1 < children.len() {
                    total_w += spacing;
                }
            }

            let w = prop_int(widget, "width")
                .unwrap_or(total_w + 2 * pad)
                .max(0);
            let h = prop_int(widget, "height")
                .unwrap_or(max_h + 2 * pad)
                .max(0);
            (w, h)
        }

        "Text" => {
            let text = prop_str(widget, "content")
                .or_else(|| prop_str(widget, "text"))
                .unwrap_or("");
            let font_size = prop_int(widget, "fontSize")
                .or_else(|| prop_int(widget, "size"))
                .unwrap_or(16)
                .max(6);
            let scale = (font_size / 8).max(1);
            let est_w = ((text.chars().count() as i32) * (6 * scale)).max(24);
            let est_h = (font_size + 6).max(7 * scale + 4);
            let w = prop_int(widget, "width").unwrap_or(est_w).max(1);
            let h = prop_int(widget, "height").unwrap_or(est_h).max(1);
            (w, h)
        }

        "Button" => {
            let label = prop_str(widget, "label")
                .or_else(|| prop_str(widget, "text"))
                .unwrap_or("Button");
            measure_button(widget, label)
        }

        "TextField" => {
            let w = prop_int(widget, "width").unwrap_or(220).max(1);
            let h = prop_int(widget, "height").unwrap_or(34).max(1);
            (w, h)
        }

        "ScrollView" => {
            let w = prop_int(widget, "width").unwrap_or(avail_w.max(200)).max(1);
            let h = prop_int(widget, "height").unwrap_or(240).max(1);
            (w, h)
        }

        "Spacer" => {
            let w = prop_int(widget, "width").unwrap_or(16).max(0);
            let h = prop_int(widget, "height").unwrap_or(16).max(0);
            (w, h)
        }

        _ => {
            let w = prop_int(widget, "width").unwrap_or(100).max(0);
            let h = prop_int(widget, "height").unwrap_or(40).max(0);
            (w, h)
        }
    }
}

/* ==================== Property & Color Parsing Helpers ==================== */

fn prop_value<'a>(widget: &'a Widget, name: &str) -> Option<&'a WidgetValue> {
    widget
        .properties
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v)
}

fn prop_str<'a>(widget: &'a Widget, name: &str) -> Option<&'a str> {
    match prop_value(widget, name) {
        Some(WidgetValue::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn prop_int(widget: &Widget, name: &str) -> Option<i32> {
    match prop_value(widget, name) {
        Some(WidgetValue::Int(n)) => Some(*n as i32),
        Some(WidgetValue::Float(f)) => Some(*f as i32),
        _ => None,
    }
}

fn prop_color(widget: &Widget, names: &[&str]) -> Option<Color> {
    for &name in names {
        if let Some(val) = prop_value(widget, name) {
            if let Some(c) = parse_widget_color(val) {
                return Some(c);
            }
        }
    }
    None
}

fn collect_children(widget: &Widget) -> Vec<&Widget> {
    let mut out = Vec::new();
    for (k, v) in &widget.properties {
        if k == "child" {
            if let WidgetValue::Widget(w) = v {
                out.push(w.as_ref());
            }
        } else if k == "children" {
            if let WidgetValue::List(items) = v {
                for item in items {
                    if let WidgetValue::Widget(w) = item {
                        out.push(w.as_ref());
                    }
                }
            }
        }
    }
    out
}

fn parse_widget_color(val: &WidgetValue) -> Option<Color> {
    match val {
        WidgetValue::String(s) | WidgetValue::Ident(s) => parse_color_str(s),
        WidgetValue::Int(n) => {
            let v = *n as u32;
            Some(Color::rgba(
                ((v >> 16) & 0xFF) as u8,
                ((v >> 8) & 0xFF) as u8,
                (v & 0xFF) as u8,
                255,
            ))
        }
        _ => None,
    }
}

fn parse_color_str(raw: &str) -> Option<Color> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex_color(hex);
    }

    if let Some(inner) = s
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<u8> = inner
            .split(',')
            .filter_map(|p| p.trim().parse::<u8>().ok())
            .collect();
        if parts.len() == 3 {
            return Some(Color::rgba(parts[0], parts[1], parts[2], 255));
        }
    }

    if let Some(inner) = s
        .strip_prefix("rgba(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<u8> = inner
            .split(',')
            .filter_map(|p| p.trim().parse::<u8>().ok())
            .collect();
        if parts.len() == 4 {
            return Some(Color::rgba(parts[0], parts[1], parts[2], parts[3]));
        }
    }

    match s.to_ascii_lowercase().as_str() {
        "white" => Some(Color::rgba(255, 255, 255, 255)),
        "black" => Some(Color::rgba(0, 0, 0, 255)),
        "red" => Some(Color::rgba(255, 0, 0, 255)),
        "green" => Some(Color::rgba(0, 128, 0, 255)),
        "blue" => Some(Color::rgba(0, 0, 255, 255)),
        "gray" | "grey" => Some(Color::rgba(128, 128, 128, 255)),
        "lightgray" | "lightgrey" => Some(Color::rgba(211, 211, 211, 255)),
        "darkgray" | "darkgrey" => Some(Color::rgba(64, 64, 64, 255)),
        "yellow" => Some(Color::rgba(255, 255, 0, 255)),
        "orange" => Some(Color::rgba(255, 165, 0, 255)),
        "purple" => Some(Color::rgba(128, 0, 128, 255)),
        "cyan" => Some(Color::rgba(0, 255, 255, 255)),
        "transparent" => Some(Color::rgba(0, 0, 0, 0)),
        _ => None,
    }
}

fn parse_hex_color(hex: &str) -> Option<Color> {
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(Color::rgba(r, g, b, 255))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(Color::rgba(r, g, b, 255))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(Color::rgba(r, g, b, a))
        }
        _ => None,
    }
}

fn sanitize_c_ident(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for (idx, ch) in name.chars().enumerate() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            if idx == 0 && ch.is_ascii_digit() {
                out.push('_');
            }
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push_str("unnamed");
    }
    out
}

fn escape_c_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn escape_c_comment(s: &str) -> String {
    s.replace("*/", "* /").replace('\n', " ").replace('\r', " ")
}

/* ==================== Unit Tests ==================== */

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::FunctionDecl;
    use crate::diagnostics::Span;

    fn widget(kind: &str, properties: Vec<(&str, WidgetValue)>) -> Widget {
        Widget {
            kind: kind.to_string(),
            properties: properties
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
            span: Span::default(),
        }
    }

    fn void_fn(name: &str) -> Declaration {
        Declaration::Function(FunctionDecl {
            id: 0,
            name: name.to_string(),
            is_async: false,
            is_pub: false,
            is_export: false,
            export_name: None,
            is_no_mangle: false,
            is_test: false,
            is_ignore: false,
            module_id: 0,
            type_params: Vec::new(),
            params: Vec::new(),
            return_type: Type::Void,
            body: Vec::new(),
            span: Span::default(),
        })
    }

    #[test]
    fn returns_none_when_no_ui_blocks() {
        let program = Program {
            declarations: vec![void_fn("main")],
        };
        assert!(emit_ui_blocks(&program).is_none());
    }

    #[test]
    fn parses_hex_and_named_colors() {
        assert_eq!(parse_color_str("#FF5500"), Some(Color::rgba(255, 85, 0, 255)));
        assert_eq!(parse_color_str("#f50"), Some(Color::rgba(255, 85, 0, 255)));
        assert_eq!(
            parse_color_str("#11223380"),
            Some(Color::rgba(0x11, 0x22, 0x33, 0x80))
        );
        assert_eq!(parse_color_str("white"), Some(Color::rgba(255, 255, 255, 255)));
        assert_eq!(parse_color_str("BLACK"), Some(Color::rgba(0, 0, 0, 255)));
        assert_eq!(parse_color_str("blue"), Some(Color::rgba(0, 0, 255, 255)));
        assert_eq!(parse_color_str("red"), Some(Color::rgba(255, 0, 0, 255)));
        assert_eq!(parse_color_str("green"), Some(Color::rgba(0, 128, 0, 255)));
        assert_eq!(parse_color_str("gray"), Some(Color::rgba(128, 128, 128, 255)));
        assert_eq!(parse_color_str("invalid"), None);
    }

    #[test]
    fn emits_column_row_layout_and_wires_callbacks() {
        let root = widget(
            "Container",
            vec![
                ("width", WidgetValue::Int(480)),
                ("height", WidgetValue::Int(320)),
                ("padding", WidgetValue::Int(20)),
                ("background", WidgetValue::String("#F8FAFC".to_string())),
                (
                    "child",
                    WidgetValue::Widget(Box::new(widget(
                        "Column",
                        vec![
                            ("spacing", WidgetValue::Int(12)),
                            (
                                    "children",
                                    WidgetValue::List(vec![
                                        WidgetValue::Widget(Box::new(widget(
                                            "Text",
                                            vec![
                                                (
                                                    "content",
                                                    WidgetValue::String(
                                                        "Hello \"U\"\nLine2".to_string(),
                                                    ),
                                                ),
                                                ("fontSize", WidgetValue::Int(24)),
                                                ("color", WidgetValue::String("black".to_string())),
                                            ],
                                        ))),
                                        WidgetValue::Widget(Box::new(widget(
                                            "TextField",
                                            vec![
                                                (
                                                    "placeholder",
                                                    WidgetValue::String("Name...".to_string()),
                                                ),
                                                ("width", WidgetValue::Int(240)),
                                                ("height", WidgetValue::Int(36)),
                                            ],
                                        ))),
                                        WidgetValue::Widget(Box::new(widget(
                                            "Row",
                                            vec![
                                                ("spacing", WidgetValue::Int(10)),
                                                (
                                                    "children",
                                                    WidgetValue::List(vec![
                                                        WidgetValue::Widget(Box::new(widget(
                                                            "Button",
                                                            vec![
                                                                (
                                                                    "label",
                                                                    WidgetValue::String(
                                                                        "Save".to_string(),
                                                                    ),
                                                                ),
                                                                ("width", WidgetValue::Int(100)),
                                                                ("height", WidgetValue::Int(36)),
                                                                (
                                                                    "color",
                                                                    WidgetValue::String(
                                                                        "#FF5500".to_string(),
                                                                    ),
                                                                ),
                                                                (
                                                                    "onClick",
                                                                    WidgetValue::Ident(
                                                                        "on_save".to_string(),
                                                                    ),
                                                                ),
                                                            ],
                                                        ))),
                                                        WidgetValue::Widget(Box::new(widget(
                                                            "Button",
                                                            vec![
                                                                (
                                                                    "label",
                                                                    WidgetValue::String(
                                                                        "Cancel".to_string(),
                                                                    ),
                                                                ),
                                                                ("width", WidgetValue::Int(100)),
                                                                ("height", WidgetValue::Int(36)),
                                                                (
                                                                    "color",
                                                                    WidgetValue::String(
                                                                        "gray".to_string(),
                                                                    ),
                                                                ),
                                                                (
                                                                    "onClick",
                                                                    WidgetValue::Ident(
                                                                        "missing_cb".to_string(),
                                                                    ),
                                                                ),
                                                            ],
                                                        ))),
                                                    ]),
                                                ),
                                            ],
                                        ))),
                                    ]),
                            ),
                        ],
                    ))),
                ),
            ],
        );

        let program = Program {
            declarations: vec![
                void_fn("on_save"),
                Declaration::UiBlock(UiBlock {
                    name: "main_app".to_string(),
                    root,
                    span: Span::default(),
                }),
            ],
        };

        let code = emit_ui_blocks(&program).expect("expected UI codegen output");

        // Function signatures
        assert!(code.contains("void u_render_ui_main_app(u_gui_ctx_t* ctx)"));
        assert!(code.contains("int32_t u_launch_ui_main_app(void)"));
        assert!(code.contains("u_gui_create(\"main_app\", 480, 320)"));
        assert!(code.contains("u_gui_run(ctx, u_render_ui_main_app)"));

        // Proper escaping
        assert!(code.contains("\"Hello \\\"U\\\"\\nLine2\""));

        // Column vertical advancement:
        // Text at (20, 20), height = max(24+6, 7*3+4) = 30 -> next y = 20 + 30 + 12 = 62
        assert!(code.contains("u_gui_draw_text(ctx, 20, 20, \"Hello \\\"U\\\"\\nLine2\", 24, (u_gui_color_t){ 0u, 0u, 0u, 255u });"));
        // TextField at (20, 62), height = 36 -> next y = 62 + 36 + 12 = 110
        assert!(code.contains("u_gui_draw_textfield_id(ctx, 0, 20, 62, 240, 36, \"Name...\");"));

        // Row horizontal advancement at y = 110:
        // First button at (20, 110, 100, 36) wired to u_fn_on_save
        assert!(code.contains("u_gui_draw_button(ctx, 20, 110, 100, 36, \"Save\", (u_gui_color_t){ 255u, 85u, 0u, 255u }, u_fn_on_save);"));
        // Second button at (20 + 100 + 10 = 130, 110, 100, 36) with NULL for undeclared callback
        assert!(code.contains("u_gui_draw_button(ctx, 130, 110, 100, 36, \"Cancel\", (u_gui_color_t){ 128u, 128u, 128u, 255u }, NULL /* undeclared callback: missing_cb */);"));
    }

    #[test]
    fn emits_thunk_for_non_void_callback() {
        let program = Program {
            declarations: vec![
                Declaration::Function(FunctionDecl {
                    id: 1,
                    name: "inc_counter".to_string(),
                    is_async: false,
                    is_pub: false,
                    is_export: false,
                    export_name: None,
                    is_no_mangle: false,
                    is_test: false,
                    is_ignore: false,
                    module_id: 0,
                    type_params: Vec::new(),
                    params: Vec::new(),
                    return_type: Type::I32,
                    body: Vec::new(),
                    span: Span::default(),
                }),
                Declaration::UiBlock(UiBlock {
                    name: "counter".to_string(),
                    root: widget(
                        "Button",
                        vec![
                            ("text", WidgetValue::String("Increment".to_string())),
                            ("onClick", WidgetValue::Ident("inc_counter".to_string())),
                        ],
                    ),
                    span: Span::default(),
                }),
            ],
        };

        let code = emit_ui_blocks(&program).expect("expected UI codegen output");
        assert!(code.contains("static void u_gui_cb_thunk_inc_counter(void)"));
        assert!(code.contains("(void)u_fn_inc_counter();"));
        assert!(code.contains("u_gui_cb_thunk_inc_counter);"));
    }

    #[test]
    fn emits_scrollview_begin_and_end() {
        let root = widget(
            "ScrollView",
            vec![
                ("width", WidgetValue::Int(300)),
                ("height", WidgetValue::Int(150)),
                ("padding", WidgetValue::Int(8)),
                (
                    "children",
                    WidgetValue::List(vec![
                        WidgetValue::Widget(Box::new(widget(
                            "Text",
                            vec![("content", WidgetValue::String("Row 1".to_string()))],
                        ))),
                        WidgetValue::Widget(Box::new(widget(
                            "TextField",
                            vec![("placeholder", WidgetValue::String("Search".to_string()))],
                        ))),
                    ]),
                ),
            ],
        );
        let program = Program {
            declarations: vec![Declaration::UiBlock(UiBlock {
                name: "scrollable".to_string(),
                root,
                span: Span::default(),
            })],
        };
        let code = emit_ui_blocks(&program).expect("expected UI codegen output");
        assert!(code.contains("u_gui_begin_scroll(ctx, 0, 0, 300, 150,"));
        assert!(code.contains("u_gui_draw_textfield_id(ctx, 0,"));
        assert!(code.contains("u_gui_end_scroll(ctx);"));
    }

    #[test]
    fn emits_reactive_state_slot_and_sync_slot_bindings() {
        let root = widget(
            "Column",
            vec![
                ("padding", WidgetValue::Int(10)),
                (
                    "children",
                    WidgetValue::List(vec![
                        WidgetValue::Widget(Box::new(widget(
                            "Text",
                            vec![
                                ("content", WidgetValue::String("Count: 0".to_string())),
                                ("stateSlot", WidgetValue::Int(2)),
                                ("fontSize", WidgetValue::Int(18)),
                            ],
                        ))),
                        WidgetValue::Widget(Box::new(widget(
                            "TextField",
                            vec![
                                ("id", WidgetValue::Int(7)),
                                ("placeholder", WidgetValue::String("Type...".to_string())),
                                ("syncSlot", WidgetValue::Int(3)),
                            ],
                        ))),
                    ]),
                ),
            ],
        );
        let program = Program {
            declarations: vec![Declaration::UiBlock(UiBlock {
                name: "reactive_view".to_string(),
                root,
                span: Span::default(),
            })],
        };
        let code = emit_ui_blocks(&program).expect("expected UI codegen output");
        assert!(
            code.contains("u_gui_draw_dynamic_text(ctx, 2, 10, 10, 18,"),
            "expected u_gui_draw_dynamic_text for stateSlot: 2, got:\n{}",
            code
        );
        assert!(
            code.contains("\"Count: 0\");"),
            "expected fallback text in dynamic text call, got:\n{}",
            code
        );
        assert!(
            code.contains("u_gui_draw_textfield_id(ctx, 7,"),
            "expected textfield with explicit id 7, got:\n{}",
            code
        );
        assert!(
            code.contains("u_gui_sync_textfield_to_state(ctx, 7, 3);"),
            "expected u_gui_sync_textfield_to_state(ctx, 7, 3), got:\n{}",
            code
        );
    }

    #[test]
    fn emits_ui_init_hook_once_when_declared() {
        let program = Program {
            declarations: vec![
                void_fn("ui_init"),
                Declaration::UiBlock(UiBlock {
                    name: "calc_app".to_string(),
                    root: widget("Container", vec![("width", WidgetValue::Int(200))]),
                    span: Span::default(),
                }),
            ],
        };
        let code = emit_ui_blocks(&program).expect("expected UI codegen output");
        let render_pos = code.find("void u_render_ui_calc_app(u_gui_ctx_t* ctx)").unwrap();
        let init_pos = code.find("u_fn_ui_init();").unwrap();
        let clear_pos = code.find("u_gui_clear(ctx,").unwrap();
        assert!(render_pos < init_pos && init_pos < clear_pos);
        assert!(code.contains("static int __u_gui_init_done_calc_app = 0;"));
        assert!(code.contains("if (!__u_gui_init_done_calc_app) {"));
        assert!(code.contains("__u_gui_init_done_calc_app = 1;"));
    }

    #[test]
    fn omits_ui_init_hook_when_absent_or_wrong_signature() {
        let program = Program {
            declarations: vec![
                Declaration::Function(FunctionDecl {
                    id: 1,
                    name: "ui_init".to_string(),
                    is_async: false,
                    is_pub: false,
                    is_export: false,
                    export_name: None,
                    is_no_mangle: false,
                    is_test: false,
                    is_ignore: false,
                    module_id: 0,
                    type_params: Vec::new(),
                    params: Vec::new(),
                    return_type: Type::I32,
                    body: Vec::new(),
                    span: Span::default(),
                }),
                Declaration::UiBlock(UiBlock {
                    name: "plain_app".to_string(),
                    root: widget("Container", vec![("width", WidgetValue::Int(200))]),
                    span: Span::default(),
                }),
            ],
        };
        let code = emit_ui_blocks(&program).expect("expected UI codegen output");
        assert!(!code.contains("__u_gui_init_done_"));
        assert!(!code.contains("u_fn_ui_init();"));
    }

    #[test]
    fn resolves_exported_and_no_mangle_symbols() {
        let program = Program {
            declarations: vec![
                Declaration::Function(FunctionDecl {
                    id: 1,
                    name: "on_click_handler".to_string(),
                    is_async: false,
                    is_pub: false,
                    is_export: true,
                    export_name: Some("custom_click".to_string()),
                    is_no_mangle: false,
                    is_test: false,
                    is_ignore: false,
                    module_id: 0,
                    type_params: Vec::new(),
                    params: Vec::new(),
                    return_type: Type::Void,
                    body: Vec::new(),
                    span: Span::default(),
                }),
                Declaration::Function(FunctionDecl {
                    id: 2,
                    name: "on_inc_handler".to_string(),
                    is_async: false,
                    is_pub: false,
                    is_export: true,
                    export_name: Some("custom_inc".to_string()),
                    is_no_mangle: false,
                    is_test: false,
                    is_ignore: false,
                    module_id: 0,
                    type_params: Vec::new(),
                    params: Vec::new(),
                    return_type: Type::I32,
                    body: Vec::new(),
                    span: Span::default(),
                }),
                Declaration::Function(FunctionDecl {
                    id: 3,
                    name: "ui_init".to_string(),
                    is_async: false,
                    is_pub: false,
                    is_export: false,
                    export_name: None,
                    is_no_mangle: true,
                    is_test: false,
                    is_ignore: false,
                    module_id: 0,
                    type_params: Vec::new(),
                    params: Vec::new(),
                    return_type: Type::Void,
                    body: Vec::new(),
                    span: Span::default(),
                }),
                Declaration::UiBlock(UiBlock {
                    name: "ffi_app".to_string(),
                    root: widget(
                        "Column",
                        vec![(
                            "children",
                            WidgetValue::List(vec![
                                WidgetValue::Widget(Box::new(widget(
                                    "Button",
                                    vec![
                                        ("label", WidgetValue::String("Click".to_string())),
                                        (
                                            "onClick",
                                            WidgetValue::Ident("on_click_handler".to_string()),
                                        ),
                                    ],
                                ))),
                                WidgetValue::Widget(Box::new(widget(
                                    "Button",
                                    vec![
                                        ("label", WidgetValue::String("Inc".to_string())),
                                        (
                                            "onClick",
                                            WidgetValue::Ident("on_inc_handler".to_string()),
                                        ),
                                    ],
                                ))),
                            ]),
                        )],
                    ),
                    span: Span::default(),
                }),
            ],
        };

        let code = emit_ui_blocks(&program).expect("expected UI codegen output");
        assert!(code.contains("        ui_init();\n"), "got:\n{}", code);
        assert!(!code.contains("u_fn_ui_init();"));
        assert!(code.contains(", custom_click);"), "got:\n{}", code);
        assert!(!code.contains("u_fn_on_click_handler"));
        assert!(
            code.contains("static void u_gui_cb_thunk_on_inc_handler(void) {\n    (void)custom_inc();\n}"),
            "got:\n{}",
            code
        );
        assert!(!code.contains("u_fn_on_inc_handler"));
        assert!(code.contains(", u_gui_cb_thunk_on_inc_handler);"), "got:\n{}", code);
    }
}
