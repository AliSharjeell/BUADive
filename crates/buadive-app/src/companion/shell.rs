use super::*;

static ICON_SEARCH: Icon = Icon {
    name: "buadive-search",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="4.25" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="m10.1 10.1 3.2 3.2" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};

pub(super) fn build_custom_titlebar(s: &CompanionState, leading: f32, trailing: f32) -> El {
    let lang = s.lang();
    let win_btn = |key: &'static str, ic: &'static Icon, hover_bg: Color, label: &'static str| {
        row()
            .key(key)
            .w(42.0)
            .h(34.0)
            .center()
            .fill(Color::TRANSPARENT)
            .hover(hover_bg)
            .role("button")
            .label(tr(lang, label))
            .child(icon(ic, 12.5).color(text_muted()))
    };

    let status_pill = if s.recording_hotkey {
        row()
            .px(8.0)
            .py(2.0)
            .radius(5.0)
            .fill(text_primary().alpha(0.14))
            .border(1.0, text_primary().alpha(0.55))
            .child(
                text(tr(lang, "Recording shortcut · Press keys (Esc to cancel)"))
                    .font(ui_style(lang, 10.5, 500.0).lh(13.0))
                    .color(text_primary()),
            )
    } else {
        el()
    };

    let kill_switch = if s.live_status.running || s.voice_ui.listening {
        row()
            .key("titlebar-kill-switch")
            .h(25.)
            .px(10.)
            .mr(8.0)
            .gap(5.0)
            .items_center()
            .radius(6.0)
            .fill(warning_color().alpha(0.12))
            .hover(warning_color().alpha(0.22))
            .role("button")
            .label(tr(lang, "Stop execution and mic"))
            .on_press(|s: &mut CompanionState| s.stop_active())
            .child(icon(&ICON_STOP, 11.).color(warning_color()))
            .child(
                text(tr(lang, "Stop"))
                    .font(ui_style(lang, 12., 560.).lh(15.))
                    .color(warning_color()),
            )
    } else {
        el()
    };

    let bar = row()
        .key("custom-titlebar")
        .pl(leading).pr(trailing)
        .w_full()
        .h(34.0)
        .fill(bg_void())
        .items_center()
        .child(
            row()
                .grow(1.0)
                .h_full()
                .px(12.0)
                .gap(8.0)
                .items_center()
                .window_drag()
                .child(status_pill)
                .child(el().grow(1.0)),
        )
        .child(kill_switch);

    bar
        .child(
            win_btn("win-min", &ICON_WIN_MIN, bg_hover(), "Minimize")
                .on_press(|_: &mut CompanionState, tx: &mut Tx| tx.minimize()),
        )
        .child(
            win_btn("win-max", &ICON_WIN_MAX, bg_hover(), "Maximize")
                .on_press(|_: &mut CompanionState, tx: &mut Tx| tx.toggle_maximized()),
        )
        .child(
            win_btn("win-close", &ICON_WIN_CLOSE, Color::srgb(0xB91C1C), "Close")
                .on_press(|s: &mut CompanionState, tx: &mut Tx| {
                    // `close_window` skips the close-request hook, so check here as well.
                    if !s.hide_to_tray(crate::notch::tray_ready()) {
                        tx.close_window();
                    }
                }),
        )
}

fn recent_header(s: &CompanionState, k: &Kit) -> El {
    let lang = s.lang();
    if !s.pending_clear_recent.is_empty() {
        return col().w_full().px(20.).pt(16.).pb(6.).gap(6.)
            .child(field_label(tr(lang, "Clear all finished runs? Saved memory stays available.")))
            .child(row().gap(6.)
                .child(Button::new(tr(lang, "Cancel"))
                    .variant(ButtonVariant::Neutral).control_size(ControlSize::Small)
                    .on_press(|s: &mut CompanionState| s.pending_clear_recent.clear())
                    .build(k).key("cancel-clear-recent"))
                .child(Button::new(tr(lang, "Clear"))
                    .variant(ButtonVariant::Contrast).control_size(ControlSize::Small)
                    .on_press(|s: &mut CompanionState| {
                        let entries = std::mem::take(&mut s.pending_clear_recent);
                        s.remove_recent(&entries);
                    })
                    .build(k).key("confirm-clear-recent")));
    }
    row().w_full().pl(23.).pr(12.).pt(18.).pb(4.).items_center()
        .child(text(tr(lang, "Recent activity")).grow(1.).shrink().min_w(0.).truncate()
            .font(ui_style(lang, 12.5, 520.).lh(17.)).color(text_dim()))
        .children(s.runs.iter().any(|r| r.success.is_some()).then(|| {
            Button::new(tr(lang, "Clear")).help(tr(lang, "Clear recent activity"))
                .variant(ButtonVariant::GhostMuted).control_size(ControlSize::Small)
                .on_press(|s: &mut CompanionState| {
                    s.pending_clear_recent = s.runs.iter().filter_map(RunTrace::completion).collect();
                })
                .build(k).key("clear-recent").label(tr(lang, "Clear recent activity"))
        }))
}

pub(super) fn build_sidebar(s: &CompanionState, k: &Kit, blurred: bool, has_titlebar: bool) -> El {
    let lang = s.lang();
    let titlebar = has_titlebar.then(|| {
        row().key("sidebar-titlebar").w_full().h(34.).window_drag()
    });
    let brand = row().key("sidebar-brand").w_full().px(20.).gap(9.).items_center()
        .child(crate::art::sidebar_mark(34.))
        .child(text("BUA Dive").font(inter_style(18., 620.).lh(24.)).color(text_primary()))
        .child(text(APP_SHORT_VERSION).font(inter_style(12., 510.).lh(15.)).color(text_muted()));
    let brand = if has_titlebar {
        // Preserve the logo center and navigation position below the 34-point strip.
        brand.h(64.).pb(8.)
    } else {
        brand.h(72.).window_drag()
    };

    let model = row().key("sidebar-model").w_full().h(56.).px(11.).gap(8.)
        .items_center().radius(10.).hover(bg_hover()).role("button").label(tr(lang, "Change model"))
        .on_press(|s: &mut CompanionState| {
            s.close_sidebar();
            s.tab = ActiveTab::Models;
            s.settings_page = 0;
        })
        .child(col().grow(1.).shrink().min_w(0.).gap(3.)
            .child(text(sidebar_model_effort_label(s)).truncate()
                .font(ui_style(lang, 13.5, 550.).lh(17.)).color(text_primary()))
            .child(text(s.cfg_snapshot.provider.short_name()).truncate()
                .font(inter_style(12., 450.).lh(16.)).color(text_dim())))
        .child(icon(&ICON_NEXT, 14.).color(text_dim()));

    let nav_item = |en_label: &'static str, ic: &'static Icon, tab: ActiveTab, key: &'static str| {
        let label = tr(lang, en_label);
        let active = s.tab == tab;
        row()
            .key(key).role("button").label(label)
            .w_full().h(37.).px(12.).gap(10.).items_center().radius(9.)
            .fill(if active { text_primary().alpha(0.08) } else { Color::TRANSPARENT })
            .hover(text_primary().alpha(0.11))
            .on_press(move |s: &mut CompanionState| {
                s.close_sidebar();
                if tab == ActiveTab::Timeline { s.fresh_session = false; }
                s.tab = tab;
            })
            .child(icon(ic, 17.0).color(if active { text_primary() } else { text_muted() }))
            .child(
                text(label)
                    .font(ui_style(lang, 14., if active { 560. } else { 450. }).lh(19.))
                    .color(if active { text_primary() } else { text_muted() }),
            )
    };

    let new_session = row().key("new-session-btn").role("button").label(tr(lang, "New session"))
        .w_full().h(37.).px(12.).gap(10.).radius(9.).items_center()
        .fill(Color::TRANSPARENT).hover(text_primary().alpha(0.11))
        .on_press(|s: &mut CompanionState| {
            s.close_sidebar();
            s.tab = ActiveTab::Timeline;
            s.reset_session();
            s.fresh_session = true;
            s.details = false;
            s.toast = Some(tr(s.lang(), "Next command starts a new session. Saved memory stays available.").into());
        })
        .child(icon(&ICON_NEW, 17.).color(text_muted()))
        .child(text(tr(lang, "New session")).font(ui_style(lang, 14., 450.).lh(19.)).color(text_muted()));

    let nav = col()
        .w_full()
        .px(12.)
        .gap(3.)
        .child(new_session.mb(6.))
        .child(nav_item("Timeline", &ICON_TIMELINE, ActiveTab::Timeline, "nav-timeline"))
        .child(nav_item("Settings", &ICON_MODELS, ActiveTab::Models, "nav-models"));

    let query = s.recent_search_edit.text.trim().to_lowercase();
    let search_label = tr(lang, "Search recent activity");
    let search = (!s.runs.is_empty() || !s.recent_search_edit.text.is_empty()).then(|| {
        row().key("recent-search").w_full().px(12.).pt(2.).pb(6.).child(
            TextInput::new(&s.recent_search_edit)
                .width(None)
                .leading_icon(&ICON_SEARCH)
                .leading_icon_size(13.)
                .placeholder(search_label)
                .label(search_label)
                .clear_button()
                .clear_button_label(tr(lang, "Clear search"))
                .on_action(|s: &mut CompanionState, _| s.recent_search_edit = TextEdit::new(""))
                .on_edit(|s: &mut CompanionState| &mut s.recent_search_edit)
                .build(k),
        )
    });
    let mut runs_list = col().key("recent-runs").w_full().gap(4.);
    let mut has_match = false;
    for run in s.runs.iter().rev() {
        if !query.is_empty()
            && !run.goal.to_lowercase().contains(&query)
            && !run.summary.as_ref().is_some_and(|summary| summary.to_lowercase().contains(&query))
        {
            continue;
        }
        has_match = true;
        let id = run.run_id.clone();
        let selected = !s.fresh_session && s.tab == ActiveTab::Timeline && s.selected_run_id.as_ref() == Some(&id);
        let count = run.command_count();
        let label = if count > 1 { i18n::commands_count(lang, count) } else { sidebar_model_name(s, &run.model) };
        let status = i18n::run_status(lang, run.success);
        let duration = run.total_ms.map(|ms| i18n::duration_secs_1(lang, ms))
            .unwrap_or_else(|| status.into());
        let remove = run.completion().map(|entry| {
            let label = tr(lang, "Remove from Recent activity");
            IconButton::new(&ICON_WIN_CLOSE).control_size(ControlSize::Small).side(26.)
                .skin(ButtonSkin::for_variant(k, ButtonVariant::GhostMuted).icon(text_dim()))
                .label(format!("{label}: {}", run.goal)).help(label)
                .on_press(move |s: &mut CompanionState| s.remove_recent(std::slice::from_ref(&entry)))
                .build(k).key(format!("remove-run-{id}"))
        });
        runs_list = runs_list.child(row().key(format!("recent-entry-{id}")).w_full().items_center().child(
            row().key(format!("run-{id}")).role("button").label(format!("{status} · {}", run.goal))
                .grow(1.).shrink().min_w(0.).px(11.).py(10.).gap(10.).radius(9.)
                .fill(if selected { text_primary().alpha(0.065) } else { Color::TRANSPARENT })
                .hover(text_primary().alpha(0.10))
                .on_press(move |s: &mut CompanionState| {
                    s.close_sidebar();
                    s.fresh_session = false;
                    s.selected_run_id = Some(id.clone());
                    s.tab = ActiveTab::Timeline;
                })
                .child(el().size(6., 6.).mt(6.).radius(3.).fill(run_color(run.success)))
                .child(col().grow(1.).shrink().min_w(0.).gap(4.)
                    .child(text(run.goal.clone()).truncate().font(ui_style(lang, 13.5, 500.).lh(18.))
                        .color(if selected { text_primary() } else { text_muted() }))
                    .child(text(format!("{label}  ·  {duration}")).truncate()
                        .font(ui_style(lang, 12., 420.).lh(16.)).color(text_dim()))),
        ).children(remove));
    }

    if !has_match && !query.is_empty() {
        runs_list = runs_list.child(
            text(tr(lang, "No matching runs"))
                .key("recent-no-matches")
                .font(ui_style(lang, 12.5, 450.).lh(17.))
                .color(text_dim())
                .px(11.)
                .py(10.),
        );
    }

    let shortcut = if s.recording_hotkey {
        tr(lang, "Press keys…").to_string()
    } else {
        s.cfg_snapshot.hotkeys.toggle_notch.replace('+', " + ")
    };
    let shortcut_button = row().key("footer-hotkey-recorder").w_full()
        .h(40.).px(10.).gap(10.).radius(9.).items_center().hover(bg_hover())
        .role("button").label(tr(lang, "Change microphone shortcut"))
        .help(tr(lang, "Record a new shortcut. Press Esc to cancel."))
        .on_press(|s: &mut CompanionState| s.start_recording_hotkey())
        .child(icon(&ICON_MIC, 17.).color(if s.voice_ui.listening { accent() } else { text_muted() }))
        .child(text(tr(lang, "Voice")).font(ui_style(lang, 13., 500.)).color(text_muted()))
        .child(el().grow(1.))
        .child(row().px(7.).py(4.).radius(6.).shrink().min_w(0.)
            .fill(text_primary().alpha(0.055)).border(1., text_primary().alpha(0.08))
            .child(text(shortcut).font(ui_style(lang, 11.5, 500.).lh(14.)).truncate()
                .color(if s.recording_hotkey { accent() } else { text_muted() })));

    let ultra_button = ultra_shortcut(s, k, "sidebar-ultra-fast").w_full();

    let feedback_button = row().key("sidebar-feedback").w_full()
        .h(36.).px(10.).gap(9.).radius(9.).items_center().hover(bg_hover())
        .role("button").label(tr(lang, "Feedback / Complaints"))
        .help(tr(lang, "Open the BUA Dive feedback & complaints form in your default browser."))
        .on_press(|s: &mut CompanionState| {
            let lang = s.lang();
            s.close_sidebar();
            if s.deps.is_some() {
                if let Err(err) = buadive_cursor::AppCatalog::open_url(FEEDBACK_FORM_URL) {
                    s.toast = Some(i18n::couldnt_open_feedback(lang, err));
                } else {
                    s.toast = Some(tr(lang, "Opened Feedback / Complaints form in your browser.").into());
                }
            } else {
                s.toast = Some(tr(lang, "Opened Feedback / Complaints form in your browser.").into());
            }
        })
        .child(icon(&ICON_FEEDBACK, 15.5).color(text_muted()))
        .child(text(tr(lang, "Feedback / Complaints")).truncate().font(ui_style(lang, 12.5, 500.).lh(16.)).color(text_muted()))
        .child(el().grow(1.))
        .child(icon(&ICON_EXTERNAL, 13.).color(text_dim()));

    let mut footer = col().w_full().px(12.).pt(8.).pb(12.).gap(5.)
        .border_sides([1., 0., 0., 0.], text_primary().alpha(0.07));
    if crate::updates::ready() {
        footer = footer.child(Button::new(tr(lang, "Update ready"))
            .on_press(|s: &mut CompanionState| {
                s.close_sidebar();
                s.tab = ActiveTab::Models;
                s.settings_page = 4;
            }).build(k).key("show-updates"));
    }
    let footer = footer.child(ultra_button).child(shortcut_button).child(model).child(feedback_button);

    let sidebar = if blurred && cfg!(target_os = "macos") {
        col().fill(bg_sidebar().alpha(0.90)).system_material(rune::SystemMaterial::Sidebar)
    } else if blurred {
        col().fill(bg_sidebar().alpha(0.88))
    } else {
        col().gradient(bg_surface(), bg_sidebar())
    };
    sidebar
        .key("sidebar")
        .w(layout::SIDEBAR)
        .h_full()
        .border_sides([0., 1., 0., 0.], text_primary().alpha(0.075))
        .children(titlebar)
        .child(brand)
        .child(nav)
        .child(recent_header(s, k))
        .children(search)
        .child(
            runs_list
                .px(12.)
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default()).clip_rounded(0.),
        )
        .child(footer)
}

pub(super) fn ultra_fast_switch(s: &CompanionState, k: &Kit, key: &'static str) -> El {
    Switch::new(s.cfg_snapshot.ultra_fast_mode)
        .key(key)
        .label(tr(s.lang(), "Ultra-fast mode"))
        .hide_label()
        .track_on_color(Color::srgb(0x0A84FF))
        .on_toggle(CompanionState::toggle_ultra_fast)
        .build(k)
}

pub(super) fn ultra_shortcut(s: &CompanionState, k: &Kit, key: &'static str) -> El {
    let lang = s.lang();
    let ink = if s.cfg_snapshot.ultra_fast_mode { text_primary() } else { text_muted() };
    // Keep the entire row inside the switch's keyboard and pointer target.
    ultra_fast_switch(s, k, key)
        .h(40.).px(10.).justify_end().items_center()
        .radius(9.).hover(bg_hover())
        .child(row().pin(Some(10.), Some(0.), None, Some(0.)).items_center().gap(10.)
            .a11y_hidden()
            .child(icon(&ICON_BOLT, 17.).color(ink))
            .child(text(tr(lang, "Ultra-fast")).font(ui_style(lang, 13., 500.)).color(ink)))
}
