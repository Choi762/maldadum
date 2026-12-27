//! 어떤 프로그램이 마이크를 쓰는지 알아낸다. 소리는 듣지 않는다.
//! 1) 지금 녹음 중인 프로그램 목록(Windows 볼륨 믹서와 같은 정보)
//! 2) Windows가 남기는 마이크 사용 기록(설정 > 개인 정보 > 마이크에 보이는 것)
//! 앱에 따라 한쪽에만 보일 수 있어 둘 다 본다.
use crate::util::wide;
use std::{collections::{HashMap, HashSet}, ptr::{null, null_mut}};
use windows::core::Interface;
use windows::Win32::{Media::Audio::*, System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED}};
use windows_sys::Win32::{Foundation::*, Storage::Packaging::Appx::GetPackageFamilyName, System::{Registry::*, Threading::*}, UI::WindowsAndMessaging::GetWindowThreadProcessId};

const STORE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

fn open(path: &str, access: u32) -> Option<HKEY> {
    let mut k = null_mut();
    (unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(path).as_ptr(), 0, access, &mut k) } == 0).then_some(k)
}

fn number(key: HKEY, sub: &str, name: &str) -> u64 {
    let (mut v, mut n) = (0u64, 8u32);
    unsafe { RegGetValueW(key, wide(sub).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_QWORD, null_mut(), &mut v as *mut _ as _, &mut n) };
    v
}

/// 사용 기록에서 아직 끝나지 않은 프로그램 → 쓰기 시작한 시각
fn recorded() -> HashMap<String, u64> {
    let mut out = HashMap::new();
    for path in [STORE.to_string(), format!(r"{STORE}\NonPackaged")] {
        let Some(k) = open(&path, KEY_READ) else { continue };
        for i in 0.. {
            let (mut b, mut n) = ([0u16; 512], 512u32);
            if unsafe { RegEnumKeyExW(k, i, b.as_mut_ptr(), &mut n, null(), null_mut(), null_mut(), null_mut()) } != 0 {
                break;
            }
            let name = String::from_utf16_lossy(&b[..n as usize]);
            let start = number(k, &name, "LastUsedTimeStart");
            if start != 0 && number(k, &name, "LastUsedTimeStop") == 0 {
                out.insert(name.to_lowercase(), start);
            }
        }
        unsafe { RegCloseKey(k) };
    }
    out
}

/// 지금 실제로 녹음 중인 프로그램들
fn capturing() -> windows::core::Result<HashSet<String>> {
    let mut out = HashSet::new();
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let mics = all.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        for i in 0..mics.GetCount()? {
            // 마이크 하나를 못 읽어도 나머지는 본다
            let sessions = mics.Item(i).and_then(|m| m.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)).and_then(|m| m.GetSessionEnumerator());
            let sessions = match sessions {
                Ok(s) => s,
                Err(e) if i + 1 == mics.GetCount()? && out.is_empty() => return Err(e),
                Err(_) => continue,
            };
            for j in 0..sessions.GetCount()? {
                let Ok(s) = sessions.GetSession(j) else { continue };
                if s.GetState() != Ok(AudioSessionStateActive) {
                    continue;
                }
                if let Ok(pid) = s.cast::<IAudioSessionControl2>().and_then(|c| c.GetProcessId()) {
                    let (exe, pkg) = process_app(pid);
                    let name = if pkg.is_empty() { exe.replace('\\', "#") } else { pkg };
                    out.insert(if name.is_empty() { format!("pid{pid}") } else { name.to_lowercase() });
                }
            }
        }
    }
    Ok(out)
}

/// 지금 마이크를 쓰는 프로그램들
#[derive(Default)]
pub struct Active {
    live: HashSet<String>,
    recorded: HashMap<String, u64>,
}

impl Active {
    pub fn now() -> Active {
        Active { live: capturing().unwrap_or_default(), recorded: recorded() }
    }

    /// `before`에는 없던, 새로 마이크를 켠 프로그램들
    pub fn started_since(&self, before: &Active) -> Vec<String> {
        let mut v: Vec<String> = self.live.difference(&before.live).cloned().collect();
        v.extend(self.recorded.iter().filter(|(a, t)| before.recorded.get(*a) != Some(t) && !v.contains(a)).map(|(a, _)| a.clone()).collect::<Vec<_>>());
        v
    }

    /// 아직 쓰는 중인지. 녹음 목록에 한 번이라도 보인 앱은 그쪽만 믿는다.
    /// (사용 기록은 앱이 비정상 종료하면 "사용 중"으로 남기도 한다)
    pub fn has(&self, app: &str, seen_live: &mut bool) -> bool {
        *seen_live |= self.live.contains(app);
        if *seen_live { self.live.contains(app) } else { self.recorded.contains_key(app) }
    }
}

pub fn init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    if let Err(e) = capturing() {
        crate::config::log(&format!("녹음 중인 프로그램 목록을 볼 수 없음: {:#x}", e.code().0));
    }
}

/// 사용 기록이 바뀌거나 1초가 지날 때까지 잠든다.
pub struct Watcher {
    key: HKEY,
    event: HANDLE,
}

impl Watcher {
    pub fn new() -> Option<Watcher> {
        unsafe {
            let mut key = null_mut();
            // 마이크를 한 번도 안 쓴 PC에는 이 자리가 없을 수 있어 만들어 둔다
            if RegCreateKeyExW(HKEY_CURRENT_USER, wide(STORE).as_ptr(), 0, null(), 0, KEY_READ | KEY_NOTIFY, null(), &mut key, null_mut()) != 0 {
                return None;
            }
            let w = Watcher { key, event: CreateEventW(null(), 0, 0, null()) };
            w.arm();
            Some(w)
        }
    }
    fn arm(&self) {
        unsafe { RegNotifyChangeKeyValue(self.key, 1, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, self.event, 1) };
    }
    pub fn wait(&self) {
        unsafe { WaitForSingleObject(self.event, 1000) };
        self.arm(); // 읽기 전에 다시 걸어야 그 사이의 변화를 놓치지 않는다
    }
}

/// 창을 가진 프로그램의 (실행 파일 경로, 스토어 앱 이름)
pub fn window_app(h: HWND) -> (String, String) {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        process_app(pid)
    }
}

fn process_app(pid: u32) -> (String, String) {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if p.is_null() {
            return Default::default();
        }
        let (mut b, mut n) = ([0u16; 1024], 1024u32);
        let exe = if QueryFullProcessImageNameW(p, 0, b.as_mut_ptr(), &mut n) != 0 { String::from_utf16_lossy(&b[..n as usize]) } else { String::new() };
        let mut n = 1024u32;
        let pkg = if GetPackageFamilyName(p, &mut n, b.as_mut_ptr()) == 0 { String::from_utf16_lossy(&b[..(n as usize).saturating_sub(1)]) } else { String::new() };
        CloseHandle(p);
        (exe, pkg)
    }
}

/// 다른 회사의 받아쓰기 프로그램 이름에 흔히 들어가는 말
const DICTATION_TOOLS: [&str; 9] = ["wispr", "whisper", "typeless", "dictat", "voice", "speech", "handy", "willow", "msedgewebview2"];

pub fn skipped(name: &str, skip: &str) -> bool {
    skip.split(',').map(|s| s.trim().to_lowercase()).any(|s| !s.is_empty() && name.contains(&s))
}

/// 보고 있는 창의 프로그램이 자기 마이크를 켠 것인지
pub fn owns(app: &str, window: &(String, String)) -> bool {
    let (exe, pkg) = (window.0.to_lowercase(), window.1.to_lowercase());
    (!exe.is_empty() && app.replace('#', "\\") == exe) || (!pkg.is_empty() && app == pkg)
}

/// 받아쓰기일 가능성이 있는 마이크 사용인지.
/// Windows 음성 입력, 알려진 받아쓰기 프로그램, 지금 보고 있는 프로그램 자신이 켠 마이크만 인정한다.
pub fn is_dictation(app: &str, window: &(String, String), skip: &str) -> bool {
    let app = app.to_lowercase();
    if app.contains("maldadum") || skipped(&app, skip) {
        return false;
    }
    if app.starts_with("microsoftwindows.") || app.starts_with("microsoft.windows.") || app.contains(":#windows#") {
        return true;
    }
    if skipped(&window.0.to_lowercase(), skip) {
        return false; // 통화 앱이 부품 프로그램(WebView)으로 마이크를 쓰는 경우
    }
    DICTATION_TOOLS.iter().any(|t| app.contains(t)) || owns(&app, window)
}

/// 화면에 보여 줄 짧은 이름
pub fn short_name(app: &str) -> String {
    if app.starts_with("microsoftwindows.") || app.contains(":#windows#") {
        return "Windows 음성 입력".into();
    }
    let s = app.rsplit('#').next().unwrap_or(app);
    s.split('_').next().unwrap_or(s).trim_end_matches(".exe").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictation() {
        let chrome = (r"C:\Program Files\Google\Chrome\chrome.exe".to_string(), String::new());
        let claude = (r"C:\Program Files\WindowsApps\Claude_1\app\claude.exe".to_string(), "Claude_pzs8sxrjxfjjc".to_string());
        let skip = "zoom, Discord";
        assert!(is_dictation("MicrosoftWindows.Client.CBS_cw5n1h2txyewy", &chrome, skip));
        assert!(is_dictation("C:#Windows#System32#Speech#x.exe", &chrome, skip));
        assert!(is_dictation("C:#Program Files#Google#Chrome#chrome.exe", &chrome, skip));
        assert!(is_dictation("Claude_pzs8sxrjxfjjc", &claude, skip));
        assert!(!is_dictation("Claude_pzs8sxrjxfjjc", &chrome, skip)); // 다른 창을 보는 중
        let discord = (r"C:\u\Discord.exe".to_string(), String::new());
        assert!(!is_dictation("C:#u#Discord.exe", &discord, skip));
        assert!(!is_dictation("C:#u#MalDadum.exe", &(r"C:\u\MalDadum.exe".into(), String::new()), ""));
        assert!(!is_dictation("", &Default::default(), ""));
    }

    #[test]
    fn tools_and_calls() {
        let chrome = (r"C:\c\chrome.exe".to_string(), String::new());
        let teams = (r"C:\t\ms-teams.exe".to_string(), String::new());
        assert!(is_dictation("c:#w#wispr flow.exe", &chrome, "teams"));
        assert!(is_dictation("c:#e#msedgewebview2.exe", &chrome, "teams"));
        assert!(!is_dictation("c:#e#msedgewebview2.exe", &teams, "teams"));
        assert!(!is_dictation("c:#o#other.exe", &chrome, "teams"));
        assert_eq!(short_name("claude_pzs8sxrjxfjjc"), "claude");
        assert_eq!(short_name("c:#c#chrome.exe"), "chrome");
    }

    #[test]
    fn start_and_stop() {
        let a = |live: &[&str], rec: &[(&str, u64)]| Active { live: live.iter().map(|s| s.to_string()).collect(), recorded: rec.iter().map(|(s, t)| (s.to_string(), *t)).collect() };
        assert_eq!(a(&["x"], &[]).started_since(&a(&[], &[])), ["x"]);
        assert_eq!(a(&["x"], &[("x", 2)]).started_since(&a(&[], &[])), ["x"]);
        assert_eq!(a(&[], &[("x", 2)]).started_since(&a(&[], &[("x", 1)])), ["x"]); // 옛 기록이 남아 있던 앱
        assert!(a(&["x"], &[("x", 1)]).started_since(&a(&["x"], &[("x", 1)])).is_empty());
        // 녹음 목록에서 본 앱은 사용 기록이 남아 있어도 끝난 것으로 본다
        let mut seen = false;
        assert!(a(&["x"], &[]).has("x", &mut seen));
        assert!(!a(&[], &[("x", 1)]).has("x", &mut seen));
        let mut seen = false;
        assert!(a(&[], &[("x", 1)]).has("x", &mut seen));
        assert!(!a(&[], &[]).has("x", &mut seen));
    }
}
