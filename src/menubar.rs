//! The menu bar mode (`--menubar`): no Dock icon and no window at launch, a glyph in the menu
//! bar (the system tray on Linux and Windows), and the room in a small borderless panel that
//! opens under the glyph when it's clicked and goes away when it loses focus. The call keeps
//! running while the panel is closed; the glyph shows whether you're in it and muted, and its
//! menu (right-click, or Control-click) mutes, joins or leaves, stops the reply and quits.

use crate::app::{self, Screen, State};
use rune::{AppHandle, Display, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The panel's size in points.
pub const PANEL: (f32, f32) = (360.0, 540.0);
/// The gap between the menu bar and the panel, in points.
const GAP: f32 = 6.0;
/// A click on the glyph right after the panel closed for losing focus is that same click: the
/// press took focus away from the panel. It shouldn't open the panel again.
const REOPEN_GUARD: Duration = Duration::from_millis(350);

/// What the glyph shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    /// Signed out, or not in the call: a ring.
    Idle,
    /// In the call and listening: a ring around a dot.
    Live,
    /// In the call, muted: a ring with a slash through it.
    Muted,
}

/// Everything the menu bar shows for a state, so it's only updated when this changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub glyph: Glyph,
    pub tooltip: String,
    pub menu: Vec<TrayItem>,
    /// The sign-in form is waiting for you: the panel opens by itself to show it, at launch
    /// with nothing remembered, after a failed sign-in, and after signing out.
    pub wants_panel: bool,
}

pub fn look(s: &State) -> Look {
    let signed_in = s.screen == Screen::Room;
    let in_call = signed_in && s.in_call();
    let glyph = match (in_call, s.muted) {
        (false, _) => Glyph::Idle,
        (true, false) => Glyph::Live,
        (true, true) => Glyph::Muted,
    };
    let tooltip = if !signed_in {
        "Chorus: signed out".to_string()
    } else if !in_call {
        "Chorus: not in the call".to_string()
    } else if s.muted {
        "Chorus: in the call, muted".to_string()
    } else if s.agent_speaking {
        format!("Chorus: {} is speaking", s.agent_name)
    } else {
        "Chorus: in the call".to_string()
    };
    let call = if in_call { "Leave call" } else { "Join call" };
    let menu = vec![
        TrayItem::action("open", "Open Chorus"),
        TrayItem::Separator,
        TrayItem::check("mute", "Mute microphone", s.muted).enabled(in_call),
        TrayItem::action("call", call).enabled(signed_in),
        TrayItem::action("stop", format!("Stop {}", s.agent_name)).enabled(signed_in && s.agent_speaking),
        TrayItem::Separator,
        TrayItem::action("sign-out", "Sign out").enabled(signed_in),
        TrayItem::action("quit", "Quit Chorus"),
    ];
    let wants_panel = s.screen == Screen::SignIn && !s.busy;
    Look { glyph, tooltip, menu, wants_panel }
}

/// The glyph's side in pixels: 22 points at 2×.
const SIZE: u32 = 44;

/// The glyph as a template image: macOS tints it for light and dark menu bars by its alpha alone.
pub fn icon(glyph: Glyph) -> TrayIcon {
    TrayIcon::rgba(SIZE, SIZE, pixels(glyph)).template(true)
}

/// The glyph's straight RGBA pixels, black with the shape in the alpha channel.
fn pixels(glyph: Glyph) -> Vec<u8> {
    let c = (SIZE as f32 - 1.0) * 0.5;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (dx, dy) = (x as f32 - c, y as f32 - c);
            let d = (dx * dx + dy * dy).sqrt();
            // Anti-aliased by distance: 1 inside the shape, 0 a pixel past its edge.
            let ring = (1.6 - (d - 15.0).abs()).clamp(0.0, 1.0);
            let shape = match glyph {
                Glyph::Idle => ring,
                Glyph::Live => ring.max((8.0 - d + 0.5).clamp(0.0, 1.0)),
                Glyph::Muted => {
                    // A slash from top-right to bottom-left, through the ring and a little past it.
                    let across = ((dx + dy) / std::f32::consts::SQRT_2).abs();
                    let along = ((dx - dy) / std::f32::consts::SQRT_2).abs();
                    let slash = if along <= 20.0 { (2.0 - across + 0.5).clamp(0.0, 1.0) } else { 0.0 };
                    // A clear band either side of the slash, so it reads as cut through.
                    let gap = (across - 2.0 - 2.5).clamp(0.0, 1.0);
                    (ring * gap).max(slash)
                }
            };
            let i = ((y * SIZE + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&[0, 0, 0, (shape * 255.0).round() as u8]);
        }
    }
    rgba
}

/// Where the panel's top-left goes, in physical desktop pixels: centred under the glyph whose
/// screen rectangle is `glyph` (`[x, y, w, h]`, physical), kept on the glyph's display.
pub fn panel_position(glyph: [i32; 4], displays: &[Display], panel: (f32, f32)) -> (i32, i32) {
    let [gx, gy, gw, gh] = glyph;
    let (cx, cy) = (gx + gw / 2, gy + gh / 2);
    let display = displays
        .iter()
        .find(|d| {
            let (dx, dy) = d.position;
            let (w, h) = (d.size.0 as i32, d.size.1 as i32);
            cx >= dx && cx < dx + w && cy >= dy && cy < dy + h
        })
        .or_else(|| displays.iter().find(|d| d.primary))
        .or_else(|| displays.first());
    let scale = display.map(|d| d.scale).unwrap_or(1.0) as f32;
    let w = (panel.0 * scale).round() as i32;
    let margin = (8.0 * scale).round() as i32;
    let mut x = cx - w / 2;
    if let Some(d) = display {
        let (left, right) = (d.position.0 + margin, d.position.0 + d.size.0 as i32 - margin);
        x = x.min(right - w).max(left);
    }
    (x, gy + gh + (GAP * scale).round() as i32)
}

/// The tray, shared by its own click handler, the app's state and the turn hook.
pub struct MenuBar {
    handle: Option<AppHandle<State>>,
    tray: Mutex<Option<Tray>>,
    shown: Mutex<Option<Look>>,
    /// When the panel last closed for losing focus.
    blurred: Mutex<Option<Instant>>,
    /// The panel has had focus since it opened. Only then does losing it close the panel: a
    /// panel that never got focus (a window manager that didn't give it) reports unfocused as
    /// it opens, and would close at once.
    focused: AtomicBool,
}

impl MenuBar {
    /// Puts the glyph in the menu bar. On macOS this has to run on the main thread, before `run`.
    pub fn install(handle: AppHandle<State>) -> Result<Arc<MenuBar>, String> {
        let bar = Arc::new(MenuBar {
            handle: Some(handle.clone()),
            tray: Mutex::new(None),
            shown: Mutex::new(None),
            blurred: Mutex::new(None),
            focused: AtomicBool::new(false),
        });
        let first = Look { glyph: Glyph::Idle, tooltip: "Chorus".into(), menu: Vec::new(), wants_panel: false };
        let spec = TraySpec::new("dev.chorus.rune", "Chorus", icon(first.glyph)).tooltip(first.tooltip.clone());
        // The handler holds the bar weakly: the bar owns the tray, which owns the handler.
        let weak = Arc::downgrade(&bar);
        let tray = Tray::new(spec, move |event| {
            if let Some(bar) = weak.upgrade() {
                bar.on_event(&handle, event);
            }
        })
        .map_err(|e| e.to_string())?;
        *bar.tray.lock().unwrap_or_else(|e| e.into_inner()) = Some(tray);
        Ok(bar)
    }

    fn on_event(&self, handle: &AppHandle<State>, event: TrayEvent) {
        match event {
            TrayEvent::Activate { token } => {
                if handle.is_visible() {
                    handle.close();
                    self.highlight(false);
                } else if !self.just_blurred() {
                    self.open(handle, token);
                }
            }
            TrayEvent::Menu(id) => match id.as_str() {
                "open" => self.open(handle, None),
                "mute" => handle.update(|s, _| app::toggle_mute(s)),
                "call" => handle.update(|s, _| if s.in_call() { app::leave_call(s) } else { app::join_call(s) }),
                "stop" => handle.update(|s, _| app::interrupt(s)),
                "sign-out" => handle.update(|s, _| app::sign_out(s)),
                "quit" => handle.quit(),
                _ => {}
            },
            _ => {}
        }
    }

    /// Opens the panel under the glyph (or brings it forward when it's open already), or near the top of the screen under the pointer where
    /// the tray can't say where the glyph is (Linux).
    fn open(&self, handle: &AppHandle<State>, token: Option<String>) {
        if handle.is_visible() {
            handle.focus();
            return;
        }
        self.focused.store(false, Ordering::Relaxed);
        let rect = self.tray.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(Tray::rect);
        match rect {
            Some(rect) => handle.set_position(panel_position(rect, &rune::displays(), PANEL)),
            None => handle.place(
                rune::DisplayTarget::UnderPointer,
                rune::OverlayPlacement::Edge {
                    edge: rune::ScreenEdge::Top,
                    margin: 32.0,
                    align: rune::Align::End,
                    inset: 12.0,
                },
            ),
        }
        match token {
            Some(token) => handle.activate(token),
            None => handle.open(),
        }
        self.highlight(true);
    }

    fn highlight(&self, on: bool) {
        if let Some(tray) = self.tray.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            tray.set_highlighted(on);
        }
    }

    fn just_blurred(&self) -> bool {
        self.blurred.lock().unwrap_or_else(|e| e.into_inner()).take().is_some_and(|t| t.elapsed() < REOPEN_GUARD)
    }

    /// The panel's focus changed. Says whether to close it: it had focus and lost it.
    pub fn focus_changed(&self, focused: bool) -> bool {
        if focused {
            self.focused.store(true, Ordering::Relaxed);
            return false;
        }
        if !self.focused.swap(false, Ordering::Relaxed) {
            return false;
        }
        *self.blurred.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        self.highlight(false);
        true
    }

    /// The panel closed (Escape, or losing focus).
    pub fn closed(&self) {
        self.highlight(false);
    }

    /// Brings the glyph, tooltip and menu up to date with the state, when they changed.
    pub fn sync(&self, s: &State) {
        let next = look(s);
        let mut shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        if shown.as_ref() == Some(&next) {
            return;
        }
        let open = next.wants_panel && !shown.as_ref().is_some_and(|l| l.wants_panel);
        if let Some(tray) = self.tray.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            if shown.as_ref().map(|l| l.glyph) != Some(next.glyph)
                && let Err(e) = tray.set_icon(icon(next.glyph))
            {
                eprintln!("chorus: the menu bar icon couldn't change ({e})");
            }
            if shown.as_ref().map(|l| &l.tooltip) != Some(&next.tooltip) {
                tray.set_tooltip(next.tooltip.clone());
            }
            if shown.as_ref().map(|l| &l.menu) != Some(&next.menu) {
                tray.set_menu(next.menu.clone());
            }
        }
        *shown = Some(next);
        drop(shown);
        if open
            && let Some(handle) = &self.handle
            && !handle.is_visible()
        {
            self.open(handle, None);
        }
    }
}

/// `App::turn_scope`'s end of turn: whatever changed the state, the menu bar follows it.
pub fn after_turn(s: &mut State) {
    if let Some(bar) = s.menubar.clone() {
        bar.sync(s);
    }
}

/// The panel lost focus: put it away, as a menu bar panel does.
pub fn on_focus(s: &mut State, focused: bool, tx: &mut rune::Tx) {
    if let Some(bar) = &s.menubar
        && bar.focus_changed(focused)
    {
        tx.close_window();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Launch;

    fn state() -> State {
        State::new(None, Default::default(), &Launch { menubar: true, ..Launch::default() })
    }

    fn item<'a>(look: &'a Look, id: &str) -> &'a TrayItem {
        look.menu
            .iter()
            .find(|i| matches!(i, TrayItem::Action { id: x, .. } | TrayItem::Check { id: x, .. } if x == id))
            .unwrap_or_else(|| panic!("no {id} item"))
    }

    fn enabled(i: &TrayItem) -> bool {
        matches!(i, TrayItem::Action { enabled: true, .. } | TrayItem::Check { enabled: true, .. })
    }

    #[test]
    fn signed_out_offers_only_open_and_quit() {
        let l = look(&state());
        assert_eq!(l.glyph, Glyph::Idle);
        assert!(enabled(item(&l, "open")) && enabled(item(&l, "quit")));
        for id in ["mute", "call", "stop", "sign-out"] {
            assert!(!enabled(item(&l, id)), "{id} is off while signed out");
        }
    }

    #[test]
    fn the_sign_in_form_asks_for_the_panel() {
        let mut s = state();
        assert!(look(&s).wants_panel, "nothing remembered: show the form");
        s.busy = true;
        assert!(!look(&s).wants_panel, "not while signing in from the environment");
        s.busy = false;
        s.screen = Screen::Starting;
        assert!(!look(&s).wants_panel, "not while a kept session is checked");
        s.screen = Screen::Room;
        assert!(!look(&s).wants_panel);
    }

    #[test]
    fn the_glyph_and_menu_follow_the_call() {
        let mut s = state();
        s.screen = Screen::Room;
        let l = look(&s);
        assert_eq!(l.glyph, Glyph::Idle, "signed in, not in the call");
        assert!(matches!(item(&l, "call"), TrayItem::Action { label, enabled: true, .. } if label == "Join call"));
        assert!(!enabled(item(&l, "mute")));

        s.calling = true;
        let l = look(&s);
        assert_eq!(l.glyph, Glyph::Live);
        assert!(matches!(item(&l, "call"), TrayItem::Action { label, .. } if label == "Leave call"));
        assert!(matches!(item(&l, "mute"), TrayItem::Check { checked: false, enabled: true, .. }));
        assert!(!enabled(item(&l, "stop")), "nothing to stop");

        s.muted = true;
        s.agent_speaking = true;
        let l = look(&s);
        assert_eq!(l.glyph, Glyph::Muted);
        assert!(matches!(item(&l, "mute"), TrayItem::Check { checked: true, .. }));
        assert!(matches!(item(&l, "stop"), TrayItem::Action { label, enabled: true, .. } if label == "Stop Coral"));
        assert_eq!(l.tooltip, "Chorus: in the call, muted");
    }

    fn alpha(pixels: &[u8], x: u32, y: u32) -> u8 {
        pixels[((y * SIZE + x) * 4 + 3) as usize]
    }

    #[test]
    fn the_glyphs_differ() {
        let [idle, live, muted] = [Glyph::Idle, Glyph::Live, Glyph::Muted].map(pixels);
        for p in [&idle, &live, &muted] {
            assert_eq!(p.len(), 44 * 44 * 4);
        }
        assert_eq!(icon(Glyph::Idle), TrayIcon::rgba(44, 44, idle.clone()).template(true));
        // The middle: empty in the ring, a dot when live, the slash when muted.
        assert_eq!(alpha(&idle, 22, 22), 0);
        assert_eq!(alpha(&live, 22, 22), 255);
        assert_eq!(alpha(&muted, 22, 22), 255);
        // The ring's left edge; the slash's gap cuts the ring where it crosses (top right).
        assert!(alpha(&idle, 7, 22) > 100 && alpha(&muted, 7, 22) > 100);
        assert!(alpha(&idle, 33, 11) > 100, "ring at 45°");
        assert!(alpha(&muted, 34, 14) < alpha(&idle, 34, 14) / 2, "the slash's gap cuts the ring");
        assert_ne!(idle, live);
        assert_ne!(idle, muted);
    }

    fn detached() -> MenuBar {
        MenuBar {
            handle: None,
            tray: Mutex::new(None),
            shown: Mutex::new(None),
            blurred: Mutex::new(None),
            focused: AtomicBool::new(false),
        }
    }

    #[test]
    fn the_panel_closes_on_losing_focus_it_had() {
        let bar = detached();
        assert!(!bar.focus_changed(false), "never focused: opening unfocused doesn't close it");
        assert!(!bar.focus_changed(true));
        assert!(bar.focus_changed(false), "focused, then lost it: close");
        assert!(bar.just_blurred(), "the click that took focus away doesn't reopen it");
        assert!(!bar.just_blurred(), "only that click");
        assert!(!bar.focus_changed(false), "already closed");
    }

    fn display(position: (i32, i32), size: (u32, u32), scale: f64, primary: bool) -> Display {
        Display { id: None, name: None, position, size, scale, primary }
    }

    #[test]
    fn the_panel_opens_centred_under_the_glyph() {
        let screens = [display((0, 0), (3024, 1964), 2.0, true)];
        // A 2× display: the glyph is 48 px wide at x 2000, in a 74 px menu bar.
        let (x, y) = panel_position([2000, 0, 48, 74], &screens, PANEL);
        assert_eq!(x, 2024 - 360);
        assert_eq!(y, 74 + 12);
    }

    #[test]
    fn the_panel_stays_on_the_glyphs_display() {
        let screens = [display((0, 0), (1920, 1080), 1.0, true), display((1920, 0), (2560, 1440), 1.0, false)];
        // Near the right edge of the second display: pushed left to stay 8 px inside it.
        let (x, _) = panel_position([4440, 0, 30, 24], &screens, PANEL);
        assert_eq!(x, 1920 + 2560 - 8 - 360);
        // Near the left edge of the first.
        let (x, y) = panel_position([10, 0, 30, 24], &screens, PANEL);
        assert_eq!((x, y), (8, 30));
    }
}
