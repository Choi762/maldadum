//! 어떤 AI로 정리할지 고르고, 안 되면 다음 AI로 넘어간다.
use crate::{claude, config::{self, Config, Route}, gemini};
use std::{sync::Mutex, time::{Duration, Instant}};

#[derive(Clone)]
pub enum Job {
    Audio(Vec<u8>),
    Text(String),
}

pub struct Fail {
    pub msg: String,
    /// 사용 한도가 끝난 경우, 이 AI를 건너뛸 시간(초)
    pub rest: Option<u64>,
}

impl From<String> for Fail {
    fn from(msg: String) -> Self {
        Fail { msg, rest: None }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ai {
    Gemini,
    Claude,
}

impl Ai {
    pub fn name(self) -> &'static str {
        if self == Ai::Gemini { "Gemini" } else { "Claude" }
    }
}

/// 한도가 끝난 AI를 언제까지 쉬게 할지 [Gemini, Claude]
static REST: Mutex<[Option<Instant>; 2]> = Mutex::new([None, None]);

fn order(route: Route, audio: bool, resting: [bool; 2]) -> Vec<Ai> {
    if audio {
        return vec![Ai::Gemini]; // 소리는 Gemini만 들을 수 있다
    }
    let all = match route {
        Route::GeminiFirst => vec![Ai::Gemini, Ai::Claude],
        Route::ClaudeFirst => vec![Ai::Claude, Ai::Gemini],
        Route::GeminiOnly => vec![Ai::Gemini],
        Route::ClaudeOnly => vec![Ai::Claude],
    };
    let ready: Vec<Ai> = all.iter().copied().filter(|a| !resting[*a as usize]).collect();
    if ready.is_empty() { all } else { ready }
}

pub fn text_message(t: &str) -> String {
    format!("아래 <원문>을 규칙대로 다듬은 글만 출력해.\n<원문>\n{t}\n</원문>")
}

pub fn clean(job: &Job, route: Route, c: &Config, cancelled: &dyn Fn() -> bool) -> Result<(String, Ai), String> {
    let now = Instant::now();
    let resting = REST.lock().unwrap().map(|t| t.is_some_and(|t| t > now));
    let mut errors = Vec::new();
    for ai in order(route, matches!(job, Job::Audio(_)), resting) {
        if cancelled() {
            break;
        }
        let t = Instant::now();
        let r = match (ai, job) {
            (Ai::Claude, Job::Text(text)) => claude::clean(text, &c.claude_model, cancelled),
            _ => match config::load_key() {
                Some(k) => gemini::clean(job, &k, &c.gemini_model, &config::load_prompt()),
                None => Err("API 키가 없어요. 설정에서 넣어 주세요".to_string().into()),
            },
        };
        match r {
            Ok(text) => {
                config::log(&format!("{} 정리 성공 {:.1}초", ai.name(), t.elapsed().as_secs_f32()));
                return Ok((text, ai));
            }
            Err(f) => {
                config::log(&format!("{} 실패: {}", ai.name(), f.msg));
                if let Some(s) = f.rest {
                    REST.lock().unwrap()[ai as usize] = Some(Instant::now() + Duration::from_secs(s));
                }
                errors.push(format!("{}: {}", ai.name(), f.msg));
            }
        }
    }
    Err(errors.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_order() {
        use Ai::*;
        let none = [false, false];
        assert_eq!(order(Route::GeminiFirst, false, none), [Gemini, Claude]);
        assert_eq!(order(Route::ClaudeFirst, false, none), [Claude, Gemini]);
        assert_eq!(order(Route::GeminiFirst, false, [true, false]), [Claude]); // 한도 끝난 Gemini는 건너뜀
        assert_eq!(order(Route::GeminiFirst, false, [true, true]), [Gemini, Claude]); // 둘 다 끝나면 그래도 시도
        assert_eq!(order(Route::GeminiOnly, false, [true, false]), [Gemini]); // 끈 Claude는 절대 켜지 않음
        assert_eq!(order(Route::ClaudeOnly, true, none), [Gemini]);
    }
}
