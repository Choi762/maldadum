//! 드래그한 것이 글인지 판단한다. 이미지를 옮기거나 창을 끌 때는 버튼을 띄우지 않기 위해서다.
use crate::{mic, util::ms};
use std::{mem::{size_of, zeroed}, ptr::null_mut, sync::Mutex};
use windows::Win32::{Foundation::{POINT, RECT}, System::{Com::*, Ole::*}, UI::Accessibility::*};
use windows_sys::Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::*};

#[derive(Clone, Copy)]
pub struct Drag {
    pub from: (i32, i32),
    pub to: (i32, i32),
    /// 누를 때와 뗄 때의 커서
    pub cursors: (isize, isize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Selected {
    /// 드래그한 자리에 선택된 글이 있다
    Here,
    /// 선택된 글이 있지만 드래그한 자리는 아니다 (전에 선택해 둔 글)
    Elsewhere,
    Nothing,
    /// 프로그램이 알려 주지 않는다
    Unknown,
}

/// 선택된 글을 제대로 알려 준 적이 있는 프로그램. 이런 곳의 "선택 없음"은 믿을 수 있다.
static TRUSTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 지금 커서. 마우스 신호를 받는 자리에서 부르므로 가볍게 핸들만 가져온다.
pub fn cursor() -> isize {
    unsafe {
        let mut ci: CURSORINFO = zeroed();
        ci.cbSize = size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) != 0 { ci.hCursor as isize } else { 0 }
    }
}

/// 글을 드래그했으면 true. 다른 프로그램에 물어보느라 조금 걸릴 수 있어 별도 스레드에서 부른다.
/// `any`: 커서가 글자 모양이 아니어도 글이 선택됐으면 인정한다.
pub fn is_text(d: &Drag, any: bool) -> bool {
    let started = is_ibeam(d.cursors.0);
    if !started && !any && !is_ibeam(d.cursors.1) {
        return false; // 이미지, 창, 파일 끌기는 대부분 여기서 끝난다
    }
    let app = mic::window_app(unsafe { GetForegroundWindow() }).0;
    let mut s = Selected::Unknown;
    // 브라우저는 선택이 조금 늦게 알려진다
    for i in 0..4 {
        if i > 0 {
            ms(100);
        }
        s = selected(d);
        if s == Selected::Here || s == Selected::Unknown {
            break;
        }
    }
    let mut trusted = TRUSTED.lock().unwrap();
    let known = trusted.contains(&app);
    if s == Selected::Here && !known {
        trusted.push(app);
    }
    decide(s, started, known)
}

fn decide(s: Selected, started_on_text: bool, trusted: bool) -> bool {
    match s {
        Selected::Here => true,
        Selected::Elsewhere | Selected::Nothing => started_on_text && !trusted,
        Selected::Unknown => started_on_text,
    }
}

fn selected(d: &Drag) -> Selected {
    match classic(d) {
        Selected::Unknown => modern(d).unwrap_or(Selected::Unknown),
        s => s,
    }
}

/// 옛날식 입력칸 (메모장 등)
fn classic(d: &Drag) -> Selected {
    unsafe {
        for (x, y) in [d.from, d.to] {
            let h = WindowFromPoint(windows_sys::Win32::Foundation::POINT { x, y });
            let mut b = [0u16; 16];
            let n = GetClassNameW(h, b.as_mut_ptr(), 16).max(0) as usize;
            if !String::from_utf16_lossy(&b[..n]).eq_ignore_ascii_case("edit") {
                continue;
            }
            let mut r = 0usize;
            if SendMessageTimeoutW(h, 0x00B0 /* EM_GETSEL */, 0, 0, SMTO_ABORTIFHUNG, 500, &mut r) == 0 {
                continue;
            }
            // 6만 5천 자가 넘으면 -1이 온다
            let (a, b) = (r as u32 & 0xffff, r as u32 >> 16);
            return if r as u32 == u32::MAX || a != b { Selected::Here } else { Selected::Nothing };
        }
    }
    Selected::Unknown
}

/// 그 밖의 프로그램: 화면 읽기 기능(UI Automation)으로 물어본다
fn modern(d: &Drag) -> windows::core::Result<Selected> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let up = uia.RawViewWalker()?;
        let at = |(x, y)| uia.ElementFromPoint(POINT { x, y });
        let mut out = Selected::Unknown;
        for el in [at(d.from), at(d.to), uia.GetFocusedElement()] {
            // 글을 가진 것은 누른 자리의 바깥쪽 어딘가(입력칸, 문서 전체)일 수 있다
            let mut el = el.ok();
            for _ in 0..40 {
                let Some(e) = el else { break };
                if let Ok(tp) = e.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) {
                    match in_pattern(&tp, d) {
                        Selected::Here => return Ok(Selected::Here),
                        Selected::Elsewhere => out = Selected::Elsewhere,
                        Selected::Nothing if out == Selected::Unknown => out = Selected::Nothing,
                        _ => {}
                    }
                }
                el = up.GetParentElement(&e).ok();
            }
        }
        Ok(out)
    }
}

unsafe fn in_pattern(tp: &IUIAutomationTextPattern, d: &Drag) -> Selected {
    let Ok(all) = tp.GetSelection() else { return Selected::Unknown };
    let mut out = Selected::Nothing;
    for i in 0..all.Length().unwrap_or(0) {
        let Ok(r) = all.GetElement(i) else { continue };
        // 이미지가 선택되면 글자 대신 U+FFFC가 온다
        if !r.GetText(200).is_ok_and(|t| t.to_string().chars().any(|c| !c.is_whitespace() && c != '\u{fffc}')) {
            continue;
        }
        if line_rects(&r).iter().any(|r| near(r, d.from) || near(r, d.to)) {
            return Selected::Here;
        }
        out = Selected::Elsewhere;
    }
    out
}

/// 선택된 글의 줄마다의 화면 위치
unsafe fn line_rects(r: &IUIAutomationTextRange) -> Vec<RECT> {
    let Ok(a) = r.GetBoundingRectangles() else { return Vec::new() };
    let mut out = Vec::new();
    let mut p = null_mut();
    if !a.is_null() && SafeArrayAccessData(a, &mut p).is_ok() {
        // 왼쪽, 위, 너비, 높이가 차례로 들어 있다
        let n = SafeArrayGetUBound(a, 1).map_or(0, |u| (u + 1).max(0) as usize);
        for v in std::slice::from_raw_parts(p as *const f64, if p.is_null() { 0 } else { n }).chunks_exact(4) {
            out.push(RECT { left: v[0] as i32, top: v[1] as i32, right: (v[0] + v[2]) as i32, bottom: (v[1] + v[3]) as i32 });
        }
        let _ = SafeArrayUnaccessData(a);
    }
    if !a.is_null() {
        let _ = SafeArrayDestroy(a);
    }
    out
}

/// 줄 끝의 빈 곳까지 드래그하는 일이 많아 가로로는 넉넉히 본다
fn near(r: &RECT, (x, y): (i32, i32)) -> bool {
    x >= r.left - 60 && x <= r.right + 60 && y >= r.top - 20 && y <= r.bottom + 20
}

/// 글자 위에서 나오는 I 모양 커서인지. 한글, Word처럼 자기 커서를 쓰는 프로그램은 모양으로 알아본다.
fn is_ibeam(cursor: isize) -> bool {
    unsafe {
        let c = cursor as HCURSOR;
        if c.is_null() {
            return false;
        }
        if c == LoadCursorW(null_mut(), IDC_IBEAM) {
            return true;
        }
        // 위아래 화살표도 좁고 길다
        if [IDC_SIZENS, IDC_UPARROW, IDC_ARROW, IDC_HAND, IDC_SIZEALL].iter().any(|s| c == LoadCursorW(null_mut(), *s)) {
            return false;
        }
        let mut info: ICONINFO = zeroed();
        if GetIconInfo(c, &mut info) == 0 {
            return false;
        }
        let mask = pixels(info.hbmMask);
        let color = pixels(info.hbmColor);
        DeleteObject(info.hbmMask as _);
        DeleteObject(info.hbmColor as _);
        let Some((w, mh, mask)) = mask else { return false };
        // 색이 없는 커서는 가리개 아래쪽 절반에 그림이 붙어 있다
        let h = if color.is_some() { mh } else { mh / 2 };
        let alpha = color.as_ref().is_some_and(|c| c.2.iter().any(|p| p >> 24 != 0));
        let used = |i: usize| match &color {
            Some(c) if alpha => c.2.get(i).is_some_and(|p| p >> 24 > 40),
            Some(_) => mask[i] & 0xffffff == 0,
            None => mask[i] & 0xffffff == 0 || mask[i + w * h] & 0xffffff != 0,
        };
        narrow(w, h, used)
    }
}

fn narrow(w: usize, h: usize, used: impl Fn(usize) -> bool) -> bool {
    let (mut l, mut r, mut t, mut b) = (w, 0, h, 0);
    for i in (0..w * h).filter(|i| used(*i)) {
        (l, r, t, b) = (l.min(i % w), r.max(i % w + 1), t.min(i / w), b.max(i / w + 1));
    }
    r > l && b - t >= 12 && (r - l) * 20 <= (b - t) * 11
}

unsafe fn pixels(bmp: HBITMAP) -> Option<(usize, usize, Vec<u32>)> {
    let mut b: BITMAP = zeroed();
    if bmp.is_null() || GetObjectW(bmp as _, size_of::<BITMAP>() as i32, &mut b as *mut _ as _) == 0 || !(1..=256).contains(&b.bmWidth) || !(1..=512).contains(&b.bmHeight) {
        return None;
    }
    let mut out = vec![0u32; (b.bmWidth * b.bmHeight) as usize];
    let mut bi: BITMAPINFO = zeroed();
    bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: b.bmWidth, biHeight: -b.bmHeight, biPlanes: 1, biBitCount: 32, ..zeroed() };
    let dc = CreateCompatibleDC(null_mut());
    let n = GetDIBits(dc, bmp, 0, b.bmHeight as u32, out.as_mut_ptr() as _, &mut bi, DIB_RGB_COLORS);
    DeleteDC(dc);
    (n != 0).then_some((b.bmWidth as usize, b.bmHeight as usize, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_text() {
        use Selected::*;
        // 글이 선택되면 띄운다
        assert!(decide(Here, true, true) && decide(Here, false, false));
        // 이미지를 끌었을 때: 선택된 글이 없거나, 다른 곳에 전에 선택한 글만 있다
        for s in [Nothing, Elsewhere, Unknown] {
            assert!(!decide(s, false, false) && !decide(s, false, true));
        }
        // 글자 위에서 시작했는데 알려 주지 않는 프로그램에서는 그대로 띄운다
        assert!(decide(Unknown, true, false) && decide(Nothing, true, false));
        assert!(!decide(Nothing, true, true));
        let r = RECT { left: 100, top: 100, right: 200, bottom: 120 };
        assert!(near(&r, (230, 110)) && !near(&r, (150, 400)));
    }

    #[test]
    fn cursor_shapes() {
        let _one = crate::util::SCREEN.lock();
        unsafe {
            for (id, want) in [(IDC_IBEAM, true), (IDC_ARROW, false), (IDC_HAND, false), (IDC_SIZEALL, false), (IDC_CROSS, false), (IDC_SIZENS, false), (IDC_SIZENWSE, false)] {
                let c = LoadCursorW(null_mut(), id);
                assert_eq!(is_ibeam(c as isize), want, "{id:?}");
                // 프로그램이 자기 것으로 복사해 쓰는 경우 (위아래 화살표는 모양만으로 구분되지 않는다)
                if id != IDC_SIZENS {
                    let own = CopyImage(c as _, IMAGE_CURSOR, 0, 0, 0);
                    assert_ne!(own, c as _);
                    assert_eq!(is_ibeam(own as isize), want, "copy {id:?}");
                }
            }
            // 흑백 I 모양과 네모(손 모양 대신)
            for (wide, want) in [(false, true), (true, false)] {
                let (and, mut xor) = ([0xffu8; 128], [0u8; 128]);
                for y in 6..26 {
                    xor[y * 4 + 1] = if wide { 0xff } else if y == 6 || y == 25 { 0x3e } else { 0x08 };
                    xor[y * 4 + 2] = if wide { 0xff } else { 0 };
                }
                let c = CreateCursor(null_mut(), 12, 16, 32, 32, and.as_ptr() as _, xor.as_ptr() as _);
                assert_eq!(is_ibeam(c as isize), want);
                DestroyCursor(c);
            }
        }
    }
}
