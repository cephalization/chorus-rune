//! A voice-first client for Chorus: sign in to a console, join its main room, and talk.
//! The transcript rolls up the screen and fades as each of you speaks.
//!
//! `chorus-rune [--url <console address>] [--email <email>]`, or `CHORUS_URL`, `CHORUS_EMAIL`
//! and `CHORUS_PASSWORD`. Headless: `chorus-rune --snap out.png --scene room`.

mod app;
mod audio;
mod chorus;
#[cfg(test)]
mod live_tests;
mod net;
mod settings;
#[cfg(test)]
mod tests;
mod transcript;
mod view;

use app::{Screen, State};
use rune::{App, AppSpec, Titlebar};
use settings::Launch;
use transcript::Who;

fn placeholder() -> State {
    State::new(None, Default::default(), &Launch::default())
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

fn main() {
    let launch = Launch::from(rune::extra_args(), |k| std::env::var(k).ok());
    let spec = AppSpec::<State> {
        scenes: SCENES,
        min_size: Some((380.0, 520.0)),
        ..AppSpec::new("Chorus", (560.0, 780.0), placeholder, view::view)
    };
    // The app draws its own titlebar: the window's controls sit over the header, clear of it.
    let app = App::new(spec).titlebar(Titlebar::new(view::TITLEBAR));
    let handle = app.handle();
    app.init(move || {
        // A headless run (snapshots, scripts) neither signs in nor opens devices.
        if rune::is_headless() {
            return State::new(None, Default::default(), &Launch::default());
        }
        let mut s = State::new(Some(handle), settings::load(), &launch);
        app::start(&mut s, &launch);
        s
    })
    .run();
}
