//! 화면의 입력칸에서 글을 읽고 일부를 선택한다.
//! 대부분은 UI Automation(화면 읽기 프로그램이 쓰는 Windows 기능)으로, 옛날식 Edit 칸은 창 메시지로 다룬다.
use crate::util::ms;
use std::{mem::{size_of, zeroed}, ops::Range};
use windows::Win32::{System::Com::*, UI::Accessibility::*};
use windows_sys::Win32::{Foundation::HWND, System::Threading::{AttachThreadInput, GetCurrentThreadId}, UI::{Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*}};

const MAX_CHARS: usize = 100_000;

pub enum Field {
    Classic(isize),
    Uia(IUIAutomationElement),
}

#[derive(Clone)]
pub struct Finder {
    uia: Option<IUIAutomation>,
}

impl Finder {
    /// 이 스레드에서 처음 필요할 때 만든다
    pub fn new() -> Finder {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            Finder { uia: CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() }
        }
    }

    /// 지금 커서가 있는 입력칸
    pub fn focused(&self, window: HWND) -> Option<Field> {
        if let Some(h) = classic_focus(window) {
            return Some(h);
        }
        let el = unsafe { self.uia.as_ref()?.GetFocusedElement().ok()? };
        editable(&el).then_some(Field::Uia(el))
    }

    /// 창 안의 모든 입력칸. 마이크 버튼을 눌러 커서가 입력칸을 떠났을 때 쓴다.
    pub fn all(&self, window: HWND) -> Vec<Field> {
        let mut classic: Vec<HWND> = Vec::new();
        unsafe { EnumChildWindows(window, Some(collect_edit), &mut classic as *mut _ as isize) };
        if !classic.is_empty() {
            return classic.into_iter().map(|h| Field::Classic(h as isize)).collect();
        }
        let find = || unsafe {
            let u = self.uia.as_ref()?;
            let root = u.ElementFromHandle(windows::Win32::Foundation::HWND(window)).ok()?;
            let cond = u.CreatePropertyCondition(UIA_ControlTypePropertyId, &(UIA_EditControlTypeId.0).into()).ok()?;
            let arr = root.FindAll(TreeScope_Descendants, &cond).ok()?;
            Some((0..arr.Length().ok()?.min(20)).filter_map(|i| arr.GetElement(i).ok()).filter(editable).map(Field::Uia).collect())
        };
        find().unwrap_or_default()
    }

    pub fn same(&self, a: &Field, b: &Field) -> bool {
        match (a, b) {
            (Field::Classic(a), Field::Classic(b)) => a == b,
            (Field::Uia(a), Field::Uia(b)) => self.uia.as_ref().is_some_and(|u| unsafe { u.CompareElements(a, b).is_ok_and(|r| r.as_bool()) }),
            _ => false,
        }
    }
}

unsafe extern "system" fn collect_edit(h: HWND, out: isize) -> i32 {
    if IsWindowVisible(h) != 0 && classic_edit(h) {
        (*(out as *mut Vec<HWND>)).push(h);
    }
    1
}

fn classic_edit(h: HWND) -> bool {
    unsafe {
        let mut b = [0u16; 32];
        let n = GetClassNameW(h, b.as_mut_ptr(), 32).max(0) as usize;
        String::from_utf16_lossy(&b[..n]).eq_ignore_ascii_case("edit") && GetWindowLongW(h, GWL_STYLE) & (ES_READONLY | ES_PASSWORD) == 0
    }
}

/// 다른 프로그램의 입력칸으로 커서를 옮긴다
fn focus_classic(h: HWND) {
    unsafe {
        let (me, other) = (GetCurrentThreadId(), GetWindowThreadProcessId(h, std::ptr::null_mut()));
        if AttachThreadInput(me, other, 1) != 0 {
            SetFocus(h);
            AttachThreadInput(me, other, 0);
        }
    }
}

fn classic_focus(window: HWND) -> Option<Field> {
    unsafe {
        let mut g: GUITHREADINFO = zeroed();
        g.cbSize = size_of::<GUITHREADINFO>() as u32;
        if GetGUIThreadInfo(GetWindowThreadProcessId(window, std::ptr::null_mut()), &mut g) == 0 || g.hwndFocus.is_null() {
            return None;
        }
        classic_edit(g.hwndFocus).then_some(Field::Classic(g.hwndFocus as isize))
    }
}

fn editable(el: &IUIAutomationElement) -> bool {
    unsafe {
        if el.CurrentIsPassword().is_ok_and(|p| p.as_bool()) {
            return false;
        }
        if let Ok(v) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
            if v.CurrentIsReadOnly().is_ok_and(|r| r.as_bool()) {
                return false;
            }
            return true;
        }
        if el.CurrentControlType().is_ok_and(|t| t == UIA_EditControlTypeId) {
            return true;
        }
        // Word 같은 문서: 읽기 전용이 아니라고 분명히 답할 때만
        document(el)
            .and_then(|d| d.GetAttributeValue(UIA_IsReadOnlyAttributeId).ok())
            .and_then(|v| bool::try_from(&v).ok())
            == Some(false)
    }
}

fn document(el: &IUIAutomationElement) -> Option<IUIAutomationTextRange> {
    unsafe { el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId).ok()?.DocumentRange().ok() }
}

fn range_text(r: &IUIAutomationTextRange) -> Option<String> {
    Some(unsafe { r.GetText(MAX_CHARS as i32 + 1) }.ok()?.to_string())
}

/// 줄바꿈 표시(\r\n, \r)와 특수 공백 차이를 무시하고 비교하기 위한 모양
fn plain(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && *c != '\u{fffc}' && *c != '\u{200b}' && *c != '\u{feff}').collect()
}

impl Field {
    pub fn text(&self) -> Option<String> {
        let t = match self {
            Field::Classic(h) => unsafe {
                let send = |m, w, l| {
                    let mut r = 0usize;
                    (SendMessageTimeoutW(*h as HWND, m, w, l, SMTO_ABORTIFHUNG, 1000, &mut r) != 0).then_some(r)
                };
                let n = send(WM_GETTEXTLENGTH, 0, 0)?;
                let mut b = vec![0u16; n + 1];
                let n = send(WM_GETTEXT, b.len(), b.as_mut_ptr() as isize)?;
                String::from_utf16_lossy(&b[..n.min(b.len())])
            },
            Field::Uia(el) => match document(el) {
                Some(d) => range_text(&d)?,
                None => unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?.CurrentValue().ok()?.to_string() },
            },
        };
        (t.chars().count() <= MAX_CHARS).then_some(t)
    }

    /// `text`의 `part`(글자 위치)를 선택한다. 정확히 그 부분이 선택된 것을 확인했을 때만 true.
    pub fn select(&self, text: &str, part: &Range<usize>) -> bool {
        let chars: Vec<char> = text.chars().collect();
        let want: String = chars[part.clone()].iter().collect();
        let rest: String = chars[..part.start].iter().chain(&chars[part.end..]).collect();
        let whole = plain(&rest).is_empty();
        match self {
            Field::Classic(h) => unsafe {
                focus_classic(*h as HWND);
                let units = |n: usize| chars[..n].iter().map(|c| c.len_utf16()).sum::<usize>();
                let mut r = 0;
                SendMessageTimeoutW(*h as HWND, 0x00B1 /* EM_SETSEL */, units(part.start), units(part.end) as isize, SMTO_ABORTIFHUNG, 1000, &mut r) != 0
            },
            Field::Uia(el) => unsafe {
                let _ = el.SetFocus();
                let Some(doc) = document(el) else {
                    // 글 범위를 다룰 수 없는 칸은 전체를 바꿀 때만 Ctrl+A로 처리한다
                    ms(80);
                    return whole && crate::util::send_ctrl(b'A' as u16) && { ms(80); true };
                };
                let matches = |r: &IUIAutomationTextRange| range_text(r).is_some_and(|t| plain(&t) == plain(&want));
                let by_search = || doc.FindText(&windows::core::BSTR::from(want.as_str()), true, false).ok().filter(matches);
                let by_count = || {
                    let r = doc.Clone().ok()?;
                    r.MoveEndpointByRange(TextPatternRangeEndpoint_End, &doc, TextPatternRangeEndpoint_Start).ok()?;
                    r.MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, part.end as i32).ok()?;
                    r.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, part.start as i32).ok()?;
                    Some(r).filter(matches)
                };
                let Some(range) = (if whole { Some(doc.clone()).filter(matches) } else { by_search().or_else(by_count) }) else { return false };
                if range.Select().is_err() {
                    return false;
                }
                // 브라우저는 선택이 조금 늦게 반영되므로 실제 선택을 확인한다
                let Ok(tp) = el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) else { return false };
                for _ in 0..12 {
                    ms(50);
                    if tp.GetSelection().and_then(|a| a.GetElement(0)).is_ok_and(|r| matches(&r)) {
                        return true;
                    }
                }
                whole && crate::util::send_ctrl(b'A' as u16) && { ms(80); true }
            },
        }
    }

    pub fn copy(&self) -> Field {
        match self {
            Field::Classic(h) => Field::Classic(*h),
            Field::Uia(el) => Field::Uia(el.clone()),
        }
    }
}

/// `old`에서 `new`로 바뀔 때 새로 들어간 부분(글자 위치). 없으면 None.
pub fn inserted(old: &str, new: &str) -> Option<Range<usize>> {
    let (o, n): (Vec<char>, Vec<char>) = (old.trim_end().chars().collect(), new.chars().collect());
    let pre = o.iter().zip(&n).take_while(|(a, b)| a == b).count();
    let suf = o[pre..].iter().rev().zip(n[pre..].iter().rev()).take_while(|(a, b)| a == b).count();
    // 앞뒤에서 맞춰 본 것 말고 옛 글이 남아 있으면, 안내 문구("무엇이든 물어보세요")가
    // 사라졌거나 선택한 글이 바뀐 것이므로 전체를 새 글로 본다
    let mut r = if pre + suf >= o.len() { pre..n.len() - suf } else if plain(new).chars().count() > plain(old).chars().count() || suf + pre < n.len() { 0..n.len() } else { return None };
    while r.start < r.end && n[r.start].is_whitespace() {
        r.start += 1;
    }
    while r.end > r.start && n[r.end - 1].is_whitespace() {
        r.end -= 1;
    }
    (r.start < r.end).then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(old: &str, new: &str) -> Option<String> {
        inserted(old, new).map(|r| new.chars().collect::<Vec<_>>()[r].iter().collect())
    }

    #[test]
    fn finds_new_text() {
        let s = |x: &str| Some(x.to_string());
        assert_eq!(part("", "안녕 하세요"), s("안녕 하세요"));
        assert_eq!(part("앞글. ", "앞글. 새 글"), s("새 글"));
        assert_eq!(part("앞글\r\n", "앞글\r\n새 글\r\n"), s("새 글"));
        assert_eq!(part("앞 뒤", "앞 새글 뒤"), s("새글"));
        assert_eq!(part("뒤", "새글 뒤"), s("새글"));
        // 안내 문구와 끝이 우연히 같아도 잘리지 않는다
        assert_eq!(part("무엇이든 물어보세요", "앱을 만들어 주세요"), s("앱을 만들어 주세요"));
        assert_eq!(part("같은 글", "같은 글"), None);
        assert_eq!(part("같은 글", "같은 글\n"), None);
        assert_eq!(part("지운 글", ""), None);
        assert_eq!(part("긴 글을 지움", "긴 글"), None);
        assert_eq!(part("가나다라", "가라"), None);
        assert_eq!(part("a", "a😀b"), s("😀b"));
    }
}
