use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;

use crate::config;
use crate::http::WinHttpClient;
use crate::win32::*;
use crate::{register_from_ui, unregister_all};

const ID_TXT_USER: usize = 101;
const ID_TXT_PASS: usize = 102;
const ID_CHK_SHOW: usize = 103;
const ID_BTN_REGISTER: usize = 104;
const ID_BTN_DEREGISTER: usize = 105;
const ID_BTN_TEST: usize = 106;

const TIMER_POLL: usize = 1;
const WM_APP_NET_STATE: u32 = WM_APP + 1;
const WM_APP_LOGIN_DONE: u32 = WM_APP + 2;

const NET_OFFLINE: usize = 0;
const NET_ONLINE: usize = 1;
const NET_PORTAL: usize = 2;

// Theme Palette (Night Edition)
const COL_BG: COLORREF = rgb(18, 17, 16);
const COL_SURFACE: COLORREF = rgb(26, 25, 23);
const COL_INPUT_BG: COLORREF = rgb(20, 19, 18);
const COL_BORDER: COLORREF = rgb(46, 44, 40);
const COL_TEXT: COLORREF = rgb(234, 230, 223);
const COL_MUTED: COLORREF = rgb(142, 138, 130);
const COL_ACCENT: COLORREF = rgb(217, 83, 47);
const COL_ACCENT_DOWN: COLORREF = rgb(186, 68, 36);
const COL_GREEN: COLORREF = rgb(52, 211, 153);
const COL_GREEN_BG: COLORREF = rgb(22, 45, 34);
const COL_RED: COLORREF = rgb(248, 113, 113);
const COL_PILL_IDLE_BG: COLORREF = rgb(35, 33, 30);
const COL_PILL_BUSY_BG: COLORREF = rgb(43, 34, 26);
const COL_FOOTER: COLORREF = rgb(90, 86, 80);

static NET_CHECK_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static AUTH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct GdiAssets {
    br_bg: HBRUSH,
    br_surface: HBRUSH,
    br_input_bg: HBRUSH,
    br_border: HBRUSH,
    br_accent: HBRUSH,
    br_accent_down: HBRUSH,
    br_green_bg: HBRUSH,
    br_pill_idle: HBRUSH,
    br_pill_busy: HBRUSH,
    pen_border: HPEN,
    font_brand: HFONT,
    font_input: HFONT,
    font_body: HFONT,
    font_btn_bold: HFONT,
    font_sub: HFONT,
    font_small: HFONT,
    font_section: HFONT,
    font_label: HFONT,
}

unsafe impl Send for GdiAssets {}

impl GdiAssets {
    fn create(dpi: i32) -> Self {
        unsafe {
            Self {
                br_bg: CreateSolidBrush(COL_BG),
                br_surface: CreateSolidBrush(COL_SURFACE),
                br_input_bg: CreateSolidBrush(COL_INPUT_BG),
                br_border: CreateSolidBrush(COL_BORDER),
                br_accent: CreateSolidBrush(COL_ACCENT),
                br_accent_down: CreateSolidBrush(COL_ACCENT_DOWN),
                br_green_bg: CreateSolidBrush(COL_GREEN_BG),
                br_pill_idle: CreateSolidBrush(COL_PILL_IDLE_BG),
                br_pill_busy: CreateSolidBrush(COL_PILL_BUSY_BG),
                pen_border: CreatePen(PS_SOLID, 1, COL_BORDER),
                font_brand: make_font(13.0, dpi, true),
                font_input: make_font(10.5, dpi, false),
                font_body: make_font(9.0, dpi, false),
                font_btn_bold: make_font(9.0, dpi, true),
                font_sub: make_font(9.0, dpi, false),
                font_small: make_font(8.25, dpi, false),
                font_section: make_font(8.0, dpi, true),
                font_label: make_font(7.5, dpi, true),
            }
        }
    }

    fn destroy(&mut self) {
        unsafe {
            for h in [
                self.br_bg,
                self.br_surface,
                self.br_input_bg,
                self.br_border,
                self.br_accent,
                self.br_accent_down,
                self.br_green_bg,
                self.br_pill_idle,
                self.br_pill_busy,
                self.pen_border,
                self.font_brand,
                self.font_input,
                self.font_body,
                self.font_btn_bold,
                self.font_sub,
                self.font_small,
                self.font_section,
                self.font_label,
            ] {
                if !h.is_null() {
                    DeleteObject(h);
                }
            }
        }
    }
}

struct UiState {
    dpi: i32,
    txt_user: HWND,
    txt_pass: HWND,
    chk_show: HWND,
    show_password: bool,
    sub_text: String,
    pill_text: String,
    pill_fg: COLORREF,
    pill_bg: COLORREF,
    status_text: String,
    status_fg: COLORREF,
    pending_login: Option<(String, bool)>,
    gdi: Option<GdiAssets>,
}

unsafe impl Send for UiState {}

static UI_STATE: OnceLock<Mutex<UiState>> = OnceLock::new();

fn state() -> &'static Mutex<UiState> {
    UI_STATE.get_or_init(|| {
        Mutex::new(UiState {
            dpi: 96,
            txt_user: ptr::null_mut(),
            txt_pass: ptr::null_mut(),
            chk_show: ptr::null_mut(),
            show_password: false,
            sub_text: "Central University of Rajasthan".to_string(),
            pill_text: "○ CHECKING".to_string(),
            pill_fg: COL_MUTED,
            pill_bg: COL_PILL_IDLE_BG,
            status_text: "Initializing connection check...".to_string(),
            status_fg: COL_MUTED,
            pending_login: None,
            gdi: None,
        })
    })
}

fn s(px: i32, dpi: i32) -> i32 {
    (px * dpi + 48) / 96
}

fn make_font(pt: f32, dpi: i32, bold: bool) -> HFONT {
    let height = -((pt * (dpi as f32) / 72.0).round() as i32);
    let face = to_wide("Segoe UI");
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            if bold { FW_BOLD } else { FW_NORMAL },
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            CLEARTYPE_QUALITY,
            0,
            face.as_ptr(),
        )
    }
}

fn enable_dpi_awareness() {
    unsafe {
        let shcore = LoadLibraryW(to_wide("shcore.dll").as_ptr());
        if !shcore.is_null() {
            let proc = GetProcAddress(shcore, b"SetProcessDpiAwareness\0".as_ptr());
            if !proc.is_null() {
                let func: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(proc);
                if func(2) == 0 {
                    return;
                }
            }
        }
        SetProcessDPIAware();
    }
}

fn enable_dark_titlebar(hwnd: HWND) {
    unsafe {
        let dark: BOOL = 1;
        if DwmSetWindowAttribute(
            hwnd,
            20,
            &dark as *const BOOL as *const c_void,
            size_of::<BOOL>() as DWORD,
        ) != 0
        {
            DwmSetWindowAttribute(
                hwnd,
                19,
                &dark as *const BOOL as *const c_void,
                size_of::<BOOL>() as DWORD,
            );
        }
    }
}

fn get_window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn set_window_text(hwnd: HWND, text: &str) {
    let w = to_wide(text);
    unsafe {
        SetWindowTextW(hwnd, w.as_ptr());
    }
}

fn msg_box(hwnd: HWND, text: &str, title: &str, flags: u32) {
    let t = to_wide(text);
    let c = to_wide(title);
    unsafe {
        MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_OK | flags);
    }
}

fn load_saved_credentials_into_ui(txt_user: HWND, txt_pass: HWND) {
    let boot_cfg = config::program_data_dir().join("config.json");
    let creds = config::load_credentials_from(None)
        .or_else(|| config::load_credentials_from(Some(&boot_cfg)));
    if let Some((u, p)) = creds {
        set_window_text(txt_user, &u);
        set_window_text(txt_pass, &p);
    } else {
        set_window_text(txt_user, "");
        set_window_text(txt_pass, "");
    }
}

fn trigger_network_refresh(hwnd: HWND, auto_login_if_expired: bool) {
    if NET_CHECK_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    let hwnd_raw = hwnd as usize;
    thread::spawn(move || {
        let code = match WinHttpClient::new() {
            Ok(client) => {
                if client.is_online() {
                    NET_ONLINE
                } else if client.is_portal_reachable() {
                    NET_PORTAL
                } else {
                    NET_OFFLINE
                }
            }
            Err(_) => NET_OFFLINE,
        };
        NET_CHECK_IN_FLIGHT.store(false, Ordering::Release);
        unsafe {
            PostMessageW(
                hwnd_raw as HWND,
                WM_APP_NET_STATE,
                code,
                if auto_login_if_expired { 1 } else { 0 },
            );
        }
    });
}

fn trigger_auto_login(hwnd: HWND, user: String, pass: String, show_popup: bool) {
    if AUTH_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    {
        let mut st = state().lock().unwrap();
        st.pill_text = "⚡ CONNECTING".to_string();
        st.pill_fg = COL_ACCENT;
        st.pill_bg = COL_PILL_BUSY_BG;
        st.status_text = "Authenticating with CURAJ gateway...".to_string();
        st.status_fg = COL_ACCENT;
    }
    unsafe {
        InvalidateRect(hwnd, ptr::null(), FALSE);
    }

    let hwnd_raw = hwnd as usize;
    thread::spawn(move || {
        let res = match WinHttpClient::new() {
            Ok(client) => client.perform_login(&user, &pass),
            Err(e) => format!("ERROR: {e}"),
        };
        {
            let mut st = state().lock().unwrap();
            st.pending_login = Some((res, show_popup));
        }
        AUTH_IN_FLIGHT.store(false, Ordering::Release);
        unsafe {
            PostMessageW(hwnd_raw as HWND, WM_APP_LOGIN_DONE, 0, 0);
        }
    });
}

unsafe fn draw_text_rect(
    hdc: HDC,
    font: HFONT,
    color: COLORREF,
    text: &str,
    mut rc: RECT,
    flags: u32,
) {
    SelectObject(hdc, font);
    SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT);
    let w: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(hdc, w.as_ptr(), w.len() as i32, &mut rc, flags | DT_NOPREFIX);
}

unsafe fn paint_window(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc_win = BeginPaint(hwnd, &mut ps);
    let mut rc_client: RECT = zeroed();
    GetClientRect(hwnd, &mut rc_client);

    let cw = rc_client.right - rc_client.left;
    let ch = rc_client.bottom - rc_client.top;
    let hdc = CreateCompatibleDC(hdc_win);
    let bmp = CreateCompatibleBitmap(hdc_win, cw, ch);
    let old_bmp = SelectObject(hdc, bmp);

    {
        let st = state().lock().unwrap();
        let dpi = st.dpi;
        if let Some(ref gdi) = st.gdi {
            // Main background
            FillRect(hdc, &rc_client, gdi.br_bg);

            // Header surface
            let header_h = s(76, dpi);
            let rc_hdr = RECT {
                left: 0,
                top: 0,
                right: cw,
                bottom: header_h,
            };
            FillRect(hdc, &rc_hdr, gdi.br_surface);
            SelectObject(hdc, gdi.pen_border);
            MoveToEx(hdc, 0, header_h - 1, ptr::null_mut());
            LineTo(hdc, cw, header_h - 1);

            // Terracotta dot
            let dot_br = gdi.br_accent;
            let old_br = SelectObject(hdc, dot_br);
            let dot_pen = CreatePen(PS_SOLID, 1, COL_ACCENT);
            let old_pen = SelectObject(hdc, dot_pen);
            Ellipse(
                hdc,
                s(20, dpi),
                s(21, dpi),
                s(30, dpi),
                s(31, dpi),
            );
            SelectObject(hdc, old_pen);
            SelectObject(hdc, old_br);
            DeleteObject(dot_pen);

            // Brand & subtitle
            draw_text_rect(
                hdc,
                gdi.font_brand,
                COL_TEXT,
                "campus.connect",
                RECT {
                    left: s(40, dpi),
                    top: s(14, dpi),
                    right: s(316, dpi),
                    bottom: s(38, dpi),
                },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            draw_text_rect(
                hdc,
                gdi.font_sub,
                COL_MUTED,
                &st.sub_text,
                RECT {
                    left: s(42, dpi),
                    top: s(40, dpi),
                    right: s(316, dpi),
                    bottom: s(60, dpi),
                },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            // Status pill
            let rc_pill = RECT {
                left: s(324, dpi),
                top: s(22, dpi),
                right: s(436, dpi),
                bottom: s(48, dpi),
            };
            let pill_br = CreateSolidBrush(st.pill_bg);
            FillRect(hdc, &rc_pill, pill_br);
            DeleteObject(pill_br);
            draw_text_rect(
                hdc,
                gdi.font_section,
                st.pill_fg,
                &st.pill_text,
                rc_pill,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            // Section 01
            draw_text_rect(
                hdc,
                gdi.font_section,
                COL_ACCENT,
                "01 • CREDENTIALS",
                RECT {
                    left: s(24, dpi),
                    top: s(92, dpi),
                    right: s(260, dpi),
                    bottom: s(110, dpi),
                },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );

            let rc_card1 = RECT {
                left: s(24, dpi),
                top: s(116, dpi),
                right: s(436, dpi),
                bottom: s(282, dpi),
            };
            FillRect(hdc, &rc_card1, gdi.br_surface);
            FrameRect(hdc, &rc_card1, gdi.br_border);

            draw_text_rect(
                hdc,
                gdi.font_label,
                COL_MUTED,
                "MOBILE NUMBER (10 DIGITS)",
                RECT {
                    left: s(40, dpi),
                    top: s(128, dpi),
                    right: s(420, dpi),
                    bottom: s(144, dpi),
                },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );

            let rc_u_box = RECT {
                left: s(40, dpi),
                top: s(147, dpi),
                right: s(420, dpi),
                bottom: s(175, dpi),
            };
            FillRect(hdc, &rc_u_box, gdi.br_input_bg);
            FrameRect(hdc, &rc_u_box, gdi.br_border);

            draw_text_rect(
                hdc,
                gdi.font_label,
                COL_MUTED,
                "WI-FI PASSWORD",
                RECT {
                    left: s(40, dpi),
                    top: s(186, dpi),
                    right: s(420, dpi),
                    bottom: s(202, dpi),
                },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );

            let rc_p_box = RECT {
                left: s(40, dpi),
                top: s(205, dpi),
                right: s(420, dpi),
                bottom: s(233, dpi),
            };
            FillRect(hdc, &rc_p_box, gdi.br_input_bg);
            FrameRect(hdc, &rc_p_box, gdi.br_border);

            // Section 02
            draw_text_rect(
                hdc,
                gdi.font_section,
                COL_ACCENT,
                "02 • AUTOMATION ACTIONS",
                RECT {
                    left: s(24, dpi),
                    top: s(296, dpi),
                    right: s(300, dpi),
                    bottom: s(314, dpi),
                },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );

            let rc_card2 = RECT {
                left: s(24, dpi),
                top: s(320, dpi),
                right: s(436, dpi),
                bottom: s(424, dpi),
            };
            FillRect(hdc, &rc_card2, gdi.br_surface);
            FrameRect(hdc, &rc_card2, gdi.br_border);

            // Bottom status text
            draw_text_rect(
                hdc,
                gdi.font_body,
                st.status_fg,
                &st.status_text,
                RECT {
                    left: s(24, dpi),
                    top: s(438, dpi),
                    right: s(436, dpi),
                    bottom: s(474, dpi),
                },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            // Footer
            draw_text_rect(
                hdc,
                gdi.font_small,
                COL_FOOTER,
                "100% Pure Rust • Open Source",
                RECT {
                    left: s(24, dpi),
                    top: s(496, dpi),
                    right: s(436, dpi),
                    bottom: s(520, dpi),
                },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }

    BitBlt(hdc_win, 0, 0, cw, ch, hdc, 0, 0, SRCCOPY);
    SelectObject(hdc, old_bmp);
    DeleteObject(bmp);
    DeleteDC(hdc);
    EndPaint(hwnd, &ps);
}

unsafe fn draw_owner_item(dis: &DRAWITEMSTRUCT) {
    let st = state().lock().unwrap();
    let dpi = st.dpi;
    let Some(ref gdi) = st.gdi else {
        return;
    };
    let pressed = (dis.item_state & ODS_SELECTED) != 0;
    let hdc = dis.hdc;
    let rc = dis.rc_item;

    match dis.ctl_id as usize {
        ID_CHK_SHOW => {
            FillRect(hdc, &rc, gdi.br_surface);
            let box_sz = s(14, dpi);
            let top = rc.top + ((rc.bottom - rc.top) - box_sz) / 2;
            let rc_box = RECT {
                left: rc.left,
                top,
                right: rc.left + box_sz,
                bottom: top + box_sz,
            };
            FillRect(
                hdc,
                &rc_box,
                if st.show_password {
                    gdi.br_accent
                } else {
                    gdi.br_input_bg
                },
            );
            FrameRect(hdc, &rc_box, gdi.br_border);

            if st.show_password {
                draw_text_rect(
                    hdc,
                    gdi.font_label,
                    rgb(255, 255, 255),
                    "✓",
                    rc_box,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }

            draw_text_rect(
                hdc,
                gdi.font_small,
                COL_MUTED,
                "Show password",
                RECT {
                    left: rc_box.right + s(8, dpi),
                    top: rc.top,
                    right: rc.right,
                    bottom: rc.bottom,
                },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
        }
        ID_BTN_REGISTER => {
            FillRect(
                hdc,
                &rc,
                if pressed {
                    gdi.br_accent_down
                } else {
                    gdi.br_accent
                },
            );
            draw_text_rect(
                hdc,
                gdi.font_btn_bold,
                rgb(255, 255, 255),
                "Register Auto-Login",
                rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
        ID_BTN_DEREGISTER => {
            FillRect(
                hdc,
                &rc,
                if pressed { gdi.br_surface } else { gdi.br_input_bg },
            );
            FrameRect(hdc, &rc, gdi.br_border);
            draw_text_rect(
                hdc,
                gdi.font_body,
                COL_MUTED,
                "Deregister & Delete",
                rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
        ID_BTN_TEST => {
            FillRect(
                hdc,
                &rc,
                if pressed { gdi.br_input_bg } else { gdi.br_surface },
            );
            FrameRect(hdc, &rc, gdi.br_border);
            draw_text_rect(
                hdc,
                gdi.font_small,
                COL_TEXT,
                "Test Connection / Reconnect Now",
                rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
        _ => {}
    }

    if (dis.item_state & ODS_FOCUS) != 0 && dis.ctl_id as usize != ID_CHK_SHOW {
        let rc_in = RECT {
            left: rc.left + 2,
            top: rc.top + 2,
            right: rc.right - 2,
            bottom: rc.bottom - 2,
        };
        FrameRect(hdc, &rc_in, gdi.br_border);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    w_param: usize,
    l_param: isize,
) -> isize {
    match msg {
        WM_CREATE => {
            let hdc = GetDC(hwnd);
            let dpi = if !hdc.is_null() {
                let d = GetDeviceCaps(hdc, LOGPIXELSX);
                ReleaseDC(hwnd, hdc);
                if d > 0 { d } else { 96 }
            } else {
                96
            };

            let h_inst = GetModuleHandleW(ptr::null());
            let edit_cls = to_wide("EDIT");
            let btn_cls = to_wide("BUTTON");

            let txt_user = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL | ES_NUMBER,
                s(46, dpi),
                s(151, dpi),
                s(368, dpi),
                s(20, dpi),
                hwnd,
                ID_TXT_USER as HANDLE,
                h_inst,
                ptr::null(),
            );
            SendMessageW(txt_user, EM_LIMITTEXT, 10, 0);

            let txt_pass = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL | ES_PASSWORD,
                s(46, dpi),
                s(209, dpi),
                s(368, dpi),
                s(20, dpi),
                hwnd,
                ID_TXT_PASS as HANDLE,
                h_inst,
                ptr::null(),
            );

            let chk_show = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                s(40, dpi),
                s(246, dpi),
                s(140, dpi),
                s(22, dpi),
                hwnd,
                ID_CHK_SHOW as HANDLE,
                h_inst,
                ptr::null(),
            );

            let btn_reg = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                s(40, dpi),
                s(334, dpi),
                s(184, dpi),
                s(38, dpi),
                hwnd,
                ID_BTN_REGISTER as HANDLE,
                h_inst,
                ptr::null(),
            );

            let btn_dereg = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                s(236, dpi),
                s(334, dpi),
                s(184, dpi),
                s(38, dpi),
                hwnd,
                ID_BTN_DEREGISTER as HANDLE,
                h_inst,
                ptr::null(),
            );

            let btn_test = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                s(40, dpi),
                s(380, dpi),
                s(380, dpi),
                s(32, dpi),
                hwnd,
                ID_BTN_TEST as HANDLE,
                h_inst,
                ptr::null(),
            );

            let gdi = GdiAssets::create(dpi);
            SendMessageW(txt_user, WM_SETFONT, gdi.font_input as usize, 1);
            SendMessageW(txt_pass, WM_SETFONT, gdi.font_input as usize, 1);
            let _ = (btn_reg, btn_dereg, btn_test);

            {
                let mut st = state().lock().unwrap();
                st.dpi = dpi;
                st.txt_user = txt_user;
                st.txt_pass = txt_pass;
                st.chk_show = chk_show;
                st.gdi = Some(gdi);
            }

            load_saved_credentials_into_ui(txt_user, txt_pass);
            SetTimer(hwnd, TIMER_POLL, 3500, ptr::null());
            trigger_network_refresh(hwnd, true);
            SetFocus(txt_user);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_window(hwnd);
            0
        }
        WM_CTLCOLOREDIT => {
            let hdc = w_param as HDC;
            SetTextColor(hdc, COL_TEXT);
            SetBkColor(hdc, COL_INPUT_BG);
            let st = state().lock().unwrap();
            if let Some(ref gdi) = st.gdi {
                gdi.br_input_bg as isize
            } else {
                0
            }
        }
        WM_DRAWITEM => {
            if l_param != 0 {
                let dis = &*(l_param as *const DRAWITEMSTRUCT);
                draw_owner_item(dis);
                1
            } else {
                0
            }
        }
        WM_COMMAND => {
            let id = w_param & 0xFFFF;
            match id {
                ID_CHK_SHOW => {
                    let (txt_pass, chk_show, show) = {
                        let mut st = state().lock().unwrap();
                        st.show_password = !st.show_password;
                        (st.txt_pass, st.chk_show, st.show_password)
                    };
                    SendMessageW(
                        txt_pass,
                        EM_SETPASSWORDCHAR,
                        if show { 0 } else { 0x25CF }, // '●'
                        0,
                    );
                    InvalidateRect(txt_pass, ptr::null(), TRUE);
                    InvalidateRect(chk_show, ptr::null(), TRUE);
                }
                ID_BTN_REGISTER => {
                    let (txt_user, txt_pass) = {
                        let st = state().lock().unwrap();
                        (st.txt_user, st.txt_pass)
                    };
                    let user = get_window_text(txt_user).trim().to_string();
                    let pass = get_window_text(txt_pass);
                    if user.is_empty() || pass.is_empty() {
                        msg_box(
                            hwnd,
                            "Please enter both Mobile Number and Wi-Fi Password.",
                            "Credentials Required",
                            MB_ICONWARNING,
                        );
                        return 0;
                    }

                    match register_from_ui(&user, &pass) {
                        Ok(_mode) => {
                            {
                                let mut st = state().lock().unwrap();
                                st.status_text =
                                    "✓ Registered successfully! Silent Rust daemon is active."
                                        .to_string();
                                st.status_fg = COL_GREEN;
                            }
                            InvalidateRect(hwnd, ptr::null(), FALSE);
                            trigger_auto_login(hwnd, user, pass, false);
                            msg_box(
                                hwnd,
                                "Auto-Login is now active!\n\nYour PC will automatically authenticate to 'CURAJ CAMPUS CONNECT' whenever you connect.",
                                "Campus Connect",
                                MB_ICONINFORMATION,
                            );
                        }
                        Err(e) => {
                            msg_box(
                                hwnd,
                                &format!("Could not save auto-login setting:\n{e}"),
                                "Error",
                                MB_ICONERROR,
                            );
                        }
                    }
                }
                ID_BTN_DEREGISTER => {
                    let (txt_user, txt_pass) = {
                        let st = state().lock().unwrap();
                        (st.txt_user, st.txt_pass)
                    };
                    let _ = unregister_all();
                    set_window_text(txt_user, "");
                    set_window_text(txt_pass, "");
                    {
                        let mut st = state().lock().unwrap();
                        st.status_text = "Auto-login deregistered & credentials deleted.".to_string();
                        st.status_fg = COL_RED;
                    }
                    InvalidateRect(hwnd, ptr::null(), FALSE);
                    trigger_network_refresh(hwnd, false);
                    msg_box(
                        hwnd,
                        "Campus Connect has been completely deregistered.\n\nSaved credentials and startup tasks have been deleted.",
                        "Deregistered",
                        MB_ICONINFORMATION,
                    );
                }
                ID_BTN_TEST => {
                    let (txt_user, txt_pass) = {
                        let st = state().lock().unwrap();
                        (st.txt_user, st.txt_pass)
                    };
                    let user = get_window_text(txt_user).trim().to_string();
                    let pass = get_window_text(txt_pass);
                    if user.is_empty() || pass.is_empty() {
                        msg_box(
                            hwnd,
                            "Please enter credentials first.",
                            "Notice",
                            MB_ICONWARNING,
                        );
                        return 0;
                    }
                    trigger_auto_login(hwnd, user, pass, true);
                }
                _ => {}
            }
            0
        }
        WM_TIMER => {
            if w_param == TIMER_POLL {
                trigger_network_refresh(hwnd, true);
            }
            0
        }
        WM_APP_NET_STATE => {
            let auto_login = l_param != 0;
            let auth_busy = AUTH_IN_FLIGHT.load(Ordering::Acquire);
            let mut should_login: Option<(String, String)> = None;
            {
                let mut st = state().lock().unwrap();
                match w_param {
                    NET_ONLINE => {
                        st.pill_text = "● ONLINE".to_string();
                        st.pill_fg = COL_GREEN;
                        st.pill_bg = COL_GREEN_BG;
                        if !auth_busy {
                            st.status_text = "✓ Internet connection verified and active.".to_string();
                            st.status_fg = COL_GREEN;
                        }
                    }
                    NET_PORTAL => {
                        st.pill_text = "● LOGIN NEEDED".to_string();
                        st.pill_fg = rgb(255, 255, 255);
                        st.pill_bg = COL_ACCENT;
                        if !auth_busy {
                            st.status_text =
                                "⚠ Action Needed: CURAJ Wi-Fi session expired or inactive."
                                    .to_string();
                            st.status_fg = COL_ACCENT;
                            if auto_login {
                                let u = get_window_text(st.txt_user).trim().to_string();
                                let p = get_window_text(st.txt_pass);
                                if !u.is_empty() && !p.is_empty() {
                                    should_login = Some((u, p));
                                }
                            }
                        }
                    }
                    _ => {
                        st.pill_text = "○ NO WI-FI".to_string();
                        st.pill_fg = COL_MUTED;
                        st.pill_bg = COL_PILL_IDLE_BG;
                        if !auth_busy {
                            st.status_text = "Not connected to CURAJ network gateway.".to_string();
                            st.status_fg = COL_MUTED;
                        }
                    }
                }
            }
            InvalidateRect(hwnd, ptr::null(), FALSE);
            if let Some((u, p)) = should_login {
                trigger_auto_login(hwnd, u, p, false);
            }
            0
        }
        WM_APP_LOGIN_DONE => {
            let result = {
                let mut st = state().lock().unwrap();
                st.pending_login.take()
            };
            if let Some((res, show_popup)) = result {
                if res == "SUCCESS" {
                    {
                        let mut st = state().lock().unwrap();
                        st.pill_text = "● ONLINE".to_string();
                        st.pill_fg = COL_GREEN;
                        st.pill_bg = COL_GREEN_BG;
                        st.status_text = "✓ Login successful! Campus internet active.".to_string();
                        st.status_fg = COL_GREEN;
                    }
                    InvalidateRect(hwnd, ptr::null(), FALSE);
                    if show_popup {
                        msg_box(
                            hwnd,
                            "Login successful! You are connected to campus internet.",
                            "Connected",
                            MB_ICONINFORMATION,
                        );
                    }
                } else {
                    {
                        let mut st = state().lock().unwrap();
                        st.status_text = res.clone();
                        st.status_fg = COL_RED;
                    }
                    InvalidateRect(hwnd, ptr::null(), FALSE);
                    if show_popup {
                        msg_box(
                            hwnd,
                            &format!("Gateway response: {res}"),
                            "Gateway Status",
                            MB_ICONWARNING,
                        );
                    }
                    trigger_network_refresh(hwnd, false);
                }
            }
            0
        }
        WM_CLOSE => {
            KillTimer(hwnd, TIMER_POLL);
            DefWindowProcW(hwnd, msg, w_param, l_param)
        }
        WM_DESTROY => {
            {
                let mut st = state().lock().unwrap();
                if let Some(ref mut gdi) = st.gdi {
                    gdi.destroy();
                }
                st.gdi = None;
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

pub fn run_gui() {
    enable_dpi_awareness();

    unsafe {
        let h_inst = GetModuleHandleW(ptr::null());
        let cls_name = to_wide("CurajCampusConnectWin32");
        let title = to_wide("Campus Connect • CURAJ");

        let icon = LoadIconW(h_inst, 1 as *const u16);
        let cursor = LoadCursorW(ptr::null_mut(), IDC_ARROW as *const u16);

        let wc = WNDCLASSEXW {
            cb_size: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfn_wnd_proc: Some(wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: h_inst,
            h_icon: icon,
            h_cursor: cursor,
            hbr_background: ptr::null_mut(),
            lpsz_menu_name: ptr::null(),
            lpsz_class_name: cls_name.as_ptr(),
            h_icon_sm: icon,
        };
        if RegisterClassExW(&wc) == 0 {
            return;
        }

        // Compute DPI-scaled window size centered on screen
        let screen_hdc = GetDC(ptr::null_mut());
        let dpi = if !screen_hdc.is_null() {
            let d = GetDeviceCaps(screen_hdc, LOGPIXELSX);
            ReleaseDC(ptr::null_mut(), screen_hdc);
            if d > 0 { d } else { 96 }
        } else {
            96
        };

        let style = WS_OVERLAPPEDWINDOW & !(WS_THICKFRAME | WS_MAXIMIZEBOX);
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: s(460, dpi),
            bottom: s(540, dpi),
        };
        AdjustWindowRectEx(&mut rc, style, FALSE, 0);
        let win_w = rc.right - rc.left;
        let win_h = rc.bottom - rc.top;
        let scr_w = GetSystemMetrics(SM_CXSCREEN);
        let scr_h = GetSystemMetrics(SM_CYSCREEN);
        let x = ((scr_w - win_w) / 2).max(0);
        let y = ((scr_h - win_h) / 2).max(0);

        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            title.as_ptr(),
            style,
            x,
            y,
            win_w,
            win_h,
            ptr::null_mut(),
            ptr::null_mut(),
            h_inst,
            ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }

        enable_dark_titlebar(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
