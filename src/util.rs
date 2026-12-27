//! 클립보드와 키 입력
use std::{mem::{size_of, zeroed}, ptr::null_mut, thread::sleep, time::{Duration, Instant}};
use windows_sys::Win32::{
    Foundation::*,
    System::{DataExchange::*, Memory::*},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::GetClassNameW},
};

const CF_UNICODETEXT: u32 = 13;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn ms(n: u64) {
    sleep(Duration::from_millis(n));
}

fn open_clipboard(owner: HWND) -> bool {
    // 다른 프로그램이 잠깐 잡고 있을 수 있어 몇 번 다시 시도
    (0..15).any(|_| unsafe { OpenClipboard(owner) != 0 } || { ms(10); false })
}

pub fn get_clipboard() -> Option<String> {
    unsafe {
        if !open_clipboard(null_mut()) {
            return None;
        }
        let h = GetClipboardData(CF_UNICODETEXT);
        let mut out = None;
        if !h.is_null() {
            let p = GlobalLock(h) as *const u16;
            if !p.is_null() {
                let max = GlobalSize(h) / 2;
                let s = std::slice::from_raw_parts(p, max);
                let n = s.iter().position(|&c| c == 0).unwrap_or(max);
                out = Some(String::from_utf16_lossy(&s[..n]));
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        out
    }
}

pub fn set_clipboard(owner: HWND, text: &str) -> bool {
    let w = wide(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
    unsafe {
        if !open_clipboard(owner) {
            return false;
        }
        EmptyClipboard();
        let ok = put(CF_UNICODETEXT, std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2));
        CloseClipboard();
        ok
    }
}

type Saved = Vec<(u32, Vec<u8>)>;

/// 클립보드에 든 것(글, 그림, 파일 목록)을 그대로 복사해 둔다. 너무 크면 포기한다.
pub fn save_clipboard() -> Saved {
    let mut out: Saved = Vec::new();
    let mut total = 0;
    unsafe {
        if !open_clipboard(null_mut()) {
            return out;
        }
        let mut f = 0;
        loop {
            f = EnumClipboardFormats(f);
            if f == 0 {
                break;
            }
            // 비트맵 핸들처럼 메모리 블록이 아닌 형식은 뺀다. 같은 그림이 DIB 형식으로도 들어 있다.
            if matches!(f, 2 | 3 | 9 | 14 | 0x80..=0x8E | 0x300..=0x3FF) {
                continue;
            }
            let h = GetClipboardData(f);
            let p = if h.is_null() { null_mut() } else { GlobalLock(h) };
            if !p.is_null() {
                let n = GlobalSize(h);
                total += n;
                if total < 100 << 20 {
                    out.push((f, std::slice::from_raw_parts(p as *const u8, n).to_vec()));
                }
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
    }
    out
}

pub fn restore_clipboard(owner: HWND, saved: &Saved) {
    unsafe {
        if !open_clipboard(owner) {
            return;
        }
        EmptyClipboard();
        for (f, data) in saved {
            put(*f, data);
        }
        CloseClipboard();
    }
}

unsafe fn put(format: u32, data: &[u8]) -> bool {
    let h = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1));
    let p = GlobalLock(h) as *mut u8;
    if !p.is_null() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        GlobalUnlock(h);
        if !SetClipboardData(format, h).is_null() {
            return true;
        }
    }
    GlobalFree(h);
    false
}

/// 단축키를 누른 손가락이 떨어질 때까지 기다린다. (Ctrl+C가 Ctrl+Shift+C로 바뀌는 것을 막음)
fn wait_released() -> bool {
    let t = Instant::now();
    while [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN].iter().any(|&k| unsafe { GetAsyncKeyState(k as i32) } < 0) {
        if t.elapsed() > Duration::from_secs(3) {
            return false;
        }
        ms(15);
    }
    true
}

pub fn send_ctrl(key: u16) -> bool {
    if !wait_released() {
        return false;
    }
    unsafe {
        let ev = |vk: u16, up: bool| {
            let mut i: INPUT = zeroed();
            i.r#type = INPUT_KEYBOARD;
            let ext = if vk == VK_INSERT { KEYEVENTF_EXTENDEDKEY } else { 0 };
            i.Anonymous.ki = KEYBDINPUT {
                wVk: vk,
                wScan: MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16,
                dwFlags: ext | if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            };
            i
        };
        let seq = [ev(VK_CONTROL, false), ev(key, false), ev(key, true), ev(VK_CONTROL, true)];
        SendInput(4, seq.as_ptr(), size_of::<INPUT>() as i32) == 4
    }
}

/// 선택한 글을 복사해서 돌려준다.
pub fn copy_selection(select_all: bool, terminal: bool) -> Result<String, String> {
    const HELD: &str = "키 입력을 보내지 못했어요. 키에서 손을 떼고 다시 해 주세요";
    if select_all {
        if !send_ctrl(b'A' as u16) {
            return Err(HELD.into());
        }
        ms(80);
    }
    let before = unsafe { GetClipboardSequenceNumber() };
    // 터미널에서 Ctrl+C는 실행 중인 작업을 끊을 수 있어 Ctrl+Insert를 쓴다
    if !send_ctrl(if terminal { VK_INSERT } else { b'C' as u16 }) {
        return Err(HELD.into());
    }
    for _ in 0..50 {
        ms(20);
        if unsafe { GetClipboardSequenceNumber() } != before {
            ms(30);
            return match get_clipboard() {
                Some(t) if !t.trim().is_empty() => Ok(t),
                _ => break,
            };
        }
    }
    Err("정리할 글을 찾지 못했어요".into())
}

pub fn is_terminal(h: HWND) -> bool {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(h, b.as_mut_ptr(), 64) }.max(0) as usize;
    matches!(
        String::from_utf16_lossy(&b[..n]).as_str(),
        "ConsoleWindowClass" | "CASCADIA_HOSTING_WINDOW_CLASS" | "mintty" | "PuTTY"
    )
}

/// 화면을 쓰는 시험은 하나씩 돌린다 (Wine은 두 스레드가 동시에 처음 화면에 연결하면 멈춘다)
#[cfg(test)]
pub static SCREEN: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    /// 복사해 둔 그림과 글이 자동 정리 뒤에도 그대로 남아야 한다
    #[test]
    fn clipboard_roundtrip() {
        let _one = SCREEN.lock();
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let h = CreateWindowExW(0, wide("STATIC").as_ptr(), std::ptr::null(), 0, 0, 0, 1, 1, null_mut(), null_mut(), null_mut(), std::ptr::null());
            // 1x1 24비트 DIB
            let mut dib = vec![0u8; 44];
            (dib[0], dib[4], dib[8], dib[12], dib[14]) = (40, 1, 1, 1, 24);
            dib[40] = 200;
            let text: Vec<u8> = wide("복사해 둔 글").iter().flat_map(|c| c.to_le_bytes()).collect();
            let png = RegisterClipboardFormatW(wide("PNG").as_ptr());
            let old: Saved = vec![(8, dib), (CF_UNICODETEXT, text), (png, vec![1, 2, 3, 4])];
            restore_clipboard(h, &old);
            let saved = save_clipboard();
            assert!(set_clipboard(h, "정리한\n글"));
            assert_eq!(get_clipboard().unwrap(), "정리한\r\n글");
            restore_clipboard(h, &saved);
            let now = save_clipboard();
            for (f, d) in &old {
                assert!(now.iter().any(|(g, e)| g == f && e.starts_with(d)), "형식 {f}이 사라짐");
            }
            DestroyWindow(h);
        }
    }
}
