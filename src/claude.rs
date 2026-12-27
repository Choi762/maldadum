//! Claude 구독으로 정리하기. 공식 Claude Code 프로그램을 정리하는 동안만 잠깐 실행한다.
use crate::{config, engine::{text_message, Fail}, util::ms};
use serde_json::Value;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::{env, fs, path::PathBuf, process::{Command, Stdio}, thread, time::{Duration, Instant}};

const NO_WINDOW: u32 = 0x0800_0000;
const NEW_CONSOLE: u32 = 0x0000_0010;

/// (설정값, 화면에 보일 이름)
pub const MODELS: [(&str, &str); 4] = [
    ("haiku", "Haiku - 가장 빠르고 사용량을 적게 씀"),
    ("sonnet", "Sonnet - 빠르면서 꼼꼼함 (추천)"),
    ("opus", "Opus - 더 똑똑하지만 사용량을 많이 씀"),
    ("fable", "Fable - 요금제에 따라 안 될 수 있음"),
];

/// Claude Code 실행 파일을 찾는다. (데스크톱 앱의 Claude.exe와는 다르다)
pub fn find() -> Option<PathBuf> {
    let dir = |k: &str| PathBuf::from(env::var_os(k).unwrap_or_default());
    let mut c = vec![dir("USERPROFILE").join(r".local\bin\claude.exe"), dir("LOCALAPPDATA").join(r"Microsoft\WinGet\Links\claude.exe")];
    if let Ok(rd) = fs::read_dir(dir("LOCALAPPDATA").join(r"Microsoft\WinGet\Packages")) {
        c.extend(rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("Anthropic.ClaudeCode")).map(|e| e.path().join("claude.exe")));
    }
    c.push(dir("APPDATA").join(r"npm\claude.cmd"));
    for p in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        let low = p.to_string_lossy().to_lowercase();
        if !low.contains("windowsapps") && !low.contains("anthropicclaude") {
            c.push(p.join("claude.exe"));
            c.push(p.join("claude.cmd"));
        }
    }
    c.into_iter().find(|p| p.is_file())
}

fn command(exe: &PathBuf) -> Command {
    let mut c = Command::new(exe);
    // API 키가 환경 변수에 있으면 구독 대신 요금이 청구되므로 뺀다
    c.env_remove("ANTHROPIC_API_KEY").env_remove("ANTHROPIC_AUTH_TOKEN").current_dir(config::dir());
    c
}

pub fn clean(text: &str, model: &str, cancelled: &dyn Fn() -> bool) -> Result<String, Fail> {
    let exe = find().ok_or("설치되지 않았어요. 설정의 'Claude 연결'을 눌러 주세요".to_string())?;
    let mut child = command(&exe)
        .args(["-p", "--model", model, "--effort", "low", "--output-format", "json"])
        .args(["--tools", "", "--strict-mcp-config", "--setting-sources", ""])
        .args(["--no-session-persistence", "--disable-slash-commands", "--system-prompt-file"])
        .arg(config::prompt_path())
        .creation_flags(NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "실행하지 못했어요".to_string())?;
    let (mut stdin, mut stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let msg = text_message(text);
    let reader = thread::spawn(move || {
        let _ = stdin.write_all(msg.as_bytes());
        drop(stdin);
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    });
    let start = Instant::now();
    while !matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
        if cancelled() || start.elapsed() > Duration::from_secs(90) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("답이 너무 오래 걸려요".to_string().into());
        }
        ms(50);
    }
    read_answer(&reader.join().unwrap_or_default())
}

fn read_answer(out: &str) -> Result<String, Fail> {
    let v: Value = out
        .lines()
        .rev()
        .find(|l| l.starts_with('{'))
        .and_then(|l| serde_json::from_str(l).ok())
        .ok_or("답을 읽지 못했어요. 설정에서 'Claude 연결'을 눌러 확인해 주세요".to_string())?;
    let text = v["result"].as_str().unwrap_or("").trim();
    if v["is_error"] != false {
        let low = text.to_lowercase();
        let status = v["api_error_status"].as_u64().unwrap_or(0);
        return Err(if status == 429 || low.contains("limit") {
            Fail { msg: "사용 한도가 끝났어요".into(), rest: Some(600) }
        } else if matches!(status, 401 | 403) || low.contains("login") || low.contains("log in") {
            "로그인이 필요해요. 설정의 'Claude 연결'을 눌러 주세요".to_string().into()
        } else if status == 404 {
            "이 모델은 쓸 수 없어요. 설정에서 다른 모델을 골라 주세요".to_string().into()
        } else {
            format!("오류가 났어요 ({status})").into()
        });
    }
    // 잘린 글로 원문을 덮어쓰지 않는다
    if text.is_empty() || v["stop_reason"] != "end_turn" {
        return Err("정리를 끝내지 못했어요".to_string().into());
    }
    Ok(text.to_string())
}

pub enum Status {
    Missing,
    LoggedOut,
    Ready,
}

pub fn status() -> Status {
    let Some(exe) = find() else { return Status::Missing };
    let out = command(&exe).args(["auth", "status"]).creation_flags(NO_WINDOW).stdin(Stdio::null()).output();
    let v: Value = out.ok().and_then(|o| serde_json::from_slice(&o.stdout).ok()).unwrap_or_default();
    if v["loggedIn"] == true { Status::Ready } else { Status::LoggedOut }
}

/// 설치 창을 연다. 진행 상황이 보이도록 콘솔을 띄운다.
pub fn install() -> bool {
    Command::new("cmd").args(["/k", "winget", "install", "--id", "Anthropic.ClaudeCode", "-e"]).creation_flags(NEW_CONSOLE).spawn().is_ok()
}

pub fn login() -> bool {
    find().is_some_and(|exe| command(&exe).args(["auth", "login"]).creation_flags(NEW_CONSOLE).spawn().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers() {
        let ok = "[알림]\n{\"is_error\":false,\"stop_reason\":\"end_turn\",\"result\":\" 가나\\n\"}\n";
        assert_eq!(read_answer(ok).ok().unwrap(), "가나");
        let err = |s: &str| read_answer(s).err().unwrap();
        assert_eq!(err(r#"{"is_error":true,"api_error_status":429,"result":"x"}"#).rest, Some(600));
        assert_eq!(err(r#"{"is_error":true,"result":"You've hit your limit"}"#).rest, Some(600));
        assert!(err(r#"{"is_error":true,"result":"Not logged in · Please run /login"}"#).msg.contains("로그인"));
        assert!(err(r#"{"is_error":true,"api_error_status":404,"result":"model"}"#).msg.contains("모델"));
        assert!(err(r#"{"is_error":false,"stop_reason":"max_tokens","result":"잘린"}"#).rest.is_none());
        assert!(!err("").msg.is_empty());
    }
}
