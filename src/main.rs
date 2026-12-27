//! 말다듬이: 말한 내용이나 드래그한 글을 AI에게 보내기 좋게 다듬어 그 자리에 넣어 준다.
#![windows_subsystem = "windows"]
mod audio;
mod auto;
mod claude;
mod config;
mod drag;
mod engine;
mod field;
mod gemini;
mod mic;
mod settings;
mod ui;
mod util;

use config::{Config, Route};
use engine::{Ai, Job};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::{cell::{Cell, RefCell}, mem::{size_of, zeroed}, ptr::{null, null_mut}, thread, time::Instant};
use util::wide;
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Registry::*, Threading::CreateMutexW},
    UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};

// 작업 스레드 → 메인 창
const WM_DONE: u32 = WM_APP + 1;
const WM_STARTED: u32 = WM_APP + 2;
const WM_DRAGGED: u32 = WM_APP + 3;
const WM_TRAY: u32 = WM_APP + 4;
const WM_NOTICE: u32 = WM_APP + 5;
const WM_PASTED: u32 = WM_APP + 6;
const WM_HIDEBTN: u32 = WM_APP + 7;
pub const WM_BUTTON: u32 = WM_APP + 8;
pub const WM_SAVED: u32 = WM_APP + 9;
// 자동 정리(auto.rs) → 메인 창
const WM_OFFER: u32 = WM_APP + 10;
const WM_AUTO_BEGIN: u32 = WM_APP + 11;
const WM_AUTO_END: u32 = WM_APP + 12;
const WM_CLIP_SET: u32 = WM_APP + 13;
const WM_CLIP_RESTORE: u32 = WM_APP + 14;
const WM_ORIGINAL: u32 = WM_APP + 15;
const WM_LISTENING: u32 = WM_APP + 16;
const WM_DRAGGED_TEXT: u32 = WM_APP + 20;
// 말하기 버튼(ui.rs) → 메인 창
pub const WM_TALK: u32 = WM_APP + 17;
pub const WM_TALK_MOVED: u32 = WM_APP + 18;
pub const WM_TALK_MENU: u32 = WM_APP + 19;

const HK_RECORD: i32 = 1;
const HK_BOX: i32 = 2;
const HK_ESC: i32 = 3;

const T_TICK: usize = 1;
const T_TOAST: usize = 2;
const T_BUTTON: usize = 3;

const MAX_SECONDS: u64 = 600;
const SILENCE: u32 = 250; // 전체 최대 소리가 이보다 작으면 무음으로 본다 (최대 32768)

const M_AUTO: usize = 10;
const M_DRAG: usize = 11;
const M_TALK: usize = 12;
const M_ORIGINAL: usize = 13;
const M_RETRY: usize = 14;
const M_SETTINGS: usize = 15;
const M_PROMPT: usize = 17;
const M_QUIT: usize = 19;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Idle,
    Recording,
    Busy,
}

/// 작업 스레드가 돌려주는 결과
struct Done {
    generation: u32,
    /// 결과를 붙여넣을 창. 0이면 클립보드에만 둔다.
    target: isize,
    original: Option<String>,
    job: Option<Job>,
    result: Result<(String, Ai), String>,
}

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Idle) };
    static ORIGINAL: RefCell<Option<String>> = const { RefCell::new(None) };
    static FAILED: RefCell<Option<Job>> = const { RefCell::new(None) };
    static STARTED_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    static DOWN: Cell<Option<(i32, i32, isize)>> = const { Cell::new(None) };
}
static CONFIG: Mutex<Option<Config>> = Mutex::new(None);
static MAIN: AtomicIsize = AtomicIsize::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static LEVEL: AtomicU32 = AtomicU32::new(0);
/// Esc로 취소하면 올라간다. 번호가 다른 결과는 버린다.
static GENERATION: AtomicU32 = AtomicU32::new(0);
/// 마우스를 누르거나 휠을 굴린 횟수
static DRAGS: AtomicUsize = AtomicUsize::new(0);
/// 정리하는 동안 마우스를 눌렀는지. 눌렀다면 선택 영역이 바뀌었을 수 있다.
static CLICKED: AtomicBool = AtomicBool::new(false);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

pub fn cfg() -> Config {
    CONFIG.lock().unwrap().clone().unwrap_or_default()
}

fn main_hwnd() -> HWND {
    MAIN.load(Relaxed) as HWND
}

fn post(msg: u32, w: usize, l: isize) {
    unsafe { PostMessageW(main_hwnd(), msg, w, l) };
}

fn toast(text: &str, millis: u32) {
    ui::show_overlay(text, None);
    unsafe { SetTimer(main_hwnd(), T_TOAST, millis, None) };
}

fn error(text: &str) {
    toast(text, 5000);
}

fn set_mode(m: Mode) {
    MODE.set(m);
    ui::set_talking(m == Mode::Recording);
    let h = main_hwnd();
    unsafe {
        KillTimer(h, T_TOAST);
        // Esc는 작업 중에만 잡는다
        if m == Mode::Idle { UnregisterHotKey(h, HK_ESC) } else { RegisterHotKey(h, HK_ESC, 0, VK_ESCAPE as u32) };
        if m == Mode::Recording { SetTimer(h, T_TICK, 100, None) as i32 } else { KillTimer(h, T_TICK) };
    }
}

/// 쓸 수 있는 AI가 하나도 없으면 설정 창을 연다
fn ready(route: Route) -> bool {
    let gemini = route != Route::ClaudeOnly && config::load_key().is_some();
    let ok = gemini || route != Route::GeminiOnly && claude::find().is_some();
    if !ok {
        settings::open();
        toast("먼저 정리해 줄 AI를 연결해 주세요", 4000);
    }
    ok
}

fn begin_busy() -> u32 {
    set_mode(Mode::Busy);
    CLICKED.store(false, Relaxed);
    ui::hide_button();
    ui::show_overlay("정리하는 중…   Esc 취소", None);
    GENERATION.load(Relaxed)
}

fn send_done(d: Done) {
    post(WM_DONE, 0, Box::into_raw(Box::new(d)) as isize);
}

fn ask(job: &Job, route: Route, generation: u32) -> Result<(String, Ai), String> {
    engine::clean(job, route, &cfg(), &|| GENERATION.load(Relaxed) != generation)
}

// ── 단축키로 말하기 (설정에서 켰을 때) ────────────────────────────────────────────

fn toggle_record() {
    match MODE.get() {
        Mode::Busy => {}
        Mode::Recording => STOP.store(true, Relaxed),
        Mode::Idle => {
            if !ready(Route::GeminiOnly) {
                toast("소리를 듣는 일은 Gemini만 할 수 있어요. Gemini API 키를 넣어 주세요", 5000);
                return;
            }
            let generation = GENERATION.load(Relaxed);
            STOP.store(false, Relaxed);
            LEVEL.store(0, Relaxed);
            STARTED_AT.set(None);
            set_mode(Mode::Recording);
            ui::hide_button();
            ui::show_overlay("마이크 켜는 중…", None);
            thread::spawn(move || {
                let rec = audio::record(&STOP, &LEVEL, || post(WM_STARTED, 0, 0));
                if GENERATION.load(Relaxed) != generation {
                    return;
                }
                let fail = |e: String| send_done(Done { generation, target: 0, original: None, job: None, result: Err(e) });
                let pcm = match rec {
                    Ok(p) => p,
                    Err(e) => return fail(e),
                };
                if audio::peak(&pcm) < SILENCE {
                    return fail("소리가 거의 안 들렸어요. 마이크를 확인해 주세요".into());
                }
                let target = unsafe { GetForegroundWindow() } as isize;
                post(WM_STARTED, 1, 0);
                let job = Job::Audio(audio::wav(&pcm));
                drop(pcm);
                let result = ask(&job, Route::GeminiOnly, generation);
                send_done(Done { generation, target, original: None, job: Some(job), result });
            });
        }
    }
}

// ── 기능 2: 드래그한 글 / 입력창 전체 ─────────────────────────

fn clean_text(select_all: bool) {
    if MODE.get() != Mode::Idle {
        return;
    }
    let fg = unsafe { GetForegroundWindow() };
    let terminal = util::is_terminal(fg);
    if select_all && terminal {
        return error("터미널에서는 글을 드래그해서 정리해 주세요");
    }
    let route = cfg().text_ai;
    if !ready(route) {
        return;
    }
    let generation = begin_busy();
    let target = fg as isize;
    thread::spawn(move || {
        let text = match util::copy_selection(select_all, terminal) {
            Ok(t) => t,
            Err(e) => return send_done(Done { generation, target: 0, original: None, job: None, result: Err(e) }),
        };
        let job = Job::Text(text.clone());
        let result = ask(&job, route, generation);
        send_done(Done { generation, target, original: Some(text), job: Some(job), result });
    });
}

fn retry() {
    if MODE.get() != Mode::Idle {
        return;
    }
    let route = cfg().text_ai;
    if !ready(route) {
        return;
    }
    let Some(job) = FAILED.take() else { return };
    let generation = begin_busy();
    thread::spawn(move || {
        let original = if let Job::Text(t) = &job { Some(t.clone()) } else { None };
        let result = ask(&job, route, generation);
        send_done(Done { generation, target: 0, original, job: Some(job), result });
    });
}

fn finish(d: Done) {
    if d.generation != GENERATION.load(Relaxed) {
        return;
    }
    set_mode(Mode::Idle);
    if d.original.is_some() {
        ORIGINAL.set(d.original);
    }
    let (text, ai) = match d.result {
        Ok(r) => r,
        Err(e) => {
            if d.job.is_some() {
                FAILED.set(d.job);
                return error(&format!("{e}\n(트레이 아이콘 메뉴에서 다시 시도할 수 있어요)"));
            }
            return error(&e);
        }
    };
    if !util::set_clipboard(main_hwnd(), &text) {
        FAILED.set(d.job);
        return error("클립보드를 쓸 수 없어요. 트레이 메뉴에서 다시 시도해 주세요");
    }
    let fg = unsafe { GetForegroundWindow() };
    // 창이나 커서 위치가 바뀌었으면 엉뚱한 곳을 덮어쓰지 않는다
    if d.target == 0 || fg as isize != d.target || CLICKED.load(Relaxed) || util::is_terminal(fg) {
        return toast("정리한 글을 복사해 뒀어요. Ctrl+V로 넣으세요", 4000);
    }
    thread::spawn(move || {
        let ok = util::send_ctrl(b'V' as u16);
        post(WM_PASTED, ok as usize, ai as isize);
    });
}

fn cancel() {
    if MODE.get() != Mode::Idle {
        GENERATION.fetch_add(1, Relaxed);
        STOP.store(true, Relaxed);
        set_mode(Mode::Idle);
        toast("취소했어요", 1200);
    }
}

// ── 드래그 감지 ───────────────────────────────────────────────

unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // 마우스가 움직일 때마다 불리므로, 관심 없는 신호는 바로 넘긴다
    if code == 0 && w as u32 != WM_MOUSEMOVE {
        let p = (*(l as *const MSLLHOOKSTRUCT)).pt;
        match w as u32 {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MOUSEWHEEL => {
                let ours = ui::is_button_at(p);
                if !ours {
                    if w as u32 != WM_MOUSEWHEEL {
                        CLICKED.store(true, Relaxed);
                    }
                    if ui::button_visible() {
                        post(WM_HIDEBTN, 0, 0);
                    }
                }
                DRAGS.fetch_add(1, Relaxed);
                if w as u32 == WM_LBUTTONDOWN {
                    DOWN.set((!ours).then(|| (p.x, p.y, drag::cursor())));
                }
            }
            WM_LBUTTONUP => {
                let Some((x, y, cursor)) = DOWN.take() else { return CallNextHookEx(null_mut(), code, w, l) };
                if (p.x - x).abs().max((p.y - y).abs()) >= 8 {
                    let d = drag::Drag { from: (x, y), to: (p.x, p.y), cursors: (cursor, drag::cursor()) };
                    post(WM_DRAGGED, 0, Box::into_raw(Box::new(d)) as isize);
                }
            }
            _ => {}
        }
    }
    CallNextHookEx(null_mut(), code, w, l)
}

// ── 트레이, 설정 ──────────────────────────────────────────────

fn tray(action: NOTIFY_ICON_MESSAGE) {
    unsafe {
        let mut n: NOTIFYICONDATAW = zeroed();
        n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        n.hWnd = main_hwnd();
        n.uID = 1;
        n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        n.uCallbackMessage = WM_TRAY;
        n.hIcon = LoadIconW(GetModuleHandleW(null()), 1 as _);
        let tip = wide("말다듬이");
        n.szTip[..tip.len()].copy_from_slice(&tip);
        Shell_NotifyIconW(action, &n);
    }
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn autorun() -> bool {
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide("MalDadum").as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut()) == 0
    }
}

pub fn set_autorun(on: bool) {
    let (k, v) = (wide(RUN_KEY), wide("MalDadum"));
    unsafe {
        if on {
            let exe = std::env::current_exe().unwrap_or_default();
            let cmd = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), REG_SZ, cmd.as_ptr() as _, (cmd.len() * 2) as u32);
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr());
        }
    }
}

fn menu() {
    unsafe {
        let m = CreatePopupMenu();
        let c = cfg();
        let add = |id: usize, text: &str, checked: bool| {
            AppendMenuW(m, MF_STRING | if checked { MF_CHECKED } else { 0 }, id, wide(text).as_ptr());
        };
        let line = || AppendMenuW(m, MF_SEPARATOR, 0, null());
        let (retry, original) = (FAILED.with_borrow(|f| f.is_some()), ORIGINAL.with_borrow(|o| o.is_some()));
        if retry {
            add(M_RETRY, "실패한 정리 다시 시도", false);
        }
        if original {
            add(M_ORIGINAL, "정리하기 전 글 복사", false);
        }
        if retry || original {
            line();
        }
        add(M_AUTO, "말이 끝나면 자동으로 정리", c.auto_clean);
        add(M_DRAG, "드래그하면 정리 버튼", c.drag_button);
        add(M_TALK, "말하기 버튼 띄우기", c.talk_button);
        line();
        add(M_SETTINGS, "설정…", false);
        add(M_PROMPT, "정리 방식 고치기", false);
        line();
        add(M_QUIT, "종료", false);
        let mut p: POINT = zeroed();
        GetCursorPos(&mut p);
        SetForegroundWindow(main_hwnd());
        TrackPopupMenu(m, TPM_RIGHTBUTTON, p.x, p.y, 0, main_hwnd(), null());
        DestroyMenu(m);
    }
}

pub fn edit_prompt() {
    if std::process::Command::new("notepad.exe").arg(config::prompt_path()).spawn().is_err() {
        error("메모장을 열 수 없어요");
    }
}

/// 설정을 저장하고 바로 적용한다
pub fn save_config(c: Config) {
    c.save();
    ui::show_talk(c.talk_button, &c.talk_pos);
    *CONFIG.lock().unwrap() = Some(c);
    apply_hotkeys();
}

/// 단축키를 다시 등록한다. 문제가 있으면 알린다.
fn apply_hotkeys() -> bool {
    let c = cfg();
    let mut bad = Vec::new();
    for (id, name) in [(HK_RECORD, &c.record_hotkey), (HK_BOX, &c.box_hotkey)] {
        unsafe {
            UnregisterHotKey(main_hwnd(), id);
            let ok = !c.hotkeys
                || config::parse_hotkey(name).is_some_and(|(m, k)| RegisterHotKey(main_hwnd(), id, m | MOD_NOREPEAT, k) != 0);
            if !ok {
                bad.push(name.clone());
            }
        }
    }
    if !bad.is_empty() {
        toast(&format!("단축키를 쓸 수 없어요: {}\n다른 프로그램이 쓰는 중일 수 있어요", bad.join(", ")), 6000);
    }
    bad.is_empty()
}

fn on_menu(id: usize) {
    match id {
        M_RETRY => retry(),
        M_ORIGINAL => {
            if let Some(t) = ORIGINAL.with_borrow(|o| o.clone()) {
                if util::set_clipboard(main_hwnd(), &t) {
                    toast("정리하기 전 글을 복사했어요", 2000);
                }
            }
        }
        M_AUTO => save_config(Config { auto_clean: !cfg().auto_clean, ..cfg() }),
        M_DRAG => save_config(Config { drag_button: !cfg().drag_button, ..cfg() }),
        M_TALK => save_config(Config { talk_button: !cfg().talk_button, ..cfg() }),
        M_SETTINGS => settings::open(),
        M_PROMPT => edit_prompt(),
        M_QUIT => unsafe {
            DestroyWindow(main_hwnd());
        },
        _ => {}
    }
}

/// 작업 스레드에서 안내 문구를 띄운다
pub fn notice(text: String, millis: u32) {
    post(WM_NOTICE, millis as usize, Box::into_raw(Box::new(text)) as isize);
}

/// 설정을 저장한 뒤, 새로 넣은 키가 맞는지 확인한다
fn check_key() {
    ui::show_overlay("API 키 확인 중…", None);
    thread::spawn(|| {
        match config::load_key().ok_or("API 키를 저장하지 못했어요".into()).and_then(|k| gemini::check_key(&k, &cfg().gemini_model)) {
            Ok(()) => notice("Gemini가 연결됐어요. 이제 음성 입력으로 말해 보세요".into(), 4000),
            Err(e) => notice(e, 5000),
        }
    });
}

fn tick() {
    let Some(t) = STARTED_AT.get() else { return };
    let s = t.elapsed().as_secs();
    if s >= MAX_SECONDS {
        STOP.store(true, Relaxed);
    }
    let left = MAX_SECONDS.saturating_sub(s);
    let warn = if left <= 30 { format!("   {left}초 뒤 자동으로 끝나요") } else { String::new() };
    ui::show_overlay(&format!("듣는 중 {}:{:02}   {} 끝   Esc 취소{warn}", s / 60, s % 60, if cfg().talk_button { "버튼을 다시 누르면".into() } else { cfg().record_hotkey }), Some(LEVEL.load(Relaxed)));
}

unsafe extern "system" fn main_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => match w as i32 {
            HK_RECORD => toggle_record(),
            HK_BOX => clean_text(true),
            HK_ESC => cancel(),
            _ => {}
        },
        WM_STARTED if MODE.get() == Mode::Recording => {
            if w == 0 {
                STARTED_AT.set(Some(Instant::now()));
                tick();
            } else {
                begin_busy();
            }
        }
        WM_DONE => finish(*Box::from_raw(l as *mut Done)),
        WM_PASTED => {
            if w == 1 {
                let ai = if l == Ai::Claude as isize { Ai::Claude } else { Ai::Gemini };
                toast(&format!("정리했어요 ({})   되돌리기 Ctrl+Z", ai.name()), 2200)
            } else {
                toast("정리한 글을 복사해 뒀어요. Ctrl+V로 넣으세요", 4000)
            }
        }
        WM_DRAGGED => {
            let d = *Box::from_raw(l as *mut drag::Drag);
            let c = cfg();
            if c.drag_button && MODE.get() == Mode::Idle {
                let n = DRAGS.load(Relaxed);
                thread::spawn(move || {
                    if drag::is_text(&d, c.drag_any_cursor) {
                        post(WM_DRAGGED_TEXT, n, (d.to.1 as isize) << 32 | (d.to.0 as u32 as isize));
                    }
                });
            }
        }
        WM_DRAGGED_TEXT => {
            // 확인하는 사이 다른 곳을 눌렀으면 띄우지 않는다
            if w == DRAGS.load(Relaxed) && MODE.get() == Mode::Idle {
                ui::show_button(l as i32, (l >> 32) as i32, false);
                SetTimer(h, T_BUTTON, 4000, None);
            }
        }
        WM_HIDEBTN => ui::hide_button(),
        WM_BUTTON => {
            ui::hide_button();
            clean_text(w == 1);
        }
        WM_OFFER => {
            if MODE.get() == Mode::Idle {
                let mut p: POINT = zeroed();
                GetCursorPos(&mut p);
                ui::show_button(p.x, p.y, true);
                SetTimer(h, T_BUTTON, 8000, None);
            }
        }
        WM_LISTENING => {
            if MODE.get() == Mode::Idle {
                toast("듣는 중… 말이 끝나면 알아서 정리할게요", 3000);
            }
        }
        WM_TALK => toggle_record(),
        WM_TALK_MENU => menu(),
        WM_TALK_MOVED => {
            let c = Config { talk_pos: format!("{},{}", w as i32, l as i32), ..cfg() };
            c.save();
            *CONFIG.lock().unwrap() = Some(c);
        }
        WM_AUTO_BEGIN => return if MODE.get() == Mode::Idle { begin_busy() as isize } else { -1 },
        WM_AUTO_END => {
            set_mode(Mode::Idle);
            toast(&Box::from_raw(l as *mut String), w as u32);
        }
        WM_CLIP_SET => return util::set_clipboard(h, &*(l as *const String)) as isize,
        WM_CLIP_RESTORE => util::restore_clipboard(h, &*(l as *const Vec<(u32, Vec<u8>)>)),
        WM_ORIGINAL => ORIGINAL.set(Some(*Box::from_raw(l as *mut String))),
        WM_SAVED => {
            if w == 1 { check_key() } else { toast("저장했어요", 1500) }
        }
        WM_NOTICE => toast(&Box::from_raw(l as *mut String), w as u32),
        WM_TIMER => match w {
            T_TICK => tick(),
            T_TOAST => {
                KillTimer(h, T_TOAST);
                ui::hide_overlay();
            }
            T_BUTTON => {
                KillTimer(h, T_BUTTON);
                ui::hide_button();
            }
            _ => {}
        },
        WM_TRAY => {
            match l as u32 {
                WM_LBUTTONUP => settings::open(),
                WM_RBUTTONUP => menu(),
                _ => {}
            }
        }
        WM_COMMAND => on_menu(w & 0xFFFF),
        WM_DESTROY => {
            tray(NIM_DELETE);
            PostQuitMessage(0);
        }
        _ if msg == TASKBAR_CREATED.load(Relaxed) && msg != 0 => tray(NIM_ADD),
        _ => return DefWindowProcW(h, msg, w, l),
    }
    0
}

fn main() {
    unsafe {
        CreateMutexW(null(), 0, wide("MalDadum.single").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        let inst = GetModuleHandleW(null());
        let class = wide("MalDadumMain");
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(main_proc);
        wc.hInstance = inst;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Relaxed);
        let h = CreateWindowExW(0, class.as_ptr(), wide("말다듬이").as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
        MAIN.store(h as isize, Relaxed);
        ui::init();
        tray(NIM_ADD);
        *CONFIG.lock().unwrap() = Some(Config::load());
        config::log(concat!("── 말다듬이 ", env!("CARGO_PKG_VERSION"), " 시작"));
        if autorun() {
            set_autorun(true); // 새 버전을 다른 폴더에 두었어도 이 파일이 켜지게 한다
        }
        let c = cfg();
        ui::show_talk(c.talk_button, &c.talk_pos);
        let ok = apply_hotkeys();
        let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), inst, 0);
        let _ = thread::Builder::new().stack_size(512 << 10).spawn(auto::run);
        if config::load_key().is_none() && claude::find().is_none() {
            settings::open();
        } else if ok {
            toast("말다듬이가 켜졌어요. 음성 입력으로 말하면 알아서 정리해요", 3000);
        }
        let mut m: MSG = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if settings::dialog_message(&m) {
                continue;
            }
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        UnhookWindowsHookEx(hook);
    }
}
