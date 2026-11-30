//! The views and state changes, driven through Rune's headless runtime.

use crate::app::{self, Link, Screen, State};
use crate::chorus::{Line, ServerMessage, VoiceCaller};
use crate::net::{Channel, Event};
use crate::settings::Launch;
use crate::transcript::{SHOWN, Who};
use crate::view::view;
use rune::{Env, Runtime};

fn state() -> State {
    State::new(None, Default::default(), &Launch::default())
}

fn runtime(s: State) -> Runtime<State> {
    let mut rt = Runtime::new(s, view, (560.0, 780.0), Env { system_dark: true, scale: 1.0 });
    rt.frame(0.0);
    rt
}

fn element(rt: &Runtime<State>, key: &str) -> Option<rune::ElementInfo> {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key))
}

fn settle(rt: &mut Runtime<State>) {
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn sign_in_waits_for_every_field() {
    let mut s = state();
    s.url.replace_text("box:3000");
    s.email.replace_text("t@example.com");
    let mut rt = runtime(s);
    assert!(!rt.state.can_sign_in(), "no password yet");
    assert!(element(&rt, "sign-in").is_some());
    let (x, y) = rt.find("sign-in").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(!rt.state.busy, "a disabled button does nothing");
    rt.state.password.replace_text("hunter22");
    assert!(rt.state.can_sign_in());
}

#[test]
fn the_launch_details_fill_the_form_and_focus_what_is_missing() {
    let launch = Launch { url: Some("box:3000".into()), ..Launch::default() };
    let s = State::new(None, Default::default(), &launch);
    assert_eq!(s.url.text, "box:3000");
    assert!(s.email.focused);
}

fn in_room() -> State {
    let mut s = state();
    s.screen = Screen::Room;
    s.room_link = Link::Up;
    s
}

fn line(speaker: &str, text: &str, agent: bool) -> Event {
    Event::Message(
        Channel::Room,
        ServerMessage::Line(Line { speaker: speaker.into(), text: text.into(), agent, speaker_id: None }),
    )
}

#[test]
fn lines_from_chorus_roll_up_and_fade() {
    let mut rt = runtime(in_room());
    for i in 0..9 {
        let event = line(if i % 2 == 0 { "Coral" } else { "Tony" }, &format!("line {i}"), i % 2 == 0);
        rt.update(move |s, _| app::on_event(s, event));
    }
    assert!(rt.state.has_feed);
    settle(&mut rt);
    let shown: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("line-")) && !e.exiting)
        .collect();
    assert_eq!(shown.len(), SHOWN);
    let newest = element(&rt, "line-8").unwrap();
    let oldest = element(&rt, "line-3").unwrap();
    assert!((newest.opacity - 1.0).abs() < 0.01, "the newest line is whole: {}", newest.opacity);
    assert!(oldest.opacity < 0.1, "the oldest has nearly gone: {}", oldest.opacity);
    assert!(oldest.rect[1] < newest.rect[1], "older lines sit higher");
    assert!(element(&rt, "line-2").is_none_or(|e| e.exiting), "and one more is gone");
}

#[test]
fn speaking_dims_the_transcript() {
    let mut rt = runtime(in_room());
    rt.update(|s, _| app::on_event(s, line("Coral", "Hello", true)));
    settle(&mut rt);
    let before = element(&rt, "line-0").unwrap().opacity;
    rt.update(|s, _| s.me_speaking = true);
    settle(&mut rt);
    let during = element(&rt, "line-0").unwrap().opacity;
    assert!(during < before * 0.6, "{before} → {during}");
}

#[test]
fn whose_line_it_is_comes_from_the_feed() {
    let mut s = in_room();
    s.session = Some(crate::chorus::Session {
        account: crate::chorus::Account { name: "Tony".into(), email: "t@example.com".into() },
        cookie: "c=1".into(),
    });
    app::on_event(&mut s, line("Tony", "Hi", false));
    app::on_event(&mut s, line("Nick", "Hey", false));
    app::on_event(&mut s, line("Coral", "Hello both", true));
    let who: Vec<Who> = s.transcript.shown(false).iter().map(|(l, _)| l.who).collect();
    assert_eq!(who, vec![Who::Me, Who::Other, Who::Agent]);
}

#[test]
fn a_line_sent_on_both_sockets_shows_once() {
    let mut s = in_room();
    let Event::Message(_, message) = line("Coral", "I just caught an R.", true) else { unreachable!() };
    app::on_event(&mut s, Event::Message(Channel::Voice, message.clone()));
    app::on_event(&mut s, Event::Message(Channel::Room, message));
    let texts: Vec<&str> = s.transcript.shown(false).iter().map(|(l, _)| l.text.as_str()).collect();
    assert_eq!(texts, vec!["I just caught an R."]);
}

#[test]
fn room_and_link_events_update_the_header_and_call() {
    let mut s = in_room();
    s.calling = true;
    app::on_event(
        &mut s,
        Event::Message(
            Channel::Room,
            ServerMessage::Room {
                people: 3,
                voice: vec![VoiceCaller { id: "u".into(), name: "Tony".into(), slot: 0, muted: false }],
            },
        ),
    );
    assert_eq!(s.people, 3);
    app::on_event(&mut s, Event::Refused(Channel::Voice, "No microphone was found.".into()));
    assert!(!s.calling);
    assert_eq!(s.voice_link, Link::Refused("No microphone was found.".into()));
    let rt = runtime(s);
    let caption = element(&rt, "caption").and_then(|e| e.text).unwrap();
    assert_eq!(caption, "No microphone was found.");
}

#[test]
fn without_a_feed_what_you_type_shows_with_a_note() {
    let mut rt = runtime(in_room());
    assert!(element(&rt, "hint").is_some());
    assert!(element(&rt, "no-feed").is_none());
    let (out, sent) = std::sync::mpsc::channel();
    rt.update(move |s, tx| {
        s.room = Some(out);
        s.draft.replace_text("hello there");
        app::send_draft(s, tx);
    });
    rt.frame(0.0);
    assert!(matches!(sent.try_recv(), Ok(crate::net::Out::Text(t)) if t.contains("hello there")));
    assert_eq!(rt.state.draft.text, "", "the field empties");
    assert!(element(&rt, "line-0").is_some(), "the line shows");
    assert!(element(&rt, "no-feed").and_then(|e| e.text).unwrap().contains("doesn't send its transcript"));
}

#[test]
fn the_menu_bar_panel_fits_the_room() {
    let mut s = State::new(None, Default::default(), &Launch { menubar: true, ..Launch::default() });
    assert!(s.compact);
    s.screen = Screen::Room;
    s.room_link = Link::Up;
    s.voice_link = Link::Up;
    s.calling = true;
    let (w, h) = crate::menubar::PANEL;
    let mut rt = Runtime::new(s, view, (w, h), Env { system_dark: true, scale: 1.0 });
    rt.frame(0.0);
    settle(&mut rt);
    for key in ["header", "sign-out", "orb", "caption", "mute", "draft", "call"] {
        let r = element(&rt, key).unwrap_or_else(|| panic!("{key} is shown")).rect;
        assert!(
            r[0] >= 0.0 && r[1] >= 0.0 && r[0] + r[2] <= w + 0.5 && r[1] + r[3] <= h + 0.5,
            "{key} inside the panel: {r:?}"
        );
    }
    let draft = element(&rt, "draft").unwrap().rect;
    assert!(draft[2] >= 120.0, "room to type: {draft:?}");

    // A long refusal under the orb wraps, and the transcript makes room for it.
    rt.state.voice_link = Link::Refused(
        "The microphone can't be used: The requested audio device is not available. It may have been disconnected."
            .into(),
    );
    rt.state.calling = false;
    settle(&mut rt);
    let caption = element(&rt, "caption").unwrap().rect;
    let footer = element(&rt, "footer").unwrap().rect;
    assert!(caption[1] + caption[3] <= footer[1], "the caption {caption:?} stays above the footer {footer:?}");
}
