use buadive_agent::clarification::{ClarificationMode, ClarificationRequest};
use buadive_core::SteeringHub;
use buadive_voice::VoiceEngine;

#[cfg(windows)]
pub fn ask(
    request: &ClarificationRequest,
    _voice: VoiceEngine,
    hub: SteeringHub,
    generation: u64,
    origin: Option<(u64, Option<u64>)>,
) -> Option<String> {
    native::ask(request, hub, generation, origin)
}

#[cfg(windows)]
mod native {
    use super::*;
    use buadive_core::steer::ClarificationInbox;
    use buadive_cursor::typography::{draw_text, inter, measure_text};
    use std::{cell::RefCell, sync::OnceLock, time::Instant};
    use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE},
            WindowsAndMessaging::*,
        },
    };
    use windows::core::w;

    const W: i32 = 452;
    const ROW: i32 = 49;
    const LINE: i32 = 30;
    const PAD: i32 = 10;
    const TIMER: usize = 0xC1A2;
    const WORD_MS: u128 = 40;
    const CHOICE_MS: u128 = 95;
    const SLIDE_MS: u128 = 200;

    struct State {
        request: ClarificationRequest,
        hub: SteeringHub,
        generation: u64,
        inbox: ClarificationInbox,
        question: HWND,
        choices: HWND,
        x: i32,
        y: i32,
        lines: Vec<String>,
        words: usize,
        labels: Vec<String>,
        started: Instant,
        pressed: Option<usize>,
        hover: Option<usize>,
        answer: Option<String>,
    }
    thread_local! { static STATE: RefCell<Option<State>> = const { RefCell::new(None) }; }
    static REGISTERED: OnceLock<bool> = OnceLock::new();

    fn wrap(text: &str, size: f32, max_width: f32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut line = String::new();
        for word in text.split_whitespace() {
            if measure_text(&format!("{line} {word}"), size, inter(true)) > max_width
                && !line.is_empty()
            {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        if !line.is_empty() {
            lines.push(line);
        }
        lines
    }

    fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
        let mut p = PathBuilder::new();
        let r = r.min(h / 2.);
        p.move_to(x + r, y);
        p.line_to(x + w - r, y);
        p.quad_to(x + w, y, x + w, y + r);
        p.line_to(x + w, y + h - r);
        p.quad_to(x + w, y + h, x + w - r, y + h);
        p.line_to(x + r, y + h);
        p.quad_to(x, y + h, x, y + h - r);
        p.line_to(x, y + r);
        p.quad_to(x, y, x + r, y);
        p.close();
        p.finish()
    }

    impl State {
        fn question_h(&self) -> i32 {
            self.lines.len() as i32 * LINE + PAD * 2
        }
        fn elapsed(&self) -> u128 {
            self.started.elapsed().as_millis()
        }
        fn choice_delay(&self, i: usize) -> u128 {
            self.words as u128 * WORD_MS + i as u128 * CHOICE_MS
        }
        fn visible(&self, i: usize) -> bool {
            self.elapsed() >= self.choice_delay(i) + SLIDE_MS
        }
        fn hit(&self, x: i32, y: i32) -> Option<usize> {
            if x < PAD || x > W - PAD || y < 0 {
                return None;
            }
            let i = (y / ROW) as usize;
            let label = self.labels.get(i)?;
            (x as f32 <= PAD as f32 + choice_width(label)
                && y % ROW >= 4 && y % ROW <= 42 && self.visible(i)).then_some(i)
        }
        fn animating(&self) -> bool {
            self.elapsed() < self.choice_delay(self.labels.len()) + SLIDE_MS
        }
        fn render(&self) {
            let Some(font) = inter(true) else {
                return;
            };
            let Some(mut q) = Pixmap::new(W as u32, self.question_h() as u32) else {
                return;
            };
            let mut shown = (1 + self.elapsed() / WORD_MS) as usize;
            for (i, line) in self.lines.iter().enumerate() {
                if shown == 0 {
                    break;
                }
                let count = line.split_whitespace().count();
                let partial = line
                    .split_whitespace()
                    .take(shown)
                    .collect::<Vec<_>>()
                    .join(" ");
                shown = shown.saturating_sub(count);
                let baseline = PAD + 22 + i as i32 * LINE;
                // Keep a separate, compact, black backing under the revealed words.
                let width = (measure_text(&partial, 22., Some(font)) + 16.)
                    .clamp(20., (W - 4) as f32);
                if let Some(path) = rounded_rect(2., (baseline - 24) as f32, width, 29., 6.) {
                    let mut fill = Paint::default();
                    fill.set_color_rgba8(0, 0, 0, 235);
                    q.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);
                }
                outlined_text(&mut q, font, &partial, 22., PAD, baseline);
            }
            buadive_cursor::present_question_layer(self.question.0 as isize, self.x, self.y, &q);

            let Some(mut p) = Pixmap::new(W as u32, (self.labels.len() as i32 * ROW) as u32) else {
                return;
            };
            for (i, label) in self.labels.iter().enumerate() {
                let delay = self.choice_delay(i);
                if self.elapsed() < delay {
                    continue;
                }
                let t = ((self.elapsed() - delay) as f32 / SLIDE_MS as f32).clamp(0., 1.);
                let ease = 1. - (1. - t).powi(3);
                let top = (i as i32 * ROW + 4) as f32 + 8. * (1. - ease);
                let (x, w) = (
                    PAD as f32,
                    choice_width(label),
                );
                let Some(path) = rounded_rect(x, top, w, 38., 14.) else {
                    continue;
                };
                let mut fill = Paint::default();
                let hovered = self.hover == Some(i);
                fill.set_color_rgba8(
                    if hovered { 24 } else { 0 },
                    if hovered { 29 } else { 0 },
                    if hovered { 36 } else { 0 },
                    (235. * ease) as u8,
                );
                p.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);
                let mut border = Paint::default();
                border.set_color_rgba8(65, 81, 103, (110. * ease) as u8);
                p.stroke_path(
                    &path,
                    &border,
                    &Stroke {
                        width: 1.0,
                        ..Default::default()
                    },
                    Transform::identity(),
                    None,
                );
                let visible_label = if t < 0.25 { "" } else { label.as_str() };
                let label_text = truncate(visible_label, 16., w - 26.);
                outlined_text(
                    &mut p,
                    font,
                    &label_text,
                    16.,
                    (x + 13.) as i32,
                    (top + 24.) as i32,
                );
            }
            buadive_cursor::present_question_layer(
                self.choices.0 as isize,
                self.x,
                self.y + self.question_h() + 8,
                &p,
            );
        }
    }

    fn choice_width(label: &str) -> f32 {
        (measure_text(label, 16., inter(true)) + 40.).clamp(120., (W - 2 * PAD) as f32)
    }

    fn outlined_text(
        pixmap: &mut Pixmap,
        font: &fontdue::Font,
        text: &str,
        size: f32,
        x: i32,
        baseline: i32,
    ) {
        // A one-pixel, muted blue fringe around white lettering.
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            draw_text(pixmap, font, text, size, x + dx, baseline + dy, (51, 91, 145));
        }
        draw_text(pixmap, font, text, size, x, baseline, (245, 247, 250));
    }

    fn truncate(text: &str, size: f32, max: f32) -> String {
        if measure_text(text, size, inter(true)) <= max {
            return text.to_owned();
        }
        let mut out = String::new();
        for c in text.chars() {
            let next = format!("{out}{c}…");
            if measure_text(&next, size, inter(true)) > max {
                break;
            }
            out.push(c);
        }
        out.push('…');
        out
    }

    fn coords(lparam: LPARAM) -> (i32, i32) {
        (
            (lparam.0 & 0xffff) as i16 as i32,
            ((lparam.0 >> 16) & 0xffff) as i16 as i32,
        )
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        _wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_LBUTTONDOWN => {
                let (x, y) = coords(lparam);
                STATE.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        s.pressed = s.hit(x, y);
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = coords(lparam);
                let close = STATE.with(|slot| {
                    let mut slot = slot.borrow_mut();
                    let Some(s) = slot.as_mut() else {
                        return false;
                    };
                    let hit = s.hit(x, y);
                    let origin = s.pressed.take();
                    if hit != origin || hit.is_none() {
                        return false;
                    }
                    let i = hit.unwrap();
                    if i == s.labels.len() - 1 {
                        return true;
                    }
                    if s.request.mode == ClarificationMode::ManualTakeover {
                        s.inbox.choose(
                            "I completed the manual step; please inspect the current screen.",
                        );
                    } else if let Some(label) = s.request.options.get(i) {
                        s.inbox.choose(label);
                    }
                    // Choices and text/voice use exactly the same one-answer mailbox.
                    // The timer consumes whichever answer arrived first.
                    false
                });
                if close {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (x, y) = coords(lparam);
                STATE.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        let hit = s.hit(x, y);
                        if hit != s.hover {
                            s.hover = hit;
                            s.render();
                        }
                    }
                });
                LRESULT(0)
            }
            WM_SETCURSOR => {
                if let Ok(cursor) = unsafe { LoadCursorW(None, IDC_HAND) } {
                    unsafe {
                        SetCursor(cursor);
                    }
                }
                LRESULT(1)
            }
            WM_TIMER => {
                let close = STATE.with(|slot| {
                    let mut slot = slot.borrow_mut();
                    let Some(s) = slot.as_mut() else {
                        return true;
                    };
                    let esc = unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) < 0 };
                    if esc || s.hub.is_cancelled() || s.hub.intent_generation() != s.generation {
                        return true;
                    }
                    if let Some(value) = s.inbox.try_answer() {
                        s.answer = s.request.answer(&value);
                        return true;
                    }
                    // Include the first settled frame, then keep the overlay idle.
                    if s.animating() || s.elapsed() < s.choice_delay(s.labels.len()) + SLIDE_MS + 45
                    {
                        s.render();
                    }
                    false
                });
                if close {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                let is_choices =
                    STATE.with(|slot| slot.borrow().as_ref().is_some_and(|s| s.choices == hwnd));
                if is_choices {
                    unsafe {
                        let _ = KillTimer(hwnd, TIMER);
                        PostQuitMessage(0);
                    }
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, _wparam, lparam) },
        }
    }

    pub fn ask(
        request: &ClarificationRequest,
        hub: SteeringHub,
        generation: u64,
        origin: Option<(u64, Option<u64>)>,
    ) -> Option<String> {
        let manual = request.mode == ClarificationMode::ManualTakeover;
        let inbox = hub.begin_clarification(generation, origin, !manual)?;
        let mut labels = if manual {
            vec!["Continue".into()]
        } else {
            request.options.clone()
        };
        labels.push("Cancel".into());
        let lines = wrap(&request.question, 22., (W - PAD * 3) as f32);
        let height = lines.len() as i32 * LINE + PAD * 2 + 8 + labels.len() as i32 * ROW;
        let preferred = request.position.map(|p| (p.x, p.y));
        let (x, y) = buadive_cursor::placement::question_spot(W, height, preferred)?;
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let class = w!("BUADiveFloatingQuestion");
            if !*REGISTERED.get_or_init(|| {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: instance.into(),
                    lpszClassName: class,
                    ..Default::default()
                }) != 0
            }) {
                return None;
            }
            let style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let question = CreateWindowExW(
                style | WS_EX_TRANSPARENT,
                class,
                w!("BUA Dive Question"),
                WS_POPUP,
                x,
                y,
                16,
                16,
                None,
                None,
                instance,
                None,
            )
            .ok()?;
            let choices = match CreateWindowExW(
                style,
                class,
                w!("BUA Dive Choices"),
                WS_POPUP,
                x,
                y,
                16,
                16,
                None,
                None,
                instance,
                None,
            ) {
                Ok(hwnd) => hwnd,
                Err(_) => {
                    let _ = DestroyWindow(question);
                    return None;
                }
            };
            let _ = SetWindowDisplayAffinity(question, WDA_EXCLUDEFROMCAPTURE);
            let _ = SetWindowDisplayAffinity(choices, WDA_EXCLUDEFROMCAPTURE);
            STATE.with(|slot| {
                *slot.borrow_mut() = Some(State {
                    request: request.clone(),
                    hub,
                    generation,
                    inbox,
                    question,
                    choices,
                    x,
                    y,
                    words: request.question.split_whitespace().count(),
                    lines,
                    labels,
                    started: Instant::now(),
                    pressed: None,
                    hover: None,
                    answer: None,
                })
            });
            // Native options do not activate or replace the user's window.
            STATE.with(|slot| {
                if let Some(s) = slot.borrow().as_ref() {
                    s.render();
                }
            });
            let _ = ShowWindow(question, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(choices, SW_SHOWNOACTIVATE);
            if !manual {
                crate::notch::open_question_input();
            }
            if SetTimer(choices, TIMER, 35, None) == 0 {
                let state = STATE.with(|slot| slot.borrow_mut().take());
                let _ = DestroyWindow(choices);
                let _ = DestroyWindow(question);
                if !manual {
                    crate::notch::close_question_input();
                }
                drop(state);
                return None;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let state = STATE.with(|slot| slot.borrow_mut().take())?;
            let _ = DestroyWindow(question);
            // Restore the notch before removing the input route so trailing
            // input cannot escape into a new desktop task during teardown.
            let answer = state.answer;
            if !manual {
                crate::notch::close_question_input();
            }
            drop(state.inbox);
            answer
        }
    }
}
