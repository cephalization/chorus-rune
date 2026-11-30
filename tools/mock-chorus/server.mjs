// A stand-in for the parts of a Chorus console this app uses: better-auth's email sign-in,
// the session check, and the main room's two sockets. Not Chorus: no agent, no speech-to-text.
// It answers typed lines with a canned reply, and treats a burst of microphone packets as an
// utterance. With LINES=0 it behaves like Chorus today and sends no transcript lines.
//
//   cd tools/mock-chorus && npm install && PORT=3999 npm start
//   chorus-rune --url localhost:3999 --email you@example.com   (password: password1)

import { createServer } from 'node:http';
import { readFileSync } from 'node:fs';
import { WebSocketServer } from 'ws';

const PORT = Number(process.env.PORT ?? 3999);
const LINES = process.env.LINES !== '0';
const CLIP = process.env.CLIP ? readFileSync(process.env.CLIP) : undefined; // an Ogg Opus file
const PASSWORD = process.env.PASSWORD ?? 'password1';
const TOKEN = 'mock-session';
const user = (email) => ({ id: 'u1', name: process.env.NAME ?? 'Tony', email });
let lastEmail = 'you@example.com';

const signedIn = (req) => (req.headers.cookie ?? '').includes(`chorus.session_token=${TOKEN}`);
const json = (res, status, body, headers = {}) => {
  res.writeHead(status, { 'content-type': 'application/json', ...headers });
  res.end(JSON.stringify(body));
};

const http = createServer((req, res) => {
  const url = new URL(req.url, 'http://mock');
  if (req.method === 'POST' && url.pathname === '/api/auth/sign-in/email') {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      const { email, password } = JSON.parse(body || '{}');
      if (password !== PASSWORD) return json(res, 401, { message: 'Invalid email or password' });
      lastEmail = email;
      json(res, 200, { redirect: false, token: TOKEN, user: user(email) }, {
        'set-cookie': [
          `chorus.session_token=${TOKEN}; Path=/; HttpOnly; SameSite=Lax`,
          'chorus.session_data=cached; Path=/; Max-Age=300',
        ],
      });
    });
    return;
  }
  if (url.pathname === '/api/auth/get-session') {
    return signedIn(req) ? json(res, 200, { session: { id: 's1' }, user: user(lastEmail) }) : json(res, 200, null);
  }
  json(res, 404, { error: 'not here' });
});

const wss = new WebSocketServer({ noServer: true });
const room = new Set();
const calls = new Set();
const everyone = () => [...room, ...calls];
const send = (ws, message) => ws.readyState === ws.OPEN && ws.send(JSON.stringify(message));
const broadcast = (message) => everyone().forEach((ws) => send(ws, message));
const roomInfo = () =>
  broadcast({ type: 'room', people: room.size ? 1 : 0, voice: [...calls].map((_, i) => ({ id: 'u1', name: user().name, slot: i, muted: false })) });
const line = (speaker, text, agent) => LINES && broadcast({ type: 'line', speaker, text, agent });

const reply = (text) => {
  setTimeout(() => {
    line('Coral', text, true);
    if (!CLIP) return;
    if (calls.size) {
      for (const ws of calls) {
        send(ws, { type: 'clip', id: Date.now(), ms: 1000 });
        ws.send(Buffer.concat([Buffer.from([0x01]), CLIP]), { binary: true });
      }
    } else {
      for (const ws of room) {
        send(ws, { type: 'clip', id: Date.now(), ms: 1000 });
        ws.send(CLIP, { binary: true });
      }
    }
  }, 600);
};

http.on('upgrade', (req, socket, head) => {
  const url = new URL(req.url, 'http://mock');
  const match = /^\/api\/web\/sessions\/main\/(socket|voice)$/.exec(url.pathname);
  if (!match) return socket.end('HTTP/1.1 404 Not Found\r\n\r\n');
  if (!signedIn(req)) return socket.end('HTTP/1.1 401 Unauthorized\r\n\r\n');
  wss.handleUpgrade(req, socket, head, (ws) => {
    const set = match[1] === 'voice' ? calls : room;
    set.add(ws);
    roomInfo();
    let packets = 0;
    let timer;
    ws.on('message', (data, binary) => {
      if (binary) {
        packets++;
        clearTimeout(timer);
        timer = setTimeout(() => {
          const ms = packets * 20;
          packets = 0;
          line(user().name, `(spoke for ${ms} ms)`, false);
          reply(`I heard about ${(ms / 1000).toFixed(1)} seconds of you.`);
        }, 300);
        return;
      }
      const message = JSON.parse(data.toString());
      if (message.type === 'text') {
        line(user().name, message.text, false);
        reply(`You typed: ${message.text}`);
      }
      if (message.type === 'interrupt') broadcast({ type: 'stop' });
    });
    ws.on('close', () => {
      set.delete(ws);
      roomInfo();
    });
  });
});

http.listen(PORT, () => console.log(`mock chorus on http://localhost:${PORT} (lines ${LINES ? 'on' : 'off'})`));
