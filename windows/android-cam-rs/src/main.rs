#![windows_subsystem = "windows"]

use android_cam::{client, d3d11, discover, protocol, vcam};

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::w;
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateBitmap, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection,
    CreateFontW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint,
    FillRect, GetTextExtentPoint32W, InvalidateRect, RoundRect, SelectObject, SetBkMode,
    SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DRAW_TEXT_FORMAT,
    DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FW_BOLD, FW_NORMAL, FW_SEMIBOLD,
    HDC, HFONT, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyIcon, DispatchMessageW,
    GetClientRect, GetMessageW, GetWindowLongPtrW, KillTimer, LoadCursorW, MoveWindow,
    PostMessageW, PostQuitMessage, RegisterClassExW, SetCursor, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW, CS_OWNDC, CS_VREDRAW, CW_USEDEFAULT,
    GWLP_USERDATA, HICON, ICONINFO, IDC_ARROW, IDC_HAND, MINMAXINFO, MSG, SIZE_MINIMIZED, SWP_NOMOVE,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, WINDOW_EX_STYLE, WM_CREATE, WM_DESTROY, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_SIZE,
    WM_TIMER, WM_USER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
};

use client::{ClientEvent, DecoderCapabilities, PhoneClient, StreamStats};
use d3d11::D3D11VideoEngine;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_EVENT: u32 = WM_USER + 1;
const WM_APP_DISCOVERED: u32 = WM_USER + 2;
const TIMER_RECONNECT: usize = 1;
const DOCK_BASE_HEIGHT: i32 = 126;

#[repr(C)]
struct TrackMouseEventStruct {
    cb_size: u32,
    dw_flags: u32,
    hwnd_track: HWND,
    dw_hover_time: u32,
}

#[link(name = "user32")]
extern "system" {
    fn TrackMouseEvent(lp_event_track: *mut TrackMouseEventStruct) -> i32;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: HWND,
        dw_attribute: u32,
        pv_attribute: *const c_void,
        cb_attribute: u32,
    ) -> i32;
}

#[inline]
const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

// Slate Dark Theme Palette
const COL_BG_CANVAS: COLORREF = rgb(11, 18, 32);
const COL_BG_DOCK: COLORREF = rgb(15, 23, 42);
const COL_CARD_BG: COLORREF = rgb(17, 26, 46);
const COL_BORDER_SUBTLE: COLORREF = rgb(30, 41, 59);
const COL_TRACK_BG: COLORREF = rgb(22, 32, 51);
const COL_TRACK_BORDER: COLORREF = rgb(51, 65, 85);
const COL_HOVER_BG: COLORREF = rgb(38, 53, 79);
const COL_PRESS_BG: COLORREF = rgb(3, 105, 161);
const COL_ACCENT_BLUE: COLORREF = rgb(2, 132, 199);
const COL_ACCENT_BLUE_HOVER: COLORREF = rgb(14, 165, 233);
const COL_ACCENT_BLUE_DIM: COLORREF = rgb(28, 55, 88);
const COL_ACCENT_BLUE_TINT: COLORREF = rgb(12, 45, 72);
const COL_ACCENT_AMBER: COLORREF = rgb(217, 119, 6);
const COL_ACCENT_AMBER_HOVER: COLORREF = rgb(245, 158, 11);

const COL_TEXT_PRIMARY: COLORREF = rgb(241, 245, 249);
const COL_TEXT_SECONDARY: COLORREF = rgb(148, 163, 184);
const COL_TEXT_LABEL: COLORREF = rgb(139, 155, 180);
const COL_TEXT_MUTED: COLORREF = rgb(100, 116, 139);
const COL_TEXT_DISABLED: COLORREF = rgb(71, 85, 105);

const COL_STATUS_GREEN: COLORREF = rgb(34, 197, 94);
const COL_STATUS_AMBER: COLORREF = rgb(245, 158, 11);
const COL_STATUS_RED: COLORREF = rgb(239, 68, 68);
const COL_PILL_GREEN_BG: COLORREF = rgb(6, 46, 26);
const COL_PILL_GREEN_BORDER: COLORREF = rgb(22, 101, 52);
const COL_PILL_GREEN_TEXT: COLORREF = rgb(74, 222, 128);
const COL_PILL_RED_BG: COLORREF = rgb(69, 10, 10);
const COL_PILL_RED_BORDER: COLORREF = rgb(153, 27, 27);
const COL_PILL_RED_TEXT: COLORREF = rgb(252, 165, 165);
const COL_PILL_BLUE_TEXT: COLORREF = rgb(56, 189, 248);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlId {
    Res720,
    Res1080,
    Res1440,
    Fps30,
    Fps60,
    CodecH264,
    CodecH265,
    LensBack,
    LensFront,
    TorchOff,
    TorchOn,
    ActionReconnect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegmentAccent {
    Blue,
    Amber,
    Neutral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlStyle {
    Segment { active: bool, accent: SegmentAccent },
    ActionButton { primary: bool },
}

#[derive(Debug, Clone, Copy)]
struct HitControl {
    id: ControlId,
    rect: RECT,
    label: &'static str,
    enabled: bool,
    style: ControlStyle,
}

#[derive(Debug, Clone, Copy)]
struct GroupHeader {
    label: &'static str,
    x: i32,
    y: i32,
    track_rect: Option<RECT>,
}

struct UiFonts {
    hero_title: HFONT,
    hero_body: HFONT,
    status: HFONT,
    badge: HFONT,
    group_label: HFONT,
    segment: HFONT,
    segment_bold: HFONT,
}

impl UiFonts {
    unsafe fn create(dpi: u32) -> Self {
        let sc = |px: i32| -((px * dpi as i32 + 48) / 96);
        let mk = |px: i32, weight: u32| {
            CreateFontW(
                sc(px),
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                0,
                0,
                0,
                5, // CLEARTYPE_QUALITY
                0,
                w!("Segoe UI"),
            )
        };
        Self {
            hero_title: mk(20, FW_SEMIBOLD.0),
            hero_body: mk(13, FW_NORMAL.0),
            status: mk(14, FW_SEMIBOLD.0),
            badge: mk(12, FW_SEMIBOLD.0),
            group_label: mk(11, FW_BOLD.0),
            segment: mk(13, FW_NORMAL.0),
            segment_bold: mk(13, FW_SEMIBOLD.0),
        }
    }

    unsafe fn destroy(&mut self) {
        let _ = DeleteObject(self.hero_title);
        let _ = DeleteObject(self.hero_body);
        let _ = DeleteObject(self.status);
        let _ = DeleteObject(self.badge);
        let _ = DeleteObject(self.group_label);
        let _ = DeleteObject(self.segment);
        let _ = DeleteObject(self.segment_bold);
    }
}

struct AppState {
    hwnd: HWND,
    preview_hwnd: HWND,
    preview_shown: bool,
    fonts: UiFonts,
    dpi: u32,

    gpu: Arc<D3D11VideoEngine>,
    preview_visible: Arc<AtomicBool>,
    client: PhoneClient,
    events: Arc<Mutex<Vec<ClientEvent>>>,
    discovered_ip: Arc<Mutex<Option<Option<String>>>>,
    scanning: Arc<AtomicBool>,
    app_cancel: Arc<AtomicBool>,
    scan_count: u32,

    vcam_registered: bool,
    connected_host: String,
    status_line: String,
    last_stats: Option<StreamStats>,

    current_res: i32,
    current_fps: i32,
    prefer_hevc: bool,
    hevc_supported: bool,
    lens_back: bool,
    torch_on: bool,

    controls: Vec<HitControl>,
    groups: Vec<GroupHeader>,
    hovered: Option<ControlId>,
    pressed: Option<ControlId>,
    tracking_mouse: bool,
}

impl AppState {
    fn s(&self, px: i32) -> i32 {
        (px * self.dpi as i32 + 48) / 96
    }

    fn dock_height(&self) -> i32 {
        self.s(DOCK_BASE_HEIGHT)
    }

    fn is_connected(&self) -> bool {
        self.client.is_connected()
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn pt_in_rect(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn enable_dark_titlebar(hwnd: HWND) {
    let dark: i32 = 1;
    unsafe {
        // Windows 11 / Win10 2004+ (attr 20), fallback Win10 1903 (attr 19)
        let _ = DwmSetWindowAttribute(
            hwnd,
            20,
            &dark as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            19,
            &dark as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// Generates a crisp, anti-aliased 32x32 RGBA camera lens app icon in memory (no external .ico file).
unsafe fn create_app_icon() -> HICON {
    const SZ: i32 = 32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SZ,
            biHeight: -SZ, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let Ok(color_bmp) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) else {
        return HICON::default();
    };
    if bits_ptr.is_null() {
        let _ = DeleteObject(color_bmp);
        return HICON::default();
    }

    let pixels = std::slice::from_raw_parts_mut(bits_ptr as *mut u32, (SZ * SZ) as usize);
    let pack = |r: u8, g: u8, b: u8, a: u8| -> u32 {
        ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
    };
    let blend = |dst: u32, r: f32, g: f32, b: f32, alpha: f32| -> u32 {
        let a = alpha.clamp(0.0, 1.0);
        let da = ((dst >> 24) & 0xFF) as f32 / 255.0;
        let dr = ((dst >> 16) & 0xFF) as f32;
        let dg = ((dst >> 8) & 0xFF) as f32;
        let db = (dst & 0xFF) as f32;
        let out_a = a + da * (1.0 - a);
        if out_a <= 1e-4 {
            return 0;
        }
        let or = (r * a + dr * da * (1.0 - a)) / out_a;
        let og = (g * a + dg * da * (1.0 - a)) / out_a;
        let ob = (b * a + db * da * (1.0 - a)) / out_a;
        pack(or.round() as u8, og.round() as u8, ob.round() as u8, (out_a * 255.0).round() as u8)
    };
    let sdf_rrect = |px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, rad: f32| -> f32 {
        let dx = (px - cx).abs() - (hw - rad);
        let dy = (py - cy).abs() - (hh - rad);
        let out = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
        let inside = dx.max(dy).min(0.0);
        out + inside - rad
    };

    for y in 0..SZ {
        for x in 0..SZ {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let mut col = 0u32;

            // Outer rounded-square badge
            let d_bg = sdf_rrect(px, py, 16.0, 16.0, 14.5, 14.5, 6.5);
            if d_bg < 1.0 {
                let cov = (0.5 - d_bg).clamp(0.0, 1.0);
                col = blend(col, 15.0, 23.0, 42.0, cov);
                // Sky-blue subtle border
                if d_bg > -1.8 {
                    let b_cov = (1.0 - (d_bg + 0.8).abs()).clamp(0.0, 1.0) * cov;
                    col = blend(col, 2.0, 132.0, 199.0, b_cov);
                }
            }

            // Camera viewfinder bump
            let d_bump = sdf_rrect(px, py, 16.0, 8.8, 4.2, 2.2, 1.4);
            if d_bump < 1.0 {
                col = blend(col, 56.0, 189.0, 248.0, (0.5 - d_bump).clamp(0.0, 1.0));
            }

            // Camera body outline + interior
            let d_body = sdf_rrect(px, py, 16.0, 17.5, 10.2, 7.2, 3.0);
            if d_body < 1.0 {
                let cov = (0.5 - d_body).clamp(0.0, 1.0);
                col = blend(col, 22.0, 36.0, 58.0, cov);
                if d_body > -2.0 {
                    let b_cov = (1.0 - (d_body + 0.85).abs()).clamp(0.0, 1.0) * cov;
                    col = blend(col, 56.0, 189.0, 248.0, b_cov);
                }
            }

            // Lens outer ring + glowing inner core
            let r_lens = ((px - 16.0).powi(2) + (py - 17.5).powi(2)).sqrt();
            if r_lens < 6.0 {
                let ring_cov = (1.0 - (r_lens - 4.3).abs() / 1.35).clamp(0.0, 1.0);
                col = blend(col, 56.0, 189.0, 248.0, ring_cov);
                let core_cov = (2.3 - r_lens).clamp(0.0, 1.0);
                col = blend(col, 14.0, 165.0, 233.0, core_cov);
            }

            // Tiny amber tally dot (top-right of camera body)
            let r_dot = ((px - 22.5).powi(2) + (py - 13.5).powi(2)).sqrt();
            if r_dot < 2.2 {
                col = blend(col, 245.0, 158.0, 11.0, (1.5 - r_dot).clamp(0.0, 1.0));
            }

            pixels[(y * SZ + x) as usize] = col;
        }
    }

    let mask_bmp = CreateBitmap(SZ, SZ, 1, 1, None);
    let info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let hicon = CreateIconIndirect(&info).unwrap_or_default();
    let _ = DeleteObject(color_bmp);
    let _ = DeleteObject(mask_bmp);
    hicon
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

        let app_icon = create_app_icon();

        let main_cls = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinst,
            hIcon: app_icon,
            hIconSm: app_icon,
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
            1100,
            700,
            None,
            None,
            hinst,
            None,
        )
        .expect("CreateWindowExW failed");

        // Scale initial window size for high-DPI monitors
        let dpi = GetDpiForWindow(hwnd).max(96);
        if dpi != 96 {
            let init_w = (1100 * dpi as i32 + 48) / 96;
            let init_h = (700 * dpi as i32 + 48) / 96;
            let _ = SetWindowPos(hwnd, None, 0, 0, init_w, init_h, SWP_NOMOVE | SWP_NOZORDER);
        }

        enable_dark_titlebar(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if !app_icon.is_invalid() {
            let _ = DestroyIcon(app_icon);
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
            layout_window(st);
            let mut rc = RECT::default();
            let _ = GetClientRect(st.preview_hwnd, &mut rc);
            let pw = (rc.right - rc.left).max(2) as u32;
            let ph = (rc.bottom - rc.top).max(2) as u32;
            if st.gpu.is_ready() {
                st.gpu.attach_window(st.preview_hwnd, pw, ph);
                st.gpu.clear_preview();
            }
            SetTimer(hwnd, TIMER_RECONNECT, 2500, None);
            trigger_scan(st, false);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const AppState;
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = if !ptr.is_null() { (*ptr).dpi } else { 96 };
            mmi.ptMinTrackSize = POINT {
                x: (860 * dpi as i32 + 48) / 96,
                y: (480 * dpi as i32 + 48) / 96,
            };
            LRESULT(0)
        }
        WM_SIZE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let new_dpi = GetDpiForWindow(hwnd).max(96);
                if new_dpi != st.dpi {
                    st.dpi = new_dpi;
                    st.fonts.destroy();
                    st.fonts = UiFonts::create(new_dpi);
                }
                let minimized = wparam.0 as u32 == SIZE_MINIMIZED;
                st.preview_visible.store(!minimized, Ordering::Relaxed);
                if !minimized {
                    layout_window(st);
                    let mut rc = RECT::default();
                    let _ = GetClientRect(st.preview_hwnd, &mut rc);
                    let pw = (rc.right - rc.left).max(2) as u32;
                    let ph = (rc.bottom - rc.top).max(2) as u32;
                    st.gpu.resize_window(pw, ph);
                    if st.preview_shown {
                        invalidate_dock(st);
                    } else {
                        let _ = InvalidateRect(st.hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const AppState;
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !ptr.is_null() {
                let st = &*ptr;
                if !st.preview_shown {
                    paint_empty_canvas(hdc, st);
                }
                paint_dock(hdc, st);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if !st.tracking_mouse {
                    let mut tme = TrackMouseEventStruct {
                        cb_size: std::mem::size_of::<TrackMouseEventStruct>() as u32,
                        dw_flags: 0x0000_0002, // TME_LEAVE
                        hwnd_track: hwnd,
                        dw_hover_time: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    st.tracking_mouse = true;
                }
                let hit = st
                    .controls
                    .iter()
                    .find(|c| c.enabled && pt_in_rect(c.rect, x, y))
                    .map(|c| c.id);
                if hit != st.hovered {
                    st.hovered = hit;
                    invalidate_dock(st);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.tracking_mouse = false;
                if st.hovered.is_some() || st.pressed.is_some() {
                    st.hovered = None;
                    st.pressed = None;
                    invalidate_dock(st);
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const AppState;
            if !ptr.is_null() && (lparam.0 & 0xFFFF) == 1 /* HTCLIENT */ {
                let st = &*ptr;
                let cursor_id = if st.hovered.is_some() { IDC_HAND } else { IDC_ARROW };
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(cur);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let hit = st
                    .controls
                    .iter()
                    .find(|c| c.enabled && pt_in_rect(c.rect, x, y))
                    .map(|c| c.id);
                if hit != st.pressed {
                    st.pressed = hit;
                    invalidate_dock(st);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let down = st.pressed.take();
                let hit = st
                    .controls
                    .iter()
                    .find(|c| c.enabled && pt_in_rect(c.rect, x, y))
                    .map(|c| c.id);
                if let Some(id) = hit {
                    if down == Some(id) {
                        handle_control_click(st, id);
                    }
                }
                rebuild_control_layout(st);
                if st.preview_shown {
                    invalidate_dock(st);
                } else {
                    let _ = InvalidateRect(st.hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_RECONNECT {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    if !st.client.is_connected() {
                        trigger_scan(st, false);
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
                drain_client_events(&mut *ptr);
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
                                st.connected_host = ip.clone();
                                st.client.start(ip, protocol::TCP_PORT);
                            }
                        }
                        None => {
                            if !st.client.is_connected() {
                                st.status_line = "No phone detected — retrying automatically".into();
                                rebuild_control_layout(st);
                                let _ = InvalidateRect(st.hwnd, None, false);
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
                st.fonts.destroy();
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn init_app_state(hwnd: HWND) -> Box<AppState> {
    let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
    let dpi = GetDpiForWindow(hwnd).max(96);

    // Start hidden so the clean empty-state hero screen displays until a phone connects
    let preview_hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("AndroidCamPreview"),
        w!(""),
        WS_CHILD,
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

    let fonts = UiFonts::create(dpi);
    let caps = DecoderCapabilities::probe();
    let hevc_supported = caps.supports_hevc();
    let vcam_registered = vcam::is_vcam_registered();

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

    Box::new(AppState {
        hwnd,
        preview_hwnd,
        preview_shown: false,
        fonts,
        dpi,
        gpu,
        preview_visible,
        client,
        events,
        discovered_ip: Arc::new(Mutex::new(None)),
        scanning: Arc::new(AtomicBool::new(false)),
        app_cancel: Arc::new(AtomicBool::new(false)),
        scan_count: 0,
        vcam_registered,
        connected_host: String::new(),
        status_line: "Scanning USB & Wi-Fi for phone…".into(),
        last_stats: None,
        current_res: 1080,
        current_fps: 60,
        prefer_hevc: hevc_supported,
        hevc_supported,
        lens_back: true,
        torch_on: false,
        controls: Vec::with_capacity(14),
        groups: Vec::with_capacity(6),
        hovered: None,
        pressed: None,
        tracking_mouse: false,
    })
}

unsafe fn sync_preview_visibility(st: &mut AppState) {
    let should_show = st.is_connected();
    if should_show != st.preview_shown {
        st.preview_shown = should_show;
        if should_show {
            st.gpu.clear_preview();
            let _ = ShowWindow(st.preview_hwnd, SW_SHOW);
        } else {
            let _ = ShowWindow(st.preview_hwnd, SW_HIDE);
        }
        let _ = InvalidateRect(st.hwnd, None, false);
    }
}

unsafe fn layout_window(st: &mut AppState) {
    let mut rc = RECT::default();
    let _ = GetClientRect(st.hwnd, &mut rc);
    let w = (rc.right - rc.left).max(2);
    let h = (rc.bottom - rc.top).max(2);
    let dock_h = st.dock_height();
    let preview_h = (h - dock_h).max(2);
    let _ = MoveWindow(st.preview_hwnd, 0, 0, w, preview_h, false);
    rebuild_control_layout(st);
}

unsafe fn rebuild_control_layout(st: &mut AppState) {
    st.controls.clear();
    st.groups.clear();

    let mut rc = RECT::default();
    let _ = GetClientRect(st.hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let dock_top = (h - st.dock_height()).max(0);

    let connected = st.is_connected();
    let scanning = st.scanning.load(Ordering::Relaxed);
    let dpi = st.dpi;
    let cur_res = st.current_res;
    let cur_fps = st.current_fps;
    let prefer_hevc = st.prefer_hevc;
    let hevc_supported = st.hevc_supported;
    let lens_back = st.lens_back;
    let torch_on = st.torch_on;

    let sc = |px: i32| (px * dpi as i32 + 48) / 96;
    let label_y = dock_top + sc(54);
    let track_y = dock_top + sc(74);
    let track_h = sc(36);
    let pad = sc(3);
    let group_gap = sc(14);
    let margin_x = sc(18);
    let mut x = margin_x;

    let groups = &mut st.groups;
    let controls = &mut st.controls;
    let mut add_group =
        |title: &'static str, items: &[(ControlId, &'static str, i32, bool, bool, SegmentAccent)]| {
        let total_inner: i32 = items.iter().map(|i| sc(i.2)).sum();
        let track_w = total_inner + pad * 2;
        let track_rect = RECT {
            left: x,
            top: track_y,
            right: x + track_w,
            bottom: track_y + track_h,
        };
        groups.push(GroupHeader {
            label: title,
            x,
            y: label_y,
            track_rect: Some(track_rect),
        });
        let mut sx = x + pad;
        for &(id, text, base_w, active, enabled, accent) in items {
            let sw = sc(base_w);
            controls.push(HitControl {
                id,
                rect: RECT {
                    left: sx,
                    top: track_y + pad,
                    right: sx + sw,
                    bottom: track_y + track_h - pad,
                },
                label: text,
                enabled,
                style: ControlStyle::Segment { active, accent },
            });
            sx += sw;
        }
        x += track_w + group_gap;
    };

    add_group(
        "RESOLUTION",
        &[
            (ControlId::Res720, "720p", 54, cur_res == 720, connected, SegmentAccent::Blue),
            (ControlId::Res1080, "1080p", 60, cur_res == 1080, connected, SegmentAccent::Blue),
            (ControlId::Res1440, "1440p", 60, cur_res == 1440, connected, SegmentAccent::Blue),
        ],
    );

    add_group(
        "FRAME RATE",
        &[
            (ControlId::Fps30, "30 fps", 58, cur_fps <= 30, connected, SegmentAccent::Blue),
            (ControlId::Fps60, "60 fps", 58, cur_fps >= 60, connected, SegmentAccent::Blue),
        ],
    );

    add_group(
        "CODEC",
        &[
            (ControlId::CodecH264, "H.264", 58, !prefer_hevc, connected, SegmentAccent::Blue),
            (
                ControlId::CodecH265,
                "H.265",
                58,
                prefer_hevc && hevc_supported,
                connected && hevc_supported,
                SegmentAccent::Blue,
            ),
        ],
    );

    add_group(
        "CAMERA",
        &[
            (ControlId::LensBack, "Back", 54, lens_back, connected, SegmentAccent::Blue),
            (ControlId::LensFront, "Front", 54, !lens_back, connected, SegmentAccent::Blue),
        ],
    );

    let torch_can_enable = connected && lens_back;
    add_group(
        "FLASHLIGHT",
        &[
            (ControlId::TorchOff, "Off", 46, !torch_on, connected, SegmentAccent::Neutral),
            (ControlId::TorchOn, "On", 46, torch_on, torch_can_enable, SegmentAccent::Amber),
        ],
    );

    // Right-aligned Connection Action Button ("Scan Now" / "Scanning…" / "Reconnect")
    let btn_w = sc(100);
    let btn_left = w - margin_x - btn_w;
    if btn_left >= x {
        let (btn_label, btn_enabled, primary) = if connected {
            ("Reconnect", true, false)
        } else if scanning {
            ("Scanning…", false, false)
        } else {
            ("Scan Now", true, true)
        };
        groups.push(GroupHeader {
            label: "CONNECTION",
            x: btn_left,
            y: label_y,
            track_rect: None,
        });
        controls.push(HitControl {
            id: ControlId::ActionReconnect,
            rect: RECT {
                left: btn_left,
                top: track_y,
                right: btn_left + btn_w,
                bottom: track_y + track_h,
            },
            label: btn_label,
            enabled: btn_enabled,
            style: ControlStyle::ActionButton { primary },
        });
    }
}

unsafe fn paint_empty_canvas(hdc: HDC, st: &AppState) {
    let mut rc = RECT::default();
    let _ = GetClientRect(st.hwnd, &mut rc);
    let win_w = (rc.right - rc.left).max(1);
    let win_h = (rc.bottom - rc.top).max(1);
    let preview_h = (win_h - st.dock_height()).max(1);

    let mem_dc = CreateCompatibleDC(hdc);
    let mem_bmp = CreateCompatibleBitmap(hdc, win_w, preview_h);
    let old_bmp = SelectObject(mem_dc, mem_bmp);

    fill_solid(
        mem_dc,
        RECT {
            left: 0,
            top: 0,
            right: win_w,
            bottom: preview_h,
        },
        COL_BG_CANVAS,
    );

    SetBkMode(mem_dc, TRANSPARENT);
    let old_font = SelectObject(mem_dc, st.fonts.hero_title);

    // Centered connection guide card
    let card_w = st.s(500).min(win_w - st.s(40)).max(st.s(300));
    let card_h = if st.vcam_registered { st.s(264) } else { st.s(304) };
    let card_l = (win_w - card_w) / 2;
    let card_t = ((preview_h - card_h) / 2).max(st.s(16));
    let card_r = RECT {
        left: card_l,
        top: card_t,
        right: card_l + card_w,
        bottom: card_t + card_h,
    };
    draw_round_rect(mem_dc, card_r, st.s(12), COL_CARD_BG, COL_BORDER_SUBTLE);

    // Minimal camera icon at top center of card
    let cx = card_l + card_w / 2;
    let icon_top = card_t + st.s(26);
    let body_w = st.s(52);
    let body_h = st.s(34);
    // Top viewfinder bump
    draw_round_rect(
        mem_dc,
        RECT {
            left: cx - st.s(10),
            top: icon_top - st.s(6),
            right: cx + st.s(10),
            bottom: icon_top + st.s(4),
        },
        st.s(3),
        COL_TRACK_BG,
        COL_TRACK_BORDER,
    );
    // Camera body
    draw_round_rect(
        mem_dc,
        RECT {
            left: cx - body_w / 2,
            top: icon_top,
            right: cx + body_w / 2,
            bottom: icon_top + body_h,
        },
        st.s(7),
        COL_TRACK_BG,
        COL_ACCENT_BLUE,
    );
    // Lens rings
    let lens_cy = icon_top + body_h / 2;
    draw_circle(mem_dc, cx, lens_cy, st.s(11), COL_BG_CANVAS);
    draw_circle_outline(mem_dc, cx, lens_cy, st.s(10), COL_ACCENT_BLUE_HOVER);
    draw_circle(mem_dc, cx, lens_cy, st.s(4), COL_ACCENT_BLUE);
    // Accent indicator dot
    draw_circle(mem_dc, cx + body_w / 2 - st.s(8), icon_top + st.s(8), st.s(2), COL_STATUS_AMBER);

    // Headline
    SelectObject(mem_dc, st.fonts.hero_title);
    SetTextColor(mem_dc, COL_TEXT_PRIMARY);
    let mut title_rc = RECT {
        left: card_l + st.s(20),
        top: icon_top + body_h + st.s(14),
        right: card_l + card_w - st.s(20),
        bottom: icon_top + body_h + st.s(42),
    };
    draw_text_single(mem_dc, "Waiting for AndroidCam", &mut title_rc, DT_CENTER);

    // Subtitle
    SelectObject(mem_dc, st.fonts.hero_body);
    SetTextColor(mem_dc, COL_TEXT_SECONDARY);
    let sub_text = if st.scanning.load(Ordering::Relaxed) {
        "Scanning USB and Wi-Fi for your phone…"
    } else {
        "Open AndroidCam on your phone to start streaming"
    };
    let mut sub_rc = RECT {
        left: card_l + st.s(20),
        top: title_rc.bottom + st.s(2),
        right: card_l + card_w - st.s(20),
        bottom: title_rc.bottom + st.s(22),
    };
    draw_text_single(mem_dc, sub_text, &mut sub_rc, DT_CENTER);

    // Divider inside card
    let div_y = sub_rc.bottom + st.s(14);
    fill_solid(
        mem_dc,
        RECT {
            left: card_l + st.s(24),
            top: div_y,
            right: card_l + card_w - st.s(24),
            bottom: div_y + 1,
        },
        COL_BORDER_SUBTLE,
    );

    // Two crisp quick-connect instruction rows
    let row_x = card_l + st.s(26);
    let row_w = card_w - st.s(52);
    let tag_w = st.s(54);
    let tag_h = st.s(22);

    // Row A: USB
    let row1_y = div_y + st.s(16);
    let tag1 = RECT {
        left: row_x,
        top: row1_y,
        right: row_x + tag_w,
        bottom: row1_y + tag_h,
    };
    draw_round_rect(mem_dc, tag1, st.s(5), COL_ACCENT_BLUE_TINT, COL_ACCENT_BLUE);
    SelectObject(mem_dc, st.fonts.badge);
    SetTextColor(mem_dc, COL_PILL_BLUE_TEXT);
    let mut t1 = tag1;
    draw_text_single(mem_dc, "USB", &mut t1, DT_CENTER);

    SelectObject(mem_dc, st.fonts.hero_body);
    SetTextColor(mem_dc, COL_TEXT_PRIMARY);
    let mut r1_txt = RECT {
        left: tag1.right + st.s(12),
        top: row1_y,
        right: row_x + row_w,
        bottom: row1_y + tag_h,
    };
    draw_text_single(
        mem_dc,
        "Plug in USB and enable USB Tethering (best speed)",
        &mut r1_txt,
        DT_LEFT,
    );

    // Row B: Wi-Fi
    let row2_y = row1_y + tag_h + st.s(12);
    let tag2 = RECT {
        left: row_x,
        top: row2_y,
        right: row_x + tag_w,
        bottom: row2_y + tag_h,
    };
    draw_round_rect(mem_dc, tag2, st.s(5), COL_TRACK_BG, COL_TRACK_BORDER);
    SelectObject(mem_dc, st.fonts.badge);
    SetTextColor(mem_dc, COL_TEXT_SECONDARY);
    let mut t2 = tag2;
    draw_text_single(mem_dc, "Wi-Fi", &mut t2, DT_CENTER);

    SelectObject(mem_dc, st.fonts.hero_body);
    SetTextColor(mem_dc, COL_TEXT_SECONDARY);
    let mut r2_txt = RECT {
        left: tag2.right + st.s(12),
        top: row2_y,
        right: row_x + row_w,
        bottom: row2_y + tag_h,
    };
    draw_text_single(
        mem_dc,
        "Or connect phone and PC to the same Wi-Fi network",
        &mut r2_txt,
        DT_LEFT,
    );

    // Footer tip or Admin Registration callout
    let foot_y = row2_y + tag_h + st.s(16);
    if !st.vcam_registered {
        let warn_r = RECT {
            left: row_x,
            top: foot_y,
            right: row_x + row_w,
            bottom: foot_y + st.s(30),
        };
        draw_round_rect(mem_dc, warn_r, st.s(6), COL_PILL_RED_BG, COL_PILL_RED_BORDER);
        SelectObject(mem_dc, st.fonts.badge);
        SetTextColor(mem_dc, COL_PILL_RED_TEXT);
        let mut wt = warn_r;
        draw_text_single(
            mem_dc,
            "Virtual camera not registered — right-click & Run as Administrator once",
            &mut wt,
            DT_CENTER,
        );
    } else {
        SelectObject(mem_dc, st.fonts.badge);
        SetTextColor(mem_dc, COL_TEXT_MUTED);
        let mut ft = RECT {
            left: row_x,
            top: foot_y,
            right: row_x + row_w,
            bottom: foot_y + st.s(20),
        };
        draw_text_single(
            mem_dc,
            "Select \"AndroidCam\" as your camera in Zoom, Teams, Discord, or OBS",
            &mut ft,
            DT_CENTER,
        );
    }

    SelectObject(mem_dc, old_font);
    let _ = BitBlt(hdc, 0, 0, win_w, preview_h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(mem_bmp);
    let _ = DeleteDC(mem_dc);
}

unsafe fn paint_dock(hdc: HDC, st: &AppState) {
    let mut rc = RECT::default();
    let _ = GetClientRect(st.hwnd, &mut rc);
    let win_w = (rc.right - rc.left).max(1);
    let win_h = (rc.bottom - rc.top).max(1);
    let dock_h = st.dock_height().min(win_h);
    let dock_top = (win_h - dock_h).max(0);

    // Double-buffer dock painting to eliminate flicker
    let mem_dc = CreateCompatibleDC(hdc);
    let mem_bmp = CreateCompatibleBitmap(hdc, win_w, dock_h);
    let old_bmp = SelectObject(mem_dc, mem_bmp);

    fill_solid(
        mem_dc,
        RECT {
            left: 0,
            top: 0,
            right: win_w,
            bottom: dock_h,
        },
        COL_BG_DOCK,
    );

    // Top 1px separator
    fill_solid(
        mem_dc,
        RECT {
            left: 0,
            top: 0,
            right: win_w,
            bottom: 1,
        },
        COL_BORDER_SUBTLE,
    );

    // Divider between status row and control row
    let mid_y = st.s(45);
    fill_solid(
        mem_dc,
        RECT {
            left: st.s(18),
            top: mid_y,
            right: win_w - st.s(18),
            bottom: mid_y + 1,
        },
        COL_BORDER_SUBTLE,
    );

    SetBkMode(mem_dc, TRANSPARENT);

    // ---- Row 1: Connection Status + Virtual Camera Pill + Live Telemetry Badges ----
    let row_mid_y = st.s(23);
    let dot_r = st.s(5);
    let dot_x = st.s(23);
    let dot_col = if st.is_connected() {
        COL_STATUS_GREEN
    } else if !st.vcam_registered {
        COL_STATUS_RED
    } else {
        COL_STATUS_AMBER
    };
    draw_circle(mem_dc, dot_x, row_mid_y, dot_r, dot_col);

    // Exact measured status text
    let old_font = SelectObject(mem_dc, st.fonts.status);
    SetTextColor(mem_dc, COL_TEXT_PRIMARY);
    let status_text = if st.is_connected() {
        format!("Connected  ·  {}", st.connected_host)
    } else {
        st.status_line.clone()
    };
    let status_x = dot_x + dot_r + st.s(10);
    let status_w = measure_text_exact(mem_dc, &status_text);
    let mut status_rc = RECT {
        left: status_x,
        top: st.s(8),
        right: (status_x + status_w + st.s(4)).min(win_w - st.s(20)),
        bottom: st.s(38),
    };
    draw_text_single(mem_dc, &status_text, &mut status_rc, DT_LEFT);

    // Virtual Camera status pill
    SelectObject(mem_dc, st.fonts.badge);
    let pill_h = st.s(24);
    let pill_y = (st.s(45) - pill_h) / 2;
    let pill_gap = st.s(6);

    let (vcam_label, vcam_dot, vcam_bg, vcam_border, vcam_fg) = if !st.vcam_registered {
        (
            "Virtual Cam: Run as Admin",
            COL_STATUS_RED,
            COL_PILL_RED_BG,
            COL_PILL_RED_BORDER,
            COL_PILL_RED_TEXT,
        )
    } else if st.last_stats.as_ref().map_or(false, |s| s.vcam_live) {
        (
            "Virtual Cam: Live",
            COL_STATUS_GREEN,
            COL_PILL_GREEN_BG,
            COL_PILL_GREEN_BORDER,
            COL_PILL_GREEN_TEXT,
        )
    } else {
        (
            "Virtual Cam: Ready",
            COL_TEXT_MUTED,
            COL_TRACK_BG,
            COL_TRACK_BORDER,
            COL_TEXT_SECONDARY,
        )
    };

    let vcam_text_w = measure_text_exact(mem_dc, vcam_label);
    let vcam_w = st.s(24) + vcam_text_w + st.s(11);
    let mut left_bound = status_rc.right + st.s(12);

    // Place Virtual Cam pill right next to status when connected, or right-aligned when disconnected
    let mut right_cursor = win_w - st.s(18);
    if !st.is_connected() {
        let vr = RECT {
            left: (right_cursor - vcam_w).max(left_bound),
            top: pill_y,
            right: right_cursor,
            bottom: pill_y + pill_h,
        };
        if vr.right - vr.left >= vcam_w - st.s(4) {
            draw_dot_pill(mem_dc, st, vr, vcam_label, vcam_dot, vcam_bg, vcam_border, vcam_fg);
        }
    } else {
        // Connected: place Virtual Cam pill right after "Connected · IP"
        if left_bound + vcam_w < right_cursor - st.s(10) {
            let vr = RECT {
                left: left_bound,
                top: pill_y,
                right: left_bound + vcam_w,
                bottom: pill_y + pill_h,
            };
            draw_dot_pill(mem_dc, st, vr, vcam_label, vcam_dot, vcam_bg, vcam_border, vcam_fg);
            left_bound = vr.right + st.s(12);
        }

        // Right-aligned live telemetry pills
        if let Some(ref s) = st.last_stats {
            let bitrate_txt = format!("{:.1} Mbps  ·  {:.1} ms", s.mbps, s.frame_ms);
            let codec_txt = s.codec_label.clone();
            let fps_txt = format!("{:.1} fps", s.fps);
            let res_txt = format!("{}×{}", s.width, s.height);

            let fps_fg = if s.fps >= (st.current_fps as f64 - 5.0) {
                COL_PILL_GREEN_TEXT
            } else {
                COL_PILL_BLUE_TEXT
            };

            let badges = [
                (bitrate_txt.as_str(), COL_TEXT_SECONDARY),
                (codec_txt.as_str(), COL_PILL_BLUE_TEXT),
                (fps_txt.as_str(), fps_fg),
                (res_txt.as_str(), COL_TEXT_PRIMARY),
            ];
            for (txt, fg) in badges {
                let bw = measure_text_exact(mem_dc, txt) + st.s(18);
                if right_cursor - bw >= left_bound {
                    let pr = RECT {
                        left: right_cursor - bw,
                        top: pill_y,
                        right: right_cursor,
                        bottom: pill_y + pill_h,
                    };
                    draw_round_rect(mem_dc, pr, st.s(6), COL_TRACK_BG, COL_TRACK_BORDER);
                    SetTextColor(mem_dc, fg);
                    let mut tr = pr;
                    draw_text_single(mem_dc, txt, &mut tr, DT_CENTER);
                    right_cursor -= bw + pill_gap;
                }
            }
        }
    }

    // ---- Row 2: Labeled Segmented Controls & Connection Action Button ----
    SelectObject(mem_dc, st.fonts.group_label);
    SetTextColor(mem_dc, COL_TEXT_LABEL);
    for g in &st.groups {
        let mut lr = RECT {
            left: g.x + st.s(2),
            top: g.y - dock_top,
            right: g.x + st.s(180),
            bottom: g.y - dock_top + st.s(16),
        };
        draw_text_single(mem_dc, g.label, &mut lr, DT_LEFT);

        if let Some(tr) = g.track_rect {
            let local_track = RECT {
                left: tr.left,
                top: tr.top - dock_top,
                right: tr.right,
                bottom: tr.bottom - dock_top,
            };
            draw_round_rect(mem_dc, local_track, st.s(8), COL_TRACK_BG, COL_TRACK_BORDER);
        }
    }

    for c in &st.controls {
        let local_r = RECT {
            left: c.rect.left,
            top: c.rect.top - dock_top,
            right: c.rect.right,
            bottom: c.rect.bottom - dock_top,
        };
        let is_hover = st.hovered == Some(c.id) && c.enabled;
        let is_press = st.pressed == Some(c.id) && c.enabled;

        match c.style {
            ControlStyle::Segment { active, accent } => {
                let (fill_opt, border_opt, text_col, bold) = if active {
                    if !c.enabled {
                        let dim = if accent == SegmentAccent::Neutral {
                            rgb(38, 49, 68)
                        } else {
                            COL_ACCENT_BLUE_DIM
                        };
                        (Some(dim), Some(dim), COL_TEXT_SECONDARY, true)
                    } else {
                        match accent {
                            SegmentAccent::Amber => {
                                let bg = if is_hover {
                                    COL_ACCENT_AMBER_HOVER
                                } else {
                                    COL_ACCENT_AMBER
                                };
                                (Some(bg), Some(COL_ACCENT_AMBER_HOVER), rgb(255, 251, 235), true)
                            }
                            SegmentAccent::Neutral => {
                                let bg = if is_hover {
                                    rgb(64, 79, 102)
                                } else {
                                    rgb(51, 65, 85)
                                };
                                (Some(bg), Some(rgb(71, 85, 105)), COL_TEXT_PRIMARY, true)
                            }
                            SegmentAccent::Blue => {
                                let bg = if is_press {
                                    COL_PRESS_BG
                                } else if is_hover {
                                    COL_ACCENT_BLUE_HOVER
                                } else {
                                    COL_ACCENT_BLUE
                                };
                                (Some(bg), Some(COL_ACCENT_BLUE_HOVER), COL_TEXT_PRIMARY, true)
                            }
                        }
                    }
                } else if !c.enabled {
                    (None, None, COL_TEXT_DISABLED, false)
                } else if is_press {
                    (Some(COL_PRESS_BG), Some(COL_ACCENT_BLUE), COL_TEXT_PRIMARY, false)
                } else if is_hover {
                    (Some(COL_HOVER_BG), Some(COL_TRACK_BORDER), COL_TEXT_PRIMARY, false)
                } else {
                    (None, None, COL_TEXT_SECONDARY, false)
                };

                if let (Some(fill), Some(border)) = (fill_opt, border_opt) {
                    draw_round_rect(mem_dc, local_r, st.s(6), fill, border);
                }

                SelectObject(
                    mem_dc,
                    if bold {
                        st.fonts.segment_bold
                    } else {
                        st.fonts.segment
                    },
                );
                SetTextColor(mem_dc, text_col);
                let mut tr = local_r;
                draw_text_single(mem_dc, c.label, &mut tr, DT_CENTER);
            }
            ControlStyle::ActionButton { primary } => {
                let (fill, border, text_col) = if !c.enabled {
                    (COL_TRACK_BG, COL_BORDER_SUBTLE, COL_TEXT_DISABLED)
                } else if primary {
                    if is_press {
                        (COL_PRESS_BG, COL_ACCENT_BLUE_HOVER, COL_TEXT_PRIMARY)
                    } else if is_hover {
                        (COL_ACCENT_BLUE, COL_ACCENT_BLUE_HOVER, COL_TEXT_PRIMARY)
                    } else {
                        (COL_ACCENT_BLUE_TINT, COL_ACCENT_BLUE, COL_PILL_BLUE_TEXT)
                    }
                } else if is_press {
                    (COL_PRESS_BG, COL_ACCENT_BLUE, COL_TEXT_PRIMARY)
                } else if is_hover {
                    (COL_HOVER_BG, COL_TEXT_MUTED, COL_TEXT_PRIMARY)
                } else {
                    (COL_TRACK_BG, COL_TRACK_BORDER, COL_TEXT_SECONDARY)
                };

                draw_round_rect(mem_dc, local_r, st.s(8), fill, border);
                SelectObject(mem_dc, st.fonts.segment_bold);
                SetTextColor(mem_dc, text_col);
                let mut tr = local_r;
                draw_text_single(mem_dc, c.label, &mut tr, DT_CENTER);
            }
        }
    }

    SelectObject(mem_dc, old_font);
    let _ = BitBlt(hdc, 0, dock_top, win_w, dock_h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(mem_bmp);
    let _ = DeleteDC(mem_dc);
}

unsafe fn draw_dot_pill(
    hdc: HDC,
    st: &AppState,
    rc: RECT,
    label: &str,
    dot_col: COLORREF,
    bg: COLORREF,
    border: COLORREF,
    fg: COLORREF,
) {
    draw_round_rect(hdc, rc, st.s(6), bg, border);
    let cy = (rc.top + rc.bottom) / 2;
    draw_circle(hdc, rc.left + st.s(12), cy, st.s(4), dot_col);
    SetTextColor(hdc, fg);
    let mut tr = RECT {
        left: rc.left + st.s(22),
        top: rc.top,
        right: rc.right - st.s(6),
        bottom: rc.bottom,
    };
    draw_text_single(hdc, label, &mut tr, DT_LEFT);
}

unsafe fn measure_text_exact(hdc: HDC, s: &str) -> i32 {
    let wide: Vec<u16> = s.encode_utf16().collect();
    if wide.is_empty() {
        return 0;
    }
    let mut sz = SIZE::default();
    if GetTextExtentPoint32W(hdc, &wide, &mut sz).as_bool() {
        sz.cx
    } else {
        (wide.len() as i32) * 7
    }
}

unsafe fn fill_solid(hdc: HDC, rc: RECT, color: COLORREF) {
    let br = CreateSolidBrush(color);
    FillRect(hdc, &rc, br);
    let _ = DeleteObject(br);
}

unsafe fn draw_round_rect(hdc: HDC, rc: RECT, radius: i32, fill: COLORREF, border: COLORREF) {
    let br = CreateSolidBrush(fill);
    let pen = CreatePen(PS_SOLID, 1, border);
    let old_br = SelectObject(hdc, br);
    let old_pen = SelectObject(hdc, pen);
    let _ = RoundRect(
        hdc,
        rc.left,
        rc.top,
        rc.right,
        rc.bottom,
        radius * 2,
        radius * 2,
    );
    SelectObject(hdc, old_br);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(br);
    let _ = DeleteObject(pen);
}

unsafe fn draw_circle(hdc: HDC, cx: i32, cy: i32, r: i32, color: COLORREF) {
    let br = CreateSolidBrush(color);
    let pen = CreatePen(PS_SOLID, 1, color);
    let old_br = SelectObject(hdc, br);
    let old_pen = SelectObject(hdc, pen);
    let _ = Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
    SelectObject(hdc, old_br);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(br);
    let _ = DeleteObject(pen);
}

unsafe fn draw_circle_outline(hdc: HDC, cx: i32, cy: i32, r: i32, color: COLORREF) {
    let br = CreateSolidBrush(COL_BG_CANVAS);
    let pen = CreatePen(PS_SOLID, 2, color);
    let old_br = SelectObject(hdc, br);
    let old_pen = SelectObject(hdc, pen);
    let _ = Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
    SelectObject(hdc, old_br);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(br);
    let _ = DeleteObject(pen);
}

unsafe fn draw_text_single(hdc: HDC, text: &str, rc: &mut RECT, align: DRAW_TEXT_FORMAT) {
    let mut wide = to_wide(text);
    let len = wide.len().saturating_sub(1);
    DrawTextW(
        hdc,
        &mut wide[..len],
        rc,
        align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

unsafe fn invalidate_dock(st: &AppState) {
    let mut rc = RECT::default();
    let _ = GetClientRect(st.hwnd, &mut rc);
    let bar = RECT {
        left: 0,
        top: (rc.bottom - st.dock_height()).max(0),
        right: rc.right,
        bottom: rc.bottom,
    };
    let _ = InvalidateRect(st.hwnd, Some(&bar), false);
}

unsafe fn handle_control_click(st: &mut AppState, id: ControlId) {
    if id == ControlId::ActionReconnect {
        if st.is_connected() {
            st.client.stop();
            st.last_stats = None;
            st.torch_on = false;
            st.status_line = "Reconnecting…".into();
            sync_preview_visibility(st);
            trigger_scan(st, true);
        } else {
            st.status_line = "Scanning USB & Wi-Fi for phone…".into();
            trigger_scan(st, true);
        }
        return;
    }

    if !st.is_connected() {
        return;
    }
    match id {
        ControlId::Res720 if st.current_res != 720 => {
            st.current_res = 720;
            st.client.send_command(r#"{"cmd":"resolution","height":720}"#);
        }
        ControlId::Res1080 if st.current_res != 1080 => {
            st.current_res = 1080;
            st.client.send_command(r#"{"cmd":"resolution","height":1080}"#);
        }
        ControlId::Res1440 if st.current_res != 1440 => {
            st.current_res = 1440;
            st.client.send_command(r#"{"cmd":"resolution","height":1440}"#);
        }
        ControlId::Fps30 if st.current_fps != 30 => {
            st.current_fps = 30;
            st.client.send_command(r#"{"cmd":"fps","fps":30}"#);
        }
        ControlId::Fps60 if st.current_fps != 60 => {
            st.current_fps = 60;
            st.client.send_command(r#"{"cmd":"fps","fps":60}"#);
        }
        ControlId::CodecH264 if st.prefer_hevc => {
            st.prefer_hevc = false;
            st.client.send_command(r#"{"cmd":"codec","codec":"h264"}"#);
        }
        ControlId::CodecH265 if !st.prefer_hevc && st.hevc_supported => {
            st.prefer_hevc = true;
            st.client.send_command(r#"{"cmd":"codec","codec":"hevc"}"#);
        }
        ControlId::LensBack if !st.lens_back => {
            st.lens_back = true;
            st.torch_on = false;
            st.client.send_command(r#"{"cmd":"switch_camera"}"#);
        }
        ControlId::LensFront if st.lens_back => {
            st.lens_back = false;
            st.torch_on = false;
            st.client.send_command(r#"{"cmd":"switch_camera"}"#);
        }
        ControlId::TorchOff if st.torch_on => {
            st.torch_on = false;
            st.client.send_command(r#"{"cmd":"torch","on":false}"#);
        }
        ControlId::TorchOn if !st.torch_on && st.lens_back => {
            st.torch_on = true;
            st.client.send_command(r#"{"cmd":"torch","on":true}"#);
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
                st.connected_host = s.host.clone();
                st.last_stats = Some(s);
                dirty = true;
            }
            ClientEvent::ControlInfo(json) => {
                if let Some(h) = protocol::json_get_i32(&json, "height") {
                    st.current_res = if h <= 760 {
                        720
                    } else if h <= 1120 {
                        1080
                    } else {
                        1440
                    };
                }
                if let Some(f) = protocol::json_get_i32(&json, "fps") {
                    st.current_fps = if f >= 50 { 60 } else { 30 };
                }
                if let Some(c) = protocol::json_get_str(&json, "codec") {
                    if c.eq_ignore_ascii_case("hevc") {
                        st.prefer_hevc = true;
                    } else if c.eq_ignore_ascii_case("h264") {
                        st.prefer_hevc = false;
                    }
                }
                if let Some(lens) = protocol::json_get_str(&json, "lens") {
                    st.lens_back = !lens.eq_ignore_ascii_case("front");
                    if !st.lens_back {
                        st.torch_on = false;
                    }
                }
                dirty = true;
            }
            ClientEvent::Disconnected => {
                st.last_stats = None;
                st.torch_on = false;
                st.status_line = "Disconnected — scanning for phone…".into();
                dirty = true;
            }
        }
    }
    sync_preview_visibility(st);
    if dirty {
        rebuild_control_layout(st);
        if st.preview_shown {
            invalidate_dock(st);
        } else {
            let _ = InvalidateRect(st.hwnd, None, false);
        }
    }
}

unsafe fn trigger_scan(st: &mut AppState, force_lan: bool) {
    if st.scanning.swap(true, Ordering::SeqCst) {
        return;
    }
    let do_lan = force_lan || (st.scan_count % 3) == 0;
    st.scan_count = st.scan_count.wrapping_add(1);

    rebuild_control_layout(st);
    if !st.preview_shown {
        let _ = InvalidateRect(st.hwnd, None, false);
    } else {
        invalidate_dock(st);
    }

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
        let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_APP_DISCOVERED, WPARAM(0), LPARAM(0));
    });
}
