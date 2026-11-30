//! Sound in and out, at Chorus's settings: 48 kHz mono Opus in 20 ms packets.
//!
//! - [`Speaker`] plays the agent's clips (Ogg Opus) and other callers' packets through the
//!   default output device, mixed, and measures how loud the agent is.
//! - [`Microphone`] reads the default input device, takes the room's noise out of it
//!   ([`Denoiser`], RNNoise), tells speech from what's left by level and by RNNoise's own
//!   voice detection, and hands out Opus packets only while you speak.
//!
//! The devices run on threads of their own: cpal streams aren't `Send` on every platform, so
//! each is made, kept and dropped on one thread.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

pub const RATE: u32 = 48_000;
/// 20 ms at 48 kHz.
pub const FRAME: usize = 960;
/// Packets from just before speech began, sent when it does, so the first syllable isn't cut.
const LEAD_FRAMES: usize = 10;
/// Frames still sent after the last loud one: a pause this long (300 ms) ends an utterance.
const TRAIL_FRAMES: u32 = 15;

/// A level shared between an audio thread and the UI, as f32 bits.
#[derive(Default)]
pub struct Level(AtomicU32);

impl Level {
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

/// Root mean square of a frame.
pub fn rms(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt()
}

/// Consecutive frames (60 ms) that are loud and sound like a voice before speech starts. The
/// lead-in still sends what came just before them.
const START_FRAMES: u32 = 3;
/// How sure RNNoise has to be that a frame is a voice for it to start speech, and (lower) to
/// keep it going through softer syllables.
const VOICE_START: f32 = 0.6;
const VOICE_HOLD: f32 = 0.3;

/// Speech or not, frame by frame. A frame counts when it's loud (three times the room's
/// background level, which the gate follows slowly) and sounds like a voice; three in a row
/// start speech, and 300 ms without a loud one ends it. Knocks, hammering and hum are loud but
/// not voices, so they don't start anything. While the agent is talking through the speakers
/// the bar is higher, so its own voice coming back through the microphone doesn't count as you
/// speaking (headphones avoid that altogether).
#[derive(Debug, Clone)]
pub struct Gate {
    floor: f32,
    voiced: u32,
    sending: u32,
}

impl Default for Gate {
    fn default() -> Self {
        Gate { floor: 0.004, voiced: 0, sending: 0 }
    }
}

impl Gate {
    /// Feed one frame's level, how likely it is to be a voice (0–1; 1 without a detector), and
    /// how loud the agent is; true while speech is going on.
    pub fn step(&mut self, level: f32, voice: f32, agent_level: f32) -> bool {
        let bar = (0.012f32).max(self.floor * 3.0).max(agent_level * 2.5);
        let is_loud = level > bar;
        if !is_loud {
            self.floor = self.floor * 0.98 + level * 0.02;
        }
        self.voiced = if is_loud && voice >= VOICE_START { self.voiced + 1 } else { 0 };
        if self.voiced >= START_FRAMES || (self.sending > 0 && is_loud && voice >= VOICE_HOLD) {
            self.sending = TRAIL_FRAMES;
        } else if self.sending > 0 {
            self.sending -= 1;
        }
        self.sending > 0
    }
}

/// Takes steady and sudden background noise (fans, traffic, building work) out of the
/// microphone with RNNoise, a small recurrent network built into the app, and says how likely
/// each frame is to be a voice. Works on 48 kHz audio, which is what the encoder takes anyway.
/// It adds 10 ms of delay.
pub struct Denoiser {
    state: Box<nnnoiseless::DenoiseState<'static>>,
    input: [f32; nnnoiseless::FRAME_SIZE],
    output: [f32; nnnoiseless::FRAME_SIZE],
}

impl Default for Denoiser {
    fn default() -> Self {
        Denoiser {
            state: nnnoiseless::DenoiseState::new(),
            input: [0.0; nnnoiseless::FRAME_SIZE],
            output: [0.0; nnnoiseless::FRAME_SIZE],
        }
    }
}

impl Denoiser {
    /// Cleans one 20 ms frame in place; returns how likely it is to hold a voice (0–1).
    pub fn process(&mut self, frame: &mut [f32]) -> f32 {
        let mut voice = 0.0f32;
        // RNNoise takes 10 ms at a time, at 16-bit scale.
        for half in frame.chunks_mut(nnnoiseless::FRAME_SIZE) {
            if half.len() < nnnoiseless::FRAME_SIZE {
                break;
            }
            for (i, s) in half.iter().enumerate() {
                self.input[i] = s * 32768.0;
            }
            voice = voice.max(self.state.process_frame(&mut self.output, &self.input));
            for (s, o) in half.iter_mut().zip(self.output.iter()) {
                *s = (o / 32768.0).clamp(-1.0, 1.0);
            }
        }
        voice
    }
}

/// Noise suppression is on unless `CHORUS_NOISE_SUPPRESSION` is `0`, `off` or `false`: for
/// comparing, or a microphone that already does its own.
pub fn noise_suppression_wanted(value: Option<&str>) -> bool {
    !matches!(value.map(|v| v.trim().to_ascii_lowercase()).as_deref(), Some("0" | "off" | "false" | "no"))
}

/// Linear-interpolation resampler, mono, streaming.
#[derive(Debug, Clone)]
pub struct Resampler {
    step: f64,
    pos: f64,
    prev: f32,
    have_prev: bool,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Resampler { step: from as f64 / to as f64, pos: 0.0, prev: 0.0, have_prev: false }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if (self.step - 1.0).abs() < 1e-9 {
            out.extend_from_slice(input);
            return;
        }
        for &s in input {
            if !self.have_prev {
                self.prev = s;
                self.have_prev = true;
                continue;
            }
            // Output points that fall between prev (at 0) and s (at 1).
            while self.pos < 1.0 {
                let t = self.pos as f32;
                out.push(self.prev + (s - self.prev) * t);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = s;
        }
    }
}

/// Decode an Ogg Opus file (one agent clip) to 48 kHz mono samples.
pub fn decode_ogg_opus(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let mut reader = ogg::PacketReader::new(std::io::Cursor::new(bytes));
    let mut decoder: Option<opus::Decoder> = None;
    let mut channels = 1usize;
    let mut pre_skip = 0usize;
    let mut out = Vec::new();
    let mut pcm = vec![0i16; 5760 * 2];
    while let Some(packet) = reader.read_packet().map_err(|e| format!("ogg: {e}"))? {
        let data = &packet.data;
        if data.starts_with(b"OpusHead") {
            channels = (*data.get(9).unwrap_or(&1)).clamp(1, 2) as usize;
            pre_skip = u16::from_le_bytes([*data.get(10).unwrap_or(&0), *data.get(11).unwrap_or(&0)]) as usize;
            let ch = if channels == 2 { opus::Channels::Stereo } else { opus::Channels::Mono };
            decoder = Some(opus::Decoder::new(RATE, ch).map_err(|e| format!("opus: {e}"))?);
            continue;
        }
        if data.starts_with(b"OpusTags") {
            continue;
        }
        let Some(dec) = decoder.as_mut() else { continue };
        let n = dec.decode(data, &mut pcm, false).map_err(|e| format!("opus: {e}"))?;
        for frame in pcm[..n * channels].chunks(channels) {
            let sum: f32 = frame.iter().map(|&s| s as f32 / 32768.0).sum();
            out.push(sum / channels as f32);
        }
    }
    let skip = pre_skip.min(out.len());
    out.drain(..skip);
    Ok(out)
}

/// What the speaker plays: the agent's clips one after another, and other callers live.
#[derive(Default)]
pub struct Mixer {
    agent: VecDeque<f32>,
    peers: HashMap<u8, VecDeque<f32>>,
}

/// About 2 s of a caller's voice may wait; more is latency, and the oldest goes.
const PEER_MAX: usize = RATE as usize * 2;

impl Mixer {
    pub fn push_agent(&mut self, samples: &[f32]) {
        self.agent.extend(samples);
    }
    pub fn push_peer(&mut self, slot: u8, samples: &[f32]) {
        let q = self.peers.entry(slot).or_default();
        q.extend(samples);
        while q.len() > PEER_MAX {
            q.pop_front();
        }
    }
    pub fn stop_agent(&mut self) {
        self.agent.clear();
    }
    pub fn agent_queued(&self) -> usize {
        self.agent.len()
    }
    /// The next 48 kHz sample, and the agent's part of it.
    pub fn next(&mut self) -> (f32, f32) {
        let a = self.agent.pop_front().unwrap_or(0.0);
        let mut s = a;
        for q in self.peers.values_mut() {
            s += q.pop_front().unwrap_or(0.0);
        }
        (s.clamp(-1.0, 1.0), a)
    }
}

/// The default output device, playing a [`Mixer`].
pub struct Speaker {
    pub mixer: Arc<Mutex<Mixer>>,
    /// How loud the agent is right now (RMS of the last callback).
    pub agent_level: Arc<Level>,
    decoders: Mutex<HashMap<u8, opus::Decoder>>,
    stop: Sender<()>,
}

impl Speaker {
    /// Opens the default output device. Without one, plays into nothing (the app still works
    /// as text) and says why.
    pub fn open() -> (Speaker, Option<String>) {
        let mixer = Arc::new(Mutex::new(Mixer::default()));
        let agent_level = Arc::new(Level::default());
        let (stop, stopped) = mpsc::channel::<()>();
        let (ready, opened) = mpsc::channel::<Result<(), String>>();
        let (m, level) = (mixer.clone(), agent_level.clone());
        thread::Builder::new()
            .name("speaker".into())
            .spawn(move || match output_stream(m, level) {
                Ok(stream) => {
                    let _ = ready.send(Ok(()));
                    let _ = stopped.recv();
                    drop(stream);
                }
                Err(e) => {
                    let _ = ready.send(Err(e));
                }
            })
            .expect("speaker thread");
        let problem = opened.recv().unwrap_or_else(|_| Err("the speaker thread ended".into())).err();
        (Speaker { mixer, agent_level, decoders: Mutex::new(HashMap::new()), stop }, problem)
    }

    /// One agent clip, queued behind the ones still playing.
    pub fn play_clip(&self, ogg: &[u8]) -> Result<(), String> {
        let samples = decode_ogg_opus(ogg)?;
        self.mixer.lock().unwrap().push_agent(&samples);
        Ok(())
    }

    /// One raw Opus packet from another caller.
    pub fn play_peer(&self, slot: u8, packet: &[u8]) {
        let mut decoders = self.decoders.lock().unwrap();
        let dec = match decoders.entry(slot) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(v) => match opus::Decoder::new(RATE, opus::Channels::Mono) {
                Ok(d) => v.insert(d),
                Err(_) => return,
            },
        };
        let mut pcm = [0i16; 5760];
        if let Ok(n) = dec.decode(packet, &mut pcm, false) {
            let samples: Vec<f32> = pcm[..n].iter().map(|&s| s as f32 / 32768.0).collect();
            self.mixer.lock().unwrap().push_peer(slot, &samples);
        }
    }

    pub fn stop_agent(&self) {
        self.mixer.lock().unwrap().stop_agent();
    }

    pub fn agent_playing(&self) -> bool {
        self.mixer.lock().unwrap().agent_queued() > 0
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

fn output_stream(mixer: Arc<Mutex<Mixer>>, level: Arc<Level>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("No speaker or headphones were found.")?;
    let config = device.default_output_config().map_err(|e| format!("The speaker can't be used: {e}"))?;
    let format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    let stream = match format {
        cpal::SampleFormat::F32 => build_output::<f32>(&device, config, mixer, level),
        cpal::SampleFormat::I16 => build_output::<i16>(&device, config, mixer, level),
        cpal::SampleFormat::I32 => build_output::<i32>(&device, config, mixer, level),
        cpal::SampleFormat::U16 => build_output::<u16>(&device, config, mixer, level),
        other => return Err(format!("The speaker's sample format ({other:?}) isn't supported.")),
    }?;
    stream.play().map_err(|e| format!("The speaker didn't start: {e}"))?;
    Ok(stream)
}

fn build_output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mixer: Arc<Mutex<Mixer>>,
    level: Arc<Level>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let step = RATE as f64 / config.sample_rate as f64;
    let (mut phase, mut prev, mut cur) = (1.0f64, 0.0f32, 0.0f32);
    let (mut prev_a, mut cur_a) = (0.0f32, 0.0f32);
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let Ok(mut m) = mixer.try_lock() else {
                    // Never wait in the audio callback: one buffer of silence instead.
                    for s in data.iter_mut() {
                        *s = T::from_sample(0.0f32);
                    }
                    return;
                };
                let mut sum = 0.0f32;
                let frames = data.len() / channels.max(1);
                for frame in data.chunks_mut(channels.max(1)) {
                    while phase >= 1.0 {
                        prev = cur;
                        prev_a = cur_a;
                        (cur, cur_a) = m.next();
                        phase -= 1.0;
                    }
                    let t = phase as f32;
                    let s = prev + (cur - prev) * t;
                    let a = prev_a + (cur_a - prev_a) * t;
                    sum += a * a;
                    phase += step;
                    for out in frame.iter_mut() {
                        *out = T::from_sample(s);
                    }
                }
                level.set((sum / frames.max(1) as f32).sqrt());
            },
            |e| eprintln!("speaker: {e}"),
            None,
        )
        .map_err(|e| format!("The speaker can't be opened: {e}"))
}

/// The default input device, encoding speech to Opus packets.
pub struct Microphone {
    pub muted: Arc<AtomicBool>,
    stop: Sender<()>,
}

impl Microphone {
    /// Starts reading the microphone. Packets arrive on `packets` only while you speak and
    /// aren't muted. `agent_level` raises the bar for speech while the agent is talking.
    /// `level` and `speaking` are the caller's, so they outlive this microphone.
    pub fn open(
        packets: Sender<Vec<u8>>,
        agent_level: Arc<Level>,
        level: Arc<Level>,
        speaking: Arc<AtomicBool>,
    ) -> Result<Microphone, String> {
        let muted = Arc::new(AtomicBool::new(false));
        let (stop, stopped) = mpsc::channel::<()>();
        let (samples_tx, samples_rx) = mpsc::channel::<Vec<f32>>();
        let (ready, opened) = mpsc::channel::<Result<u32, String>>();
        thread::Builder::new()
            .name("microphone".into())
            .spawn(move || match input_stream(samples_tx) {
                Ok((stream, rate)) => {
                    let _ = ready.send(Ok(rate));
                    let _ = stopped.recv();
                    drop(stream);
                }
                Err(e) => {
                    let _ = ready.send(Err(e));
                }
            })
            .map_err(|e| e.to_string())?;
        let rate = opened.recv().map_err(|_| "the microphone thread ended".to_string())??;
        let (l, sp, mu) = (level.clone(), speaking.clone(), muted.clone());
        let denoise = noise_suppression_wanted(std::env::var("CHORUS_NOISE_SUPPRESSION").ok().as_deref());
        thread::Builder::new()
            .name("encoder".into())
            .spawn(move || encode_loop(samples_rx, rate, packets, l, sp, mu, agent_level, denoise))
            .map_err(|e| e.to_string())?;
        Ok(Microphone { muted, stop })
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_loop(
    samples: Receiver<Vec<f32>>,
    rate: u32,
    packets: Sender<Vec<u8>>,
    level: Arc<Level>,
    speaking: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    agent_level: Arc<Level>,
    denoise: bool,
) {
    let Ok(mut encoder) = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip) else {
        eprintln!("microphone: the Opus encoder couldn't be made");
        return;
    };
    let _ = encoder.set_bitrate(opus::Bitrate::Bits(32_000));
    let mut resampler = Resampler::new(rate, RATE);
    let mut pending: Vec<f32> = Vec::with_capacity(FRAME * 4);
    let mut gate = Gate::default();
    let mut denoiser = denoise.then(Denoiser::default);
    let mut lead: VecDeque<Vec<u8>> = VecDeque::new();
    let mut out = [0u8; 1500];
    // Ends when the microphone stops (its sender drops) or the socket side goes away.
    while let Ok(chunk) = samples.recv() {
        resampler.process(&chunk, &mut pending);
        while pending.len() >= FRAME {
            let mut frame: Vec<f32> = pending.drain(..FRAME).collect();
            // What's sent is the cleaned audio, so the speech-to-text hears less of the room too.
            let voice = denoiser.as_mut().map_or(1.0, |d| d.process(&mut frame));
            let l = rms(&frame);
            level.set(l);
            let speech = gate.step(l, voice, agent_level.get());
            let is_muted = muted.load(Ordering::Relaxed);
            speaking.store(speech && !is_muted, Ordering::Relaxed);
            let Ok(n) = encoder.encode_float(&frame, &mut out) else { continue };
            let packet = out[..n].to_vec();
            if speech && !is_muted {
                for earlier in lead.drain(..) {
                    if packets.send(earlier).is_err() {
                        return;
                    }
                }
                if packets.send(packet).is_err() {
                    return;
                }
            } else {
                lead.push_back(packet);
                if lead.len() > LEAD_FRAMES {
                    lead.pop_front();
                }
            }
        }
    }
    speaking.store(false, Ordering::Relaxed);
    level.set(0.0);
}

fn input_stream(samples: Sender<Vec<f32>>) -> Result<(cpal::Stream, u32), String> {
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or("No microphone was found.")?;
    let config = device.default_input_config().map_err(|e| format!("The microphone can't be used: {e}"))?;
    let format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    let rate = config.sample_rate;
    let stream = match format {
        cpal::SampleFormat::F32 => build_input::<f32>(&device, config, samples),
        cpal::SampleFormat::I16 => build_input::<i16>(&device, config, samples),
        cpal::SampleFormat::I32 => build_input::<i32>(&device, config, samples),
        cpal::SampleFormat::U16 => build_input::<u16>(&device, config, samples),
        other => return Err(format!("The microphone's sample format ({other:?}) isn't supported.")),
    }?;
    stream.play().map_err(|e| format!("The microphone didn't start: {e}"))?;
    Ok((stream, rate))
}

fn build_input<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    samples: Sender<Vec<f32>>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = (config.channels as usize).max(1);
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let mono: Vec<f32> = data
                    .chunks(channels)
                    .map(|f| f.iter().map(|&s| s.to_sample::<f32>()).sum::<f32>() / channels as f32)
                    .collect();
                let _ = samples.send(mono);
            },
            |e| eprintln!("microphone: {e}"),
            None,
        )
        .map_err(|e| format!("The microphone can't be opened: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|i| amp * (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin()).collect()
    }

    #[test]
    fn the_gate_opens_on_three_loud_voiced_frames_and_closes_after_300_ms_of_quiet() {
        let mut g = Gate::default();
        for _ in 0..50 {
            assert!(!g.step(0.003, 0.9, 0.0), "background noise isn't speech");
        }
        assert!(!g.step(0.2, 0.9, 0.0), "one loud frame isn't enough");
        assert!(!g.step(0.2, 0.9, 0.0), "nor two");
        assert!(g.step(0.2, 0.9, 0.0), "three are");
        let quiet = (0..20).take_while(|_| g.step(0.003, 0.0, 0.0)).count();
        assert_eq!(quiet, 14, "speech holds for the trailing frames, then ends");
    }

    #[test]
    fn loud_without_a_voice_isnt_speech() {
        let mut g = Gate::default();
        for _ in 0..50 {
            assert!(!g.step(0.2, 0.1, 0.0), "a knock or a drill is loud, but not a voice");
        }
        for _ in 0..3 {
            g.step(0.2, 0.9, 0.0);
        }
        assert!(g.step(0.2, 0.9, 0.0));
        for _ in 0..30 {
            assert!(g.step(0.2, 0.4, 0.0), "a softer syllable keeps it going");
        }
    }

    #[test]
    fn the_agent_talking_raises_the_bar() {
        let mut g = Gate::default();
        for _ in 0..5 {
            assert!(!g.step(0.05, 0.9, 0.1), "its own voice coming back isn't you");
        }
        let mut g = Gate::default();
        g.step(0.05, 0.9, 0.0);
        g.step(0.05, 0.9, 0.0);
        assert!(g.step(0.05, 0.9, 0.0));
    }

    #[test]
    fn noise_suppression_is_on_unless_turned_off() {
        assert!(noise_suppression_wanted(None));
        assert!(noise_suppression_wanted(Some("1")));
        assert!(!noise_suppression_wanted(Some("0")));
        assert!(!noise_suppression_wanted(Some(" Off ")));
    }

    /// Two seconds of a synthesised voice (espeak-ng), 22.05 kHz 16-bit mono.
    fn speech_at_44k() -> Vec<f32> {
        let bytes = include_bytes!("../tests/fixtures/speech-22050.s16le");
        let raw: Vec<f32> =
            bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0 * 0.5).collect();
        // As a 44.1 kHz microphone would deliver it.
        let mut out = Vec::new();
        Resampler::new(22_050, 44_100).process(&raw, &mut out);
        out
    }

    /// Building work, at 44.1 kHz: a hammer every 0.45 s, and a drill on and off.
    fn construction(secs: f32) -> Vec<f32> {
        let mut seed = 7u64;
        let mut noise = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            ((seed >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
        };
        let mut low = 0.0f32;
        (0..(44_100.0 * secs) as usize)
            .map(|i| {
                let t = i as f32 / 44_100.0;
                low = low * 0.6 + noise() * 0.4;
                let hammer = 0.25 * (-(t % 0.45) * 40.0).exp() * low;
                let drill = if (t / 1.7) as i32 % 2 == 0 {
                    0.02 * noise() + 0.015 * (t * 180.0 * std::f32::consts::TAU).sin()
                } else {
                    0.0
                };
                hammer + drill + 0.002 * noise()
            })
            .collect()
    }

    fn run_encoder(input: Vec<Vec<f32>>, denoise: bool) -> (Vec<Vec<u8>>, bool) {
        let (samples, samples_rx) = mpsc::channel();
        let (packets, packets_rx) = mpsc::channel();
        let (speaking, muted) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (sp, mu) = (speaking.clone(), muted.clone());
        let worker = thread::spawn(move || {
            encode_loop(samples_rx, 44_100, packets, Arc::default(), sp, mu, Arc::new(Level::default()), denoise)
        });
        for chunk in input {
            samples.send(chunk).unwrap();
        }
        drop(samples);
        worker.join().unwrap();
        (packets_rx.try_iter().collect(), speaking.load(Ordering::Relaxed))
    }

    #[test]
    fn building_work_alone_sends_nothing_once_the_noise_is_taken_out() {
        let (sent, _) = run_encoder(vec![construction(8.0)], true);
        assert_eq!(sent.len(), 0, "hammering and drilling aren't speech");
        let (sent, _) = run_encoder(vec![construction(8.0)], false);
        assert!(sent.len() > 100, "by level alone they were: {} packets", sent.len());
    }

    #[test]
    fn speech_over_building_work_still_gets_through() {
        let speech = speech_at_44k();
        let mut mixed = construction(1.0 + speech.len() as f32 / 44_100.0 + 1.0);
        for (i, s) in speech.iter().enumerate() {
            mixed[44_100 + i] += s;
        }
        let (sent, speaking) = run_encoder(vec![mixed], true);
        let frames = speech.len() / 882;
        assert!(sent.len() * 10 >= frames * 7, "{} packets for {frames} frames of speech", sent.len());
        assert!(sent.len() <= frames + 40, "and not much of the noise around it: {}", sent.len());
        assert!(!speaking, "and it stops");
    }

    #[test]
    fn resampling_keeps_duration() {
        let mut r = Resampler::new(44_100, RATE);
        let mut out = Vec::new();
        for _ in 0..10 {
            r.process(&vec![0.5; 4410], &mut out);
        }
        let expected = 48_000.0;
        assert!((out.len() as f32 - expected).abs() < 10.0, "{} samples for one second", out.len());
        assert!(out.iter().all(|&s| (s - 0.5).abs() < 1e-6));
        let mut same = Resampler::new(RATE, RATE);
        let mut out = Vec::new();
        same.process(&[0.1, 0.2], &mut out);
        assert_eq!(out, vec![0.1, 0.2]);
    }

    /// An Ogg Opus file as the TTS makes them: head, tags, then 20 ms packets.
    fn ogg_clip(samples: &[f32]) -> Vec<u8> {
        let mut enc = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Audio).unwrap();
        let mut buf = Vec::new();
        {
            let mut w = ogg::PacketWriter::new(&mut buf);
            let mut head = b"OpusHead".to_vec();
            head.extend([1, 1]);
            head.extend(312u16.to_le_bytes());
            head.extend(RATE.to_le_bytes());
            head.extend([0, 0, 0]);
            w.write_packet(head, 7, ogg::PacketWriteEndInfo::EndPage, 0).unwrap();
            let mut tags = b"OpusTags".to_vec();
            tags.extend(4u32.to_le_bytes());
            tags.extend(b"test");
            tags.extend(0u32.to_le_bytes());
            w.write_packet(tags, 7, ogg::PacketWriteEndInfo::EndPage, 0).unwrap();
            let frames: Vec<&[f32]> = samples.chunks(FRAME).collect();
            for (i, f) in frames.iter().enumerate() {
                let mut frame = f.to_vec();
                frame.resize(FRAME, 0.0);
                let packet = enc.encode_vec_float(&frame, 1500).unwrap();
                let end = if i + 1 == frames.len() {
                    ogg::PacketWriteEndInfo::EndStream
                } else {
                    ogg::PacketWriteEndInfo::NormalPacket
                };
                w.write_packet(packet, 7, end, ((i + 1) * FRAME) as u64).unwrap();
            }
        }
        buf
    }

    #[test]
    fn an_agent_clip_decodes_to_its_length_without_pre_skip() {
        let ogg = ogg_clip(&tone(FRAME * 50, 0.3));
        let pcm = decode_ogg_opus(&ogg).unwrap();
        assert_eq!(pcm.len(), FRAME * 50 - 312);
        let l = rms(&pcm[FRAME * 10..FRAME * 40]);
        assert!(l > 0.15 && l < 0.3, "the tone comes through at about its level: {l}");
    }

    #[test]
    fn the_encoder_sends_speech_with_its_lead_in_and_nothing_else() {
        // A 44.1 kHz microphone, without noise suppression: one second of near-silence, half a
        // second of tone, one of silence.
        let chunk = |amp: f32, secs: f32| -> Vec<f32> {
            (0..(44_100.0 * secs) as usize).map(|i| amp * (i as f32 * 0.0627).sin()).collect()
        };
        let (sent, speaking) = run_encoder(vec![chunk(0.001, 1.0), chunk(0.3, 0.5), chunk(0.0, 1.0)], false);
        // 25 frames of tone (less the two it takes to be sure), 10 of lead-in, 15 of trailing quiet.
        assert!((45..=52).contains(&sent.len()), "{} packets", sent.len());
        assert!(sent.iter().all(|p| !p.is_empty() && p.len() < 1500));
        assert!(!speaking, "and it stops");
    }

    #[test]
    fn muted_sends_nothing() {
        let (samples, samples_rx) = mpsc::channel();
        let (packets, packets_rx) = mpsc::channel();
        let muted = Arc::new(AtomicBool::new(true));
        let m = muted.clone();
        let worker = thread::spawn(move || {
            encode_loop(samples_rx, RATE, packets, Arc::default(), Arc::default(), m, Arc::new(Level::default()), true)
        });
        samples.send(tone(RATE as usize, 0.3)).unwrap();
        drop(samples);
        worker.join().unwrap();
        assert_eq!(packets_rx.try_iter().count(), 0);
    }

    #[test]
    fn the_mixer_plays_clips_in_order_and_mixes_callers() {
        let mut m = Mixer::default();
        m.push_agent(&[0.1, 0.2]);
        m.push_agent(&[0.3]);
        m.push_peer(4, &[0.5, 0.5]);
        assert_eq!(m.next(), (0.6, 0.1));
        assert_eq!(m.next(), (0.7, 0.2));
        assert_eq!(m.next(), (0.3, 0.3));
        m.push_agent(&[0.9; 10]);
        m.stop_agent();
        assert_eq!(m.next(), (0.0, 0.0));
    }
}
