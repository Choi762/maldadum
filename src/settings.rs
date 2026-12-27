//! 설정 창
use crate::{autorun, cfg, claude, config::{self, Config, Route}, edit_prompt, main_hwnd, notice, save_config, set_autorun, ui::{dpi, font, px, work_area}, util::wide, WM_SAVED};
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::{mem::zeroed, ptr::{null, null_mut}, thread};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::*, Shell::ShellExecuteW, WindowsAndMessaging::*},
};

const KEY_PAGE: &str = "https://aistudio.google.com/apikey";
static WINDOW: AtomicIsize = AtomicIsize::new(0);

const VOICE: i32 = 101;
const TEXT: i32 = 102;
const KEY: i32 = 103;
const KEYPAGE: i32 = 104;
const MODEL: i32 = 105;
const CONNECT: i32 = 106;
const AUTO: i32 = 107;
const DRAG: i32 = 108;
const ANYCURSOR: i32 = 109;
const HOTKEYS: i32 = 110;
const AUTORUN: i32 = 111;
const SKIP: i32 = 112;
const PROMPT: i32 = 113;
const TALK: i32 = 114;
const STATUS: i32 = 115;
const COPYLOG: i32 = 116;

/// Tab, Enter, Esc가 설정 창에서 동작하게 한다
pub fn dialog_message(m: &MSG) -> bool {
    let h = WINDOW.load(Relaxed);
    h != 0 && unsafe { IsDialogMessageW(h as HWND, m) != 0 }
}

pub fn open() {
    unsafe {
        let old = WINDOW.load(Relaxed);
        if old != 0 {
            SetForegroundWindow(old as HWND);
            return;
        }
        let mut p: POINT = zeroed();
        GetCursorPos(&mut p);
        let wa = work_area(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST));
        let inst = GetModuleHandleW(null());
        let class = wide("MalDadumSettings");
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(proc);
        wc.hInstance = inst;
        wc.lpszClassName = class.as_ptr();
        wc.hIcon = LoadIconW(inst, 1 as _);
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = (COLOR_WINDOW + 1) as HBRUSH;
        RegisterClassW(&wc);
        let style = WS_CAPTION | WS_SYSMENU;
        let mut r = RECT { left: 0, top: 0, right: px(500), bottom: px(612) };
        AdjustWindowRectExForDpi(&mut r, style, 0, 0, dpi());
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let top = ((wa.top + wa.bottom - h) / 2).max(wa.top);
        let win = CreateWindowExW(0, class.as_ptr(), wide("말다듬이 설정").as_ptr(), style, (wa.left + wa.right - w) / 2, top, w, h, null_mut(), null_mut(), inst, null());
        WINDOW.store(win as isize, Relaxed);
        build(win, &cfg());
        ShowWindow(win, SW_SHOW);
        SetForegroundWindow(win);
    }
}

unsafe fn build(win: HWND, c: &Config) {
    let inst = GetModuleHandleW(null());
    let (normal, bold) = (font(14, 400), font(14, 700));
    SetWindowLongPtrW(win, GWLP_USERDATA, normal as isize);
    SetPropW(win, wide("bold").as_ptr(), bold as HANDLE);
    let add = |class: &str, text: &str, style: u32, id: i32, (x, y, w, h): (i32, i32, i32, i32)| {
        let ex = if class == "EDIT" { WS_EX_CLIENTEDGE } else { 0 };
        let c = CreateWindowExW(ex, wide(class).as_ptr(), wide(text).as_ptr(), WS_CHILD | WS_VISIBLE | style, px(x), px(y), px(w), px(h), win, id as isize as HMENU, inst, null());
        SendMessageW(c, WM_SETFONT, normal as usize, 1);
        c
    };
    let title = |text: &str, y: i32| {
        SendMessageW(add("STATIC", text, 0, 0, (20, y, 460, 22)), WM_SETFONT, bold as usize, 1);
    };
    let label = |text: &str, y: i32| add("STATIC", text, 0, 0, (20, y + 4, 110, 22));
    let combo = |id: i32, y: i32, w: i32, items: &[&str], sel: usize| {
        let h = add("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, id, (130, y, w, 200));
        for i in items {
            SendMessageW(h, CB_ADDSTRING, 0, wide(i).as_ptr() as isize);
        }
        SendMessageW(h, CB_SETCURSEL, sel, 0);
    };
    let check = |id: i32, y: i32, text: &str, on: bool| {
        let h = add("BUTTON", text, WS_TABSTOP | BS_AUTOCHECKBOX as u32, id, (20, y, 460, 24));
        SendMessageW(h, BM_SETCHECK, on as usize, 0);
    };
    let button = |id: i32, text: &str, def: bool, r: (i32, i32, i32, i32)| {
        add("BUTTON", text, WS_TABSTOP | if def { BS_DEFPUSHBUTTON as u32 } else { 0 }, id, r);
    };

    title("누가 정리할까요?", 16);
    let routes: Vec<&str> = Route::ALL.iter().map(|r| r.2).collect();
    let at = |r: Route| Route::ALL.iter().position(|x| x.0 == r).unwrap_or(0);
    label("말한 글", 44);
    combo(VOICE, 44, 350, &routes, at(c.voice_ai));
    label("드래그한 글", 78);
    combo(TEXT, 78, 350, &routes, at(c.text_ai));

    title("AI 연결", 122);
    label("Gemini API 키", 150);
    let key = add("EDIT", "", WS_TABSTOP | (ES_AUTOHSCROLL | ES_PASSWORD) as u32, KEY, (130, 150, 230, 26));
    let hint = if config::load_key().is_some() { "저장됨 (바꿀 때만 입력)" } else { "여기에 붙여넣기" };
    SendMessageW(key, 0x1501 /* EM_SETCUEBANNER */, 1, wide(hint).as_ptr() as isize);
    button(KEYPAGE, "키 만들기", false, (370, 149, 110, 28));
    label("Claude 모델", 184);
    let mut models: Vec<&str> = claude::MODELS.iter().map(|m| m.1).collect();
    let known = claude::MODELS.iter().position(|m| m.0 == c.claude_model);
    if known.is_none() {
        models.push(&c.claude_model); // 설정 파일에 직접 적은 모델
    }
    combo(MODEL, 184, 230, &models, known.unwrap_or(claude::MODELS.len()));
    SendMessageW(GetDlgItem(win, MODEL), CB_SETDROPPEDWIDTH, px(330) as usize, 0);
    button(CONNECT, "Claude 연결", false, (370, 183, 110, 28));

    title("언제 정리할까요?", 230);
    check(AUTO, 256, "말이 끝나면 자동으로 정리하기 (늘 쓰던 음성 입력으로 말하기)", c.auto_clean);
    check(TALK, 282, "'말하기' 버튼을 화면에 띄우기 (Gemini 키 필요)", c.talk_button);
    check(DRAG, 308, "글을 드래그하면 정리 버튼 띄우기", c.drag_button);
    check(ANYCURSOR, 334, "커서 모양과 상관없이 글이 선택되면 띄우기 (버튼이 안 뜰 때)", c.drag_any_cursor);
    check(HOTKEYS, 360, &format!("단축키도 쓰기 ({} 말하기, {} 입력창 정리)", c.record_hotkey, c.box_hotkey), c.hotkeys);
    check(AUTORUN, 386, "컴퓨터 켤 때 자동 실행", autorun());
    add("STATIC", "자동 정리를 하지 않을 프로그램 (통화 앱 등, 쉼표로 구분)", 0, 0, (20, 420, 460, 22));
    add("EDIT", &c.skip_apps, WS_TABSTOP | ES_AUTOHSCROLL as u32, SKIP, (20, 442, 460, 26));

    title("마이크 감지 상태", 484);
    add("STATIC", "", 0, STATUS, (20, 508, 340, 40));
    button(COPYLOG, "기록 복사", false, (370, 504, 110, 28));
    show_status(win);
    SetTimer(win, 1, 500, None);

    button(PROMPT, "정리 방식 고치기", false, (20, 562, 140, 34));
    button(IDCANCEL, "취소", false, (290, 562, 90, 34));
    button(IDOK, "저장", true, (390, 562, 90, 34));
}

/// 지금 마이크를 켜 보면 감지되는지 바로 볼 수 있다
fn show_status(h: HWND) {
    let s = crate::auto::STATUS.lock().unwrap().clone();
    let s = if s.is_empty() { "아직 감지한 적이 없어요. 음성 입력을 켜 보세요".to_string() } else { s };
    if text_of(h, STATUS) != s {
        unsafe { SetWindowTextW(GetDlgItem(h, STATUS), wide(&s).as_ptr()) };
    }
}

fn text_of(h: HWND, id: i32) -> String {
    let mut b = [0u16; 1024];
    let n = unsafe { GetWindowTextW(GetDlgItem(h, id), b.as_mut_ptr(), 1024) }.max(0) as usize;
    String::from_utf16_lossy(&b[..n]).trim().to_string()
}

fn ask_box(h: HWND, text: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(h, wide(text).as_ptr(), wide("말다듬이").as_ptr(), flags) }
}

unsafe fn save(h: HWND) {
    let selected = |id: i32| SendMessageW(GetDlgItem(h, id), CB_GETCURSEL, 0, 0).max(0) as usize;
    let checked = |id: i32| SendMessageW(GetDlgItem(h, id), BM_GETCHECK, 0, 0) == 1;
    let old = cfg();
    let key = text_of(h, KEY);
    // 키는 HTTP 머리글에 그대로 들어가므로 글자를 검사한다
    if !key.bytes().all(|c| c.is_ascii_graphic()) {
        ask_box(h, "API 키에 쓸 수 없는 글자가 들어 있어요. 다시 복사해서 붙여넣어 주세요.", MB_OK);
        return;
    }
    if !key.is_empty() && !config::save_key(&key) {
        ask_box(h, "키를 저장하지 못했어요.", MB_OK);
        return;
    }
    let c = Config {
        voice_ai: Route::ALL[selected(VOICE)].0,
        text_ai: Route::ALL[selected(TEXT)].0,
        claude_model: claude::MODELS.get(selected(MODEL)).map_or(old.claude_model.clone(), |m| m.0.into()),
        auto_clean: checked(AUTO),
        talk_button: checked(TALK),
        drag_button: checked(DRAG),
        drag_any_cursor: checked(ANYCURSOR),
        hotkeys: checked(HOTKEYS),
        skip_apps: text_of(h, SKIP),
        ..old
    };
    if checked(AUTORUN) != autorun() {
        set_autorun(checked(AUTORUN));
    }
    DestroyWindow(h);
    PostMessageW(main_hwnd(), WM_SAVED, !key.is_empty() as usize, 0);
    save_config(c);
}

/// 설치 → 로그인 → 확인을 버튼 하나로 이어 간다
fn connect(h: HWND) {
    if claude::find().is_none() {
        let q = "Claude를 쓰려면 공식 'Claude Code' 프로그램이 필요해요.\n(데스크톱 앱과는 따로 설치해야 합니다)\n\n지금 설치할까요? 설치가 끝나면 'Claude 연결'을 한 번 더 눌러 주세요.";
        if ask_box(h, q, MB_YESNO) == IDYES && !claude::install() {
            ask_box(h, "설치 창을 열지 못했어요.", MB_OK);
        }
        return;
    }
    notice("Claude 확인 중…".into(), 20_000);
    thread::spawn(|| match claude::status() {
        claude::Status::Ready => notice("Claude가 연결됐어요".into(), 3000),
        claude::Status::Missing => notice("Claude Code를 찾지 못했어요".into(), 4000),
        claude::Status::LoggedOut => {
            claude::login();
            notice("열린 창에서 Claude에 로그인한 뒤 'Claude 연결'을 다시 눌러 주세요".into(), 8000)
        }
    });
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match (w & 0xFFFF) as i32 {
                KEYPAGE => {
                    ShellExecuteW(h, wide("open").as_ptr(), wide(KEY_PAGE).as_ptr(), null(), null(), SW_SHOWNORMAL);
                }
                CONNECT => connect(h),
                PROMPT => edit_prompt(),
                COPYLOG => {
                    if crate::util::set_clipboard(main_hwnd(), &config::read_log()) {
                        ask_box(h, "기록을 복사했어요. 대화창에 붙여넣어 주시면 원인을 찾을 수 있어요.\n(말한 내용은 없고 프로그램 경로와 글자 수가 있습니다)", MB_OK);
                    }
                }
                IDOK => save(h),
                IDCANCEL => {
                    DestroyWindow(h);
                }
                _ => {}
            }
            0
        }
        WM_TIMER => {
            show_status(h);
            0
        }
        WM_CTLCOLORSTATIC => {
            SetBkMode(w as HDC, TRANSPARENT as i32);
            GetSysColorBrush(COLOR_WINDOW) as LRESULT
        }
        WM_DESTROY => {
            DeleteObject(GetWindowLongPtrW(h, GWLP_USERDATA) as HFONT);
            DeleteObject(RemovePropW(h, wide("bold").as_ptr()) as HFONT);
            WINDOW.store(0, Relaxed);
            0
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}
