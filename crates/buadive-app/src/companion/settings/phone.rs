//! Lets a phone with Dive Remote pair with this computer and control it.

use super::super::*;
use crate::phone_access::{self, PhoneAccess, Problem, State};
use std::cell::RefCell;
use std::time::SystemTime;

/// Light modules a scanner needs around the code.
const BORDER: i32 = 4;
const CODE_POINTS: i32 = 300;
/// The Phone page's place in the settings tabs.
pub(in super::super) const PAGE: usize = if cfg!(target_os = "macos") { 6 } else { 5 };

#[derive(Clone, Copy, PartialEq)]
enum Confirm {
    TurnOff,
    Disconnect,
}

enum Source {
    Live(Arc<PhoneAccess>, tokio::runtime::Handle),
    /// Previews show a fixed state.
    Preview(State),
}

pub(in super::super) struct Phone {
    source: Source,
    /// What waits for a second press.
    confirm: Option<Confirm>,
    /// The drawn code and its link, so the countdown doesn't draw it again each second.
    code: RefCell<Option<(String, rune::Pixels, f32)>>,
    /// Whether `remote.json` lets other phones in under a key of their own.
    own_setup: bool,
}

impl Phone {
    pub(in super::super) fn new(access: Arc<PhoneAccess>, runtime: tokio::runtime::Handle) -> Self {
        let source = Source::Live(access, runtime);
        Self { source, confirm: None, code: RefCell::default(), own_setup: crate::remote::is_set_up() }
    }

    pub(in super::super) fn preview(state: State) -> Self {
        Self { source: Source::Preview(state), confirm: None, code: RefCell::default(), own_setup: false }
    }

    fn live(&self) -> Option<(&Arc<PhoneAccess>, &tokio::runtime::Handle)> {
        match &self.source {
            Source::Live(access, runtime) => Some((access, runtime)),
            Source::Preview(_) => None,
        }
    }

    fn state(&self) -> State {
        match &self.source {
            Source::Live(access, _) => access.state(),
            Source::Preview(state) => state.clone(),
        }
    }

    /// Cancels the code on the page. Messages stay until the user has seen them.
    pub(in super::super) fn hide_code(&self) {
        self.code.take();
        if let Some((access, _)) = self.live()
            && matches!(access.state(), State::Pairing { .. })
        {
            access.done();
        }
    }

    pub(in super::super) fn forget_confirm(&mut self) {
        self.confirm = None;
    }

    fn run<F: Future<Output = ()> + Send + 'static>(&mut self, action: fn(Arc<PhoneAccess>) -> F) {
        self.confirm = None;
        if let Some((access, runtime)) = self.live() {
            runtime.spawn(action(Arc::clone(access)));
        }
    }

    fn toggle(&mut self) {
        if !switched_on(&self.state()) {
            self.run(PhoneAccess::turn_on);
        } else if self.live().is_some_and(|(access, _)| access.busy()) {
            self.confirm = Some(Confirm::TurnOff);
        } else {
            self.run(PhoneAccess::turn_off);
        }
    }

    fn done(&mut self) {
        self.confirm = None;
        if let Some((access, _)) = self.live() {
            access.done();
        }
    }

    fn code(&self, link: &str) -> Option<El> {
        let mut code = self.code.borrow_mut();
        if code.as_ref().is_none_or(|(drawn, ..)| drawn != link) {
            let (pixels, side) = draw_code(link)?;
            *code = Some((link.to_owned(), pixels, side));
        }
        code.as_ref().map(|(_, pixels, side)| el().size(*side, *side).pixels(pixels))
    }
}

impl CompanionState {
    /// A code lasts while its page shows. Every rebuild checks this.
    pub(in super::super) fn cancel_hidden_phone_code(&self) {
        if self.tab != ActiveTab::Models || self.settings_page != PAGE || self.setup_page.is_some() {
            self.phone.hide_code();
        }
    }
}

/// Whether the user wants phones let in, even if a problem keeps them out.
fn switched_on(state: &State) -> bool {
    !matches!(state, State::Off | State::Problem(Problem::Damaged | Problem::OffNotSaved))
}

/// Dark on white in both themes, with two pixels per point so each module stays sharp.
fn draw_code(link: &str) -> Option<(rune::Pixels, f32)> {
    let qr = phone_access::qr(link)?;
    let modules = qr.size() + 2 * BORDER;
    let points = ((CODE_POINTS + modules / 2) / modules).max(1);
    let (side, module) = (modules * points * 2, points * 2);
    let rgba = (0..side * side)
        .flat_map(|i| {
            let dark = qr.get_module(i % side / module - BORDER, i / side / module - BORDER);
            let shade = if dark { 0 } else { 255 };
            [shade, shade, shade, 255]
        })
        .collect();
    Some((rune::Pixels::from_rgba(side as u32, side as u32, rgba), (modules * points) as f32))
}

fn problem_text(lang: UiLanguage, problem: &Problem) -> String {
    match problem {
        Problem::NoNetwork => tr(lang, "This computer is not on a network a phone can reach. Connect it to Wi-Fi, then try again.").into(),
        Problem::PortInUse => tr(lang, "Another app is using the connection BUA Dive needs for phones. Quit it, then try again.").into(),
        Problem::Damaged => tr(lang, "The saved phone access can't be read, so phones can't connect. After a reset, every phone must pair again.").into(),
        Problem::CannotStart(error) => i18n::phone_access_failed(lang, error),
        Problem::OffNotSaved => tr(lang, "Phones can't connect now, but this could not be saved. Phone access may turn on again when BUA Dive restarts.").into(),
        Problem::DisconnectNotSaved => tr(lang, "Phones are disconnected now, but this could not be saved. They may connect again when BUA Dive restarts.").into(),
    }
}

fn body_text(lang: UiLanguage, line: impl Into<String>) -> El {
    text(line.into()).w_full().wrap().font(ui_style(lang, 13., 460.).lh(19.)).color(text_primary())
}

fn note(lang: UiLanguage, line: impl Into<String>) -> El {
    text(line.into()).w_full().wrap().font(ui_style(lang, 12.5, 420.).lh(18.)).color(text_dim())
}

fn button(
    lang: UiLanguage,
    k: &Kit,
    label: &'static str,
    variant: ButtonVariant,
    key: &'static str,
    on_press: impl Fn(&mut CompanionState) + 'static,
) -> El {
    Button::new(tr(lang, label)).variant(variant).control_size(ControlSize::Small).on_press(on_press).build(k).key(key)
}

fn confirm(
    lang: UiLanguage,
    k: &Kit,
    warning: &'static str,
    label: &'static str,
    on_press: impl Fn(&mut CompanionState) + 'static,
) -> El {
    col().w_full().gap(8.)
        .child(body_text(lang, tr(lang, warning)))
        .child(row().gap(6.)
            .child(button(lang, k, "Keep", ButtonVariant::Neutral, "phone-keep", |s| s.phone.confirm = None))
            .child(button(lang, k, label, ButtonVariant::Contrast, "phone-confirm", on_press)))
}

fn pairing(s: &CompanionState, k: &Kit, stack: bool, link: &str, expires: SystemTime, tailscale: bool) -> El {
    let lang = s.lang();
    let left = expires.duration_since(SystemTime::now()).unwrap_or_default().as_secs();
    let copied = link.to_owned();
    let details = col().gap(12.).min_w(0.)
        .child(body_text(lang, tr(lang, "Scan this code with your phone's camera.")))
        .child(note(lang, tr(lang, "Install the latest Dive Remote on your phone first, and keep both devices on the same network.")))
        .children((!tailscale).then(|| {
            note(lang, tr(lang, "Works on this Wi-Fi only. If you start using Tailscale later, pair again.")).key("phone-wifi-only")
        }))
        .children(cfg!(windows).then(|| {
            note(lang, tr(lang, "If your phone can't connect, set this network to Private in Windows Settings and allow BUA Dive through Windows Firewall."))
        }))
        .child(field_label(&i18n::phone_code_time_left(lang, left)))
        .child(row().gap(6.).flex_wrap()
            .child(button(lang, k, "Copy link", ButtonVariant::Neutral, "phone-copy", move |s| {
                let label = tr(s.lang(), "pairing link");
                s.copy_text(&copied, label);
            }))
            .child(button(lang, k, "Cancel", ButtonVariant::GhostMuted, "phone-cancel", |s| s.phone.done())));
    let code = s.phone.code(link).map(|code| code.key("phone-code").role("img").label(tr(lang, "Pairing code")));
    if stack {
        col().w_full().gap(14.).children(code).child(details.w_full())
    } else {
        row().w_full().gap(20.).items_center().children(code).child(details.grow(1.).shrink())
    }
}

pub(super) fn phone_settings(s: &CompanionState, k: &Kit, stack: bool) -> El {
    let lang = s.lang();
    let state = s.phone.state();
    let pair = |label, variant| button(lang, k, label, variant, "phone-pair", |s| s.phone.run(PhoneAccess::new_code));
    let disconnect = || {
        button(lang, k, "Disconnect phones", ButtonVariant::GhostMuted, "phone-disconnect", |s| {
            s.phone.confirm = Some(Confirm::Disconnect);
        })
    };
    let actions = || row().gap(6.).flex_wrap();
    let listening = matches!(state, State::On | State::Connected | State::Expired | State::Problem(Problem::NoNetwork));

    let section = match &state {
        _ if s.phone.confirm == Some(Confirm::TurnOff) => Some(confirm(
            lang, k, "A phone's task is running or waiting. Turning this off stops phone tasks.", "Turn off",
            |s| s.phone.run(PhoneAccess::turn_off),
        )),
        _ if listening && s.phone.confirm == Some(Confirm::Disconnect) => Some(confirm(
            lang, k, "Phone tasks will stop, and every phone must pair again.", "Disconnect",
            |s| s.phone.run(PhoneAccess::disconnect),
        )),
        State::Off => None,
        State::On => Some(actions().child(pair("Pair phone", ButtonVariant::Contrast)).child(disconnect())),
        State::Pairing { link, expires, tailscale } => Some(pairing(s, k, stack, link, *expires, *tailscale)),
        State::Connected => Some(col().w_full().gap(12.)
            .child(body_text(lang, tr(lang, "A phone connected. If your phone doesn't show this computer, press Disconnect phones.")))
            .child(actions()
                .child(button(lang, k, "Done", ButtonVariant::Contrast, "phone-done", |s| s.phone.done()))
                .child(pair("Pair another phone", ButtonVariant::Neutral))
                .child(disconnect()))),
        State::Expired => Some(col().w_full().gap(12.)
            .child(body_text(lang, tr(lang, "This code expired.")))
            .child(actions().child(pair("New code", ButtonVariant::Contrast)).child(disconnect()))),
        State::Problem(problem) => Some(col().w_full().gap(12.)
            .child(body_text(lang, problem_text(lang, problem)).color(warning_color()))
            .child(actions().child(if *problem == Problem::Damaged {
                button(lang, k, "Reset phone access", ButtonVariant::Contrast, "phone-reset", |s| s.phone.run(PhoneAccess::reset))
            } else {
                button(lang, k, "Try again", ButtonVariant::Contrast, "phone-retry", |s| s.phone.run(PhoneAccess::try_again))
            }).children(listening.then(disconnect)))),
    };

    section_card(tr(lang, "Phone"), col().w_full().gap(14.)
        .child(toggle_row(
            tr(lang, "Allow control from your phone"),
            tr(lang, "Use this computer from the Dive Remote app. Anyone holding a paired phone can control this computer, on every network it joins."),
            switched_on(&state), "sw-phone", |s| s.phone.toggle(), k,
        ))
        .children(section)
        .children(s.phone.own_setup.then(|| {
            note(lang, tr(lang, "Phones paired through remote.json use their own key and are not disconnected here.")).key("phone-own-setup")
        })))
}

/// The states `buadive snap` can draw.
pub(in super::super) fn preview_state(screen: &str) -> State {
    let pairing = |tailscale| State::Pairing {
        link: format!(
            "diveremote://pair?v=2&h=Sample-Computer.local,192.168.1.5,100.64.0.5&p=47847&f={}&c={}",
            "sample-fingerprint".repeat(3).split_at(43).0,
            "sample-code".repeat(4).split_at(43).0,
        ),
        expires: SystemTime::now() + Duration::from_secs(95),
        tailscale,
    };
    match screen {
        "phone-on" => State::On,
        "phone-pairing" => pairing(true),
        "phone-pairing-wifi" => pairing(false),
        "phone-connected" => State::Connected,
        "phone-expired" => State::Expired,
        "phone-no-network" => State::Problem(Problem::NoNetwork),
        "phone-port" => State::Problem(Problem::PortInUse),
        "phone-damaged" => State::Problem(Problem::Damaged),
        "phone-failed" => State::Problem(Problem::CannotStart("Cannot save phone.json".into())),
        "phone-off-not-saved" => State::Problem(Problem::OffNotSaved),
        "phone-disconnect-not-saved" => State::Problem(Problem::DisconnectNotSaved),
        _ => State::Off,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phone_access::tests::{phones_in, queue_task};

    fn page(phone: Phone, lang: UiLanguage, size: (f32, f32)) -> rune::Runtime<CompanionState> {
        let mut state = CompanionState::preview_demo();
        state.cfg_snapshot.ui_language = lang;
        state.tab = ActiveTab::Models;
        state.settings_page = PAGE;
        state.phone = phone;
        let mut rt = preview_runtime(state, size, 1.);
        rt.frame(0.);
        rt
    }

    fn live_page(access: &Arc<PhoneAccess>) -> rune::Runtime<CompanionState> {
        let phone = Phone::new(Arc::clone(access), tokio::runtime::Handle::current());
        page(phone, UiLanguage::English, (1140., 720.))
    }

    fn click(rt: &mut rune::Runtime<CompanionState>, key: &str) {
        rt.click(key);
        rt.frame(0.1);
    }

    async fn wait_for(rt: &mut rune::Runtime<CompanionState>, access: &PhoneAccess, wanted: fn(&State) -> bool) {
        tokio::time::timeout(Duration::from_secs(10), access.changes().wait_for(wanted)).await.unwrap().unwrap();
        rt.invalidate();
        rt.frame(0.1);
    }

    #[test]
    fn every_state_offers_its_own_actions() {
        for (screen, keys) in [
            ("phone", vec![]),
            ("phone-on", vec!["phone-pair", "phone-disconnect"]),
            ("phone-pairing", vec!["phone-code", "phone-copy", "phone-cancel"]),
            ("phone-pairing-wifi", vec!["phone-code", "phone-wifi-only", "phone-copy", "phone-cancel"]),
            ("phone-connected", vec!["phone-done", "phone-pair", "phone-disconnect"]),
            ("phone-expired", vec!["phone-pair", "phone-disconnect"]),
            ("phone-no-network", vec!["phone-retry", "phone-disconnect"]),
            ("phone-port", vec!["phone-retry"]),
            ("phone-damaged", vec!["phone-reset"]),
            ("phone-failed", vec!["phone-retry"]),
            ("phone-off-not-saved", vec!["phone-retry"]),
            ("phone-disconnect-not-saved", vec!["phone-retry"]),
        ] {
            for lang in [UiLanguage::English, UiLanguage::ChineseSimplified] {
                for size in [(1140., 720.), (390., 700.)] {
                    let rt = page(Phone::preview(preview_state(screen)), lang, size);
                    for key in [
                        "phone-code", "phone-wifi-only", "phone-copy", "phone-cancel", "phone-done", "phone-pair",
                        "phone-disconnect", "phone-retry", "phone-reset", "phone-confirm",
                    ] {
                        assert_eq!(rt.find(key).is_some(), keys.contains(&key), "{screen} {key} {lang:?} {size:?}");
                    }
                    assert!(rt.find("sw-phone").is_some());
                }
            }
        }
    }

    #[tokio::test]
    async fn leaving_the_page_or_closing_the_window_cancels_the_code() {
        let dir = tempfile::tempdir().unwrap();
        let access = phones_in(&dir);
        let mut rt = live_page(&access);
        click(&mut rt, "sw-phone");
        wait_for(&mut rt, &access, |s| *s == State::On).await;

        let leave: [fn(&mut rune::Runtime<CompanionState>); 3] = [
            |rt| click(rt, "settings-page-4"),
            |rt| {
                rt.update(|s, _| s.tab = ActiveTab::Timeline);
                rt.frame(0.1);
            },
            |rt| {
                rt.state.hide_to_tray(true);
            },
        ];
        for leave in leave {
            click(&mut rt, "phone-pair");
            wait_for(&mut rt, &access, |s| matches!(s, State::Pairing { .. })).await;
            assert!(rt.find("phone-code").is_some());
            leave(&mut rt);
            assert_eq!(access.state(), State::On);
            rt.update(|s, _| {
                s.tab = ActiveTab::Models;
                s.settings_page = PAGE;
            });
            rt.frame(0.1);
            assert!(rt.find("phone-code").is_none());
        }
    }

    #[tokio::test]
    async fn disconnecting_needs_a_second_press() {
        let dir = tempfile::tempdir().unwrap();
        let access = phones_in(&dir);
        Arc::clone(&access).turn_on().await;
        let saved = || std::fs::read(dir.path().join("phone.json")).unwrap();
        let before = saved();
        let mut rt = live_page(&access);

        click(&mut rt, "phone-disconnect");
        click(&mut rt, "phone-keep");
        assert!(rt.find("phone-disconnect").is_some());
        click(&mut rt, "phone-disconnect");
        click(&mut rt, "settings-page-4");
        click(&mut rt, &format!("settings-page-{PAGE}"));
        assert!(rt.find("phone-confirm").is_none());
        tokio::task::yield_now().await;
        assert_eq!(saved(), before);

        let mut changes = access.changes();
        click(&mut rt, "phone-disconnect");
        click(&mut rt, "phone-confirm");
        tokio::time::timeout(Duration::from_secs(10), changes.changed()).await.unwrap().unwrap();
        assert_eq!(access.state(), State::On);
        assert_ne!(saved(), before);
    }

    #[tokio::test]
    async fn switching_off_asks_first_only_while_a_phone_task_waits() {
        let dir = tempfile::tempdir().unwrap();
        let access = phones_in(&dir);
        Arc::clone(&access).turn_on().await;
        let mut rt = live_page(&access);
        click(&mut rt, "sw-phone");
        assert!(rt.find("phone-confirm").is_none());
        wait_for(&mut rt, &access, |s| *s == State::Off).await;

        click(&mut rt, "sw-phone");
        wait_for(&mut rt, &access, |s| *s == State::On).await;
        queue_task(&access);
        click(&mut rt, "sw-phone");
        click(&mut rt, "phone-keep");
        tokio::task::yield_now().await;
        assert_eq!(access.state(), State::On);
        assert!(access.busy());

        click(&mut rt, "sw-phone");
        click(&mut rt, "phone-confirm");
        wait_for(&mut rt, &access, |s| *s == State::Off).await;
        assert!(rt.find("phone-pair").is_none());
    }
}
