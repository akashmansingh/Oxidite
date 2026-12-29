//! Cross-platform desktop system tray integration.
//!
//! On Windows, registers a native `Shell_NotifyIconW` tray icon using Oxidite's embedded
//! 64x64 logo and serves a popup menu for:
//! - Show / Restore window
//! - Minimize in background (hide to tray while keeping sessions alive)
//! - Enable / Disable launch at startup
//! - Exit Oxidite

use eframe::egui;
use std::sync::mpsc::{self, Receiver};

/// Whether there is a tray icon to bring a hidden window back.
pub const SUPPORTED: bool = cfg!(windows);

/// Shows and focuses the main Oxidite desktop window even if hidden to the tray (Windows).
pub fn restore_main_window() {
    #[cfg(windows)]
    platform::restore_process_windows(0);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// Only the Windows tray menu sends these.
#[cfg_attr(not(windows), allow(dead_code))]
pub enum TrayAction {
    RestoreWindow,
    MinimizeToTray,
    ToggleStartup,
    Exit,
}

#[cfg(windows)]
mod platform {
    use super::TrayAction;
    use eframe::egui;
    use std::ffi::c_void;
    use std::ptr::null;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Arc, mpsc::Sender};
    use std::thread::{self, JoinHandle};

    type Hwnd = isize;
    type Hinstance = isize;
    type Hicon = isize;
    type Hmenu = isize;
    type Wparam = usize;
    type Lparam = isize;
    type Lresult = isize;

    const WM_DESTROY: u32 = 0x0002;
    const WM_CLOSE: u32 = 0x0010;
    const WM_NULL: u32 = 0x0000;
    const WM_APP: u32 = 0x8000;
    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_LBUTTONDBLCLK: u32 = 0x0203;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_CONTEXTMENU: u32 = 0x007B;

    const WS_POPUP: u32 = 0x8000_0000;
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;
    const NIF_MESSAGE: u32 = 0x0000_0001;
    const NIF_ICON: u32 = 0x0000_0002;
    const NIF_TIP: u32 = 0x0000_0004;
    const NIM_ADD: u32 = 0x0000_0000;
    const NIM_DELETE: u32 = 0x0000_0002;

    const MF_STRING: u32 = 0x0000_0000;
    const MF_CHECKED: u32 = 0x0000_0008;
    const MF_SEPARATOR: u32 = 0x0000_0800;
    const TPM_RIGHTBUTTON: u32 = 0x0002;
    const TPM_NONOTIFY: u32 = 0x0080;
    const TPM_RETURNCMD: u32 = 0x0100;

    const ID_SHOW: usize = 1001;
    const ID_MINIMIZE_BG: usize = 1002;
    const ID_STARTUP: usize = 1003;
    const ID_EXIT: usize = 1004;

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        w_param: Wparam,
        l_param: Lparam,
        time: u32,
        pt: Point,
        l_private: u32,
    }

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: unsafe extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: Hinstance,
        h_icon: Hicon,
        h_cursor: isize,
        hbr_background: isize,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: Hicon,
    }

    #[repr(C)]
    struct NotifyIconDataW {
        cb_size: u32,
        h_wnd: Hwnd,
        u_id: u32,
        u_flags: u32,
        u_callback_message: u32,
        h_icon: Hicon,
        sz_tip: [u16; 128],
        dw_state: u32,
        dw_state_mask: u32,
        sz_info: [u16; 256],
        u_timeout_or_version: u32,
        sz_info_title: [u16; 64],
        dw_info_flags: u32,
        guid_item: [u8; 16],
        h_balloon_icon: Hicon,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> Hinstance;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: Hwnd,
            h_menu: Hmenu,
            h_instance: Hinstance,
            lp_param: *const c_void,
        ) -> Hwnd;
        fn DestroyWindow(h_wnd: Hwnd) -> i32;
        fn DefWindowProcW(h_wnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult;
        fn GetWindowLongPtrW(h_wnd: Hwnd, n_index: i32) -> isize;
        fn SetWindowLongPtrW(h_wnd: Hwnd, n_index: i32, dw_new_long: isize) -> isize;
        fn GetMessageW(lp_msg: *mut Msg, h_wnd: Hwnd, min: u32, max: u32) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Msg) -> Lresult;
        fn PostMessageW(h_wnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> i32;
        fn PostQuitMessage(n_exit_code: i32);
        fn CreateIcon(
            h_instance: Hinstance,
            n_width: i32,
            n_height: i32,
            c_planes: u8,
            c_bits_pixel: u8,
            lpb_and_bits: *const u8,
            lpb_xor_bits: *const u8,
        ) -> Hicon;
        fn DestroyIcon(h_icon: Hicon) -> i32;
        fn CreatePopupMenu() -> Hmenu;
        fn AppendMenuW(
            h_menu: Hmenu,
            u_flags: u32,
            u_id_new_item: usize,
            lp_new_item: *const u16,
        ) -> i32;
        fn TrackPopupMenu(
            h_menu: Hmenu,
            u_flags: u32,
            x: i32,
            y: i32,
            n_reserved: i32,
            h_wnd: Hwnd,
            prc_rect: *const c_void,
        ) -> i32;
        fn DestroyMenu(h_menu: Hmenu) -> i32;
        fn SetForegroundWindow(h_wnd: Hwnd) -> i32;
        fn GetCursorPos(lp_point: *mut Point) -> i32;
        fn ShowWindow(h_wnd: Hwnd, n_cmd_show: i32) -> i32;
        fn IsIconic(h_wnd: Hwnd) -> i32;
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(Hwnd, Lparam) -> i32,
            l_param: Lparam,
        ) -> i32;
        fn GetWindowThreadProcessId(h_wnd: Hwnd, lpdw_process_id: *mut u32) -> u32;
        fn GetCurrentProcessId() -> u32;
        fn GetWindowTextLengthW(h_wnd: Hwnd) -> i32;
    }

    pub(super) fn restore_process_windows(exclude_hwnd: Hwnd) {
        struct Search {
            pid: u32,
            exclude: Hwnd,
        }
        unsafe extern "system" fn enum_cb(hwnd: Hwnd, l_param: Lparam) -> i32 {
            let search = unsafe { &*(l_param as *const Search) };
            if hwnd == search.exclude {
                return 1;
            }
            let mut win_pid: u32 = 0;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut win_pid);
                if win_pid == search.pid && GetWindowTextLengthW(hwnd) > 0 {
                    ShowWindow(
                        hwnd,
                        if IsIconic(hwnd) != 0 {
                            SW_RESTORE
                        } else {
                            SW_SHOW
                        },
                    );
                    SetForegroundWindow(hwnd);
                }
            }
            1
        }
        let search = Search {
            pid: unsafe { GetCurrentProcessId() },
            exclude: exclude_hwnd,
        };
        unsafe {
            EnumWindows(
                enum_cb,
                (&search as *const Search).cast::<c_void>() as Lparam,
            );
        }
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn Shell_NotifyIconW(dw_message: u32, lp_data: *const NotifyIconDataW) -> i32;
    }

    const GWLP_USERDATA: i32 = -21;

    struct TrayCtx {
        tx: Sender<TrayAction>,
        egui_ctx: egui::Context,
        tray_hwnd: Hwnd,
    }

    impl TrayCtx {
        fn emit(&self, act: TrayAction) {
            let _ = self.tx.send(act);
            if matches!(act, TrayAction::RestoreWindow | TrayAction::Exit) {
                restore_process_windows(self.tray_hwnd);
            }
            self.egui_ctx.request_repaint();
        }
    }

    fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn build_tray_hicon(hinst: Hinstance) -> Hicon {
        let rgba = include_bytes!("../icons/icon-64.rgba");
        const W: usize = 64;
        const H: usize = 64;
        let mut bgra = vec![0u8; W * H * 4];
        let mut and_mask = vec![0u8; (W / 8) * H];
        for y in 0..H {
            for x in 0..W {
                let idx = (y * W + x) * 4;
                let (r, g, b, a) = (rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]);
                bgra[idx] = b;
                bgra[idx + 1] = g;
                bgra[idx + 2] = r;
                bgra[idx + 3] = a;
                if a < 128 {
                    and_mask[y * (W / 8) + (x / 8)] |= 1 << (7 - (x % 8));
                }
            }
        }
        unsafe {
            CreateIcon(
                hinst,
                W as i32,
                H as i32,
                1,
                32,
                and_mask.as_ptr(),
                bgra.as_ptr(),
            )
        }
    }

    unsafe fn show_context_menu(hwnd: Hwnd, state: &TrayCtx) {
        let menu = unsafe { CreatePopupMenu() };
        if menu == 0 {
            return;
        }
        let show_w = wide_null("Show Oxidite");
        let min_w = wide_null("Minimize in background");
        let startup_flags = if crate::startup::is_enabled() {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let startup_w = wide_null("Launch at startup");
        let exit_w = wide_null("Exit Oxidite");

        unsafe {
            AppendMenuW(menu, MF_STRING, ID_SHOW, show_w.as_ptr());
            AppendMenuW(menu, MF_STRING, ID_MINIMIZE_BG, min_w.as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, startup_flags, ID_STARTUP, startup_w.as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, ID_EXIT, exit_w.as_ptr());

            let mut pt = Point { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                pt.x,
                pt.y,
                0,
                hwnd,
                null(),
            ) as usize;
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);

            match cmd {
                ID_SHOW => state.emit(TrayAction::RestoreWindow),
                ID_MINIMIZE_BG => state.emit(TrayAction::MinimizeToTray),
                ID_STARTUP => state.emit(TrayAction::ToggleStartup),
                ID_EXIT => state.emit(TrayAction::Exit),
                _ => {}
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: Hwnd,
        msg: u32,
        w_param: Wparam,
        l_param: Lparam,
    ) -> Lresult {
        if msg == WM_TRAY_CALLBACK {
            let event_msg = (l_param as u32) & 0xFFFF;
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const TrayCtx;
            if !ptr.is_null() {
                let state = unsafe { &*ptr };
                match event_msg {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => state.emit(TrayAction::RestoreWindow),
                    WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { show_context_menu(hwnd, state) },
                    _ => {}
                }
            }
            return 0;
        }
        if msg == WM_CLOSE {
            unsafe {
                DestroyWindow(hwnd);
            }
            return 0;
        }
        if msg == WM_DESTROY {
            unsafe {
                PostQuitMessage(0);
            }
            return 0;
        }
        unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) }
    }

    pub struct TrayHandle {
        hwnd: Arc<AtomicIsize>,
        thread: Option<JoinHandle<()>>,
    }

    impl TrayHandle {
        pub fn spawn(tx: Sender<TrayAction>, egui_ctx: egui::Context) -> Option<Self> {
            let hwnd_cell = Arc::new(AtomicIsize::new(0));
            let hwnd_clone = Arc::clone(&hwnd_cell);
            let thread = thread::Builder::new()
                .name("oxidite-tray".to_string())
                .spawn(move || unsafe {
                    let hinst = GetModuleHandleW(null());
                    let class_name = wide_null("OxiditeTrayMsgClass");
                    let wc = WndClassExW {
                        cb_size: std::mem::size_of::<WndClassExW>() as u32,
                        style: 0,
                        lpfn_wnd_proc: wnd_proc,
                        cb_cls_extra: 0,
                        cb_wnd_extra: 0,
                        h_instance: hinst,
                        h_icon: 0,
                        h_cursor: 0,
                        hbr_background: 0,
                        lpsz_menu_name: null(),
                        lpsz_class_name: class_name.as_ptr(),
                        h_icon_sm: 0,
                    };
                    let _ = RegisterClassExW(&wc);
                    let hwnd = CreateWindowExW(
                        0,
                        class_name.as_ptr(),
                        class_name.as_ptr(),
                        WS_POPUP,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        hinst,
                        null(),
                    );
                    if hwnd == 0 {
                        return;
                    }
                    hwnd_clone.store(hwnd, Ordering::Release);
                    let ctx_box = Box::new(TrayCtx {
                        tx,
                        egui_ctx,
                        tray_hwnd: hwnd,
                    });
                    let ctx_ptr = Box::into_raw(ctx_box);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr as isize);

                    let hicon = build_tray_hicon(hinst);
                    let mut tip = [0u16; 128];
                    let tip_src: Vec<u16> = "Oxidite".encode_utf16().collect();
                    let n = tip_src.len().min(tip.len() - 1);
                    tip[..n].copy_from_slice(&tip_src[..n]);

                    let nid = NotifyIconDataW {
                        cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
                        h_wnd: hwnd,
                        u_id: 1,
                        u_flags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                        u_callback_message: WM_TRAY_CALLBACK,
                        h_icon: hicon,
                        sz_tip: tip,
                        dw_state: 0,
                        dw_state_mask: 0,
                        sz_info: [0; 256],
                        u_timeout_or_version: 0,
                        sz_info_title: [0; 64],
                        dw_info_flags: 0,
                        guid_item: [0; 16],
                        h_balloon_icon: 0,
                    };
                    let _ = Shell_NotifyIconW(NIM_ADD, &nid);

                    let mut msg = std::mem::zeroed::<Msg>();
                    while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }

                    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                    if hicon != 0 {
                        DestroyIcon(hicon);
                    }
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ctx_ptr));
                })
                .ok()?;

            Some(Self {
                hwnd: hwnd_cell,
                thread: Some(thread),
            })
        }
    }

    impl Drop for TrayHandle {
        fn drop(&mut self) {
            let hwnd = self.hwnd.load(Ordering::Acquire);
            if hwnd != 0 {
                unsafe {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }
}

pub struct SystemTray {
    rx: Receiver<TrayAction>,
    #[cfg(windows)]
    _handle: Option<platform::TrayHandle>,
}

impl SystemTray {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        #[cfg(windows)]
        let handle = platform::TrayHandle::spawn(tx, ctx.clone());
        #[cfg(not(windows))]
        let _ = (tx, ctx);
        Self {
            rx,
            #[cfg(windows)]
            _handle: handle,
        }
    }

    pub fn drain(&self) -> Vec<TrayAction> {
        let mut out = Vec::new();
        while let Ok(act) = self.rx.try_recv() {
            out.push(act);
        }
        out
    }
}
