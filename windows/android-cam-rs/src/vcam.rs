use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use windows::core::{s, w, PCSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingA, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS,
};
use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, HKEY, HKEY_CLASSES_ROOT, KEY_READ};
use windows::Win32::System::Threading::{
    OpenEventA, OpenMutexW, ReleaseMutex, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
    SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

const UNITY_FILTER_64: &[u8] = include_bytes!("../../AndroidCam/native/UnityCaptureFilter64.dll");
const UNITY_FILTER_32: &[u8] = include_bytes!("../../AndroidCam/native/UnityCaptureFilter32.dll");

const HEADER_BYTES: usize = 32;
const FORMAT_UINT8: i32 = 0;
const RESIZE_LINEAR: i32 = 1;
const MIRROR_DISABLED: i32 = 0;

#[repr(C)]
struct ObjectBasicInformation {
    attributes: u32,
    granted_access: u32,
    handle_count: u32,
    pointer_count: u32,
    paged_pool_charge: u32,
    non_paged_pool_charge: u32,
    reserved: [u32; 3],
    name_info_size: u32,
    type_info_size: u32,
    security_descriptor_size: u32,
    creation_time: i64,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryObject(
        handle: HANDLE,
        object_information_class: u32,
        object_information: *mut c_void,
        object_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

/// Zero-copy, active-consumer-aware writer for the bundled Unity Capture DirectShow filter.
pub struct UnityCaptureSender {
    mutex: HANDLE,
    want: HANDLE,
    sent: HANDLE,
    map_handle: HANDLE,
    base_ptr: *mut u8,
    max_size_hint: usize,
    ready: bool,
    locked: bool,
    last_open_attempt: Option<Instant>,
    active_check_counter: u32,
}

unsafe impl Send for UnityCaptureSender {}

impl UnityCaptureSender {
    pub fn new() -> Self {
        Self {
            mutex: HANDLE::default(),
            want: HANDLE::default(),
            sent: HANDLE::default(),
            map_handle: HANDLE::default(),
            base_ptr: std::ptr::null_mut(),
            max_size_hint: 0,
            ready: false,
            locked: false,
            last_open_attempt: None,
            active_check_counter: 0,
        }
    }

    pub fn try_prepare_target(&mut self, desired_w: u32, desired_h: u32) -> Option<(u32, u32)> {
        if desired_w < 2 || desired_h < 2 {
            return None;
        }
        if !self.ready {
            if let Some(last) = self.last_open_attempt {
                if last.elapsed() < Duration::from_millis(250) {
                    return None;
                }
            }
            self.last_open_attempt = Some(Instant::now());
            if !self.ensure_open() {
                return None;
            }
        } else {
            self.active_check_counter = self.active_check_counter.wrapping_add(1);
            if (self.active_check_counter & 31) == 0 && !self.has_external_handle_owner() {
                self.close_native();
                return None;
            }
        }

        if self.max_size_hint == 0 && !self.base_ptr.is_null() {
            let max_sz = unsafe { *(self.base_ptr as *const i32) };
            if max_sz > 0 {
                self.max_size_hint = max_sz as usize;
            }
        }
        if self.max_size_hint == 0 {
            return Some((desired_w, desired_h));
        }

        let needed = (desired_w as usize) * (desired_h as usize) * 4;
        if needed <= self.max_size_hint {
            return Some((desired_w, desired_h));
        }
        compute_fit_size(desired_w, desired_h, self.max_size_hint)
    }

    pub unsafe fn try_begin_direct_write(&mut self, width: u32, height: u32) -> Option<*mut u8> {
        if !self.ready || self.base_ptr.is_null() {
            return None;
        }
        let needed = (width as usize) * (height as usize) * 4;
        if WaitForSingleObject(self.mutex, 2) != WAIT_OBJECT_0 {
            return None;
        }
        let max_size = *(self.base_ptr as *const i32);
        if max_size > 0 {
            self.max_size_hint = max_size as usize;
        }
        if max_size <= 0 || (max_size as usize) < needed {
            let _ = ReleaseMutex(self.mutex);
            return None;
        }
        self.locked = true;
        Some(self.base_ptr.add(HEADER_BYTES))
    }

    pub unsafe fn end_direct_write(&mut self, width: u32, height: u32, commit: bool) {
        if !self.locked {
            return;
        }
        if commit && !self.base_ptr.is_null() {
            let hdr = self.base_ptr as *mut i32;
            *hdr.add(1) = width as i32;
            *hdr.add(2) = height as i32;
            *hdr.add(3) = width as i32; // stride in pixels
            *hdr.add(4) = FORMAT_UINT8;
            *hdr.add(5) = RESIZE_LINEAR;
            *hdr.add(6) = MIRROR_DISABLED;
            *hdr.add(7) = i32::MAX - 200;
        }
        self.locked = false;
        let _ = ReleaseMutex(self.mutex);
        if commit {
            let _ = SetEvent(self.sent);
            if !self.want.is_invalid() && self.want.0 != std::ptr::null_mut() {
                WaitForSingleObject(self.want, 0);
            }
        }
    }

    pub fn write_black_frame(&mut self, width: u32, height: u32) -> bool {
        let Some((w, h)) = self.try_prepare_target(width, height) else {
            return false;
        };
        unsafe {
            let Some(dst) = self.try_begin_direct_write(w, h) else {
                return false;
            };
            std::ptr::write_bytes(dst, 0, (w as usize) * (h as usize) * 4);
            self.end_direct_write(w, h, true);
        }
        true
    }

    fn ensure_open(&mut self) -> bool {
        if self.ready {
            return true;
        }
        self.close_native();
        unsafe {
            let Ok(mutex) = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("UnityCapture_Mutx")) else {
                return false;
            };
            self.mutex = mutex;

            let Ok(sent) = OpenEventA(EVENT_MODIFY_STATE, false, s!("UnityCapture_Sent")) else {
                self.close_native();
                return false;
            };
            self.sent = sent;

            if let Ok(want) = OpenEventA(SYNCHRONIZATION_SYNCHRONIZE, false, s!("UnityCapture_Want")) {
                self.want = want;
            }

            let Ok(map) = OpenFileMappingA(FILE_MAP_ALL_ACCESS.0, false, s!("UnityCapture_Data")) else {
                self.close_native();
                return false;
            };
            self.map_handle = map;

            let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            if view.Value.is_null() {
                self.close_native();
                return false;
            }
            self.base_ptr = view.Value as *mut u8;
            let max_sz = *(self.base_ptr as *const i32);
            if max_sz > 0 {
                self.max_size_hint = max_sz as usize;
            }
        }
        self.ready = true;
        true
    }

    fn has_external_handle_owner(&self) -> bool {
        if self.mutex.is_invalid() || self.mutex.0.is_null() {
            return false;
        }
        let mut info = ObjectBasicInformation {
            attributes: 0,
            granted_access: 0,
            handle_count: 0,
            pointer_count: 0,
            paged_pool_charge: 0,
            non_paged_pool_charge: 0,
            reserved: [0; 3],
            name_info_size: 0,
            type_info_size: 0,
            security_descriptor_size: 0,
            creation_time: 0,
        };
        let mut ret_len = 0u32;
        let status = unsafe {
            NtQueryObject(
                self.mutex,
                0,
                &mut info as *mut _ as *mut c_void,
                std::mem::size_of::<ObjectBasicInformation>() as u32,
                &mut ret_len,
            )
        };
        if status != 0 {
            return true;
        }
        info.handle_count > 1
    }

    pub fn close_native(&mut self) {
        self.ready = false;
        self.max_size_hint = 0;
        unsafe {
            if !self.base_ptr.is_null() {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.base_ptr as *mut c_void,
                });
                self.base_ptr = std::ptr::null_mut();
            }
            if !self.map_handle.0.is_null() {
                let _ = CloseHandle(self.map_handle);
                self.map_handle = HANDLE::default();
            }
            if !self.mutex.0.is_null() {
                let _ = CloseHandle(self.mutex);
                self.mutex = HANDLE::default();
            }
            if !self.want.0.is_null() {
                let _ = CloseHandle(self.want);
                self.want = HANDLE::default();
            }
            if !self.sent.0.is_null() {
                let _ = CloseHandle(self.sent);
                self.sent = HANDLE::default();
            }
        }
    }
}

impl Drop for UnityCaptureSender {
    fn drop(&mut self) {
        self.close_native();
    }
}

pub fn compute_fit_size(src_w: u32, src_h: u32, max_bytes: usize) -> Option<(u32, u32)> {
    let pixels = max_bytes / 4;
    if pixels < 4 {
        return None;
    }
    let aspect = (src_w as f64) / (src_h.max(1) as f64);
    let mut h = (((pixels as f64 / aspect).sqrt() as u32) & !1).max(2);
    let mut w = ((((h as f64) * aspect) as u32) & !1).max(2);
    while (w as usize) * (h as usize) * 4 > max_bytes && w > 2 && h > 2 {
        w -= 2;
        h -= 2;
    }
    if w >= 2 && h >= 2 {
        Some((w, h))
    } else {
        None
    }
}

// ---- DirectShow Virtual Camera Registration (embeds both 64-bit and 32-bit DLLs) ----

pub fn is_vcam_registered() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        let ok = RegOpenKeyExW(
            HKEY_CLASSES_ROOT,
            w!("CLSID\\{5C2CD55C-92AD-4999-8666-912BD3E70010}"),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_ok();
        if ok {
            let _ = RegCloseKey(hkey);
        }
        ok
    }
}

pub fn ensure_vcam_registered() {
    if is_vcam_registered() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut exe_w: Vec<u16> = exe.to_string_lossy().encode_utf16().collect();
    exe_w.push(0);
    let args_w: Vec<u16> = "--register-cam\0".encode_utf16().collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(exe_w.as_ptr()),
            PCWSTR(args_w.as_ptr()),
            None,
            SW_HIDE,
        );
    }
    // Brief wait for elevated child registration to complete
    for _ in 0..30 {
        if is_vcam_registered() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn register_from_elevated_process() -> i32 {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    let dir = base.join("AndroidCam");
    if std::fs::create_dir_all(&dir).is_err() {
        return 1;
    }
    let dll64 = dir.join("UnityCaptureFilter64.dll");
    let dll32 = dir.join("UnityCaptureFilter32.dll");
    if std::fs::write(&dll64, UNITY_FILTER_64).is_err() {
        return 2;
    }
    let _ = std::fs::write(&dll32, UNITY_FILTER_32);

    let sys64 = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let reg64 = format!("{}\\System32\\regsvr32.exe", sys64);
    let reg32 = format!("{}\\SysWOW64\\regsvr32.exe", sys64);

    let ok64 = Command::new(&reg64)
        .args(["/s", &dll64.to_string_lossy(), "/i:UnityCaptureName=AndroidCam"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let _ = Command::new(&reg32)
        .args(["/s", &dll32.to_string_lossy(), "/i:UnityCaptureName=AndroidCam"])
        .status();

    if ok64 { 0 } else { 3 }
}

#[allow(dead_code)]
fn _unused_pcstr(_: PCSTR) {}
