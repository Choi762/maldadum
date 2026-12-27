//! 말이 끝나면 알아서 정리하기.
//! 마이크가 켜질 때 입력칸의 글을 기억해 두고, 꺼지면 새로 써진 부분만 찾아 바꾼다.
use crate::{cfg, config::log, engine::{self, Job}, field::{inserted, Field, Finder}, mic::{self, Active}, util::{self, ms}, *};
use std::time::Duration;

const MIN_CHARS: usize = 12; // "네 알겠어" 같은 짧은 말은 건드리지 않는다
const WAIT_TEXT: Duration = Duration::from_secs(15); // 말이 끝난 뒤 글이 써지기를 기다리는 시간
const SETTLED: Duration = Duration::from_millis(900); // 이만큼 변화가 없으면 다 써진 것으로 본다

/// 설정 창에 보여 줄 마지막 감지 상태
pub static STATUS: Mutex<String> = Mutex::new(String::new());

fn status(text: String) {
    let mut t = unsafe { zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    *STATUS.lock().unwrap() = format!("{:02}:{:02}:{:02} {text}", t.wHour, t.wMinute, t.wSecond);
}

struct Session {
    app: String,
    seen_live: Cell<bool>,
    window: isize,
    finder: Finder,
    /// 마이크가 켜질 때 있던 입력칸과 그 안의 글
    before: Vec<(Field, String)>,
}

/// 말하기 전의 글을 미리 봐 둔다.
/// Claude 앱처럼 자기 마이크 버튼이 있는 앱은 버튼을 누르는 순간 커서가 입력칸을 떠나고
/// 입력칸이 사라지기도 해서, 마이크가 켜진 뒤에 보면 늦을 수 있다.
/// 그런 앱이 맨 앞에 있을 때만 1초에 한 번 읽는다. 읽은 글은 저장하지도 보내지도 않는다.
struct Watch {
    /// 자기 마이크로 받아쓰기를 하는 앱의 실행 파일
    apps: Vec<String>,
    window: isize,
    wanted: bool,
    finder: Option<Finder>,
    fields: Vec<(Field, String)>,
    /// 입력칸을 못 찾았을 때 다시 찾아볼 시각과 그다음 간격
    retry: (Instant, Duration),
}

impl Watch {
    fn new() -> Watch {
        Watch { apps: Vec::new(), window: 0, wanted: false, finder: None, fields: Vec::new(), retry: (Instant::now(), Duration::from_secs(1)) }
    }

    fn finder(&mut self) -> Finder {
        self.finder.get_or_insert_with(Finder::new).clone()
    }

    fn learn(&mut self, exe: &str) {
        if !self.apps.iter().any(|a| a == exe) {
            self.apps.push(exe.into());
            self.window = 0; // 다음번에 이 창을 다시 판단한다
        }
    }

    fn refresh(&mut self) {
        let window = foreground();
        if window as isize != self.window {
            let exe = mic::window_app(window).0.to_lowercase();
            self.window = window as isize;
            self.wanted = (exe.ends_with("\\claude.exe") || self.apps.contains(&exe)) && !mic::skipped(&exe, &cfg().skip_apps);
            self.fields.clear();
            self.retry = (Instant::now(), Duration::from_secs(1));
        }
        if !self.wanted {
            return;
        }
        let finder = self.finder();
        if let Some(f) = finder.focused(window) {
            if let Some(t) = f.text() {
                self.fields = vec![(f, t)];
                return;
            }
        }
        // 커서가 다른 곳에 있으면 알던 입력칸을 계속 본다
        self.fields.retain_mut(|(f, old)| f.text().map(|t| *old = t).is_some());
        if self.fields.is_empty() && Instant::now() >= self.retry.0 {
            self.fields = read(finder.all(window));
            let gap = self.retry.1;
            self.retry = (Instant::now() + gap, (gap * 2).min(Duration::from_secs(20)));
        }
    }
}

fn read(found: Vec<Field>) -> Vec<(Field, String)> {
    found.into_iter().filter_map(|f| f.text().map(|t| (f, t))).collect()
}

enum End {
    Finished,
    /// 처리하는 사이 다시 말하기 시작함. 이어서 한꺼번에 정리한다.
    SpeakingAgain(Session),
}

pub fn run() {
    let Some(watcher) = mic::Watcher::new() else { return log("마이크 기록을 볼 수 없음") };
    mic::init();
    let mut known = Active::now();
    let mut session: Option<Session> = None;
    let mut watch = Watch::new();
    loop {
        watcher.wait();
        loop {
            let now = Active::now();
            if let Some(s) = session.take_if(|s| !s.speaking_in(&now)) {
                if let End::SpeakingAgain(s) = finish(s) {
                    session = Some(s);
                }
                known = now;
                continue; // 처리하는 동안 생긴 변화를 다시 본다
            }
            if session.is_none() && cfg().auto_clean {
                session = now.started_since(&known).iter().find_map(|app| begin(app, &mut watch));
            }
            if session.is_none() && cfg().auto_clean {
                watch.refresh();
            }
            known = now;
            break;
        }
    }
}

fn foreground() -> HWND {
    unsafe { GetForegroundWindow() }
}

fn begin(app: &str, watch: &mut Watch) -> Option<Session> {
    let window = foreground();
    let owner = mic::window_app(window);
    let ok = mic::is_dictation(app, &owner, &cfg().skip_apps);
    log(&format!("마이크 켜짐: {app} / 보는 창: {} / {}", owner.0, if ok { "받아쓰기로 봄" } else { "무시" }));
    if !ok {
        if !app.contains("maldadum") {
            status(format!("{}: 받아쓰기가 아닌 것 같아 넘어감", mic::short_name(app)));
        }
        return None;
    }
    status(format!("{}: 듣는 중", mic::short_name(app)));
    post(WM_LISTENING, 0, 0);
    let seen_live = Cell::new(false);
    let finder = watch.finder();
    let mut before = if watch.window == window as isize { std::mem::take(&mut watch.fields) } else { Vec::new() };
    let early = !before.is_empty();
    if mic::owns(app, &owner) {
        watch.learn(&owner.0.to_lowercase());
    }
    // 브라우저류는 처음 물어보면 입력칸 정보를 만드느라 잠깐 비어 있을 수 있다
    for _ in 0..if early { 0 } else { 5 } {
        let found = finder.focused(window).map(|f| vec![f]).unwrap_or_else(|| finder.all(window));
        before = read(found);
        if !before.is_empty() || !still_on(&Active::now(), app, &seen_live) {
            break;
        }
        ms(250);
    }
    log(&format!("입력칸 {}개{}, 글자 수 {:?}", before.len(), if early { " (미리 봐 둠)" } else { "" }, before.iter().map(|b| b.1.chars().count()).collect::<Vec<_>>()));
    Some(Session { app: app.into(), seen_live, window: window as isize, finder, before })
}

fn still_on(now: &Active, app: &str, seen: &Cell<bool>) -> bool {
    let mut s = seen.get();
    let on = now.has(app, &mut s);
    seen.set(s);
    on
}

impl Session {
    fn speaking_in(&self, now: &Active) -> bool {
        still_on(now, &self.app, &self.seen_live)
    }

    fn speaking(&self) -> bool {
        self.speaking_in(&Active::now())
    }

    /// 새 글이 써진 입력칸을 찾는다: (칸, 전체 글, 새로 써진 부분)
    fn changed(&self) -> Option<(Field, String, std::ops::Range<usize>)> {
        let mut alive = 0;
        for (f, old) in &self.before {
            let Some(t) = f.text() else { continue };
            alive += 1;
            if let Some(r) = inserted(old, &t) {
                return Some((f.copy(), t, r));
            }
        }
        // 녹음하는 동안 입력칸이 새로 만들어지는 앱도 있다.
        // 처음 글을 모르면(입력칸이 하나가 아니면) 어디까지가 새 글인지 알 수 없어 그만둔다.
        let [(old_field, old)] = &self.before[..] else { return None };
        if alive > 0 {
            return None;
        }
        let window = self.window as HWND;
        let found = self.finder.focused(window).map(|f| vec![f]).unwrap_or_else(|| self.finder.all(window));
        read(found).into_iter().filter(|(f, _)| !self.finder.same(old_field, f)).find_map(|(f, t)| inserted(old, &t).map(|r| (f, t, r)))
    }

    /// 입력칸을 읽을 수 있었는지. 읽었는데 새 글이 없으면 이미 보냈거나 취소한 것이다.
    fn readable(&self) -> bool {
        self.before.iter().any(|(f, _)| f.text().is_some())
    }
}

fn finish(s: Session) -> End {
    let window = s.window as HWND;
    // 1. 받아쓴 글이 다 써질 때까지 기다린다
    let start = Instant::now();
    let mut seen: Option<(Field, String, std::ops::Range<usize>)> = None;
    let mut since = Instant::now();
    let found = loop {
        if s.speaking() {
            return End::SpeakingAgain(s);
        }
        if foreground() != window {
            log("창이 바뀌어서 그만둠");
            return End::Finished;
        }
        let now = s.changed();
        if now.as_ref().map(|n| &n.1) != seen.as_ref().map(|n| &n.1) {
            since = Instant::now();
        }
        seen = now;
        if seen.is_some() && since.elapsed() >= SETTLED {
            break seen;
        }
        if s.before.is_empty() && seen.is_none() && start.elapsed() > Duration::from_millis(1500) || start.elapsed() > WAIT_TEXT {
            break None;
        }
        ms(200);
    };
    let Some((field, text, part)) = found else {
        log(&format!("새 글을 찾지 못함 (입력칸 {}개)", s.before.len()));
        status(format!("{}: 새로 써진 글을 찾지 못함 (읽을 수 있는 입력칸 {}개)", mic::short_name(&s.app), s.before.len()));
        if !s.readable() {
            post(WM_OFFER, 0, 0); // 자동으로 못 찾으면 버튼으로 대신한다
        }
        return End::Finished;
    };
    let spoken: String = text.chars().skip(part.start).take(part.len()).collect();
    log(&format!("말 끝남: 새 글 {}자 / 전체 {}자", part.len(), text.chars().count()));
    if spoken.chars().filter(|c| !c.is_whitespace()).count() < MIN_CHARS {
        status("짧은 말이라 그대로 둠".into());
        return End::Finished;
    }

    // 2. 정리
    let main = main_hwnd();
    let generation = unsafe { SendMessageW(main, WM_AUTO_BEGIN, 0, 0) };
    if generation < 0 {
        return End::Finished; // 다른 정리를 하는 중
    }
    let cancelled = || GENERATION.load(Relaxed) as isize != generation;
    let c = cfg();
    let result = engine::clean(&Job::Text(spoken.clone()), c.voice_ai, &c, &cancelled);
    if cancelled() {
        return End::Finished;
    }
    let done = |text: String, millis: u32| post(WM_AUTO_END, millis as usize, Box::into_raw(Box::new(text)) as isize);
    let (clean, ai) = match result {
        Ok(r) => r,
        Err(e) => {
            status(e.clone());
            done(format!("{e}\n말한 글은 그대로 뒀어요"), 5000);
            return End::Finished;
        }
    };

    // 3. 그 사이에 바뀐 것이 없을 때만 바꿔 넣는다
    if s.speaking() {
        done("이어서 듣는 중. 다 말하면 한꺼번에 정리할게요".into(), 2000);
        return End::SpeakingAgain(s);
    }
    if foreground() != window || field.text().as_deref() != Some(&text) {
        log("정리하는 사이 글이나 창이 바뀌어 그대로 둠");
        done("그 사이에 글이 바뀌어서 그대로 뒀어요".into(), 2500);
        return End::Finished;
    }
    if !field.select(&text, &part) {
        log("새 글을 선택하지 못함");
        unsafe { SendMessageW(main, WM_CLIP_SET, 0, &clean as *const String as isize) };
        done("바꿔 넣지 못해서 복사해 뒀어요. Ctrl+V로 넣으세요".into(), 5000);
        return End::Finished;
    }
    // 붙여넣은 뒤 원래 클립보드(스크린샷 등)를 되돌려 놓는다
    let saved = util::save_clipboard();
    unsafe { SendMessageW(main, WM_CLIP_SET, 0, &clean as *const String as isize) };
    let sent = !cancelled() && foreground() == window && util::send_ctrl(b'V' as u16);
    let mut pasted = false;
    for _ in 0..30 {
        ms(50);
        pasted = sent && field.text().is_none_or(|t| t != text);
        if pasted || !sent {
            break;
        }
    }
    status(format!("{}: {}", mic::short_name(&s.app), if pasted { "정리해서 넣음" } else { "정리했지만 바꿔 넣지 못함" }));
    log(if pasted { "바꿔 넣음" } else { "붙여넣기가 반영되지 않음" });
    if pasted {
        ms(150);
        unsafe { SendMessageW(main, WM_CLIP_RESTORE, 0, &saved as *const _ as isize) };
        post(WM_ORIGINAL, 0, Box::into_raw(Box::new(spoken)) as isize);
        done(format!("정리했어요 ({})   되돌리기 Ctrl+Z", ai.name()), 2200);
    } else {
        done("바꿔 넣지 못해서 복사해 뒀어요. Ctrl+V로 넣으세요".into(), 5000);
    }
    End::Finished
}
