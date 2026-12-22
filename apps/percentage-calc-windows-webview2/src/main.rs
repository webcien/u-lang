#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::borrow::Cow;
use std::path::PathBuf;

use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::window::WindowBuilder;
use wry::http::{header::CONTENT_TYPE, Response, StatusCode};
use wry::{WebContext, WebViewBuilder};

const INDEX_HTML: &str = include_str!("../../percentage-calc-android/assets/index.html");
const CALC_WASM: &[u8] = include_bytes!("../../percentage-calc-android/assets/calc_core.wasm");

fn webview_data_dir() -> PathBuf {
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local_app_data).join("CalculationPercentage-WebView2")
    } else {
        std::env::temp_dir().join("CalculationPercentage-WebView2")
    }
}

fn center_window(window: &tao::window::Window) {
    if let Some(monitor) = window.current_monitor().or_else(|| window.primary_monitor()) {
        let monitor_pos = monitor.position();
        let monitor_size = monitor.size();
        let window_size = window.outer_size();
        let x = monitor_pos.x + (monitor_size.width as i32 - window_size.width as i32) / 2;
        let y = monitor_pos.y + (monitor_size.height as i32 - window_size.height as i32) / 2;
        window.set_outer_position(PhysicalPosition::new(x, y));
    }
}

fn build_asset_response(path: &str) -> Response<Cow<'static, [u8]>> {
    match path {
        "/" | "/index.html" => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Cow::Borrowed(INDEX_HTML.as_bytes()))
            .unwrap(),
        "/calc_core.wasm" => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "application/wasm")
            .body(Cow::Borrowed(CALC_WASM))
            .unwrap(),
        _ => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(Cow::Borrowed(&b"Not Found"[..]))
            .unwrap(),
    }
}

fn main() -> wry::Result<()> {
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("Calculation Percentage")
        .with_inner_size(LogicalSize::new(430.0, 820.0))
        .with_min_inner_size(LogicalSize::new(340.0, 520.0))
        .with_resizable(true)
        .build(&event_loop)
        .expect("Failed to create application window");

    center_window(&window);

    let data_dir = webview_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let mut web_context = WebContext::new(Some(data_dir));

    let webview = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_background_color((15, 23, 42, 255))
        .with_custom_protocol("ulcalc".into(), |_webview_id, request| {
            build_asset_response(request.uri().path())
        })
        .with_url("http://ulcalc.localhost/index.html")
        .build(&window)?;

    event_loop.run(move |event, _, control_flow| {
        let _ = &webview;
        *control_flow = ControlFlow::Wait;

        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            *control_flow = ControlFlow::Exit;
        }
    });
}
