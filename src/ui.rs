//! 화면에 보이는 것: 아래쪽 안내 막대, 드래그 옆 정리 버튼, 떠 있는 말하기 버튼
use crate::{post, util::wide, WM_BUTTON, WM_TALK, WM_TALK_MENU, WM_TALK_MOVED};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::{cell::{Cell, RefCell}, mem::{size_of, zeroed}, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::*, Input::KeyboardAndMouse::{ReleaseCapture, SetCapture}, WindowsAndMessaging::*},
};

const DARK: COLORREF = 0x2B2521; // BGR
const BLUE: COLORREF = 0xDB5B3B;
const RED: COLORREF = 0x3B3BD9;
const WHITE: COLORREF = 0xFFFFFF;

static OVERLAY: AtomicIsize = AtomicIsize::new(0);
static BUTTON: AtomicIsize = AtomicIsize::new(0);
static WHOLE: AtomicBool = AtomicBool::new(false); // 버튼이 입력창 전체를 정리하는지
static TALK: AtomicIsize = AtomicIsize::new(0);
static TALKING: AtomicBool = AtomicBool::new(false);
static BUTTON_ON: AtomicBool = AtomicBool::new(false);

thread_local! {
    static TEXT: RefCell<String> = const { RefCell::new(String::new()) };
    static LEVEL: Cell<Option<u32>> = const { Cell::new(None) };
    /// 말하기 버튼을 누른 지점과 그때 버튼 위치, 움직였는지
    static GRAB: Cell<Option<(POINT, POINT, bool)>> = const { Cell::new(None) };
    static DPI: Cell<i32> = const { Cell::new(96) };
}

pub fn px(n: i32) -> i32 {
    n * DPI.get() / 96
}

pub fn font(size: i32, weight: i32) -> HFONT {
    let mut f: LOGFONTW = unsafe { zeroed() };
    f.lfHeight = -px(size);
    f.lfWeight = weight;
    f.lfCharSet = DEFAULT_CHARSET;
    f.lfQuality = CLEARTYPE_QUALITY;
    let name = wide("Malgun Gothic");
    f.lfFaceName[..name.len()].copy_from_slice(&name);
    unsafe { CreateFontIndirectW(&f) }
}

pub fn work_area(m: HMONITOR) -> RECT {
    unsafe {
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(m, &mut mi);
        let (mut x, mut y) = (96, 96);
        GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        DPI.set(x as i32);
        mi.rcWork
    }
}

pub fn init() {
    unsafe {
        let inst = GetModuleHandleW(null());
        let make = |name: &str, proc: WNDPROC, cursor: *const u16, ex: u32| {
            let n = wide(name);
            let mut wc: WNDCLASSW = zeroed();
            wc.lpfnWndProc = proc;
            wc.hInstance = inst;
            wc.lpszClassName = n.as_ptr();
            wc.hCursor = LoadCursorW(null_mut(), cursor);
            RegisterClassW(&wc);
            // NOACTIVATE: 눌러도 원래 창의 선택 영역이 풀리지 않는다
            let h = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | ex, n.as_ptr(), null(), WS_POPUP, 0, 0, 10, 10, null_mut(), null_mut(), inst, null());
            SetLayeredWindowAttributes(h, 0, 242, LWA_ALPHA);
            h as isize
        };
        OVERLAY.store(make("MalDadumBar", Some(overlay_proc), IDC_ARROW, WS_EX_TRANSPARENT), Relaxed);
        BUTTON.store(make("MalDadumButton", Some(button_proc), IDC_HAND, 0), Relaxed);
        TALK.store(make("MalDadumTalk", Some(talk_proc), IDC_HAND, 0), Relaxed);
    }
}

fn place(h: HWND, x: i32, y: i32, w: i32, ht: i32, round: i32) {
    unsafe {
        let mut old: RECT = zeroed();
        GetWindowRect(h, &mut old);
        if old.right - old.left != w || old.bottom - old.top != ht {
            SetWindowRgn(h, CreateRoundRectRgn(0, 0, w + 1, ht + 1, round, round), 0);
        }
        SetWindowPos(h, HWND_TOPMOST, x, y, w, ht, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        InvalidateRect(h, null(), 0);
    }
}

pub fn show_overlay(text: &str, level: Option<u32>) {
    let h = OVERLAY.load(Relaxed) as HWND;
    TEXT.set(text.to_string());
    LEVEL.set(level);
    unsafe {
        let wa = work_area(MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY));
        let dc = GetDC(h);
        let f = font(15, 400);
        let old = SelectObject(dc, f);
        let mut r = RECT { left: 0, top: 0, right: wa.right - wa.left - px(80), bottom: 0 };
        let w16 = wide(text);
        DrawTextW(dc, w16.as_ptr(), -1, &mut r, DT_CALCRECT | DT_CENTER | DT_NOPREFIX);
        SelectObject(dc, old);
        DeleteObject(f);
        ReleaseDC(h, dc);
        let bar = if level.is_some() { px(8) } else { 0 };
        let (w, ht) = (r.right + px(40), r.bottom + px(22) + bar);
        place(h, (wa.left + wa.right - w) / 2, wa.bottom - ht - px(28), w, ht, px(20));
    }
}

pub fn hide_overlay() {
    unsafe { ShowWindow(OVERLAY.load(Relaxed) as HWND, SW_HIDE) };
}

unsafe extern "system" fn overlay_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let screen = BeginPaint(h, &mut ps);
            let mut r: RECT = zeroed();
            GetClientRect(h, &mut r);
            // 0.1초마다 다시 그리므로 메모리에 먼저 그려 깜빡임을 막는다
            let dc = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, r.right, r.bottom);
            let old_bmp = SelectObject(dc, bmp);
            fill(dc, &r, DARK);
            let mut t = RECT { left: 0, top: px(11), right: r.right, bottom: r.bottom };
            draw_text(dc, &TEXT.with_borrow(|s| s.clone()), &mut t, 15, 400, DT_CENTER);
            if let Some(v) = LEVEL.get() {
                let full = r.right - px(40);
                let len = (full as f32 * (v as f32 / 12000.0).sqrt().min(1.0)) as i32;
                let y = r.bottom - px(13);
                fill(dc, &RECT { left: px(20), top: y, right: px(20) + full, bottom: y + px(3) }, 0x4A423C);
                fill(dc, &RECT { left: px(20), top: y, right: px(20) + len, bottom: y + px(3) }, 0x7ED957);
            }
            BitBlt(screen, 0, 0, r.right, r.bottom, dc, 0, 0, SRCCOPY);
            SelectObject(dc, old_bmp);
            DeleteObject(bmp);
            DeleteDC(dc);
            EndPaint(h, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        _ => DefWindowProcW(h, msg, w, l),
    }
}

unsafe fn fill(dc: HDC, r: &RECT, c: COLORREF) {
    let b = CreateSolidBrush(c);
    FillRect(dc, r, b);
    DeleteObject(b);
}

unsafe fn draw_text(dc: HDC, s: &str, r: &mut RECT, size: i32, weight: i32, flags: DRAW_TEXT_FORMAT) {
    let f = font(size, weight);
    let old = SelectObject(dc, f);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, WHITE);
    DrawTextW(dc, wide(s).as_ptr(), -1, r, flags | DT_NOPREFIX);
    SelectObject(dc, old);
    DeleteObject(f);
}

// ── 정리 버튼 ─────────────────────────────────────────────────

pub fn show_button(x: i32, y: i32, whole: bool) {
    WHOLE.store(whole, Relaxed);
    unsafe {
        let wa = work_area(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST));
        let (w, h) = (px(if whole { 92 } else { 54 }), px(30));
        let bx = (x + px(10)).min(wa.right - w - px(4)).max(wa.left);
        // 아래에 자리가 없으면 마우스 위쪽에 띄운다
        let by = if y + px(16) + h > wa.bottom { y - h - px(12) } else { y + px(16) };
        BUTTON_ON.store(true, Relaxed);
        place(BUTTON.load(Relaxed) as HWND, bx, by, w, h, px(14));
    }
}

pub fn hide_button() {
    BUTTON_ON.store(false, Relaxed);
    unsafe { ShowWindow(BUTTON.load(Relaxed) as HWND, SW_HIDE) };
}

pub fn dpi() -> u32 {
    DPI.get() as u32
}

pub fn button_visible() -> bool {
    BUTTON_ON.load(Relaxed)
}

pub fn is_button_at(p: POINT) -> bool {
    let h = unsafe { WindowFromPoint(p) } as isize;
    h != 0 && (h == BUTTON.load(Relaxed) || h == TALK.load(Relaxed))
}

unsafe extern "system" fn button_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_LBUTTONUP => {
            post(WM_BUTTON, WHOLE.load(Relaxed) as usize, 0);
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            let mut r: RECT = zeroed();
            GetClientRect(h, &mut r);
            fill(dc, &r, BLUE);
            draw_text(dc, if WHOLE.load(Relaxed) { "입력창 정리" } else { "정리" }, &mut r, 14, 600, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            EndPaint(h, &ps);
            0
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}

// ── 떠 있는 말하기 버튼 ────────────────────────────────────────

pub fn show_talk(on: bool, pos: &str) {
    let h = TALK.load(Relaxed) as HWND;
    unsafe {
        if !on {
            ShowWindow(h, SW_HIDE);
            return;
        }
        let saved = pos.split_once(',').and_then(|(x, y)| Some(POINT { x: x.trim().parse().ok()?, y: y.trim().parse().ok()? }));
        // 모니터를 뺐거나 해상도가 바뀌어도 화면 밖으로 나가지 않게 한다
        let wa = work_area(MonitorFromPoint(saved.unwrap_or(POINT { x: 0, y: 0 }), if saved.is_some() { MONITOR_DEFAULTTONEAREST } else { MONITOR_DEFAULTTOPRIMARY }));
        let (w, ht) = (px(66), px(32));
        let p = saved.unwrap_or(POINT { x: wa.right - w - px(24), y: wa.bottom - ht - px(24) });
        place(h, p.x.min(wa.right - w).max(wa.left), p.y.min(wa.bottom - ht).max(wa.top), w, ht, px(32));
    }
}

pub fn set_talking(on: bool) {
    if TALKING.swap(on, Relaxed) != on {
        unsafe { InvalidateRect(TALK.load(Relaxed) as HWND, null(), 0) };
    }
}

unsafe extern "system" fn talk_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_LBUTTONDOWN => {
            let (mut p, mut r): (POINT, RECT) = (zeroed(), zeroed());
            GetCursorPos(&mut p);
            GetWindowRect(h, &mut r);
            GRAB.set(Some((p, POINT { x: r.left, y: r.top }, false)));
            SetCapture(h);
        }
        WM_MOUSEMOVE => {
            if let Some((from, at, moved)) = GRAB.get() {
                let mut p: POINT = zeroed();
                GetCursorPos(&mut p);
                let (dx, dy) = (p.x - from.x, p.y - from.y);
                // 손이 조금 떨린 것은 클릭으로 본다
                if moved || dx.abs().max(dy.abs()) >= 6 {
                    GRAB.set(Some((from, at, true)));
                    SetWindowPos(h, null_mut(), at.x + dx, at.y + dy, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                }
            }
        }
        WM_LBUTTONUP => {
            let grab = GRAB.take();
            ReleaseCapture();
            match grab {
                Some((_, _, true)) => {
                    let mut r: RECT = zeroed();
                    GetWindowRect(h, &mut r);
                    post(WM_TALK_MOVED, r.left as usize, r.top as isize);
                }
                Some(_) => post(WM_TALK, 0, 0),
                None => {}
            }
        }
        WM_RBUTTONUP => post(WM_TALK_MENU, 0, 0),
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            let mut r: RECT = zeroed();
            GetClientRect(h, &mut r);
            let on = TALKING.load(Relaxed);
            fill(dc, &r, if on { RED } else { BLUE });
            draw_text(dc, if on { "끝내기" } else { "말하기" }, &mut r, 14, 600, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            EndPaint(h, &ps);
        }
        _ => return DefWindowProcW(h, msg, w, l),
    }
    0
}
