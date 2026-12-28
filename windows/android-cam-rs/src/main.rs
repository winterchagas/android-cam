#![windows_subsystem = "windows"]

use android_cam::{client, d3d11, discover, protocol, vcam};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, DT_LEFT, DT_NOPREFIX, DT_WORDBREAK,
    FW_NORMAL, HBRUSH, HFONT, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, KillTimer, LoadCursorW, MoveWindow, PostMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetTimer, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
    TranslateMessage, BS_PUSHBUTTON, CS_HREDRAW, CS_OWNDC, CS_VREDRAW, CW_USEDEFAULT,
    GWLP_USERDATA, IDC_ARROW, MSG, SIZE_MINIMIZED, SW_SHOW, WINDOW_EX_STYLE, WM_COMMAND, WM_CREATE,
    WM_DESTROY, WM_ERASEBKGND, WM_PAINT, WM_SETFONT, WM_SIZE, WM_TIMER, WM_USER, WNDCLASSEXW,
    WS_CHILD, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

use client::{ClientEvent, DecoderCapabilities, PhoneClient, StreamStats};
use d3d11::D3D11VideoEngine;

const WM_APP_EVENT: u32 = WM_USER + 1;
const WM_APP_DISCOVERED: u32 = WM_USER + 2;

const TIMER_RECONNECT: usize = 1;
const BOTTOM_BAR_HEIGHT: i32 = 96;

const ID_BTN_RES: usize = 101;
const ID_BTN_FPS: usize = 102;
const ID_BTN_CODEC: usize = 103;
const ID_BTN_TORCH: usize = 104;
const ID_BTN_FLIP: usize = 105;

struct AppState {
    hwnd: HWND,
    preview_hwnd: HWND,
    btn_res: HWND,
    btn_fps: HWND,
    btn_codec: HWND,
    btn_torch: HWND,
    btn_flip: HWND,
    font: HFONT,
    bg_bar: HBRUSH,
    bg_dark: HBRUSH,

    gpu: Arc<D3D11VideoEngine>,
    preview_visible: Arc<AtomicBool>,
    client: PhoneClient,
    events: Arc<Mutex<Vec<ClientEvent>>>,
    discovered_ip: Arc<Mutex<Option<Option<String>>>>,
    scanning: Arc<AtomicBool>,
    app_cancel: Arc<AtomicBool>,
    scan_count: u32,

    status_line: String,
    detail_line: String,
    current_res: i32,
    current_fps: i32,
    prefer_hevc: bool,
    hevc_supported: bool,
    torch_on: bool,
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn set_window_text(hwnd: HWND, text: &str) {
    let w = to_wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a.eq_ignore_ascii_case("--register-cam")) {
        std::process::exit(vcam::register_from_elevated_process());
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    vcam::ensure_vcam_registered();

    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();

        // Register preview child class (CS_OWNDC, zero GDI painting)
        let preview_cls = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_OWNDC,
            lpfnWndProc: Some(preview_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("AndroidCamPreview"),
            ..Default::default()
        };
        RegisterClassExW(&preview_cls);

        let main_cls = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("AndroidCamMain"),
            ..Default::default()
        };
        RegisterClassExW(&main_cls);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("AndroidCamMain"),
            w!("AndroidCam"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1060,
            680,
            None,
            None,
            hinst,
            None,
        )
        .expect("CreateWindowExW failed");

        let _ = ShowWindow(hwnd, SW_SHOW);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let state = init_app_state(hwnd);
            let ptr = Box::into_raw(state);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
            let st = &mut *ptr;
            layout_children(st);
            let mut rc = RECT::default();
            let _ = GetClientRect(st.preview_hwnd, &mut rc);
            let pw = (rc.right - rc.left).max(2) as u32;
            let ph = (rc.bottom - rc.top).max(2) as u32;
            if st.gpu.is_ready() {
                st.gpu.attach_window(st.preview_hwnd, pw, ph);
                st.gpu.clear_preview();
            }
            SetTimer(hwnd, TIMER_RECONNECT, 2000, None);
            trigger_scan(st);
            LRESULT(0)
        }
        WM_SIZE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let minimized = wparam.0 as u32 == SIZE_MINIMIZED;
                st.preview_visible.store(!minimized, Ordering::Relaxed);
                if !minimized {
                    layout_children(st);
                    let mut rc = RECT::default();
                    let _ = GetClientRect(st.preview_hwnd, &mut rc);
                    let pw = (rc.right - rc.left).max(2) as u32;
                    let ph = (rc.bottom - rc.top).max(2) as u32;
                    st.gpu.resize_window(pw, ph);
                }
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !ptr.is_null() {
                let st = &*ptr;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let bar_rc = RECT {
                    left: 0,
                    top: (rc.bottom - BOTTOM_BAR_HEIGHT).max(0),
                    right: rc.right,
                    bottom: rc.bottom,
                };
                FillRect(hdc, &bar_rc, st.bg_bar);

                let text_rc = RECT {
                    left: 16,
                    top: bar_rc.top + 10,
                    right: (rc.right - 455).max(120),
                    bottom: bar_rc.bottom - 8,
                };
                let old_font = SelectObject(hdc, st.font);
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(0x00E1D5CB)); // RGB(203, 213, 225)
                let combined = format!("{}\n{}", st.status_line, st.detail_line);
                let mut wide = to_wide(&combined);
                let wide_len = wide.len() - 1;
                let mut draw_rc = text_rc;
                DrawTextW(
                    hdc,
                    &mut wide[..wide_len],
                    &mut draw_rc,
                    DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
                );
                SelectObject(hdc, old_font);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_COMMAND => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let id = wparam.0 & 0xFFFF;
                handle_button(st, id);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_RECONNECT {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    if !st.client.is_connected() {
                        trigger_scan(st);
                    } else {
                        st.scan_count = 0;
                    }
                }
            }
            LRESULT(0)
        }
        WM_APP_EVENT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                drain_client_events(st);
            }
            LRESULT(0)
        }
        WM_APP_DISCOVERED => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let found = st.discovered_ip.lock().ok().and_then(|mut g| g.take());
                if let Some(opt_ip) = found {
                    match opt_ip {
                        Some(ip) => {
                            if !st.client.is_connected() {
                                st.client.start(ip, protocol::TCP_PORT);
                            }
                        }
                        None => {
                            if !st.client.is_connected() {
                                st.status_line = "No phone found. Plug in USB (enable USB tethering) or connect to same Wi-Fi, open AndroidCam.".into();
                                st.detail_line = "In Zoom or Teams: Settings -> Camera -> AndroidCam".into();
                                invalidate_bottom_bar(st);
                            }
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_RECONNECT);
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut AppState;
            if !ptr.is_null() {
                let mut st = Box::from_raw(ptr);
                st.preview_visible.store(false, Ordering::SeqCst);
                st.app_cancel.store(true, Ordering::SeqCst);
                st.client.stop();
                let _ = DeleteObject(st.font);
                let _ = DeleteObject(st.bg_bar);
                let _ = DeleteObject(st.bg_dark);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn init_app_state(hwnd: HWND) -> Box<AppState> {
    let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();

    let preview_hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("AndroidCamPreview"),
        w!(""),
        WS_CHILD | WS_VISIBLE,
        0,
        0,
        100,
        100,
        hwnd,
        None,
        hinst,
        None,
    )
    .expect("preview child create failed");

    let font = CreateFontW(
        -14,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        0,
        0,
        0,
        5, // CLEARTYPE_QUALITY
        0,
        w!("Segoe UI"),
    );

    let bg_bar = CreateSolidBrush(COLORREF(0x002A170F)); // RGB(15, 23, 42)
    let bg_dark = CreateSolidBrush(COLORREF(0x0020120B)); // RGB(11, 18, 32)

    let caps = DecoderCapabilities::probe();
    let hevc_supported = caps.supports_hevc();

    let btn_res = create_button(hwnd, hinst, font, "1080p", ID_BTN_RES);
    let btn_fps = create_button(hwnd, hinst, font, "60 fps", ID_BTN_FPS);
    let btn_codec = create_button(
        hwnd,
        hinst,
        font,
        if hevc_supported { "H.265" } else { "H.264" },
        ID_BTN_CODEC,
    );
    let btn_torch = create_button(hwnd, hinst, font, "Torch", ID_BTN_TORCH);
    let btn_flip = create_button(hwnd, hinst, font, "Flip Cam", ID_BTN_FLIP);

    let gpu = Arc::new(D3D11VideoEngine::new());
    let preview_visible = Arc::new(AtomicBool::new(true));
    let events: Arc<Mutex<Vec<ClientEvent>>> = Arc::new(Mutex::new(Vec::new()));

    let ev_clone = events.clone();
    let hwnd_raw = hwnd.0 as isize;
    let client = PhoneClient::new(gpu.clone(), caps, preview_visible.clone(), move |ev| {
        if let Ok(mut q) = ev_clone.lock() {
            q.push(ev);
        }
        let target = HWND(hwnd_raw as *mut _);
        let _ = PostMessageW(target, WM_APP_EVENT, WPARAM(0), LPARAM(0));
    });

    let init_status = if vcam::is_vcam_registered() {
        if hevc_supported {
            "Looking for your phone on USB or Wi-Fi (HEVC HW ready)…"
        } else {
            "Looking for your phone on USB or Wi-Fi (H.264 DXVA ready)…"
        }
    } else {
        "Virtual camera not registered. Close this window, then Run as administrator once."
    };

    Box::new(AppState {
        hwnd,
        preview_hwnd,
        btn_res,
        btn_fps,
        btn_codec,
        btn_torch,
        btn_flip,
        font,
        bg_bar,
        bg_dark,
        gpu,
        preview_visible,
        client,
        events,
        discovered_ip: Arc::new(Mutex::new(None)),
        scanning: Arc::new(AtomicBool::new(false)),
        app_cancel: Arc::new(AtomicBool::new(false)),
        scan_count: 0,
        status_line: init_status.into(),
        detail_line: "In Zoom or Teams: Settings -> Camera -> AndroidCam".into(),
        current_res: 1080,
        current_fps: 60,
        prefer_hevc: hevc_supported,
        hevc_supported,
        torch_on: false,
    })
}

unsafe fn create_button(
    parent: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    label: &str,
    id: usize,
) -> HWND {
    let w_label = to_wide(label);
    let btn = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("BUTTON"),
        PCWSTR(w_label.as_ptr()),
        WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
        0,
        0,
        80,
        32,
        parent,
        windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut _),
        hinst,
        None,
    )
    .expect("button create failed");
    SendMessageW(btn, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    btn
}

unsafe fn layout_children(st: &AppState) {
    let mut rc = RECT::default();
    let _ = GetClientRect(st.hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let preview_h = (h - BOTTOM_BAR_HEIGHT).max(2);
    let _ = MoveWindow(st.preview_hwnd, 0, 0, w.max(2), preview_h, false);

    let btn_w = 80;
    let btn_h = 34;
    let gap = 8;
    let y = preview_h + (BOTTOM_BAR_HEIGHT - btn_h) / 2;
    let buttons = [st.btn_res, st.btn_fps, st.btn_codec, st.btn_torch, st.btn_flip];
    let total_w = (buttons.len() as i32) * btn_w + ((buttons.len() as i32 - 1) * gap);
    let mut x = (w - total_w - 16).max(16);
    for btn in buttons {
        let _ = MoveWindow(btn, x, y, btn_w, btn_h, true);
        x += btn_w + gap;
    }
}

unsafe fn invalidate_bottom_bar(st: &AppState) {
    let mut rc = RECT::default();
    let _ = GetClientRect(st.hwnd, &mut rc);
    let bar = RECT {
        left: 0,
        top: (rc.bottom - BOTTOM_BAR_HEIGHT).max(0),
        right: rc.right,
        bottom: rc.bottom,
    };
    let _ = InvalidateRect(st.hwnd, Some(&bar), false);
}

fn handle_button(st: &mut AppState, id: usize) {
    match id {
        ID_BTN_RES => {
            st.current_res = match st.current_res {
                720 => 1080,
                1080 => 1440,
                _ => 720,
            };
            set_window_text(st.btn_res, &format!("{}p", st.current_res));
            st.client
                .send_command(&format!(r#"{{"cmd":"resolution","height":{}}}"#, st.current_res));
        }
        ID_BTN_FPS => {
            st.current_fps = if st.current_fps >= 60 { 30 } else { 60 };
            set_window_text(st.btn_fps, &format!("{} fps", st.current_fps));
            st.client
                .send_command(&format!(r#"{{"cmd":"fps","fps":{}}}"#, st.current_fps));
        }
        ID_BTN_CODEC => {
            if st.hevc_supported {
                st.prefer_hevc = !st.prefer_hevc;
                let (label, wire) = if st.prefer_hevc {
                    ("H.265", "hevc")
                } else {
                    ("H.264", "h264")
                };
                set_window_text(st.btn_codec, label);
                st.client
                    .send_command(&format!(r#"{{"cmd":"codec","codec":"{}"}}"#, wire));
            }
        }
        ID_BTN_TORCH => {
            st.torch_on = !st.torch_on;
            set_window_text(st.btn_torch, if st.torch_on { "Torch ON" } else { "Torch" });
            st.client.send_command(if st.torch_on {
                r#"{"cmd":"torch","on":true}"#
            } else {
                r#"{"cmd":"torch","on":false}"#
            });
        }
        ID_BTN_FLIP => {
            st.client.send_command(r#"{"cmd":"switch_camera"}"#);
        }
        _ => {}
    }
}

unsafe fn drain_client_events(st: &mut AppState) {
    let drained: Vec<ClientEvent> = {
        let Ok(mut q) = st.events.lock() else { return };
        std::mem::take(&mut *q)
    };
    let mut dirty = false;
    for ev in drained {
        match ev {
            ClientEvent::Status(msg) => {
                st.status_line = msg;
                dirty = true;
            }
            ClientEvent::Stats(s) => {
                apply_stats(st, s);
                dirty = true;
            }
            ClientEvent::ControlInfo(json) => {
                if let Some(h) = protocol::json_get_i32(&json, "height") {
                    let bucket = if h <= 760 { 720 } else if h <= 1120 { 1080 } else { 1440 };
                    st.current_res = bucket;
                    set_window_text(st.btn_res, &format!("{}p", bucket));
                }
                if let Some(f) = protocol::json_get_i32(&json, "fps") {
                    st.current_fps = if f >= 50 { 60 } else { 30 };
                    set_window_text(st.btn_fps, &format!("{} fps", st.current_fps));
                }
                if let Some(c) = protocol::json_get_str(&json, "codec") {
                    if c.eq_ignore_ascii_case("hevc") {
                        st.prefer_hevc = true;
                        set_window_text(st.btn_codec, "H.265");
                    } else if c.eq_ignore_ascii_case("h264") {
                        st.prefer_hevc = false;
                        set_window_text(st.btn_codec, "H.264");
                    }
                }
            }
            ClientEvent::Disconnected => {
                st.status_line = "Disconnected — looking for your phone…".into();
                st.detail_line = "In Zoom or Teams: Settings -> Camera -> AndroidCam".into();
                dirty = true;
            }
        }
    }
    if dirty {
        invalidate_bottom_bar(st);
    }
}

fn apply_stats(st: &mut AppState, s: StreamStats) {
    let vcam_msg = if s.vcam_live {
        "AndroidCam camera is live"
    } else {
        "waiting for Zoom/Teams to open AndroidCam"
    };
    st.status_line = format!(
        "Connected to {}  |  {}  |  {}x{} @ {:.1} fps  |  {:.1} Mbps  |  {:.2} ms",
        s.host, s.codec_label, s.width, s.height, s.fps, s.mbps, s.frame_ms
    );
    st.detail_line = format!("{}  |  Zoom/Teams: Settings -> Camera -> AndroidCam", vcam_msg);
}

fn trigger_scan(st: &mut AppState) {
    if st.scanning.swap(true, Ordering::SeqCst) {
        return;
    }
    let do_lan = (st.scan_count % 3) == 0;
    st.scan_count = st.scan_count.wrapping_add(1);

    let scanning = st.scanning.clone();
    let cancel = st.app_cancel.clone();
    let discovered = st.discovered_ip.clone();
    let hwnd_raw = st.hwnd.0 as isize;

    std::thread::spawn(move || {
        let hit = discover::find_phone(protocol::TCP_PORT, do_lan, &cancel);
        if let Ok(mut g) = discovered.lock() {
            *g = Some(hit);
        }
        scanning.store(false, Ordering::SeqCst);
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_APP_DISCOVERED, WPARAM(0), LPARAM(0));
        }
    });
}
