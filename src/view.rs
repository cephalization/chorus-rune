//! What's on screen: the sign-in form, or the room (transcript, orb, controls).

use crate::app::{self, Link, Screen, State};
use crate::transcript::Who;
use rune::tok::type_;
use rune::{ChromeInsets, Color, Cx, El, Spring, TextStyle, Transition, col, el, oklch, oklcha, row, text, text_input};

const BG: fn() -> Color = || oklch(0.16, 0.012, 275.0);
const PANEL: fn() -> Color = || oklcha(1.0, 0.0, 0.0, 0.06);
const PANEL_HI: fn() -> Color = || oklcha(1.0, 0.0, 0.0, 0.1);
const TEXT: fn() -> Color = || oklch(0.96, 0.005, 275.0);
const MUTED: fn() -> Color = || oklch(0.68, 0.015, 275.0);
const ME: fn() -> Color = || oklch(0.8, 0.12, 235.0);
const AGENT: fn() -> Color = || oklch(0.78, 0.15, 305.0);
const OTHER: fn() -> Color = || oklch(0.82, 0.12, 160.0);
const BAD: fn() -> Color = || oklch(0.72, 0.16, 25.0);

const LINE: TextStyle = TextStyle::new(21.0, 450.0);
/// The menu bar panel's lines: it's a third the size of the window.
const LINE_COMPACT: TextStyle = TextStyle::new(17.0, 450.0);
const SPEAKER: TextStyle = TextStyle::new(11.5, 600.0);
const HEADING: TextStyle = TextStyle::new(26.0, 650.0);
const FIELD: TextStyle = TextStyle::new(15.0, 400.0);

/// How tall the app's own titlebar is: the room's header, or an empty band to drag by elsewhere.
/// On macOS the traffic lights sit in it, centred, and `Cx::chrome_insets` says how much they take.
pub const TITLEBAR: f32 = 52.0;
/// The menu bar panel's header, which has no window buttons to clear.
const HEADER_COMPACT: f32 = 44.0;
/// The menu bar panel's corners, matching the native window's rounding on macOS.
const PANEL_RADIUS: f32 = 14.0;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let mut insets = cx.chrome_insets();
    // A headless run (`--chrome`) only reports where the traffic lights would be.
    insets.leading = insets.leading.max(cx.titlebar_inset());
    let page = col().w_full().h_full().fill(BG()).radial_gradient(
        [0.5, 0.78],
        [520.0, 420.0],
        [(0.0, oklcha(0.35, 0.09, 290.0, 0.35)), (1.0, oklcha(0.16, 0.012, 275.0, 0.0))],
    );
    // The menu bar panel is borderless: it draws its own edge, and nothing drags it (it
    // belongs under the menu bar glyph).
    let (page, band) = if s.compact {
        (rounded(page).border(1.0, PANEL_HI()), el().key("titlebar").w_full().h(12.0))
    } else {
        (page, drag_band())
    };
    match s.screen {
        Screen::Starting => page
            .child(band)
            .child(col().w_full().grow(1.0).center().child(text("Connecting…").font(FIELD).color(MUTED()))),
        Screen::SignIn => page.child(band).child(col().w_full().grow(1.0).center().child(sign_in(s))),
        Screen::Room => page.child(header(s, insets)).child(transcript(s)).child(orb(s)).child(footer(s)),
    }
}

/// The panel's rounded corners. Only macOS gets a see-through window to round (the system
/// clips it, with its shadow); elsewhere the panel is opaque, and rounding would leave black
/// corners, so it stays square.
fn rounded(page: El) -> El {
    if cfg!(target_os = "macos") { page.radius(PANEL_RADIUS).clip_rounded(PANEL_RADIUS) } else { page }
}

fn field(label: &'static str, input: El) -> El {
    col().w_full().gap(6.0).child(text(label).font(type_::LABEL).color(MUTED())).child(input)
}

fn input_style(e: El) -> El {
    e.w_full()
        .h(42.0)
        .px(12.0)
        .radius(10.0)
        .fill(PANEL())
        .border(1.0, PANEL_HI())
        .color(TEXT())
        .align_y(rune::Align::Center)
}

fn sign_in(s: &State) -> El {
    let url = input_style(text_input(&s.url, FIELD).key("url").label("Console address").single_line())
        .placeholder("https://chorus.your-tailnet.ts.net", MUTED())
        .on_edit(|s: &mut State| &mut s.url)
        .on_submit(|s: &mut State, _| app::sign_in(s));
    let email = input_style(text_input(&s.email, FIELD).key("email").label("Email").single_line())
        .placeholder("you@example.com", MUTED())
        .on_edit(|s: &mut State| &mut s.email)
        .on_submit(|s: &mut State, _| app::sign_in(s));
    let password = input_style(text_input(&s.password, FIELD).key("password").label("Password").single_line().secure())
        .on_edit(|s: &mut State| &mut s.password)
        .on_submit(|s: &mut State, _| app::sign_in(s));
    let ready = s.can_sign_in();
    let button = el()
        .key("sign-in")
        .role("button")
        .label("Sign in")
        .disabled(!ready)
        .w_full()
        .h(44.0)
        .radius(10.0)
        .center()
        .fill(if ready { AGENT() } else { PANEL() })
        .motion(Spring::new(0.25, 0.1))
        .press_scale(0.97)
        .on_press(|s: &mut State| app::sign_in(s))
        .child(text(if s.busy { "Signing in…" } else { "Sign in" }).font(type_::TITLE).color(if ready {
            BG()
        } else {
            MUTED()
        }));
    // In the menu bar panel the form fills the panel instead of floating on a card.
    let card = if s.compact {
        col().key("sign-in-card").w_full().px(20.0).pb(20.0).gap(14.0)
    } else {
        col()
            .key("sign-in-card")
            .w(380.0)
            .padding(28.0)
            .gap(16.0)
            .radius(18.0)
            .fill(oklcha(0.22, 0.015, 275.0, 0.92))
            .border(1.0, PANEL())
            .shadow(18.0, 60.0, oklcha(0.0, 0.0, 0.0, 0.5))
    };
    let mut card = card
        .child(text("Chorus").font(HEADING).color(TEXT()))
        .child(text("Sign in with your console account to join the main room.").font(type_::BODY).color(MUTED()).wrap())
        .child(field("Console address", url))
        .child(field("Email", email))
        .child(field("Password", password))
        .child(button);
    if let Some(error) = &s.error {
        card = card.child(
            text(error.clone()).key("error").font(type_::BODY).color(BAD()).wrap().transition(Transition::opacity()),
        );
    }
    card
}

fn link_color(l: &Link) -> Color {
    match l {
        Link::Up => oklch(0.78, 0.15, 150.0),
        Link::Connecting | Link::Lost(_) => oklch(0.8, 0.14, 80.0),
        Link::Refused(_) => BAD(),
        Link::Off => MUTED(),
    }
}

/// The titlebar band on screens without a header: nothing in it, but it moves the window.
fn drag_band() -> El {
    el().key("titlebar").w_full().h(TITLEBAR).window_drag()
}

fn header(s: &State, insets: ChromeInsets) -> El {
    let dot =
        el().key("room-dot").size(8.0, 8.0).radius(4.0).fill(link_color(&s.room_link)).motion(Spring::new(0.3, 0.0));
    let people = match s.people {
        0 | 1 => String::new(),
        n => format!("{n} here"),
    };
    let sign_out = el()
        .key("sign-out")
        .role("button")
        .label("Sign out")
        .px(10.0)
        .h(28.0)
        .center()
        .radius(8.0)
        .hover(PANEL())
        .on_press(|s: &mut State| app::sign_out(s))
        .child(text("Sign out").font(type_::LABEL).color(MUTED()));
    let header = if s.compact {
        row().key("header").w_full().h(HEADER_COMPACT).pl(16.0).pr(8.0)
    } else {
        row()
            .key("header")
            .w_full()
            .h(TITLEBAR)
            // Clear of the window's own buttons: the traffic lights on macOS, caption buttons elsewhere.
            .pl(insets.leading + 16.0)
            .pr(insets.trailing + 12.0)
            .window_drag()
    };
    header
        .gap(10.0)
        .center_y()
        .child(dot)
        .child(text("Main room").font(type_::TITLE).color(TEXT()))
        .child(text(people).font(type_::LABEL).color(MUTED()).grow(1.0))
        .child(sign_out)
}

fn who_color(w: Who) -> Color {
    match w {
        Who::Me => ME(),
        Who::Agent => AGENT(),
        Who::Other => OTHER(),
    }
}

fn transcript(s: &State) -> El {
    let speaking = s.me_speaking || s.agent_speaking;
    let mut lines = col()
        .key("transcript")
        .w_full()
        .max_w(640.0)
        .self_center()
        .grow(1.0)
        .min_h(0.0)
        .px(if s.compact { 20.0 } else { 32.0 })
        .pt(if s.compact { 8.0 } else { 24.0 })
        .gap(if s.compact { 14.0 } else { 18.0 })
        .justify_end()
        .clip_fade(0.0, if s.compact { 64.0 } else { 96.0 }, 0.0, 0.0);
    if s.transcript.is_empty() {
        let hint = if s.in_call() { "Say something, or type below." } else { "Type below, or join the call." };
        lines = lines
            .child(text(hint).key("hint").font(type_::BODY).color(MUTED()).wrap().transition(Transition::opacity()));
    }
    for (line, opacity) in s.transcript.shown(speaking) {
        let item = col()
            .key(format!("line-{}", line.id))
            .w_full()
            .gap(4.0)
            .opacity(opacity)
            .motion(Spring::new(0.55, 0.12))
            .transition(Transition::offset(0.0, 28.0).combined(Transition::blur(8.0)))
            .child(text(line.speaker.to_uppercase()).font(SPEAKER).color(who_color(line.who)))
            .child(text(line.text.clone()).font(if s.compact { LINE_COMPACT } else { LINE }).color(TEXT()).wrap());
        lines = lines.child(item);
    }
    if !s.has_feed && !s.transcript.is_empty() {
        let note = "This Chorus doesn't send its transcript yet, so only what you type shows here.";
        lines = lines.child(
            text(note).key("no-feed").font(type_::LABEL).color(MUTED()).wrap().transition(Transition::opacity()),
        );
    }
    lines
}

fn orb(s: &State) -> El {
    let tint = if s.me_speaking {
        ME()
    } else if s.agent_speaking {
        AGENT()
    } else {
        oklch(0.55, 0.03, 275.0)
    };
    let caption = if s.room_link != Link::Up {
        match &s.room_link {
            Link::Lost(why) | Link::Refused(why) => why.clone(),
            _ => "Connecting to the main room…".into(),
        }
    } else if let Link::Refused(why) = &s.voice_link {
        why.clone()
    } else if !s.in_call() {
        "Not in the call. Tap the orb to join, or type below.".into()
    } else if s.voice_link != Link::Up {
        "Joining the call…".into()
    } else if s.muted {
        "Muted".into()
    } else if s.me_speaking {
        "Listening to you".into()
    } else if s.agent_speaking {
        format!("{} is speaking · tap to stop", s.agent_name)
    } else {
        "Go ahead, I'm listening".into()
    };
    // The glow's and the orb's diameters: smaller in the menu bar panel.
    let (g, o) = if s.compact { (150.0, 72.0) } else { (200.0, 96.0) };
    let glow = el()
        .key("orb-glow")
        .size(g, g)
        .absolute(0.0, 0.0)
        .radius(g / 2.0)
        .radial_gradient([0.5, 0.5], g / 2.0, [(0.0, tint.alpha(0.55)), (1.0, tint.alpha(0.0))])
        .live_opacity(s.orb_glow.smooth(Spring::new(0.35, 0.0)));
    let core = el()
        .key("orb")
        .role("button")
        .label(if s.agent_speaking { "Stop the reply" } else { "Voice" })
        .size(o, o)
        .absolute((g - o) / 2.0, (g - o) / 2.0)
        .radius(o / 2.0)
        .fill(tint)
        .gradient(oklcha(1.0, 0.0, 0.0, 0.28), oklcha(0.0, 0.0, 0.0, 0.18))
        .shadow(10.0, 40.0, tint.alpha(0.45))
        .motion(Spring::new(0.4, 0.15))
        .live_scale(s.orb_scale.smooth(Spring::new(0.18, 0.25)))
        .on_press(|s: &mut State| {
            if s.agent_speaking {
                app::interrupt(s)
            } else if !s.in_call() {
                app::join_call(s)
            }
        });
    col()
        .key("orb-area")
        .w_full()
        // At least this tall, and taller when the caption wraps (a long error), so the
        // caption never runs into the footer: the transcript above gives up the room.
        .min_h(if s.compact { 196.0 } else { 250.0 })
        .items_center()
        .gap(4.0)
        .child(el().size(g, g).child(glow).child(core))
        .child(
            text(caption)
                .key("caption")
                .font(type_::BODY)
                .color(MUTED())
                .wrap()
                .max_lines(3)
                .align(rune::Align::Center)
                .max_w(440.0)
                .px(20.0),
        )
}

fn pill(key: &'static str, label: &'static str, on: bool, color: Color, compact: bool) -> El {
    let h = if compact { 36.0 } else { 42.0 };
    el().key(key)
        .role("button")
        .label(label)
        .h(h)
        .px(if compact { 12.0 } else { 14.0 })
        .center()
        .radius(h / 2.0)
        .fill(if on { color.alpha(0.22) } else { PANEL() })
        .border(1.0, if on { color.alpha(0.6) } else { PANEL_HI() })
        .motion(Spring::new(0.25, 0.1))
        .press_scale(0.95)
        .child(text(label).font(type_::LABEL).color(if on { color } else { TEXT() }))
}

fn footer(s: &State) -> El {
    let call = if s.in_call() {
        pill("call", "Leave call", false, BAD(), s.compact).on_press(|s: &mut State| app::leave_call(s))
    } else {
        pill("call", "Join call", true, oklch(0.78, 0.15, 150.0), s.compact).on_press(|s: &mut State| app::join_call(s))
    };
    let mute = pill("mute", if s.muted { "Unmute" } else { "Mute" }, s.muted, BAD(), s.compact)
        .disabled(!s.in_call())
        .opacity(if s.in_call() { 1.0 } else { 0.45 })
        .on_press(|s: &mut State| app::toggle_mute(s));
    let draft = input_style(text_input(&s.draft, FIELD).key("draft").label("Message").single_line())
        .placeholder("Type instead…", MUTED())
        .h(if s.compact { 36.0 } else { 42.0 })
        .radius(if s.compact { 18.0 } else { 21.0 })
        .px(if s.compact { 12.0 } else { 16.0 })
        .grow(1.0)
        .w(0.0)
        .on_edit(|s: &mut State| &mut s.draft)
        .on_submit(app::send_draft);
    row()
        .key("footer")
        .w_full()
        .max_w(720.0)
        .self_center()
        .px(if s.compact { 12.0 } else { 20.0 })
        .pb(if s.compact { 12.0 } else { 20.0 })
        .gap(if s.compact { 8.0 } else { 10.0 })
        .center_y()
        .child(mute)
        .child(draft)
        .child(call)
}
