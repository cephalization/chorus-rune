//! The app's state and what changes it: signing in, the room and voice links, and what
//! arrives on them.

use crate::audio::{Level, Microphone, Speaker};
use crate::chorus::{self, Server, ServerMessage, Session, VoiceCaller};
use crate::menubar::MenuBar;
use crate::net::{self, Channel, Event, Out};
use crate::settings::{self, Launch, Saved};
use crate::transcript::{Transcript, Who};
use rune::{AppHandle, Live, TextEdit, Tx};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// Looking for a kept session before showing the form.
    Starting,
    SignIn,
    Room,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Off,
    Connecting,
    Up,
    /// Down, being tried again.
    Lost(String),
    /// Down for good.
    Refused(String),
}

pub struct Voice {
    pub out: Sender<Out>,
    pub mic: Microphone,
}

pub struct State {
    pub handle: Option<AppHandle<State>>,
    pub screen: Screen,
    /// Laid out for the menu bar's small panel.
    pub compact: bool,
    /// The menu bar glyph, in menu bar mode.
    pub menubar: Option<Arc<MenuBar>>,

    pub url: TextEdit,
    pub email: TextEdit,
    pub password: TextEdit,
    pub busy: bool,
    pub error: Option<String>,

    pub server: Option<Server>,
    pub session: Option<Session>,
    pub speaker: Option<Arc<Speaker>>,
    /// Why there's no sound, when there isn't.
    pub audio_problem: Option<String>,

    pub room: Option<Sender<Out>>,
    pub room_link: Link,
    pub voice: Option<Voice>,
    pub voice_link: Link,
    /// In the voice call (or joining it).
    pub calling: bool,
    pub muted: bool,
    pub people: u32,
    pub callers: Vec<VoiceCaller>,

    pub transcript: Transcript,
    /// Chorus sends transcript lines (a `line` message has arrived).
    pub has_feed: bool,
    pub draft: TextEdit,
    pub agent_name: String,

    pub me_speaking: bool,
    pub agent_speaking: bool,
    /// The orb's size and glow, set from the audio levels without rebuilding the view.
    pub orb_scale: Live<f32>,
    pub orb_glow: Live<f32>,
    /// Written by the microphone while there is one; read by the meter.
    pub mic_level: Arc<Level>,
    pub mic_speaking: Arc<AtomicBool>,
}

impl State {
    pub fn new(handle: Option<AppHandle<State>>, saved: Saved, launch: &Launch) -> State {
        let url = launch.url.clone().unwrap_or(saved.url);
        let email = launch.email.clone().unwrap_or(saved.email);
        let mut s = State {
            handle,
            screen: Screen::SignIn,
            compact: launch.menubar,
            menubar: None,
            url: TextEdit::new(&url),
            email: TextEdit::new(&email),
            password: TextEdit::new(launch.password.as_deref().unwrap_or("")).secure(),
            busy: false,
            error: None,
            server: None,
            session: None,
            speaker: None,
            audio_problem: None,
            room: None,
            room_link: Link::Off,
            voice: None,
            voice_link: Link::Off,
            calling: false,
            muted: false,
            people: 0,
            callers: Vec::new(),
            transcript: Transcript::default(),
            has_feed: false,
            draft: TextEdit::new(""),
            agent_name: "Coral".into(),
            me_speaking: false,
            agent_speaking: false,
            orb_scale: Live::new(1.0),
            orb_glow: Live::new(0.0),
            mic_level: Arc::new(Level::default()),
            mic_speaking: Arc::new(AtomicBool::new(false)),
        };
        if url.is_empty() {
            s.url.focused = true;
        } else if email.is_empty() {
            s.email.focused = true;
        } else {
            s.password.focused = true;
        }
        s
    }

    pub fn my_name(&self) -> String {
        self.session.as_ref().map(|s| s.account.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "You".into())
    }

    pub fn in_call(&self) -> bool {
        self.calling
    }

    pub fn can_sign_in(&self) -> bool {
        !self.busy
            && !self.url.text.trim().is_empty()
            && !self.email.text.trim().is_empty()
            && !self.password.text.is_empty()
    }
}

/// At launch: a session kept from last time goes straight to the room; a password in the
/// environment signs in; otherwise the form.
pub fn start(s: &mut State, launch: &Launch) {
    let Some(handle) = s.handle.clone() else { return };
    let Ok(server) = Server::parse(&s.url.text) else { return };
    if launch.password.is_some() && !s.email.text.trim().is_empty() {
        sign_in(s);
        return;
    }
    s.screen = Screen::Starting;
    thread::spawn(move || {
        let kept = settings::session_cookie(&server.base).and_then(|cookie| match chorus::check(&server, &cookie) {
            Ok(Some(account)) => Some(Session { account, cookie }),
            _ => None,
        });
        handle.update(move |s, tx| match kept {
            Some(session) => signed_in(s, tx, server, session),
            None => s.screen = Screen::SignIn,
        });
    });
}

pub fn sign_in(s: &mut State) {
    if s.busy || s.password.text.is_empty() || s.email.text.trim().is_empty() {
        return;
    }
    let server = match Server::parse(&s.url.text) {
        Ok(server) => server,
        Err(e) => {
            s.error = Some(e);
            return;
        }
    };
    let Some(handle) = s.handle.clone() else { return };
    let (email, password) = (s.email.text.trim().to_string(), s.password.text.clone());
    s.busy = true;
    s.error = None;
    thread::spawn(move || {
        let result = chorus::sign_in(&server, &email, &password);
        if let Ok(session) = &result {
            settings::save(&Saved { url: server.base.clone(), email: email.clone() });
            settings::keep_session_cookie(&server.base, &session.cookie);
        }
        handle.update(move |s, tx| {
            s.busy = false;
            match result {
                Ok(session) => {
                    s.password.clear();
                    signed_in(s, tx, server, session)
                }
                Err(e) => {
                    s.screen = Screen::SignIn;
                    s.error = Some(e);
                }
            }
        });
    });
}

fn signed_in(s: &mut State, _tx: &mut Tx, server: Server, session: Session) {
    s.server = Some(server);
    s.session = Some(session);
    s.screen = Screen::Room;
    s.error = None;
    if s.speaker.is_none() {
        let (speaker, problem) = Speaker::open();
        s.speaker = Some(Arc::new(speaker));
        s.audio_problem = problem;
        start_meter(s);
    }
    // The room only: the call (and the microphone) waits until you join it, from the orb,
    // the Join call button or the menu bar menu.
    connect_room(s);
}

fn events(handle: &AppHandle<State>) -> impl Fn(Event) + Send + 'static {
    let handle = handle.clone();
    move |event| handle.update(move |s, _tx| on_event(s, event))
}

fn connect_room(s: &mut State) {
    let (Some(server), Some(session), Some(speaker), Some(handle)) =
        (s.server.clone(), s.session.clone(), s.speaker.clone(), s.handle.clone())
    else {
        return;
    };
    let (out, outgoing) = mpsc::channel();
    s.room = Some(out);
    s.room_link = Link::Connecting;
    net::spawn(Channel::Room, server, session.cookie, outgoing, speaker, events(&handle));
}

pub fn join_call(s: &mut State) {
    if s.voice.is_some() {
        return;
    }
    let (Some(server), Some(session), Some(speaker), Some(handle)) =
        (s.server.clone(), s.session.clone(), s.speaker.clone(), s.handle.clone())
    else {
        return;
    };
    let (out, outgoing) = mpsc::channel::<Out>();
    let (packets, packets_rx) = mpsc::channel::<Vec<u8>>();
    let mic = match Microphone::open(packets, speaker.agent_level.clone(), s.mic_level.clone(), s.mic_speaking.clone())
    {
        Ok(mic) => mic,
        Err(e) => {
            s.voice_link = Link::Refused(e);
            return;
        }
    };
    mic.muted.store(s.muted, Ordering::Relaxed);
    // Packets from the encoder go out on the voice socket as binary frames.
    let forward = out.clone();
    thread::spawn(move || {
        while let Ok(p) = packets_rx.recv() {
            if forward.send(Out::Binary(p)).is_err() {
                break;
            }
        }
    });
    if s.muted {
        let _ = out.send(Out::Text(chorus::mute_message(true)));
    }
    s.voice = Some(Voice { out, mic });
    s.calling = true;
    s.voice_link = Link::Connecting;
    net::spawn(Channel::Voice, server, session.cookie, outgoing, speaker, events(&handle));
}

pub fn leave_call(s: &mut State) {
    // Dropping the sender ends the socket thread; dropping the microphone closes the device.
    s.voice = None;
    s.calling = false;
    s.voice_link = Link::Off;
    s.me_speaking = false;
}

pub fn toggle_mute(s: &mut State) {
    s.muted = !s.muted;
    if let Some(v) = &s.voice {
        v.mic.muted.store(s.muted, Ordering::Relaxed);
        let _ = v.out.send(Out::Text(chorus::mute_message(s.muted)));
    }
}

/// Stop the agent: here at once, and for everyone in the room.
pub fn interrupt(s: &mut State) {
    if let Some(sp) = &s.speaker {
        sp.stop_agent();
    }
    if let Some(room) = &s.room {
        let _ = room.send(Out::Text(chorus::interrupt_message()));
    }
    s.agent_speaking = false;
}

pub fn send_draft(s: &mut State, _tx: &mut Tx) {
    let text = s.draft.text.trim().to_string();
    if text.is_empty() {
        return;
    }
    let text: String = text.chars().take(chorus::MAX_TEXT_LENGTH).collect();
    let Some(room) = &s.room else { return };
    if room.send(Out::Text(chorus::text_message(&text))).is_ok() {
        // With a transcript feed, the line comes back from Chorus; without one, it's shown here.
        if !s.has_feed {
            let me = s.my_name();
            s.transcript.push_local(me, text);
        }
        s.draft.clear();
    }
}

pub fn sign_out(s: &mut State) {
    leave_call(s);
    s.room = None;
    s.room_link = Link::Off;
    s.session = None;
    s.transcript = Transcript::default();
    s.has_feed = false;
    s.screen = Screen::SignIn;
    s.password.focused = true;
    thread::spawn(settings::forget_session_cookie);
}

pub fn on_event(s: &mut State, event: Event) {
    let link = |s: &mut State, ch: Channel, l: Link| match ch {
        Channel::Room => s.room_link = l,
        Channel::Voice => s.voice_link = l,
    };
    match event {
        Event::Connecting(ch) => link(s, ch, Link::Connecting),
        Event::Connected(ch) => link(s, ch, Link::Up),
        Event::Lost(ch, why) => link(s, ch, Link::Lost(why)),
        Event::Refused(ch, why) => {
            if ch == Channel::Voice {
                s.voice = None;
                s.calling = false;
            }
            link(s, ch, Link::Refused(why));
        }
        Event::Clip => s.agent_speaking = true,
        Event::Message(channel, message) => match message {
            ServerMessage::Room { people, voice } => {
                s.people = people;
                s.callers = voice;
            }
            ServerMessage::Stop => s.agent_speaking = false,
            // Lines belong to the room socket. A console that also sends them on the voice
            // socket would otherwise show each one twice.
            ServerMessage::Line(_) if channel == Channel::Voice => {}
            ServerMessage::Line(line) => {
                s.has_feed = true;
                let me = s.session.as_ref().map(|x| x.account.name.as_str()).unwrap_or("");
                let who = if line.agent {
                    s.agent_name = line.speaker.clone();
                    Who::Agent
                } else if !me.is_empty() && line.speaker == me {
                    Who::Me
                } else {
                    Who::Other
                };
                s.transcript.push_from_feed(who, line.speaker, line.text);
            }
            ServerMessage::Ended { reason } => s.room_link = Link::Lost(format!("The session ended ({reason}).")),
            ServerMessage::Error { message } => s.error = Some(message),
            ServerMessage::Clip { .. } => {}
        },
    }
}

/// Reads the audio levels 60 times a second: the orb follows them through `Live` values (no
/// view rebuild), and who's speaking is set in state only when it changes.
fn start_meter(s: &State) {
    let (Some(handle), Some(speaker)) = (s.handle.clone(), s.speaker.clone()) else { return };
    let (scale, glow) = (s.orb_scale.clone(), s.orb_glow.clone());
    let (mic_level, mic_speaking) = (s.mic_level.clone(), s.mic_speaking.clone());
    thread::spawn(move || {
        let (mut was_me, mut was_agent) = (false, false);
        let mut quiet_for = 0u32;
        loop {
            thread::sleep(Duration::from_millis(16));
            let me = mic_speaking.load(Ordering::Relaxed);
            let agent_playing = speaker.agent_playing();
            // A short gap between two sentences isn't the agent stopping.
            quiet_for = if agent_playing { 0 } else { quiet_for.saturating_add(1) };
            let agent = quiet_for < 20;
            let level = if me { mic_level.get() } else { speaker.agent_level.get() };
            // Speech sits around 0.02–0.2 RMS: map that onto 1.0–1.45.
            let lift = ((level.max(0.0).sqrt() - 0.08) * 1.2).clamp(0.0, 0.45);
            scale.set(1.0 + lift);
            glow.set(if me || agent { 0.35 + lift * 1.4 } else { 0.0 });
            if me != was_me || agent != was_agent {
                (was_me, was_agent) = (me, agent);
                handle.update(move |s, _| {
                    s.me_speaking = me;
                    s.agent_speaking = agent;
                });
            }
        }
    });
}
