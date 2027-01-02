//! Korean command phrases, mapped onto the English ones the local matchers already
//! know, plus spoken confirmation/refusal answers, app commands, field detectors,
//! credential markers, and consequential control labels.
//!
//! Every function ignores text without Hangul characters, so English and other languages
//! take the exact same path as before. Only local matchers use the result; the model
//! always receives the user's own words.

use crate::app_command::AppCommand;

/// Phrases that mean the same thing as a whole normalized utterance.
const PHRASES: &[(&str, &[&str])] = &[
    (
        "stop",
        &[
            "멈춰", "멈춰줘", "멈추세요", "멈춰요", "그만", "그만해", "그만해줘", "그만하세요",
            "중지", "중지해", "중지해줘", "정지", "정지해", "스톱", "멈춤", "그만둬",
            "그만둬줘", "작업 멈춰", "작업 중지", "동작 멈춰", "동작 중지", "실행 중지",
            "실행 멈춰", "잠깐만 멈춰", "이제 그만", "됐어 그만",
        ],
    ),
    (
        "cancel",
        &["취소", "취소해", "취소해줘", "취소하세요", "중단", "중단해", "중단해줘"],
    ),
    (
        "stop everything",
        &[
            "전부 멈춰", "다 멈춰", "모두 멈춰", "전부 그만", "다 그만", "모두 그만",
            "전부 중지", "모두 중지", "전체 중지", "전체 취소", "전부 취소", "다 취소",
            "모두 취소", "다 중단", "전부 중단",
        ],
    ),
    (
        "wait",
        &[
            "잠깐", "잠깐만", "잠시만", "잠시만요", "기다려", "기다려줘", "잠깐 기다려",
            "잠시 기다려", "일단 멈춰", "일시정지", "일시 정지",
        ],
    ),
    (
        "scratch that",
        &["아니야 취소", "방금 거 취소", "아까 거 취소", "없던 일로 해", "무시해"],
    ),
    ("never mind", &["신경 쓰지 마", "괜찮아", "됐어", "그냥 놔둬", "아무것도 아니야"]),
    ("cancel previous task", &["이전 작업 취소", "방금 작업 취소", "앞선 작업 취소"]),
    ("cancel first task", &["첫 번째 작업 취소", "첫 작업 취소"]),
    ("continue", &["계속", "계속해", "계속해줘", "계속하세요", "이어서 해", "재개", "재개해"]),
    ("yes", &["예", "네", "응", "어", "맞아", "맞아요", "그렇지"]),
    ("no", &["아니", "아니요", "아니오", "아뇨", "아닌데"]),
    ("okay", &["좋아", "좋아요", "알겠어", "알겠습니다", "오케이", "확인"]),
    ("go back", &["뒤로", "뒤로 가", "뒤로가기", "이전 페이지", "이전으로"]),
    ("go forward", &["앞으로", "앞으로 가", "앞으로가기", "다음 페이지"]),
    ("refresh page", &["새로고침", "새로 고침", "다시 불러오기", "리로드"]),
    ("close tab", &["탭 닫아", "탭 닫기", "현재 탭 닫아", "이 탭 닫아"]),
    ("new tab", &["새 탭", "새 탭 열어", "새 탭 열기"]),
    ("next tab", &["다음 탭", "다음 탭으로"]),
    ("previous tab", &["이전 탭", "이전 탭으로"]),
    ("reopen closed tab", &["닫은 탭 다시 열어", "닫은 탭 복구"]),
    ("undo", &["실행 취소", "되돌리기", "되돌려", "방금 거 되돌려"]),
    ("redo", &["다시 실행", "재실행"]),
    ("copy", &["복사", "복사해", "복사해줘"]),
    ("paste", &["붙여넣기", "붙여 넣어", "붙여넣어줘"]),
    ("cut", &["잘라내기", "잘라내", "잘라내줘"]),
    ("select all", &["모두 선택", "전체 선택", "다 선택해"]),
    ("save", &["저장", "저장해", "저장해줘"]),
    ("zoom in", &["확대", "확대해", "화면 확대"]),
    ("zoom out", &["축소", "축소해", "화면 축소"]),
    ("reset zoom", &["배율 초기화", "원래 크기로", "확대 초기화"]),
    ("find on page", &["페이지에서 찾기", "페이지 내 검색"]),
    ("press enter", &["엔터", "엔터 눌러", "엔터키 눌러"]),
    ("press escape", &["esc", "esc 눌러", "이스케이프 눌러"]),
    ("volume up", &["볼륨 올려", "소리 키워", "음량 올려", "볼륨 업"]),
    ("volume down", &["볼륨 내려", "소리 줄여", "음량 내려", "볼륨 다운"]),
    ("mute", &["음소거", "소리 꺼", "뮤트"]),
    ("unmute", &["음소거 해제", "소리 켜"]),
    ("pause", &["일시정지", "재생 일시정지", "음악 멈춰", "영상 멈춰"]),
    ("play", &["재생", "재생해", "계속 재생"]),
    ("fullscreen", &["전체 화면", "전체화면", "풀스크린"]),
    ("exit fullscreen", &["전체 화면 종료", "전체화면 해제"]),
    ("next track", &["다음 곡", "다음 트랙", "다음 영상"]),
    ("previous track", &["이전 곡", "이전 트랙", "이전 영상"]),
    ("minimize window", &["최소화", "창 최소화"]),
    ("maximize window", &["최대화", "창 최대화"]),
    ("page down", &["페이지 아래로", "다음 쪽"]),
    ("page up", &["페이지 위로", "이전 쪽"]),
    ("scroll down", &["아래로 스크롤", "스크롤 내려", "밑으로 내려", "아래로 내려"]),
    ("scroll down a bit", &["조금만 내려", "살짝 내려", "조금 아래로 스크롤"]),
    ("scroll up", &["위로 스크롤", "스크롤 올려", "위로 올려"]),
    ("scroll up a bit", &["조금만 올려", "살짝 올려", "조금 위로 스크롤"]),
    ("scroll left", &["왼쪽으로 스크롤", "왼쪽으로"]),
    ("scroll right", &["오른쪽으로 스크롤", "오른쪽으로"]),
    ("scroll to the top", &["맨 위로", "맨 위로 스크롤", "제일 위로"]),
    ("scroll to the bottom", &["맨 아래로", "맨 아래로 스크롤", "제일 아래로"]),
];

/// Polite prefixes stripped before command matching (longer first).
const LEADING_FILLERS: &[&str] = &[
    "제발", "잠시", "잠깐", "일단", "지금", "빨리", "얼른", "바로", "저기", "어", "음", "아",
    "그", "자", "야", "좀", "그냥",
];

/// Polite suffixes stripped before command matching (longer first).
const TRAILING_FILLERS: &[&str] = &[
    "주세요", "해줘", "줘요", "줘", "세요", "요", "좀", "빨리", "지금", "바로", "고마워",
    "감사합니다",
];

/// Openings that decide how the rest of the sentence relates to the running task.
const LEADS: &[(&str, &str)] = &[
    ("그다음에", "and then"),
    ("그리고 나서", "and then"),
    ("잠깐만", "wait"),
    ("잠시만", "wait"),
    ("잠깐", "wait"),
    ("실은", "actually"),
    ("사실은", "actually"),
    ("사실", "actually"),
    ("아니", "no wait"),
    ("내 말은", "i mean"),
    ("그러니까", "i mean"),
    ("바꿔줘", "make it"),
    ("그리고", "and"),
    ("또한", "also"),
    ("하지만", "but"),
    ("근데", "but"),
];

const OPEN_VERBS: &[&str] = &["열어줘", "열어", "열기", "실행해줘", "실행해", "켜줘", "켜"];

const TARGETS: &[(&str, &[&str])] = &[
    ("calculator", &["계산기"]),
    ("notepad", &["메모장", "노트"]),
    ("explorer", &["파일 탐색기", "탐색기", "파인더"]),
    ("settings", &["설정", "시스템 설정"]),
    ("terminal", &["터미널", "명령 프롬프트", "콘솔"]),
    ("paint", &["그림판"]),
    ("browser", &["브라우저", "크롬", "웹 브라우저"]),
    ("downloads", &["다운로드", "다운로드 폴더"]),
    ("documents", &["문서", "문서 폴더"]),
    ("desktop", &["바탕화면", "데스크톱"]),
    ("youtube", &["유튜브", "youtube"]),
    ("google", &["구글", "google"]),
    ("github", &["깃허브", "github"]),
];

fn is_hangul(c: char) -> bool {
    matches!(c, '\u{AC00}'..='\u{D7A3}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}')
}

/// True when the string contains any Hangul character.
pub fn has_korean(s: &str) -> bool {
    s.chars().any(is_hangul)
}

/// Normalizes Korean and mixed Korean/English text for deterministic matching.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_space = false;
    for ch in s.chars() {
        let mapped = if ch.is_ascii_uppercase() {
            ch.to_ascii_lowercase()
        } else {
            ch
        };
        if mapped.is_whitespace()
            || matches!(
                mapped,
                '.' | '!' | '?' | ',' | ';' | ':' | '…' | '"' | '\'' | '“' | '”' | '‘' | '’'
                    | '(' | ')' | '[' | ']' | '·'
            )
        {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(mapped);
    }
    out
}

fn strip_fillers(mut text: &str) -> &str {
    loop {
        let before = text;
        for f in LEADING_FILLERS {
            if let Some(rest) = text.strip_prefix(f) {
                let trimmed = rest.trim_start();
                if !trimmed.is_empty() {
                    text = trimmed;
                    break;
                }
            }
        }
        if text == before {
            break;
        }
    }
    loop {
        let before = text;
        for f in TRAILING_FILLERS {
            if let Some(rest) = text.strip_suffix(f) {
                let trimmed = rest.trim_end();
                if !trimmed.is_empty() {
                    text = trimmed;
                    break;
                }
            }
        }
        if text == before {
            break;
        }
    }
    text
}

fn lookup(table: &[(&'static str, &[&str])], text: &str) -> Option<&'static str> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    table.iter().find_map(|(english, forms)| {
        forms
            .iter()
            .any(|form| {
                if *form == text {
                    return true;
                }
                let form_compact: String = form.chars().filter(|c| !c.is_whitespace()).collect();
                !form_compact.is_empty() && form_compact == compact
            })
            .then_some(*english)
    })
}

fn target(raw: &str) -> Option<String> {
    let text = raw.trim();
    if let Some(known) = lookup(TARGETS, text) {
        return Some(known.into());
    }
    // Allow direct ASCII app/site names like "VS Code 열어줘".
    (!text.is_empty()
        && text.is_ascii()
        && !text.contains([':', '/'])
        && text.split_whitespace().count() <= 3)
        .then(|| text.to_owned())
}

fn strip_object_particle(s: &str) -> &str {
    let s = s.trim();
    if let Some(rest) = s.strip_suffix('을').or_else(|| s.strip_suffix('를')) {
        if !rest.is_empty() {
            return rest.trim();
        }
    }
    s
}

/// The English command for a complete Korean one: "멈춰!" -> "stop",
/// "계산기 열어줘" -> "open calculator". `None` when not Korean or not a known command.
pub fn command(raw: &str) -> Option<String> {
    if !has_korean(raw) || raw.contains("://") {
        return None;
    }
    let clean = normalize(raw);
    if clean.is_empty() {
        return None;
    }
    // Never treat negated forms like "멈추지 마" or "그만하지 마" as stop commands.
    if clean.contains("지 마") || clean.contains("지마") || clean.contains("말고") {
        return None;
    }
    if let Some(english) = lookup(PHRASES, &clean) {
        return Some(english.into());
    }
    let stripped = strip_fillers(&clean);
    if let Some(english) = lookup(PHRASES, stripped) {
        // A leading wait must not dispatch the following action immediately.
        // Preserve explicit stops and cancellations, even with extra fillers.
        if !is_control_command(english) && split_lead(&clean).is_some() {
            return None;
        }
        return Some(english.into());
    }
    // Korean is SOV: "<target>(을/를) 열어(줘)"
    if let Some(verb) = OPEN_VERBS.iter().find(|v| stripped.ends_with(**v)) {
        // "잠깐" is also a filler. Do not turn a hold into an immediate open.
        if split_lead(&clean).is_some() {
            return None;
        }
        let head = stripped[..stripped.len() - verb.len()].trim();
        let head = strip_object_particle(head);
        if !head.is_empty() {
            return target(head).map(|t| format!("open {t}"));
        }
    }
    None
}

// Check whole openings before removing fillers like 그, 아 or 잠깐.
// Only skip standalone fillers here, and keep the rest of the sentence intact.
fn split_lead(mut text: &str) -> Option<(&'static str, &str)> {
    loop {
        for &(ko, en) in LEADS {
            if let Some(rest) = text.strip_prefix(ko).and_then(|s| s.strip_prefix(' ')) {
                return Some((en, rest));
            }
        }
        let (word, rest) = text.split_once(' ')?;
        if !LEADING_FILLERS.contains(&word) {
            return None;
        }
        text = rest;
    }
}

/// Translate only the opening of a longer Korean sentence.
pub fn lead(raw: &str) -> Option<String> {
    if !has_korean(raw) {
        return None;
    }
    let clean = normalize(raw);
    let (english, rest) = split_lead(&clean)?;
    Some(format!("{english} {rest}"))
}

/// The command, or failing that the sentence with a translated opening.
pub fn interpret(raw: &str) -> Option<String> {
    command(raw).or_else(|| lead(raw))
}

/// Whether the whole text stops, pauses, or drops the current task.
pub fn is_control(raw: &str) -> bool {
    command(raw).is_some_and(|c| is_control_command(&c))
}

fn is_control_command(c: &str) -> bool {
    matches!(
        c,
        "stop" | "cancel" | "stop everything" | "wait" | "scratch that" | "never mind"
            | "cancel previous task" | "cancel first task"
    )
}

const REFUSALS: &[&str] = &[
    "아니", "아니요", "아니오", "아뇨", "안 돼", "안돼", "안 됨", "취소", "거부", "거절",
    "멈춰", "그만", "중지", "중단", "하지 마", "하지마", "보내지 마", "보내지마", "삭제하지 마",
    "삭제하지마", "지우지 마", "지우지마", "누르지 마", "누르지마", "안 할래", "싫어", "불가",
];

const APPROVALS: &[&str] = &[
    "예", "네", "허용", "승인", "확인", "동의", "계속",
];

const QUESTION_MARKERS: &[&str] = &[
    "까", "나요", "가요", "건가요", "뭐야", "뭐예요", "무엇", "왜", "어떻게", "될까", "할까",
    "인가요", "인지",
];

/// The spoken answer to a confirmation card. Refusal always wins; approvals must stand
/// alone and never carry question words ("허용할까요?", "괜찮은가요?").
pub fn answer(raw: &str) -> Option<bool> {
    if !has_korean(raw) {
        return None;
    }
    if raw.contains('?') || QUESTION_MARKERS.iter().any(|q| raw.contains(q)) {
        return None;
    }
    let clean = normalize(raw);
    if clean.is_empty() {
        return None;
    }
    let compact: String = clean.chars().filter(|c| !c.is_whitespace()).collect();
    if REFUSALS.iter().any(|r| {
        let rc: String = r.chars().filter(|c| !c.is_whitespace()).collect();
        clean.contains(r) || (!rc.is_empty() && compact.contains(&rc))
    }) {
        return Some(false);
    }
    let text = strip_fillers(&clean);
    if APPROVALS.contains(&clean.as_str()) || APPROVALS.contains(&text) {
        return Some(true);
    }
    // Allow short combinations like "네 허용" or "응 계속해".
    let words: Vec<&str> = clean.split_whitespace().collect();
    if !words.is_empty()
        && words
            .iter()
            .all(|w| APPROVALS.contains(w) || TRAILING_FILLERS.contains(w))
        && words.iter().any(|w| APPROVALS.contains(w))
    {
        return Some(true);
    }
    None
}

/// Whole Korean UI labels that transmit, publish, purchase, transfer money, or delete.
const CONSEQUENTIAL_LABELS: &[&str] = &[
    "보내기", "전송", "발송", "게시", "발행", "올리기", "등록", "댓글", "답장", "제출",
    "결제", "결제하기", "지금 결제", "구매", "구매하기", "지금 구매", "주문", "주문하기",
    "송금", "이체", "충전", "출금", "삭제", "삭제하기", "영구 삭제", "지우기", "제거",
    "비우기", "제거하기", "프로그램 제거", "앱 제거", "탈퇴", "계정 삭제", "로그아웃", "전송 확인", "삭제 확인",
];

/// Whether a Korean UI control label sends, publishes, buys, transfers money, or deletes.
pub fn is_consequential_label(label: &str) -> bool {
    if !has_korean(label) {
        return false;
    }
    let clean = normalize(label);
    let compact: String = clean.chars().filter(|c| !c.is_whitespace()).collect();
    CONSEQUENTIAL_LABELS.iter().any(|l| {
        let lc: String = l.chars().filter(|c| !c.is_whitespace()).collect();
        clean == *l || compact == lc || compact.starts_with(&lc)
    })
}

const APP_CMD_PHRASES: &[(&str, AppCommand)] = &[
    ("듣기중지", AppCommand::StopListening),
    ("듣기멈춰", AppCommand::StopListening),
    ("그만들어", AppCommand::StopListening),
    ("듣지마", AppCommand::StopListening),
    ("마이크꺼", AppCommand::StopListening),
    ("마이크끄고", AppCommand::StopListening),
    ("마이크끄기", AppCommand::StopListening),
    ("마이크중지", AppCommand::StopListening),
    ("마이크음소거", AppCommand::StopListening),
    ("음성꺼", AppCommand::StopListening),
    ("노치숨기고", AppCommand::HideNotch),
    ("노치숨겨", AppCommand::HideNotch),
    ("노치숨기기", AppCommand::HideNotch),
    ("노치감춰", AppCommand::HideNotch),
    ("노치닫아", AppCommand::HideNotch),
    ("노치꺼", AppCommand::HideNotch),
    ("노치보여주세요", AppCommand::ShowNotch),
    ("노치보여줘요", AppCommand::ShowNotch),
    ("노치보여줘", AppCommand::ShowNotch),
    ("노치보이기", AppCommand::ShowNotch),
    ("노치열어", AppCommand::ShowNotch),
    ("노치켜", AppCommand::ShowNotch),
    ("buadive열어", AppCommand::OpenWindow),
    ("buadive보여줘", AppCommand::OpenWindow),
    ("메인창열어", AppCommand::OpenWindow),
    ("창열어", AppCommand::OpenWindow),
    ("답변숨기고", AppCommand::HideOutput),
    ("답변숨겨", AppCommand::HideOutput),
    ("답변닫아", AppCommand::HideOutput),
    ("팝업닫아", AppCommand::HideOutput),
    ("팝업숨기고", AppCommand::HideOutput),
    ("팝업숨겨", AppCommand::HideOutput),
    ("다봤어", AppCommand::HideOutput),
    ("바탕화면텍스트배치", AppCommand::PlaceDesktopText),
    ("화면텍스트배치", AppCommand::PlaceDesktopText),
    ("텍스트배치", AppCommand::PlaceDesktopText),
    ("바탕화면텍스트지워", AppCommand::ClearDesktopText),
    ("바탕화면텍스트닫아", AppCommand::ClearDesktopText),
    ("텍스트지워", AppCommand::ClearDesktopText),
    ("읽기중지", AppCommand::StopSpeaking),
    ("읽기멈춰", AppCommand::StopSpeaking),
    ("그만읽어", AppCommand::StopSpeaking),
    ("조용히해", AppCommand::StopSpeaking),
    ("조용", AppCommand::StopSpeaking),
];

const APP_ENDINGS: &[&str] = &["주세요", "해줘", "줘요", "줘", "세요", "요"];
const APP_JOINERS: &[&str] = &["그리고", "하고", "그다음", "다음", "또"];

enum AppMatch {
    Complete(Vec<AppCommand>),
    Pending,
}

/// Parses standalone Korean app-control utterances ("마이크 끄고 노치 숨겨").
pub fn app_commands(raw: &str) -> Option<Vec<AppCommand>> {
    match scan_app_commands(raw)? {
        AppMatch::Complete(commands) => Some(commands),
        AppMatch::Pending => None,
    }
}

/// Whether an unfinished Korean utterance could still resolve to app commands alone.
pub fn may_become_app_command(raw: &str) -> bool {
    scan_app_commands(raw).is_some()
}

// Use the same grammar while speaking and on finalization. An incomplete
// command keeps the steerer waiting but must not execute a partial action.
fn scan_app_commands(raw: &str) -> Option<AppMatch> {
    if !has_korean(raw) {
        return None;
    }
    let clean = normalize(raw);
    let compact: String = clean.chars().filter(|c| !c.is_whitespace()).collect();
    // Never treat negated forms or questions as app commands.
    if clean.contains("지 마")
        || clean.contains("지마")
        || clean.contains("말고")
        || raw.contains(['?', '？'])
        || clean.starts_with("어떻게")
        || clean.starts_with("왜")
    {
        return None;
    }
    let mut rest: &str = &compact;
    // Strip polite trailing endings commonly attached in speech, unless the phrase already matches verbatim.
    if !APP_CMD_PHRASES.iter().any(|(p, _)| rest.ends_with(p)) {
        for tail in APP_ENDINGS {
            if let Some(stripped) = rest.strip_suffix(tail) {
                if !stripped.is_empty() {
                    rest = stripped;
                    break;
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut dangling = false;
    while !rest.is_empty() {
        if APP_CMD_PHRASES.iter().any(|(p, _)| p.len() > rest.len() && p.starts_with(rest))
            && !APP_CMD_PHRASES.iter().any(|(p, _)| *p == rest)
        {
            return Some(AppMatch::Pending);
        }
        if let Some((phrase, cmd)) = APP_CMD_PHRASES
            .iter()
            .filter(|(p, _)| rest.starts_with(p))
            .max_by_key(|(p, _)| p.len())
        {
            out.push(*cmd);
            rest = &rest[phrase.len()..];
            // A connective form is never a complete request on its own.
            dangling = phrase.ends_with('고');
            continue;
        }
        if let Some(join) = APP_JOINERS.iter().find(|j| rest.starts_with(**j)) {
            if out.is_empty() {
                return None;
            }
            rest = &rest[join.len()..];
            dangling = true;
            continue;
        }
        // Keep existing -고 joins, but never accept a second -고.
        if let Some(stripped) = rest.strip_prefix('고') {
            if !out.is_empty() && !dangling {
                rest = stripped;
                dangling = true;
                continue;
            }
        }
        if !out.is_empty()
            && (APP_JOINERS.iter().any(|j| j.starts_with(rest))
                || (!dangling && APP_ENDINGS.iter().any(|t| t.starts_with(rest))))
        {
            return Some(AppMatch::Pending);
        }
        return None;
    }
    if out.is_empty() {
        None
    } else if dangling {
        Some(AppMatch::Pending)
    } else {
        Some(AppMatch::Complete(out))
    }
}

/// Whether a Korean input box sends a message or comment on Enter.
pub fn is_message_field(label: &str) -> bool {
    if !has_korean(label) || is_search_field(label) {
        return false;
    }
    let clean = normalize(label);
    let compact: String = clean.chars().filter(|c| !c.is_whitespace()).collect();
    [
        "메시지입력",
        "메시지보내기",
        "메시지작성",
        "댓글입력",
        "댓글작성",
        "댓글달기",
        "답장",
        "답글",
        "대화내용입력",
        "채팅입력",
    ]
    .iter()
    .any(|w| compact.contains(w))
}

/// Whether a Korean input box is a search bar rather than a message composer.
pub fn is_search_field(label: &str) -> bool {
    if !has_korean(label) {
        return false;
    }
    let clean = normalize(label);
    ["검색", "찾기", "조회"].iter().any(|w| clean.contains(w))
}

/// Sensitive Korean terms that must never be altered by contextual speech correction.
pub fn has_credential_marker(text: &str) -> bool {
    has_korean(text)
        && [
            "비밀번호",
            "패스워드",
            "암호",
            "인증번호",
            "인증코드",
            "보안코드",
            "보안키",
            "비밀키",
            "카드번호",
            "주민등록번호",
            "계좌번호",
        ]
        .iter()
        .any(|kw| text.contains(kw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::to_english;

    #[test]
    fn stop_and_basic_commands_map_to_english() {
        for (ko, en) in [
            ("멈춰!", "stop"),
            ("멈춰줘", "stop"),
            ("그만", "stop"),
            ("그만해.", "stop"),
            ("중지해줘", "stop"),
            ("정지", "stop"),
            ("취소", "cancel"),
            ("전부 멈춰", "stop everything"),
            ("잠깐만", "wait"),
            ("계속해줘", "continue"),
            ("뒤로 가", "go back"),
            ("새로고침", "refresh page"),
            ("탭 닫아", "close tab"),
            ("새 탭 열어", "new tab"),
            ("아래로 스크롤", "scroll down"),
            ("위로 스크롤", "scroll up"),
            ("계산기 열어줘", "open calculator"),
            ("계산기를 열어", "open calculator"),
            ("유튜브 열어줘", "open youtube"),
            ("VS Code 열어줘", "open vs code"),
        ] {
            assert_eq!(command(ko).as_deref(), Some(en), "{ko}");
        }
        assert_eq!(to_english("멈춰!").as_deref(), Some("stop"));
    }

    #[test]
    fn negated_and_unrelated_text_are_left_alone() {
        for text in [
            "",
            "stop",
            "멈추지 마",
            "그만하지 마",
            "오늘은 날씨가 좋네요",
            "https://example.com 열어줘",
        ] {
            assert_eq!(command(text), None, "{text}");
        }
    }

    #[test]
    fn refusal_wins_and_questions_never_approve() {
        for text in ["아니", "아니요", "취소", "거부", "네, 보내지 마", "안 돼", "멈춰", "그만"] {
            assert_eq!(answer(text), Some(false), "{text}");
        }
        for text in ["네", "예", "허용", "승인", "확인", "동의", "계속", "네 허용"] {
            assert_eq!(answer(text), Some(true), "{text}");
        }
        for text in ["", "응", "어", "좋아요", "허용할까요?", "괜찮나요?", "이게 뭐야", "Yes", "No", "계산기 열어줘"] {
            assert_eq!(answer(text), None, "{text}");
        }
    }

    #[test]
    fn consequential_labels_are_detected() {
        for label in ["보내기", "전송", "게시", "결제하기", "구매", "송금", "삭제", "영구 삭제", "계정 삭제", "프로그램 제거", "앱 제거"] {
            assert!(is_consequential_label(label), "{label}");
        }
        for safe in ["저장", "취소", "검색", "Send", "열기"] {
            assert!(!is_consequential_label(safe), "{safe}");
        }
    }

    #[test]
    fn app_commands_and_unfinished_prefix_work() {
        assert_eq!(app_commands("마이크 꺼줘"), Some(vec![AppCommand::StopListening]));
        assert_eq!(app_commands("노치 숨겨"), Some(vec![AppCommand::HideNotch]));
        assert_eq!(app_commands("노치 보여줘"), Some(vec![AppCommand::ShowNotch]));
        assert_eq!(app_commands("답변 숨겨"), Some(vec![AppCommand::HideOutput]));
        assert_eq!(app_commands("팝업 닫아"), Some(vec![AppCommand::HideOutput]));
        assert_eq!(app_commands("바탕화면 텍스트 배치"), Some(vec![AppCommand::PlaceDesktopText]));
        assert_eq!(app_commands("바탕화면 텍스트 지워"), Some(vec![AppCommand::ClearDesktopText]));
        assert_eq!(app_commands("조용히 해"), Some(vec![AppCommand::StopSpeaking]));
        assert_eq!(
            app_commands("마이크 꺼 그리고 노치 숨겨"),
            Some(vec![AppCommand::StopListening, AppCommand::HideNotch])
        );
        assert_eq!(app_commands("노치 숨기지 마"), None);
        assert_eq!(app_commands("노치 숨기는 방법?"), None);
        assert!(may_become_app_command("마이크"));
        assert!(!may_become_app_command("마이크 사줘"));
    }

    #[test]
    fn preserve_korean_openings_before_stripping_fillers() {
        for &(ko, en) in LEADS {
            let raw = format!("{ko} 계산기 열어");
            assert_eq!(to_english(&raw), Some(format!("{en} 계산기 열어")), "{raw}");
        }
        assert_eq!(to_english("음, 그리고 나서 저장해줘").as_deref(), Some("and then 저장해줘"));
        assert_eq!(to_english("잠깐만 멈춰").as_deref(), Some("stop"));
        assert_eq!(to_english("잠깐 기다려").as_deref(), Some("wait"));
        assert_eq!(to_english("잠깐 탭 닫아").as_deref(), Some("wait 탭 닫아"));
        assert_eq!(to_english("잠깐 멈춰").as_deref(), Some("stop"));
        assert_eq!(to_english("잠깐만").as_deref(), Some("wait"));
        assert_eq!(to_english("아니").as_deref(), Some("no"));
        assert_eq!(to_english("음 계산기 열어줘").as_deref(), Some("open calculator"));
        assert_eq!(lead("아니면 계산기 열어"), None);
        assert_eq!(lead("그다음에는 계산기 열어"), None);
        assert_eq!(answer("아니 허용"), Some(false));
    }

    #[test]
    fn connected_app_commands_need_a_complete_following_action() {
        use crate::app_command::{may_become, parse};
        use AppCommand::*;
        for (text, expected) in [
            ("마이크 끄고 노치 숨겨", vec![StopListening, HideNotch]),
            ("마이크 끄고 노치 숨겨주세요", vec![StopListening, HideNotch]),
            ("마이크 꺼 그리고 또 노치 숨겨", vec![StopListening, HideNotch]),
            ("마이크끄고노치숨겨", vec![StopListening, HideNotch]),
            ("답변 숨기고 노치 켜", vec![HideOutput, ShowNotch]),
            ("마이크 끄고 답변 숨기고 노치 보여주세요", vec![StopListening, HideOutput, ShowNotch]),
            ("마이크 꺼 그리고 노치 보여줘", vec![StopListening, ShowNotch]),
            ("노치 보여 주세요", vec![ShowNotch]),
            ("노치 보여줘요", vec![ShowNotch]),
        ] {
            assert_eq!(parse(text), Some(expected), "{text}");
            for (i, c) in text.char_indices() {
                let partial = &text[..i + c.len_utf8()];
                assert!(may_become(partial), "{partial}");
            }
        }
        for text in [
            "마이크 끄", "마이크 끄고", "답변 숨기고", "마이크 끄고 노치",
            "마이크 끄고 노치 숨기지 마", "노치 보여주세요?", "마이크 끄고 노치 숨겨？",
            "마이크 끄고 유튜브 열어", "노치 보여", "마이크 끄고고 노치 켜",
            "마이크 끄고 노치 숨기는 방법", "노치 보여주세요 말고",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        assert!(!may_become("마이크 끄고 유튜브 열어"));
    }

    #[test]
    fn message_search_and_credential_markers_work() {
        assert!(is_message_field("메시지 입력"));
        assert!(is_message_field("댓글 작성"));
        assert!(is_message_field("답장"));
        assert!(!is_message_field("메시지 검색"));
        assert!(!is_message_field("검색"));
        assert!(is_search_field("유튜브 검색"));
        assert!(has_credential_marker("비밀번호는 1234야"));
        assert!(has_credential_marker("인증번호 보내줘"));
        assert!(!has_credential_marker("유튜브 열어줘"));
    }
}
