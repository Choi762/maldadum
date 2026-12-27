//! Gemini 호출. Windows에 들어 있는 WinHTTP를 써서 별도 통신 라이브러리가 없다.
use crate::{engine::{text_message, Fail, Job}, util::wide};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{ffi::c_void, ptr::{null, null_mut}, thread::sleep, time::Duration};
use windows_sys::Win32::Networking::WinHttp::*;

const NO_SPEECH: &str = "[NO_SPEECH]";

struct Handle(*mut c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn check(h: *mut c_void) -> Result<Handle, String> {
    if h.is_null() { Err(NET.into()) } else { Ok(Handle(h)) }
}
const NET: &str = "인터넷 연결을 확인해 주세요";

fn http(method: &str, path: &str, key: &str, body: &[u8]) -> Result<(u32, String), String> {
    // 자동 테스트에서만 쓰는 로컬 주소 (예: 127.0.0.1:8099)
    let local = std::env::var("MALDADUM_TEST_SERVER").ok();
    let (host, port, flags) = match local.as_deref().and_then(|s| s.split_once(':')) {
        Some((_, p)) => ("127.0.0.1", p.parse().unwrap_or(0), 0),
        None => ("generativelanguage.googleapis.com", 443, WINHTTP_FLAG_SECURE),
    };
    unsafe {
        let ses = check(WinHttpOpen(wide("MalDadum/1.0").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0))?;
        WinHttpSetTimeouts(ses.0, 10_000, 10_000, 60_000, 90_000);
        let con = check(WinHttpConnect(ses.0, wide(host).as_ptr(), port, 0))?;
        let req = check(WinHttpOpenRequest(con.0, wide(method).as_ptr(), wide(path).as_ptr(), null(), null(), null(), flags))?;
        let head = wide(&format!("Content-Type: application/json\r\nx-goog-api-key: {key}\r\n"));
        let n = body.len() as u32;
        if WinHttpSendRequest(req.0, head.as_ptr(), u32::MAX, body.as_ptr() as _, n, n, 0) == 0
            || WinHttpReceiveResponse(req.0, null_mut()) == 0
        {
            return Err(NET.into());
        }
        let (mut status, mut len) = (0u32, 4u32);
        WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, null(), &mut status as *mut _ as _, &mut len, null_mut());
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let mut got = 0;
            if WinHttpReadData(req.0, buf.as_mut_ptr() as _, buf.len() as u32, &mut got) == 0 {
                return Err(NET.into());
            }
            if got == 0 {
                break;
            }
            out.extend_from_slice(&buf[..got as usize]);
        }
        Ok((status, String::from_utf8_lossy(&out).into_owned()))
    }
}

fn request_body(job: &Job, model: &str, prompt: &str) -> Vec<u8> {
    let parts = match job {
        Job::Audio(wav) => json!([
            {"inlineData": {"mimeType": "audio/wav", "data": STANDARD.encode(wav)}},
            {"text": format!("이 음성을 듣고 규칙대로 다듬은 글만 출력해. 사람 말소리가 전혀 없으면 {NO_SPEECH} 만 출력해.")}
        ]),
        Job::Text(t) => json!([{"text": text_message(t)}]),
    };
    let mut body = json!({"systemInstruction": {"parts": [{"text": prompt}]}, "contents": [{"role": "user", "parts": parts}]});
    // 바뀐 결정을 가려내려면 조금은 생각해야 한다. 2.x 모델은 이 값을 받지 않는다.
    if !model.starts_with("gemini-2") {
        body["generationConfig"] = json!({"thinkingConfig": {"thinkingLevel": "LOW"}});
    }
    body.to_string().into_bytes()
}

fn read_error(status: u32, body: &str) -> String {
    let bad_key = body.contains("API_KEY_INVALID") || body.contains("API key");
    match status {
        400 | 401 | 403 if bad_key || status != 400 => "API 키가 올바르지 않아요. 설정에서 다시 넣어 주세요".into(),
        404 => "설정에 적힌 모델을 찾을 수 없어요. gemini_model 값을 확인해 주세요".into(),
        429 => "무료 한도가 끝났어요".into(),
        500..=599 => "Gemini 서버가 붐벼요. 잠시 뒤에 다시 해 주세요".into(),
        _ => format!("Gemini 오류 {status}"),
    }
}

fn read_answer(body: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(body).map_err(|_| "Gemini 답을 읽지 못했어요".to_string())?;
    let c = &v["candidates"][0];
    // 중간에 잘린 글로 원문을 덮어쓰지 않도록, 정상 종료가 아니면 실패로 본다
    if c["finishReason"] != "STOP" {
        let why = c["finishReason"].as_str().or(v["promptFeedback"]["blockReason"].as_str()).unwrap_or("빈 답");
        return Err(format!("Gemini가 정리를 끝내지 못했어요 ({why})"));
    }
    let text: String = c["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["thought"] != true)
        .filter_map(|p| p["text"].as_str())
        .collect();
    match text.trim() {
        "" => Err("Gemini가 빈 답을 보냈어요".into()),
        NO_SPEECH => Err("말소리를 찾지 못했어요".into()),
        t => Ok(t.to_string()),
    }
}

pub fn clean(job: &Job, key: &str, model: &str, prompt: &str) -> Result<String, Fail> {
    let body = request_body(job, model, prompt);
    let path = format!("/v1beta/models/{model}:generateContent");
    let mut res = http("POST", &path, key, &body)?;
    if res.0 >= 500 {
        sleep(Duration::from_millis(1500));
        res = http("POST", &path, key, &body)?;
    }
    match res.0 {
        200 => Ok(read_answer(&res.1)?),
        // 하루 한도면 1시간 뒤에, 분당 한도면 1분 뒤에 다시 시도한다
        429 => Err(Fail { msg: read_error(429, ""), rest: Some(if res.1.contains("PerDay") { 3600 } else { 60 }) }),
        n => Err(read_error(n, &res.1).into()),
    }
}

/// 키와 모델 이름이 맞는지 확인
pub fn check_key(key: &str, model: &str) -> Result<(), String> {
    let (s, b) = http("GET", &format!("/v1beta/models/{model}"), key, &[])?;
    if s == 200 { Ok(()) } else { Err(read_error(s, &b)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers() {
        let ok = r#"{"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"생각","thought":true},{"text":" 가"},{"text":"나\n"}]}}]}"#;
        assert_eq!(read_answer(ok).unwrap(), "가나");
        for bad in [
            r#"{"candidates":[{"finishReason":"MAX_TOKENS","content":{"parts":[{"text":"잘린"}]}}]}"#,
            r#"{"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"[NO_SPEECH]"}]}}]}"#,
            r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#,
            "<html>",
        ] {
            assert!(read_answer(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn errors() {
        assert!(read_error(400, r#"{"reason":"API_KEY_INVALID"}"#).contains("키"));
        assert!(!read_error(400, "other").contains("키"));
        assert!(read_error(429, "").contains("한도"));
    }

    #[test]
    fn bodies() {
        let v: Value = serde_json::from_slice(&request_body(&Job::Text("따\"옴\n표".into()), "gemini-2.5-flash", "p")).unwrap();
        assert!(v["contents"][0]["parts"][0]["text"].as_str().unwrap().contains("따\"옴\n표"));
        let v: Value = serde_json::from_slice(&request_body(&Job::Audio(vec![1, 2, 3]), "gemini-3.5-flash-lite", "p")).unwrap();
        assert_eq!(v["contents"][0]["parts"][0]["inlineData"]["data"], "AQID");
        assert_eq!(v["generationConfig"]["thinkingConfig"]["thinkingLevel"], "LOW");
    }
}
