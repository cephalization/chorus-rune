//! The room and voice sockets, each on a thread of its own that reconnects when the line
//! drops. What arrives goes to the app as [`Event`]s; what the app sends goes in through a
//! channel. Each thread writes everything queued, then waits briefly for a frame, so a
//! microphone packet waits at most a few milliseconds.

use crate::audio::Speaker;
use crate::chorus::{self, Server, ServerMessage};
use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread;
use std::time::Duration;
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

/// Which socket an event came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Room,
    Voice,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Connecting(Channel),
    Connected(Channel),
    /// The line dropped; it's tried again in a moment.
    Lost(Channel, String),
    /// Refused for good (signed out, or no such session): not tried again.
    Refused(Channel, String),
    Message(Channel, ServerMessage),
    /// A clip started playing.
    Clip,
}

pub enum Out {
    Text(String),
    Binary(Vec<u8>),
}

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

fn connect(url: &str, cookie: &str) -> Result<Socket, (bool, String)> {
    let mut request = url.into_client_request().map_err(|e| (true, e.to_string()))?;
    let cookie = HeaderValue::from_str(cookie).map_err(|e| (true, e.to_string()))?;
    request.headers_mut().insert("cookie", cookie);
    match tungstenite::connect(request) {
        Ok((socket, _)) => {
            let timeout = Some(Duration::from_millis(5));
            match socket.get_ref() {
                MaybeTlsStream::Plain(s) => s.set_read_timeout(timeout),
                MaybeTlsStream::Rustls(s) => s.get_ref().set_read_timeout(timeout),
                _ => Ok(()),
            }
            .map_err(|e| (false, e.to_string()))?;
            Ok(socket)
        }
        Err(tungstenite::Error::Http(answer)) => {
            let status = answer.status().as_u16();
            let fatal = matches!(status, 401 | 403 | 404);
            let why = match status {
                401 => "The console says you're signed out.".to_string(),
                403 => "The console refused the connection.".to_string(),
                404 => "The console has no such session.".to_string(),
                s => format!("The console answered {s}."),
            };
            Err((fatal, why))
        }
        Err(e) => Err((false, e.to_string())),
    }
}

/// Keeps one socket open until `outgoing`'s sender is dropped.
pub fn spawn(
    channel: Channel,
    server: Server,
    cookie: String,
    outgoing: Receiver<Out>,
    speaker: Arc<Speaker>,
    on_event: impl Fn(Event) + Send + 'static,
) {
    let kind = match channel {
        Channel::Room => "socket",
        Channel::Voice => "voice",
    };
    let url = server.socket(chorus::MAIN_SESSION, kind);
    thread::Builder::new()
        .name(format!("{kind}-socket"))
        .spawn(move || {
            loop {
                on_event(Event::Connecting(channel));
                let mut socket = match connect(&url, &cookie) {
                    Ok(s) => s,
                    Err((true, why)) => return on_event(Event::Refused(channel, why)),
                    Err((false, why)) => {
                        on_event(Event::Lost(channel, why));
                        if wait_or_quit(&outgoing, Duration::from_secs(2)) {
                            return;
                        }
                        continue;
                    }
                };
                on_event(Event::Connected(channel));
                match pump(channel, &mut socket, &outgoing, &speaker, &on_event) {
                    Ok(()) => {
                        let _ = socket.close(None);
                        let _ = socket.flush();
                        return;
                    }
                    Err(Ending::Refused(why)) => return on_event(Event::Refused(channel, why)),
                    Err(Ending::Lost(why)) => {
                        on_event(Event::Lost(channel, why));
                        if wait_or_quit(&outgoing, Duration::from_secs(2)) {
                            return;
                        }
                    }
                }
            }
        })
        .expect("socket thread");
}

/// Sleeps, dropping what was queued meanwhile; true when the app has let go.
fn wait_or_quit(outgoing: &Receiver<Out>, wait: Duration) -> bool {
    let until = std::time::Instant::now() + wait;
    while std::time::Instant::now() < until {
        match outgoing.recv_timeout(Duration::from_millis(100)) {
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return true,
            _ => continue,
        }
    }
    false
}

enum Ending {
    Lost(String),
    Refused(String),
}

fn pump(
    channel: Channel,
    socket: &mut Socket,
    outgoing: &Receiver<Out>,
    speaker: &Speaker,
    on_event: &impl Fn(Event),
) -> Result<(), Ending> {
    // On the room socket, a `clip` message is followed by its audio as the next binary frame.
    let mut clip_next = false;
    loop {
        loop {
            match outgoing.try_recv() {
                Ok(Out::Text(t)) => socket.send(Message::text(t)),
                Ok(Out::Binary(b)) => socket.send(Message::binary(b)),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
            .map_err(|e| Ending::Lost(e.to_string()))?;
        }
        match socket.read() {
            Ok(Message::Text(text)) => {
                let Some(message) = chorus::parse(text.as_str()) else { continue };
                match &message {
                    ServerMessage::Clip { .. } => clip_next = channel == Channel::Room,
                    ServerMessage::Stop => speaker.stop_agent(),
                    ServerMessage::Ended { .. } => speaker.stop_agent(),
                    _ => {}
                }
                on_event(Event::Message(channel, message));
            }
            Ok(Message::Binary(bytes)) => match channel {
                Channel::Room if clip_next => {
                    clip_next = false;
                    if let Err(e) = speaker.play_clip(&bytes) {
                        eprintln!("clip: {e}");
                    }
                    on_event(Event::Clip);
                }
                Channel::Room => {}
                Channel::Voice => match bytes.first() {
                    Some(&chorus::FRAME_CLIP) => {
                        if let Err(e) = speaker.play_clip(&bytes[1..]) {
                            eprintln!("clip: {e}");
                        }
                        on_event(Event::Clip);
                    }
                    Some(&chorus::FRAME_PEER) if bytes.len() > 2 => speaker.play_peer(bytes[1], &bytes[2..]),
                    _ => {}
                },
            },
            Ok(Message::Close(frame)) => {
                let code = frame.as_ref().map(|f| u16::from(f.code)).unwrap_or(1000);
                let reason = frame.map(|f| f.reason.to_string()).unwrap_or_default();
                // 4000/4001: this account's call was taken over by another window or room.
                return Err(if code == 4000 || code == 4001 {
                    Ending::Refused(if reason.is_empty() { "The call moved elsewhere.".into() } else { reason })
                } else {
                    Ending::Lost(if reason.is_empty() { "The console closed the connection.".into() } else { reason })
                });
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(Ending::Lost(e.to_string())),
        }
    }
}
