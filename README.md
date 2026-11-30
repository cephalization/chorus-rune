# chorus-rune

A voice-first desktop client for [Chorus](https://github.com/cephalization/chorus), built
with [Rune](https://github.com/anomalyco/rune). You sign in to a Chorus console, join its main
room, and talk. The transcript rolls up the screen: each new line pushes the others up and
fainter, and while anyone is speaking the lines already on screen dim.

It runs outside the Chorus docker stack and needs only the console's address.

## Run it

```sh
cargo run --release -- --url https://chorus.<your-tailnet>.ts.net --email you@example.com
```

- **macOS:** the Opus codec is built from source, so `cmake` must be installed (`brew install cmake`). The first launch asks for microphone access.
- **Linux:** install `libxkbcommon-dev libwayland-dev libasound2-dev cmake pkg-config`.

If you leave the details out, the app shows a sign-in form. It remembers the address and email in
`settings.json` under your config directory (`~/Library/Application Support/chorus-rune` on a Mac).
It keeps the session cookie in the system's credential store, and the next launch goes straight to the
room. Your password isn't stored anywhere.

| Flag | Environment | |
|---|---|---|
| `--url` | `CHORUS_URL` | The console's address. With no scheme it's `https://`, or `http://` for `localhost`. |
| `--email` | `CHORUS_EMAIL` | Your console account. |
| `--menubar` | `CHORUS_MENUBAR=1` | Runs from the menu bar instead of a window (see below). |
| | `CHORUS_PASSWORD` | Signs in at launch without the form. |
| | `CHORUS_RUNE_CONFIG` | Where `settings.json` lives. |
| | `CHORUS_NOISE_SUPPRESSION` | `0` turns off the microphone's noise removal (see below). |

## Using it

- **Joining:** after you sign in, the app joins the room but not its voice call, so the microphone stays closed until you
  ask for it. Tap the orb or **Join call** (or **Join call** in the menu bar menu) to start talking.
- **Background noise:** the microphone goes through [RNNoise](https://github.com/jneem/nnnoiseless), a small noise-removal
  network built into the app, before anything is sent. It takes out steady and sudden noise (fans, traffic, hammering) and
  says how likely each 20 ms frame is to be a voice. Speech starts after three frames in a row that are both loud and
  voice-like, and 300 ms of quiet ends the utterance. What's sent is the cleaned audio, and Chorus's speech-to-text
  (Parakeet) still does the transcribing. `CHORUS_NOISE_SUPPRESSION=0` turns it off and goes back to deciding by level alone,
  as the console does. Other voices in the room (a TV, a baby crying) are voices to it, and still get through.
- **The orb:** it grows with whoever is speaking. It's blue when it's you and violet when it's the agent. Tap it while the agent
  is talking to stop the reply, for everyone in the room.
- **Controls:** **Mute** and **Leave call / Join call** are at the bottom. **Type instead…** sends a typed line.
- **Echo:** there's no echo cancellation yet. While the agent is talking, the bar for counting your voice as speech is
  higher, so its voice coming back through the microphone doesn't interrupt it. Headphones are better.

## The transcript

The transcript lines come from Chorus, and **Chorus doesn't send them to this app yet**. Its web sockets carry audio and room
state, and the console gets the transcript through its sync server (Zero), which has no Rust client.
This app reads a proposed `line` message on the room socket:

```json
{ "type": "line", "speaker": "Coral", "text": "…", "agent": true }
```

Until a Chorus has that, the app shows only what you type, with a note saying so. Voice still
works both ways.

## How it talks to Chorus

Everything goes through the console's address (see `src/chorus.rs`):

| | |
|---|---|
| `POST /api/auth/sign-in/email` | better-auth email sign-in. It returns the session cookies. |
| `GET /api/auth/get-session` | Checks a kept cookie at launch. |
| `WS /api/web/sessions/main/socket` | The room: `{type:'text'}` and `{type:'interrupt'}` up; `room`, `clip` (plus Ogg Opus), `stop` and `line` down. |
| `WS /api/web/sessions/main/voice` | The call: raw Opus packets up (48 kHz mono, 20 ms, only while speaking) and `{type:'mute'}`; `0x01` + an Ogg Opus clip and `0x02` + slot + Opus packet down. |

The console fills in who a socket belongs to from the cookie. A native app sends no `Origin`, which
the console's socket check allows.

## In the menu bar

```sh
cargo run --release -- --menubar
```

With `--menubar` the app has no Dock icon and no window at launch. It's an icon in the menu bar
(the system tray on Linux and Windows). Once you've joined the call, it carries on whether the panel is open or not:
the microphone keeps listening and you keep hearing the agent. Mute or leave from the icon's menu without opening it.

- **Click the icon** to open the room in a small panel under it: the transcript, the orb, Mute,
  Leave/Join call and the typing field, the same as the window. Click the icon again, press Escape, or click anywhere
  else to put it away.
- **The icon** shows the call: a ring when you're not in it, a ring with a dot when you are, and the ring struck through
  when you're muted. Its tooltip says the same, and who's speaking.
- **Right-click** (or Control-click) for the menu: Open Chorus, Mute microphone, Join/Leave call, Stop the agent's reply,
  Sign out, and Quit Chorus. ⌘Q quits while the panel is open.
- On Linux the icon shows only where a tray host runs (KDE, waybar and most bars; GNOME needs an extension), and the
  panel opens at the top right of the screen, since the tray doesn't say where the icon is. Without a menu bar or tray
  at all, `--menubar` exits with a message.
- There's no `.app` bundle yet, so it runs from a terminal (or a script) and doesn't start at login by itself.

## Layout

| File | |
|---|---|
| `src/main.rs` | Launch, and the named scenes for headless snapshots |
| `src/app.rs` | State and what changes it: sign-in, the links, events |
| `src/view.rs` | The sign-in form and the room, in a window or the menu bar panel |
| `src/menubar.rs` | The menu bar mode: the icon, its menu, and the panel under it |
| `src/transcript.rs` | The rolling transcript and its fading |
| `src/net.rs` | The room and voice sockets, each on its own thread, reconnecting |
| `src/audio.rs` | Microphone → RNNoise → speech gate → Opus. Agent clips and other callers → mixer → speaker (cpal) |
| `src/chorus.rs` | Addresses, sign-in, and the message formats |
| `src/settings.rs` | What's remembered, and the launch flags |
| `tools/mock-chorus` | A stand-in console for working without the stack |

## Developing

```sh
cargo test                       # unit tests, and the views through Rune's headless runtime
cargo clippy --all-targets

# Without a Chorus stack: a stand-in console (password `password1`) that echoes typed lines
# and sends `line` messages (LINES=0 to behave like Chorus today; CLIP=x.ogg to send audio).
(cd tools/mock-chorus && npm install && PORT=3999 npm start)
cargo run -- --url localhost:3999 --email you@example.com
CHORUS_TEST_URL=localhost:3999 cargo test -- --ignored   # sign-in and both sockets, live

# Snapshots without a window (debug builds, or --features tooling in release)
cargo run -- --snap room.png --scene room --at 1.2
cargo run -- --menubar --snap panel.png --scene room --at 1.2   # the menu bar panel
cargo run -- --list-scenes
```

Rune is pinned to one `dev` revision, and every `[patch.crates-io]` entry uses the same `rev`.
To move to a newer one, follow Rune's "Bumping Rune" steps.
