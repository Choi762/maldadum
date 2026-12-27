//! 설정 파일(%APPDATA%\MalDadum). API 키는 Windows 계정으로 암호화(DPAPI)해서 저장한다.
use std::{fs, path::PathBuf, ptr::null_mut};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};

pub const DEFAULT_PROMPT: &str = include_str!("../res/prompt.txt");

/// 어떤 AI를 어떤 순서로 쓸지
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Route {
    GeminiFirst,
    ClaudeFirst,
    GeminiOnly,
    ClaudeOnly,
}

impl Route {
    pub const ALL: [(Route, &'static str, &'static str); 4] = [
        (Route::GeminiFirst, "gemini,claude", "Gemini 먼저, 한도가 끝나면 Claude"),
        (Route::ClaudeFirst, "claude,gemini", "Claude 먼저, 안 되면 Gemini"),
        (Route::GeminiOnly, "gemini", "Gemini만 (Claude는 켜지 않음)"),
        (Route::ClaudeOnly, "claude", "Claude만"),
    ];
    fn parse(s: &str) -> Option<Route> {
        Self::ALL.iter().find(|r| r.1 == s.replace(' ', "")).map(|r| r.0)
    }
    fn name(self) -> &'static str {
        Self::ALL.iter().find(|r| r.0 == self).unwrap().1
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub voice_ai: Route,
    pub text_ai: Route,
    pub gemini_model: String,
    pub claude_model: String,
    pub auto_clean: bool,
    pub skip_apps: String,
    pub drag_button: bool,
    pub drag_any_cursor: bool,
    pub talk_button: bool,
    /// 말하기 버튼 위치 "x,y". 비어 있으면 화면 오른쪽 아래.
    pub talk_pos: String,
    pub hotkeys: bool,
    pub record_hotkey: String,
    pub box_hotkey: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            voice_ai: Route::GeminiFirst,
            text_ai: Route::ClaudeFirst,
            gemini_model: "gemini-3.5-flash-lite".into(),
            claude_model: "sonnet".into(),
            auto_clean: true,
            skip_apps: "zoom, teams, discord, slack, kakaotalk, webex, skype, obs64".into(),
            drag_button: true,
            drag_any_cursor: false,
            talk_button: true,
            talk_pos: String::new(),
            hotkeys: false,
            record_hotkey: "Ctrl+Shift+Space".into(),
            box_hotkey: "Ctrl+Shift+A".into(),
        }
    }
}

impl Config {
    pub fn parse(text: &str) -> Config {
        let mut c = Config::default();
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            if k == "skip_apps" {
                c.skip_apps = v.into(); // 비워 두면 제외 없음
            }
            if v.is_empty() {
                continue;
            }
            match k {
                "voice_ai" => c.voice_ai = Route::parse(v).unwrap_or(c.voice_ai),
                "text_ai" => c.text_ai = Route::parse(v).unwrap_or(c.text_ai),
                "gemini_model" | "model" => c.gemini_model = v.into(), // model: 1.0 버전 이름
                "claude_model" => c.claude_model = v.into(),
                "auto_clean" => c.auto_clean = v == "1",
                "drag_button" => c.drag_button = v == "1",
                "drag_any_cursor" => c.drag_any_cursor = v == "1",
                "talk_button" => c.talk_button = v == "1",
                "talk_pos" => c.talk_pos = v.into(),
                "hotkeys" => c.hotkeys = v == "1",
                "record_hotkey" => c.record_hotkey = v.into(),
                "box_hotkey" => c.box_hotkey = v.into(),
                _ => {}
            }
        }
        c
    }

    pub fn render(&self) -> String {
        format!(
            "# 말다듬이 설정. 트레이 아이콘의 설정 창에서 바꾸는 것이 편합니다.\r\n\
             # 단축키와 Gemini 모델은 여기서만 바꿀 수 있고, 프로그램을 다시 켜면 적용됩니다.\r\n\
             voice_ai={}\r\ntext_ai={}\r\ngemini_model={}\r\nclaude_model={}\r\n\
             auto_clean={}\r\nskip_apps={}\r\ndrag_button={}\r\ndrag_any_cursor={}\r\n\
             talk_button={}\r\ntalk_pos={}\r\nhotkeys={}\r\nrecord_hotkey={}\r\nbox_hotkey={}\r\n",
            self.voice_ai.name(), self.text_ai.name(), self.gemini_model, self.claude_model,
            self.auto_clean as u8, self.skip_apps, self.drag_button as u8, self.drag_any_cursor as u8,
            self.talk_button as u8, self.talk_pos, self.hotkeys as u8, self.record_hotkey, self.box_hotkey
        )
    }

    pub fn load() -> Config {
        match fs::read_to_string(config_path()) {
            Ok(t) => Config::parse(&t),
            Err(_) => {
                let c = Config::default();
                c.save();
                c
            }
        }
    }

    pub fn save(&self) {
        let _ = fs::write(config_path(), self.render());
    }
}

pub fn dir() -> PathBuf {
    let d = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("MalDadum");
    let _ = fs::create_dir_all(&d);
    d
}

pub fn config_path() -> PathBuf {
    dir().join("config.ini")
}

pub fn prompt_path() -> PathBuf {
    // 1.1까지는 prompt.txt였다. 새 기본 규칙이 바로 쓰이도록 이름을 바꿨다.
    let p = dir().join("rules.txt");
    if !p.exists() {
        let _ = fs::write(&p, DEFAULT_PROMPT.replace("\r\n", "\n").replace('\n', "\r\n"));
    }
    p
}

pub fn read_log() -> String {
    fs::read_to_string(dir().join("log.txt")).unwrap_or_default()
}

/// 문제를 찾기 위한 기록. 글 내용은 남기지 않고 글자 수만 남긴다.
pub fn log(line: &str) {
    use std::io::Write;
    let p = dir().join("log.txt");
    if fs::metadata(&p).is_ok_and(|m| m.len() > 60_000) {
        let _ = fs::remove_file(&p);
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
        let mut t = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        let _ = write!(f, "{:02}-{:02} {:02}:{:02}:{:02} {line}\r\n", t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
}

pub fn load_prompt() -> String {
    match fs::read_to_string(prompt_path()) {
        Ok(t) if !t.trim().is_empty() => t.trim_start_matches('\u{feff}').to_string(),
        _ => DEFAULT_PROMPT.to_string(),
    }
}

fn dpapi(data: &[u8], encrypt: bool) -> Option<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
        let (n, z) = (null_mut(), CRYPTPROTECT_UI_FORBIDDEN);
        let ok = if encrypt {
            CryptProtectData(&input, n, n as _, n as _, n as _, z, &mut out)
        } else {
            CryptUnprotectData(&input, n as _, n as _, n as _, n as _, z, &mut out)
        };
        if ok == 0 {
            return None;
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(v)
    }
}

pub fn save_key(key: &str) -> bool {
    dpapi(key.trim().as_bytes(), true).is_some_and(|v| fs::write(dir().join("api.key"), v).is_ok())
}

pub fn load_key() -> Option<String> {
    let k = String::from_utf8(dpapi(&fs::read(dir().join("api.key")).ok()?, false)?).ok()?;
    (!k.is_empty()).then_some(k)
}

/// "Ctrl+Shift+Space" → (RegisterHotKey 수식키, 가상 키 코드)
pub fn parse_hotkey(s: &str) -> Option<(u32, u32)> {
    let (mut mods, mut key) = (0u32, None);
    for part in s.split('+') {
        let p = part.trim().to_ascii_uppercase();
        match p.as_str() {
            "ALT" => mods |= 1,
            "CTRL" => mods |= 2,
            "SHIFT" => mods |= 4,
            "WIN" => mods |= 8,
            _ if key.is_some() => return None,
            "SPACE" => key = Some(0x20),
            "ENTER" => key = Some(0x0D),
            _ if p.len() == 1 && p.as_bytes()[0].is_ascii_alphanumeric() => key = Some(p.as_bytes()[0] as u32),
            _ => {
                let n: u32 = p.strip_prefix('F')?.parse().ok()?;
                if !(1..=24).contains(&n) {
                    return None;
                }
                key = Some(0x6F + n);
            }
        }
    }
    let key = key?;
    // 글자 키를 수식키 없이 잡으면 타이핑이 막히므로 F키만 단독 허용
    (mods != 0 || key >= 0x70).then_some((mods, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("Ctrl+Shift+Space"), Some((6, 0x20)));
        assert_eq!(parse_hotkey("f9"), Some((0, 0x78)));
        assert_eq!(parse_hotkey("alt + q"), Some((1, 0x51)));
        for bad in ["A", "Space", "Ctrl", "Ctrl+A+B", "F99", "", "Ctrl+한"] {
            assert_eq!(parse_hotkey(bad), None, "{bad}");
        }
    }

    #[test]
    fn config_roundtrip() {
        let c = Config { drag_button: false, box_hotkey: "F8".into(), ..Default::default() };
        assert_eq!(Config::parse(&c.render()), c);
        assert_eq!(Config::parse("\u{feff}model=\n엉터리\nx=1\nvoice_ai=?"), Config::default());
        let c = Config { voice_ai: Route::ClaudeOnly, text_ai: Route::GeminiOnly, skip_apps: "".into(), hotkeys: true, ..Default::default() };
        assert_eq!(Config::parse(&c.render()), c);
    }

    #[test]
    fn key_encryption() {
        let enc = dpapi(b"secret-key", true).unwrap();
        assert!(!enc.windows(10).any(|w| w == b"secret-key"));
        assert_eq!(dpapi(&enc, false).unwrap(), b"secret-key");
    }
}
