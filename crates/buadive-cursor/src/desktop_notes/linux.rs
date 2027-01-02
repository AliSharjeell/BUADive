//! Interactive GTK desktop notes & SkyDive click-to-place backend for Linux.
use super::*;
use crate::panel::{Panel, escape_down, monitor_at};
use std::collections::HashMap;
use std::sync::{OnceLock, mpsc};
use std::time::Duration;

enum Command {
    ShowPointerPopup {
        anchor_x: i32,
        anchor_y: i32,
        text: String,
        scale: OverlayScale,
    },
    StartPlaceText {
        scale: OverlayScale,
    },
    PlaceTextAt {
        x: i32,
        y: i32,
        text: String,
        style: NoteStyle,
        scale: OverlayScale,
    },
    DismissPopups,
    ClearAll,
    Resize(OverlayScale),
    NoteEvent {
        id: u64,
        line: String,
    },
}

struct DragState {
    press_hit: HitTarget,
    press_screen: (i32, i32),
    start_origin: (i32, i32),
    dragging: bool,
}

struct NoteEntry {
    panel: Panel,
    note: DesktopNote,
    layout: CardLayout,
    drag: Option<DragState>,
}

static TX: OnceLock<mpsc::Sender<Command>> = OnceLock::new();

fn tx() -> &'static mpsc::Sender<Command> {
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        let worker_tx = tx.clone();
        let _ = std::thread::Builder::new()
            .name("buadive-desktop-notes".into())
            .spawn(move || run_loop(rx, worker_tx));
        tx
    })
}

pub(super) fn show_pointer_popup(anchor_x: i32, anchor_y: i32, text: String, scale: OverlayScale) {
    let _ = tx().send(Command::ShowPointerPopup {
        anchor_x,
        anchor_y,
        text,
        scale,
    });
}

pub(super) fn start_place_text(scale: OverlayScale) {
    let _ = tx().send(Command::StartPlaceText { scale });
}

pub(super) fn place_text_at(x: i32, y: i32, text: String, style: NoteStyle, scale: OverlayScale) {
    let _ = tx().send(Command::PlaceTextAt {
        x,
        y,
        text,
        style,
        scale,
    });
}

pub(super) fn dismiss_popups() {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Command::DismissPopups);
    }
}

pub(super) fn clear_all() {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Command::ClearAll);
    }
}

pub(super) fn resize(scale: OverlayScale) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(Command::Resize(scale));
    }
}

fn spawn_note_entry(
    note: DesktopNote,
    scale: OverlayScale,
    event_tx: mpsc::Sender<Command>,
) -> Option<NoteEntry> {
    let (layout, pixmap) = render_note(&note, scale, 1.0)?;
    let id = note.id;
    let panel = Panel::spawn_note("BUA Dive Desktop Note", move |line| {
        let _ = event_tx.send(Command::NoteEvent {
            id,
            line: line.to_string(),
        });
    })
    .ok()?;
    panel.present(note.x, note.y, &pixmap, 1.0);
    Some(NoteEntry {
        panel,
        note,
        layout,
        drag: None,
    })
}

fn rerender(entry: &mut NoteEntry, scale: OverlayScale, clamp: bool) {
    let Some((layout, pixmap)) = render_note(&entry.note, scale, 1.0) else {
        return;
    };
    if clamp
        && let Some(mon) = monitor_at(
            entry.note.x + layout.width / 2,
            entry.note.y + layout.height / 2,
        )
    {
        let (nx, ny) = clamp_origin(entry.note.x, entry.note.y, (layout.width, layout.height), mon);
        entry.note.x = nx;
        entry.note.y = ny;
    }
    entry.panel.present(entry.note.x, entry.note.y, &pixmap, 1.0);
    entry.layout = layout;
}

fn run_loop(rx: mpsc::Receiver<Command>, event_tx: mpsc::Sender<Command>) {
    let mut next_id: u64 = 1;
    let mut scale = OverlayScale::default();
    let mut default_style = NoteStyle {
        theme: NoteTheme::Amber,
        size: NoteSize::Medium,
    };
    let mut notes: HashMap<u64, NoteEntry> = HashMap::new();

    loop {
        let wait = if notes.values().any(|e| e.note.kind == NoteKind::AnswerPopup) {
            Duration::from_millis(60)
        } else {
            Duration::from_secs(60)
        };
        match rx.recv_timeout(wait) {
            Ok(Command::ShowPointerPopup {
                anchor_x,
                anchor_y,
                text,
                scale: next_scale,
            }) => {
                scale = next_scale;
                notes.retain(|_, e| e.note.kind != NoteKind::AnswerPopup);
                let id = next_id;
                next_id += 1;
                let mut note = DesktopNote::new(
                    id,
                    NoteKind::AnswerPopup,
                    anchor_x,
                    anchor_y,
                    text,
                    NoteStyle {
                        theme: NoteTheme::Midnight,
                        size: NoteSize::Medium,
                    },
                    false,
                );
                let mon = monitor_at(anchor_x, anchor_y).unwrap_or((0, 0, 1920, 1080));
                let layout = layout_note(&note, scale, 1.0);
                let (x, y) = place_beside_anchor((anchor_x, anchor_y), (layout.width, layout.height), mon);
                note.x = x;
                note.y = y;
                if let Some(entry) = spawn_note_entry(note, scale, event_tx.clone()) {
                    notes.insert(id, entry);
                }
            }
            Ok(Command::StartPlaceText { scale: next_scale }) => {
                scale = next_scale;
                let (cx, cy) = crate::cursor_pos().unwrap_or((400, 300));
                if notes.values().filter(|e| e.note.kind == NoteKind::PlacedLabel).count()
                    >= MAX_PLACED_NOTES
                    && let Some(oldest) = notes
                        .iter()
                        .filter(|(_, e)| e.note.kind == NoteKind::PlacedLabel)
                        .map(|(id, _)| *id)
                        .min()
                {
                    notes.remove(&oldest);
                }
                let id = next_id;
                next_id += 1;
                let mut note = DesktopNote::new(
                    id,
                    NoteKind::PlacedLabel,
                    cx,
                    cy,
                    String::new(),
                    default_style,
                    true,
                );
                let mon = monitor_at(cx, cy).unwrap_or((0, 0, 1920, 1080));
                let layout = layout_note(&note, scale, 1.0);
                let (x, y) = place_at_click((cx, cy), &layout, mon);
                note.x = x;
                note.y = y;
                if let Some(entry) = spawn_note_entry(note, scale, event_tx.clone()) {
                    notes.insert(id, entry);
                }
            }
            Ok(Command::PlaceTextAt {
                x,
                y,
                text,
                style,
                scale: next_scale,
            }) => {
                scale = next_scale;
                let id = next_id;
                next_id += 1;
                let mut note = DesktopNote::new(id, NoteKind::PlacedLabel, x, y, text, style, false);
                let mon = monitor_at(x, y).unwrap_or((0, 0, 1920, 1080));
                let layout = layout_note(&note, scale, 1.0);
                let (nx, ny) = place_at_click((x, y), &layout, mon);
                note.x = nx;
                note.y = ny;
                if let Some(entry) = spawn_note_entry(note, scale, event_tx.clone()) {
                    notes.insert(id, entry);
                }
            }
            Ok(Command::DismissPopups) => {
                notes.retain(|_, e| e.note.kind != NoteKind::AnswerPopup);
            }
            Ok(Command::ClearAll) => {
                notes.clear();
            }
            Ok(Command::Resize(next_scale)) => {
                scale = next_scale;
                for entry in notes.values_mut() {
                    rerender(entry, scale, true);
                }
            }
            Ok(Command::NoteEvent { id, line }) => {
                let mut parts = line.splitn(4, ' ');
                let kind = parts.next().unwrap_or_default();
                match kind {
                    "hover" => {
                        let x: f32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                        let y: f32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                        if let Some(entry) = notes.get_mut(&id) {
                            if let Some(drag) = entry.drag.as_mut()
                                && matches!(drag.press_hit, HitTarget::HeaderDrag | HitTarget::Body)
                            {
                                let screen = crate::cursor_pos().unwrap_or((
                                    entry.note.x + x as i32,
                                    entry.note.y + y as i32,
                                ));
                                let dx = screen.0 - drag.press_screen.0;
                                let dy = screen.1 - drag.press_screen.1;
                                if drag.dragging || dx.abs().max(dy.abs()) >= 4 {
                                    drag.dragging = true;
                                    let mon = monitor_at(screen.0, screen.1)
                                        .unwrap_or((0, 0, 1920, 1080));
                                    let (nx, ny) = clamp_origin(
                                        drag.start_origin.0 + dx,
                                        drag.start_origin.1 + dy,
                                        (entry.layout.width, entry.layout.height),
                                        mon,
                                    );
                                    if (nx, ny) != (entry.note.x, entry.note.y) {
                                        entry.note.x = nx;
                                        entry.note.y = ny;
                                        rerender(entry, scale, false);
                                    }
                                    continue;
                                }
                            }
                            let hit = entry.layout.hit_test(x, y);
                            let next = (hit != HitTarget::Outside).then_some(hit);
                            if entry.note.hovered != next {
                                entry.note.hovered = next;
                                rerender(entry, scale, false);
                            }
                        }
                    }
                    "leave" => {
                        if let Some(entry) = notes.get_mut(&id)
                            && entry.note.hovered.take().is_some()
                        {
                            rerender(entry, scale, false);
                        }
                    }
                    "down" => {
                        let x: f32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                        let y: f32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                        if let Some(entry) = notes.get_mut(&id) {
                            let hit = entry.layout.hit_test(x, y);
                            if hit != HitTarget::Outside {
                                let screen = crate::cursor_pos().unwrap_or((
                                    entry.note.x + x as i32,
                                    entry.note.y + y as i32,
                                ));
                                entry.drag = Some(DragState {
                                    press_hit: hit,
                                    press_screen: screen,
                                    start_origin: (entry.note.x, entry.note.y),
                                    dragging: false,
                                });
                            }
                        }
                    }
                    "up" => {
                        let x: f32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                        let y: f32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                        let mut remove = false;
                        if let Some(entry) = notes.get_mut(&id)
                            && let Some(drag) = entry.drag.take()
                            && !drag.dragging
                        {
                            let hit = entry.layout.hit_test(x, y);
                            if hit == drag.press_hit {
                                match hit {
                                    HitTarget::Close => remove = true,
                                    HitTarget::Theme(idx) => {
                                        if let Some(theme) = NoteTheme::from_index(idx) {
                                            entry.note.style.theme = theme;
                                            if entry.note.kind == NoteKind::PlacedLabel {
                                                default_style.theme = theme;
                                            }
                                            rerender(entry, scale, false);
                                        }
                                    }
                                    HitTarget::SizeDown => {
                                        let next = entry.note.style.size.smaller();
                                        if next != entry.note.style.size {
                                            entry.note.style.size = next;
                                            if entry.note.kind == NoteKind::PlacedLabel {
                                                default_style.size = next;
                                            }
                                            rerender(entry, scale, true);
                                        }
                                    }
                                    HitTarget::SizeUp => {
                                        let next = entry.note.style.size.larger();
                                        if next != entry.note.style.size {
                                            entry.note.style.size = next;
                                            if entry.note.kind == NoteKind::PlacedLabel {
                                                default_style.size = next;
                                            }
                                            rerender(entry, scale, true);
                                        }
                                    }
                                    HitTarget::Body if entry.note.kind == NoteKind::PlacedLabel => {
                                        entry.note.editing = true;
                                        rerender(entry, scale, false);
                                    }
                                    _ => {}
                                }
                            }
                        }
                        if remove {
                            notes.remove(&id);
                        }
                    }
                    "key" => {
                        let name = parts.next().unwrap_or_default();
                        let text = parts.next().unwrap_or_default();
                        let mut remove = false;
                        if let Some(entry) = notes.get_mut(&id) {
                            if !entry.note.editing {
                                if name == "Escape" && entry.note.kind == NoteKind::AnswerPopup {
                                    remove = true;
                                }
                            } else {
                                let changed = match name {
                                    "BackSpace" => entry.note.backspace(),
                                    "Delete" => entry.note.delete_forward(),
                                    "Left" => entry.note.move_left(),
                                    "Right" => entry.note.move_right(),
                                    "Home" => entry.note.move_home(),
                                    "End" => entry.note.move_end(),
                                    "Return" | "Escape" => {
                                        entry.note.editing = false;
                                        if entry.note.text.trim().is_empty() {
                                            remove = true;
                                        } else {
                                            rerender(entry, scale, false);
                                        }
                                        false
                                    }
                                    _ => entry.note.insert_str(text),
                                };
                                if changed {
                                    rerender(entry, scale, true);
                                }
                            }
                        }
                        if remove {
                            notes.remove(&id);
                        }
                    }
                    _ => {}
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if escape_down() && !crate::is_synthetic_escape_active() {
                    notes.retain(|_, e| e.note.kind != NoteKind::AnswerPopup);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        set_active_count(notes.len());
    }
}
