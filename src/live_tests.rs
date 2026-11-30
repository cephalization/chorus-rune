//! Against a console: `tools/mock-chorus`, or a real one with a test account.
//! `CHORUS_TEST_URL=localhost:3999 cargo test -- --ignored`

use crate::chorus::ServerMessage;
use crate::net::{Channel, Event};

/// Against `tools/mock-chorus` (or a real console with a test account): sign in, check the
/// session, open the room socket, type a line and get the transcript back.
/// `CHORUS_TEST_URL=localhost:3999 cargo test -- --ignored`
#[test]
#[ignore]
fn signs_in_and_talks_to_the_room() {
    use crate::chorus;
    use crate::net::{self, Out};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    let url = std::env::var("CHORUS_TEST_URL").expect("CHORUS_TEST_URL");
    let email = std::env::var("CHORUS_TEST_EMAIL").unwrap_or_else(|_| "you@example.com".into());
    let password = std::env::var("CHORUS_TEST_PASSWORD").unwrap_or_else(|_| "password1".into());
    let server = chorus::Server::parse(&url).unwrap();
    assert!(chorus::sign_in(&server, &email, "wrong-password").is_err());
    let session = chorus::sign_in(&server, &email, &password).unwrap();
    assert!(session.cookie.contains("session_token="));
    let account = chorus::check(&server, &session.cookie).unwrap().expect("the cookie signs in");
    assert_eq!(account.email, email);
    assert_eq!(chorus::check(&server, "chorus.session_token=nope").unwrap(), None);

    let (speaker, _) = crate::audio::Speaker::open();
    let (out, outgoing) = mpsc::channel();
    let (events, received) = mpsc::channel();
    net::spawn(net::Channel::Room, server.clone(), session.cookie.clone(), outgoing, Arc::new(speaker), move |e| {
        let _ = events.send(e);
    });
    let next = |want: &dyn Fn(&Event) -> bool| loop {
        let e = received.recv_timeout(Duration::from_secs(5)).expect("an event");
        if want(&e) {
            return e;
        }
    };
    next(&|e| matches!(e, Event::Connected(Channel::Room)));
    next(&|e| matches!(e, Event::Message(_, ServerMessage::Room { .. })));
    out.send(Out::Text(chorus::text_message("hello from the test"))).unwrap();
    let Event::Message(_, ServerMessage::Line(mine)) =
        next(&|e| matches!(e, Event::Message(_, ServerMessage::Line(_))))
    else {
        unreachable!()
    };
    assert_eq!(mine.text, "hello from the test");
    let Event::Message(_, ServerMessage::Line(answer)) =
        next(&|e| matches!(e, Event::Message(_, ServerMessage::Line(_))))
    else {
        unreachable!()
    };
    assert!(answer.agent);

    // Microphone packets on the voice socket come back as an utterance.
    let (voice_out, voice_outgoing) = mpsc::channel();
    let (speaker3, _) = crate::audio::Speaker::open();
    let (events3, received3) = mpsc::channel();
    net::spawn(
        net::Channel::Voice,
        server.clone(),
        session.cookie.clone(),
        voice_outgoing,
        Arc::new(speaker3),
        move |e| {
            let _ = events3.send(e);
        },
    );
    loop {
        if let Event::Connected(Channel::Voice) = received3.recv_timeout(Duration::from_secs(5)).unwrap() {
            break;
        }
    }
    for _ in 0..25 {
        voice_out.send(Out::Binary(vec![0xfc, 0xff, 0xfe])).unwrap();
    }
    let heard = loop {
        if let Event::Message(_, ServerMessage::Line(l)) = received3.recv_timeout(Duration::from_secs(5)).unwrap()
            && !l.agent
        {
            break l;
        }
    };
    assert_eq!(heard.text, "(spoke for 500 ms)");
    drop(voice_out);

    // Signed out, the socket is refused for good rather than retried.
    let (_out2, outgoing2) = mpsc::channel();
    let (events2, received2) = mpsc::channel();
    let (speaker2, _) = crate::audio::Speaker::open();
    net::spawn(
        net::Channel::Voice,
        server,
        "chorus.session_token=nope".into(),
        outgoing2,
        Arc::new(speaker2),
        move |e| {
            let _ = events2.send(e);
        },
    );
    loop {
        match received2.recv_timeout(Duration::from_secs(5)).unwrap() {
            Event::Refused(Channel::Voice, why) => break assert!(why.contains("signed out"), "{why}"),
            Event::Connecting(_) => continue,
            other => panic!("{other:?}"),
        }
    }
}
