//! AppKit interactive desktop notes & SkyDive click-to-place overlay for macOS.
use super::*;
use crate::panel::{appkit_rect, image_from_pixmap, monitor_at, new_panel, on_main, show_image};
use objc2::rc::Retained;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSColor, NSEvent, NSEventModifierFlags, NSPanel, NSScreen,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_graphics::{CGDisplayBounds, CGMainDisplayID};
use objc2_foundation::{NSPoint, NSRect, NSString};
use std::cell::RefCell;
use std::collections::HashMap;

const OVERLAY_LEVEL: isize = 1000;
const DRAG_THRESHOLD_PT: f64 = 4.0;

struct DragState {
    press_hit: HitTarget,
    press_screen: (i32, i32),
    start_origin: (i32, i32),
    dragging: bool,
}

struct NoteEntry {
    panel: Retained<NotePanel>,
    view: Retained<NoteView>,
    note: DesktopNote,
    layout: CardLayout,
    backing: f32,
    drag: Option<DragState>,
}

struct PickerEntry {
    catcher: Retained<NotePanel>,
    preview: Retained<NSPanel>,
    style: NoteStyle,
    backing: f32,
}

struct Manager {
    next_id: u64,
    scale: OverlayScale,
    default_style: NoteStyle,
    notes: HashMap<u64, NoteEntry>,
    picker: Option<PickerEntry>,
}

impl Default for Manager {
    fn default() -> Self {
        Self {
            next_id: 1,
            scale: OverlayScale::default(),
            default_style: NoteStyle {
                theme: NoteTheme::Amber,
                size: NoteSize::Medium,
            },
            notes: HashMap::new(),
            picker: None,
        }
    }
}

thread_local! {
    static MANAGER: RefCell<Manager> = RefCell::new(Manager::default());
}

fn main_display_height() -> f64 {
    CGDisplayBounds(CGMainDisplayID()).size.height
}

fn appkit_point_to_top_down(point: NSPoint) -> (i32, i32) {
    (
        point.x.round() as i32,
        (main_display_height() - point.y).round() as i32,
    )
}

fn current_mouse_top_down() -> (i32, i32) {
    appkit_point_to_top_down(NSEvent::mouseLocation())
}

fn backing_for_point(mtm: MainThreadMarker, x: i32, y: i32) -> f32 {
    let screens = NSScreen::screens(mtm);
    let h = main_display_height();
    let appkit_y = h - y as f64;
    for screen in screens {
        let f = screen.frame();
        if (x as f64) >= f.origin.x
            && (x as f64) < f.origin.x + f.size.width
            && appkit_y >= f.origin.y
            && appkit_y <= f.origin.y + f.size.height
        {
            return (screen.backingScaleFactor() as f32).max(1.0);
        }
    }
    NSScreen::screens(mtm)
        .firstObject()
        .map_or(1.0, |s| (s.backingScaleFactor() as f32).max(1.0))
}

fn virtual_appkit_bounds(mtm: MainThreadMarker) -> NSRect {
    let screens = NSScreen::screens(mtm);
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for screen in screens {
        let f = screen.frame();
        min_x = min_x.min(f.origin.x);
        min_y = min_y.min(f.origin.y);
        max_x = max_x.max(f.origin.x + f.size.width);
        max_y = max_y.max(f.origin.y + f.size.height);
    }
    if !min_x.is_finite() {
        return appkit_rect(0, 0, 1440, 900);
    }
    NSRect::new(
        NSPoint::new(min_x, min_y),
        objc2_foundation::NSSize::new((max_x - min_x).max(1.0), (max_y - min_y).max(1.0)),
    )
}

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    struct NotePanel;

    impl NotePanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }
    }
);

impl NotePanel {
    fn new(mtm: MainThreadMarker, title: &str, nonactivating: bool) -> Retained<Self> {
        let _ = NSApplication::sharedApplication(mtm);
        let mut mask = NSWindowStyleMask::Borderless;
        if nonactivating {
            mask |= NSWindowStyleMask::NonactivatingPanel;
        }
        let panel: Retained<Self> = unsafe {
            msg_send![
                super(Self::alloc(mtm)),
                initWithContentRect: appkit_rect(0, 0, 16, 16),
                styleMask: mask,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setTitle(&NSString::from_str(title));
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setHidesOnDeactivate(false);
        panel.setIgnoresMouseEvents(false);
        panel.setLevel(OVERLAY_LEVEL);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        panel
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = u64]
    struct NoteView;

    impl NoteView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let id = *self.ivars();
            let (lx, ly) = self.top_left(event);
            on_hover(id, Some((lx, ly)));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            on_hover(*self.ivars(), None);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let id = *self.ivars();
            let (lx, ly) = self.top_left(event);
            let screen = current_mouse_top_down();
            on_mouse_down(id, lx, ly, screen);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _event: &NSEvent) {
            on_mouse_drag(*self.ivars(), current_mouse_top_down());
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let id = *self.ivars();
            let (lx, ly) = self.top_left(event);
            if let Some(mtm) = MainThreadMarker::new() {
                on_mouse_up(mtm, id, lx, ly);
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            on_key_down(*self.ivars(), event);
        }
    }
);

impl NoteView {
    fn new(mtm: MainThreadMarker, id: u64) -> Retained<Self> {
        let alloc = Self::alloc(mtm).set_ivars(id);
        let view: Retained<Self> = unsafe { msg_send![super(alloc), init] };
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        view.setWantsLayer(true);
        view
    }

    fn top_left(&self, event: &NSEvent) -> (f32, f32) {
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        (at.x as f32, (self.bounds().size.height - at.y) as f32)
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct PickerView;

    impl PickerView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, _event: &NSEvent) {
            if let Some(mtm) = MainThreadMarker::new() {
                let (x, y) = current_mouse_top_down();
                MANAGER.with_borrow_mut(|mgr| mgr.update_picker_preview(mtm, x, y));
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            if let Some(mtm) = MainThreadMarker::new() {
                let (x, y) = current_mouse_top_down();
                MANAGER.with_borrow_mut(|mgr| {
                    let style = mgr.picker.as_ref().map_or(mgr.default_style, |p| p.style);
                    mgr.close_picker();
                    mgr.spawn_placed_label(mtm, x, y, String::new(), style, true);
                    set_active_count(mgr.notes.len());
                });
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {
            MANAGER.with_borrow_mut(|mgr| {
                mgr.close_picker();
                set_active_count(mgr.notes.len());
            });
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if event.keyCode() == 53 {
                MANAGER.with_borrow_mut(|mgr| {
                    mgr.close_picker();
                    set_active_count(mgr.notes.len());
                });
            }
        }
    }
);

impl PickerView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let view: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), init] };
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        view
    }
}

impl Manager {
    fn remove_kind(&mut self, kind: NoteKind) {
        let ids: Vec<u64> = self
            .notes
            .iter()
            .filter(|(_, e)| e.note.kind == kind)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.destroy_note(id);
        }
    }

    fn destroy_note(&mut self, id: u64) {
        if let Some(entry) = self.notes.remove(&id) {
            entry.panel.orderOut(None);
            entry.panel.close();
        }
    }

    fn present_entry(entry: &NoteEntry, pixmap: &Pixmap) {
        let Some(image) = image_from_pixmap(pixmap) else {
            return;
        };
        let s = entry.backing.max(1.0);
        let pw = (pixmap.width() as f32 / s).round() as i32;
        let ph = (pixmap.height() as f32 / s).round() as i32;
        let rect = appkit_rect(entry.note.x, entry.note.y, pw, ph);
        show_image(&entry.panel, rect, &image, 1.0);
    }

    fn rerender_note(&mut self, id: u64, clamp: bool) {
        let Some(entry) = self.notes.get_mut(&id) else {
            return;
        };
        let Some((layout, pixmap)) = render_note(&entry.note, self.scale, entry.backing) else {
            return;
        };
        let s = entry.backing.max(1.0);
        let pw = (layout.width as f32 / s).round() as i32;
        let ph = (layout.height as f32 / s).round() as i32;
        if clamp {
            if let Some(mon) = monitor_at(entry.note.x + pw / 2, entry.note.y + ph / 2) {
                let (nx, ny) = clamp_origin(entry.note.x, entry.note.y, (pw, ph), mon);
                entry.note.x = nx;
                entry.note.y = ny;
            }
        }
        entry.layout = layout;
        Self::present_entry(entry, &pixmap);
    }

    fn spawn_note(
        &mut self,
        mtm: MainThreadMarker,
        note: DesktopNote,
        layout: CardLayout,
        pixmap: Pixmap,
        backing: f32,
        activate: bool,
    ) {
        let id = note.id;
        let panel = NotePanel::new(mtm, "BUA Dive Desktop Note", !activate);
        let view = NoteView::new(mtm, id);
        panel.setContentView(Some(&view));
        let entry = NoteEntry {
            panel,
            view,
            note,
            layout,
            backing,
            drag: None,
        };
        Self::present_entry(&entry, &pixmap);
        if activate {
            entry.panel.makeKeyAndOrderFront(None);
            let _ = entry.panel.makeFirstResponder(Some(&entry.view));
        } else {
            entry.panel.orderFrontRegardless();
        }
        self.notes.insert(id, entry);
    }

    fn spawn_placed_label(
        &mut self,
        mtm: MainThreadMarker,
        click_x: i32,
        click_y: i32,
        text: String,
        style: NoteStyle,
        editing: bool,
    ) {
        let placed_ids: Vec<u64> = self
            .notes
            .iter()
            .filter(|(_, e)| e.note.kind == NoteKind::PlacedLabel)
            .map(|(id, _)| *id)
            .collect();
        if placed_ids.len() >= MAX_PLACED_NOTES
            && let Some(oldest) = placed_ids.into_iter().min()
        {
            self.destroy_note(oldest);
        }
        let backing = backing_for_point(mtm, click_x, click_y);
        let id = self.next_id;
        self.next_id += 1;
        let mut note = DesktopNote::new(
            id,
            NoteKind::PlacedLabel,
            click_x,
            click_y,
            text,
            style,
            editing,
        );
        let Some((layout, pixmap)) = render_note(&note, self.scale, backing) else {
            return;
        };
        let s = backing.max(1.0);
        let pw = (layout.width as f32 / s).round() as i32;
        let ph = (layout.height as f32 / s).round() as i32;
        let tx = (layout.text_x / s).round() as i32;
        let ty = (layout.text_y / s).round() as i32;
        let mon = monitor_at(click_x, click_y).unwrap_or((0, 0, 1440, 900));
        let (x, y) = clamp_origin(click_x - tx, click_y - ty, (pw, ph), mon);
        note.x = x;
        note.y = y;
        self.spawn_note(mtm, note, layout, pixmap, backing, editing);
    }

    fn open_picker(&mut self, mtm: MainThreadMarker) {
        self.close_picker();
        let catcher = NotePanel::new(mtm, "BUA Dive Place Text", false);
        catcher.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.0, 0.0, 0.0, 0.01,
        )));
        let view = PickerView::new(mtm);
        catcher.setContentView(Some(&view));
        catcher.setFrame_display(virtual_appkit_bounds(mtm), true);

        let preview = new_panel(mtm, "BUA Dive Place Text Preview");
        let (cx, cy) = current_mouse_top_down();
        let backing = backing_for_point(mtm, cx, cy);
        let style = self.default_style;
        self.picker = Some(PickerEntry {
            catcher,
            preview,
            style,
            backing,
        });
        self.update_picker_preview(mtm, cx, cy);
        if let Some(p) = self.picker.as_ref() {
            p.catcher.makeKeyAndOrderFront(None);
            let _ = p.catcher.makeFirstResponder(Some(&view));
            p.preview.orderFrontRegardless();
        }
    }

    fn update_picker_preview(&mut self, mtm: MainThreadMarker, x: i32, y: i32) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        picker.backing = backing_for_point(mtm, x, y);
        let Some(pm) = render_picker_preview(picker.style, self.scale, picker.backing) else {
            return;
        };
        let Some(image) = image_from_pixmap(&pm) else {
            return;
        };
        let s = picker.backing.max(1.0);
        let pw = (pm.width() as f32 / s).round() as i32;
        let ph = (pm.height() as f32 / s).round() as i32;
        let mon = monitor_at(x, y).unwrap_or((0, 0, 1440, 900));
        let (px, py) = place_preview_near_cursor((x, y), (pw, ph), mon);
        show_image(&picker.preview, appkit_rect(px, py, pw, ph), &image, 1.0);
    }

    fn close_picker(&mut self) {
        if let Some(picker) = self.picker.take() {
            picker.preview.orderOut(None);
            picker.preview.close();
            picker.catcher.orderOut(None);
            picker.catcher.close();
        }
    }
}

fn on_hover(id: u64, point: Option<(f32, f32)>) {
    MANAGER.with_borrow_mut(|mgr| {
        let Some(entry) = mgr.notes.get_mut(&id) else {
            return;
        };
        let s = entry.backing.max(1.0);
        let next = point.and_then(|(x, y)| {
            let hit = entry.layout.hit_test(x * s, y * s);
            (hit != HitTarget::Outside).then_some(hit)
        });
        if entry.note.hovered != next {
            entry.note.hovered = next;
            mgr.rerender_note(id, false);
        }
    });
}

fn on_mouse_down(id: u64, lx: f32, ly: f32, screen: (i32, i32)) {
    MANAGER.with_borrow_mut(|mgr| {
        let Some(entry) = mgr.notes.get_mut(&id) else {
            return;
        };
        let s = entry.backing.max(1.0);
        let hit = entry.layout.hit_test(lx * s, ly * s);
        if hit == HitTarget::Outside {
            return;
        }
        entry.drag = Some(DragState {
            press_hit: hit,
            press_screen: screen,
            start_origin: (entry.note.x, entry.note.y),
            dragging: false,
        });
    });
}

fn on_mouse_drag(id: u64, screen: (i32, i32)) {
    MANAGER.with_borrow_mut(|mgr| {
        let Some(entry) = mgr.notes.get_mut(&id) else {
            return;
        };
        let Some(drag) = entry.drag.as_mut() else {
            return;
        };
        if !matches!(drag.press_hit, HitTarget::HeaderDrag | HitTarget::Body) {
            return;
        }
        let dx = screen.0 - drag.press_screen.0;
        let dy = screen.1 - drag.press_screen.1;
        if !drag.dragging && (dx.abs().max(dy.abs()) as f64) < DRAG_THRESHOLD_PT {
            return;
        }
        drag.dragging = true;
        let s = entry.backing.max(1.0);
        let pw = (entry.layout.width as f32 / s).round() as i32;
        let ph = (entry.layout.height as f32 / s).round() as i32;
        let mon = monitor_at(screen.0, screen.1).unwrap_or((0, 0, 1440, 900));
        let (nx, ny) = clamp_origin(
            drag.start_origin.0 + dx,
            drag.start_origin.1 + dy,
            (pw, ph),
            mon,
        );
        if (nx, ny) != (entry.note.x, entry.note.y) {
            entry.note.x = nx;
            entry.note.y = ny;
            entry
                .panel
                .setFrame_display(appkit_rect(nx, ny, pw, ph), false);
        }
    });
}

fn on_mouse_up(mtm: MainThreadMarker, id: u64, lx: f32, ly: f32) {
    MANAGER.with_borrow_mut(|mgr| {
        let Some(entry) = mgr.notes.get_mut(&id) else {
            return;
        };
        let Some(drag) = entry.drag.take() else {
            return;
        };
        if drag.dragging {
            entry.backing = backing_for_point(mtm, entry.note.x, entry.note.y);
            mgr.rerender_note(id, true);
            return;
        }
        let s = entry.backing.max(1.0);
        let release_hit = entry.layout.hit_test(lx * s, ly * s);
        if release_hit != drag.press_hit {
            return;
        }
        match release_hit {
            HitTarget::Close => {
                mgr.destroy_note(id);
                set_active_count(mgr.notes.len());
            }
            HitTarget::Theme(idx) => {
                if let Some(theme) = NoteTheme::from_index(idx) {
                    entry.note.style.theme = theme;
                    if entry.note.kind == NoteKind::PlacedLabel {
                        mgr.default_style.theme = theme;
                    }
                    mgr.rerender_note(id, false);
                }
            }
            HitTarget::SizeDown => {
                let next = entry.note.style.size.smaller();
                if next != entry.note.style.size {
                    entry.note.style.size = next;
                    if entry.note.kind == NoteKind::PlacedLabel {
                        mgr.default_style.size = next;
                    }
                    mgr.rerender_note(id, true);
                }
            }
            HitTarget::SizeUp => {
                let next = entry.note.style.size.larger();
                if next != entry.note.style.size {
                    entry.note.style.size = next;
                    if entry.note.kind == NoteKind::PlacedLabel {
                        mgr.default_style.size = next;
                    }
                    mgr.rerender_note(id, true);
                }
            }
            HitTarget::Body => {
                if entry.note.kind == NoteKind::PlacedLabel {
                    entry.note.editing = true;
                    entry.note.caret = entry.note.text.chars().count();
                    entry.panel.makeKeyAndOrderFront(None);
                    let _ = entry.panel.makeFirstResponder(Some(&entry.view));
                    mgr.rerender_note(id, false);
                }
            }
            HitTarget::HeaderDrag | HitTarget::Outside => {}
        }
    });
}

fn on_key_down(id: u64, event: &NSEvent) {
    let keycode = event.keyCode();
    let mods = event.modifierFlags();
    let cmd = mods.contains(NSEventModifierFlags::Command);
    let shift = mods.contains(NSEventModifierFlags::Shift);
    let chars = event.characters().map(|s| s.to_string()).unwrap_or_default();

    MANAGER.with_borrow_mut(|mgr| {
        let Some(entry) = mgr.notes.get_mut(&id) else {
            return;
        };
        if !entry.note.editing {
            if keycode == 53 && entry.note.kind == NoteKind::AnswerPopup {
                mgr.destroy_note(id);
                set_active_count(mgr.notes.len());
            }
            return;
        }
        let changed = if cmd && chars.eq_ignore_ascii_case("v") {
            matches!(
                crate::clipboard_read(MAX_NOTE_CHARS),
                Ok(crate::ClipboardContent::Text(t)) if entry.note.insert_str(&t)
            )
        } else {
            match keycode {
                51 => entry.note.backspace(),
                117 => entry.note.delete_forward(),
                123 => entry.note.move_left(),
                124 => entry.note.move_right(),
                115 => entry.note.move_home(),
                119 => entry.note.move_end(),
                36 | 76 if shift => entry.note.insert_char('\n'),
                36 | 76 | 53 => {
                    entry.note.editing = false;
                    if entry.note.text.trim().is_empty() {
                        mgr.destroy_note(id);
                        set_active_count(mgr.notes.len());
                    } else {
                        mgr.rerender_note(id, false);
                    }
                    return;
                }
                _ => !cmd && entry.note.insert_str(&chars),
            }
        };
        if changed {
            mgr.rerender_note(id, true);
        }
    });
}

pub(super) fn show_pointer_popup(anchor_x: i32, anchor_y: i32, text: String, scale: OverlayScale) {
    on_main(move |mtm| {
        MANAGER.with_borrow_mut(|mgr| {
            mgr.scale = scale;
            mgr.remove_kind(NoteKind::AnswerPopup);
            let backing = backing_for_point(mtm, anchor_x, anchor_y);
            let id = mgr.next_id;
            mgr.next_id += 1;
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
            let Some((layout, pixmap)) = render_note(&note, mgr.scale, backing) else {
                return;
            };
            let s = backing.max(1.0);
            let pw = (layout.width as f32 / s).round() as i32;
            let ph = (layout.height as f32 / s).round() as i32;
            let mon = monitor_at(anchor_x, anchor_y).unwrap_or((0, 0, 1440, 900));
            let (x, y) = place_beside_anchor((anchor_x, anchor_y), (pw, ph), mon);
            note.x = x;
            note.y = y;
            mgr.spawn_note(mtm, note, layout, pixmap, backing, false);
            set_active_count(mgr.notes.len());
        });
    });
}

pub(super) fn start_place_text(scale: OverlayScale) {
    on_main(move |mtm| {
        MANAGER.with_borrow_mut(|mgr| {
            mgr.scale = scale;
            mgr.open_picker(mtm);
        });
    });
}

pub(super) fn place_text_at(x: i32, y: i32, text: String, style: NoteStyle, scale: OverlayScale) {
    on_main(move |mtm| {
        MANAGER.with_borrow_mut(|mgr| {
            mgr.scale = scale;
            mgr.spawn_placed_label(mtm, x, y, text, style, false);
            set_active_count(mgr.notes.len());
        });
    });
}

pub(super) fn dismiss_popups() {
    on_main(|_| {
        MANAGER.with_borrow_mut(|mgr| {
            mgr.remove_kind(NoteKind::AnswerPopup);
            set_active_count(mgr.notes.len());
        });
    });
}

pub(super) fn clear_all() {
    on_main(|_| {
        MANAGER.with_borrow_mut(|mgr| {
            mgr.close_picker();
            let ids: Vec<u64> = mgr.notes.keys().copied().collect();
            for id in ids {
                mgr.destroy_note(id);
            }
            set_active_count(0);
        });
    });
}

pub(super) fn resize(scale: OverlayScale) {
    on_main(move |_| {
        MANAGER.with_borrow_mut(|mgr| {
            mgr.scale = scale;
            let ids: Vec<u64> = mgr.notes.keys().copied().collect();
            for id in ids {
                mgr.rerender_note(id, true);
            }
        });
    });
}
