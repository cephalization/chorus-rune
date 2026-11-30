//! A voice-first client for Chorus: sign in to a console, join its main room, and talk.
//! The transcript rolls up the screen and fades as each of you speaks.
//!
//! `chorus-rune [--url <console address>] [--email <email>] [--menubar]`, or `CHORUS_URL`,
//! `CHORUS_EMAIL`, `CHORUS_PASSWORD` and `CHORUS_MENUBAR=1`. Headless: `chorus-rune --snap out.png
//! --scene room` (add `--menubar` for the menu bar panel).

mod app;
mod audio;
mod chorus;
#[cfg(test)]
mod live_tests;
mod menubar;
mod net;
mod settings;
#[cfg(test)]
mod tests;
mod transcript;
mod view;

use app::{Screen, State};
use rune::{App, AppSpec, Key, KeyEvent, MacWindowOptions, Titlebar, Tx, WindowOptions};
use settings::Launch;
use transcript::Who;

fn placeholder() -> State {
    State::new(None, Default::default(), &Launch::default())
}

fn placeholder_compact() -> State {
    State::new(None, Default::default(), &Launch { menubar: true, ..Launch::default() })
}

/// Named states for headless snapshots (`--scene <name>`).
type Scene = (&'static str, fn(&mut State));
const SCENES: &[Scene] = &[
    ("sign-in", |s| {
        s.url.replace_text("https://chorus.example.ts.net");
        s.email.replace_text("tony@example.com");
        s.screen = Screen::SignIn;
    }),
    ("sign-in-error", |s| {
        s.url.replace_text("https://chorus.example.ts.net");
        s.email.replace_text("tony@example.com");
        s.error = Some("Invalid email or password".into());
        s.screen = Screen::SignIn;
    }),
    ("room", |s| {
        demo_room(s);
    }),
    ("agent-speaking", |s| {
        demo_room(s);
        s.agent_speaking = true;
        s.orb_glow.set(0.7);
        s.orb_scale.set(1.25);
    }),
    ("empty-room", |s| {
        s.screen = Screen::Room;
        s.room_link = app::Link::Up;
        s.voice_link = app::Link::Up;
    }),
];

fn demo_room(s: &mut State) {
    s.screen = Screen::Room;
    s.room_link = app::Link::Up;
    s.voice_link = app::Link::Up;
    s.calling = true;
    s.has_feed = true;
    s.people = 2;
    let lines = [
        (Who::Me, "Tony", "What's a fun project we could build with Rune?"),
        (Who::Agent, "Coral", "A pomodoro timer with a ring that animates as time runs down, or a tiny drawing pad."),
        (Who::Me, "Tony", "What about a stripped-down Chorus client that's mostly voice?"),
        (Who::Agent, "Coral", "That's a good one. The rolling transcript would be the main thing to get right."),
        (Who::Other, "Nick", "Make the lines fade as they go up."),
        (Who::Agent, "Coral", "Done. Each new line pushes the others up and fainter."),
    ];
    for (who, name, text) in lines {
        s.transcript.push(who, name, text);
    }
}

/// Escape puts the menu bar panel away; ⌘Q quits (an accessory app has no menu to do it).
fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Escape if s.compact => {
            if let Some(bar) = &s.menubar {
                bar.closed();
            }
            tx.close_window();
        }
        Key::Command('q') => tx.quit(),
        _ => return false,
    }
    true
}

fn main() {
    let launch = Launch::from(rune::extra_args(), |k| std::env::var(k).ok());
    let headless = rune::is_headless();
    let app = if launch.menubar {
        let spec = AppSpec::<State> {
            scenes: SCENES,
            on_key: Some(on_key),
            min_size: Some(menubar::PANEL),
            ..AppSpec::new("Chorus", menubar::PANEL, placeholder_compact, view::view)
        };
        // A borderless panel that takes keys without bringing the app forward, as menu bar
        // extras do. It opens from the glyph and closes when it loses focus. On macOS it's
        // see-through so the system can round its corners; an X server without a compositor
        // draws a see-through window black, so elsewhere it's opaque and square.
        let panel = WindowOptions {
            borderless: true,
            transparent: cfg!(target_os = "macos"),
            resizable: false,
            ..Default::default()
        }
        .macos(MacWindowOptions::default().nonactivating_panel(true).corner_radius(14.0).shadow(true));
        let app = App::new(spec).configured_options(panel).on_focus(menubar::on_focus).on_close(|s, _| {
            if let Some(bar) = &s.menubar {
                bar.closed();
            }
        });
        // A headless run renders the panel as a window; a real one starts with only the glyph.
        if headless { app } else { app.windowless().accessory().turn_scope(|_| {}, menubar::after_turn) }
    } else {
        let spec = AppSpec::<State> {
            scenes: SCENES,
            on_key: Some(on_key),
            min_size: Some((380.0, 520.0)),
            ..AppSpec::new("Chorus", (560.0, 780.0), placeholder, view::view)
        };
        // The app draws its own titlebar: the window's controls sit over the header, clear of it.
        App::new(spec).titlebar(Titlebar::new(view::TITLEBAR))
    };
    let handle = app.handle();
    let bar = if launch.menubar && !headless {
        match menubar::MenuBar::install(handle.clone()) {
            Ok(bar) => Some(bar),
            Err(e) => {
                eprintln!("chorus: there's no menu bar or tray to put the icon in ({e}); run without --menubar.");
                std::process::exit(1);
            }
        }
    } else {
        None
    };
    app.init(move || {
        // A headless run (snapshots, scripts) neither signs in nor opens devices.
        if headless {
            return State::new(None, Default::default(), &Launch { menubar: launch.menubar, ..Launch::default() });
        }
        let mut s = State::new(Some(handle), settings::load(), &launch);
        s.menubar = bar;
        app::start(&mut s, &launch);
        if let Some(bar) = &s.menubar {
            bar.sync(&s);
        }
        s
    })
    .run();
}
