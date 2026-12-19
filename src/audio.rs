//! System-audio monitoring, lead-in ring buffer, double-press trigger logic,
//! and single-question turn state machine.
//!
//! Raw audio, transcripts and keys are never logged or written to disk.

use std::{
    collections::VecDeque,
    ffi::{CStr, CString, c_char, c_void},
    ptr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use async_channel::{Receiver, Sender};
use serde::{Deserialize, Serialize};
use url::{Host, Url};
use uuid::Uuid;

pub const SAMPLE_RATE: u32 = 16_000;
/// 80 ms of 16 kHz mono linear16 PCM (Deepgram Flux recommended chunk size).
pub const CHUNK_BYTES: usize = 2560;
pub const DEFAULT_LEAD_IN_MS: u32 = 1000;
pub const MAX_LEAD_IN_MS: u32 = 3000;
pub const LEAD_IN_STEP_MS: u32 = 250;
pub const DEFAULT_DOUBLE_PRESS_MS: u32 = 400;
pub const MIN_DOUBLE_PRESS_MS: u32 = 150;
pub const MAX_DOUBLE_PRESS_MS: u32 = 1000;
pub const DOUBLE_PRESS_STEP_MS: u32 = 50;
pub const DEFAULT_EOT_TIMEOUT_MS: u32 = 5000;
pub const NO_SPEECH_TIMEOUT: Duration = Duration::from_secs(8);
pub const MAX_CAPTURE_DURATION: Duration = Duration::from_secs(90);
pub const DEFAULT_FLUX_URL: &str = "wss://api.deepgram.com/v2/listen";

pub const FLUX_MODEL_EN: &str = "flux-general-en";
pub const FLUX_MODEL_MULTI: &str = "flux-general-multi";

pub const SUPPORTED_FLUX_MODELS: &[&str] = &[
    "flux-general-en",
    "flux-general-en-v1.0",
    "flux-general-en-v1.5",
    "flux-general-multi",
    "flux-general-multi-v1.0",
    "flux-general-multi-v1.5",
];

// Carbon modifier bitmask used in ShortcutSettings.
pub const MOD_SHIFT: u32 = 1 << 0;
pub const MOD_CONTROL: u32 = 1 << 1;
pub const MOD_OPTION: u32 = 1 << 2;
pub const MOD_COMMAND: u32 = 1 << 3;

/// Saved speech configuration (no key, no Debug to keep hints/URLs private).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechSettings {
    pub endpoint_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_uid: Option<String>,
    #[serde(default = "default_lead_in")]
    pub lead_in_ms: u32,
    #[serde(default = "default_eot_timeout")]
    pub eot_timeout_ms: u32,
}

fn default_lead_in() -> u32 {
    DEFAULT_LEAD_IN_MS
}

fn default_eot_timeout() -> u32 {
    DEFAULT_EOT_TIMEOUT_MS
}

impl Default for SpeechSettings {
    fn default() -> Self {
        Self {
            endpoint_url: DEFAULT_FLUX_URL.to_owned(),
            model: FLUX_MODEL_EN.to_owned(),
            language_hint: None,
            device_uid: None,
            lead_in_ms: DEFAULT_LEAD_IN_MS,
            eot_timeout_ms: DEFAULT_EOT_TIMEOUT_MS,
        }
    }
}

impl SpeechSettings {
    pub fn validated(
        endpoint_url: &str,
        model: &str,
        language_hint: &str,
        device_uid: Option<String>,
        lead_in_ms: u32,
        eot_timeout_ms: u32,
    ) -> Result<Self, &'static str> {
        let endpoint_url = normalize_flux_url(endpoint_url)?;
        let model = model.trim();
        if !SUPPORTED_FLUX_MODELS.contains(&model) {
            return Err("Select a supported Deepgram Flux model.");
        }
        let hints = normalize_language_hints(language_hint)?;
        if !hints.is_empty() && !model.starts_with(FLUX_MODEL_MULTI) {
            return Err("Language hints apply only to flux-general-multi models.");
        }
        let language_hint = (!hints.is_empty()).then(|| hints.join(", "));
        let device_uid = device_uid
            .map(|uid| uid.trim().to_owned())
            .filter(|uid| !uid.is_empty());
        let lead_in_ms = lead_in_ms.min(MAX_LEAD_IN_MS);
        let eot_timeout_ms = eot_timeout_ms.clamp(500, 60_000);
        Ok(Self {
            endpoint_url,
            model: model.to_owned(),
            language_hint,
            device_uid,
            lead_in_ms,
            eot_timeout_ms,
        })
    }

    pub fn language_hints(&self) -> Vec<String> {
        self.language_hint
            .as_deref()
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn is_multilingual(&self) -> bool {
        self.model.starts_with(FLUX_MODEL_MULTI)
    }

    pub fn destination_label(&self) -> String {
        Url::parse(&self.endpoint_url)
            .ok()
            .and_then(|url| {
                url.host_str()
                    .map(|host| format!("{}://{host}{}", url.scheme(), url.path()))
            })
            .unwrap_or_else(|| self.endpoint_url.clone())
    }
}

fn normalize_flux_url(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_FLUX_URL.to_owned());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("The speech URL cannot contain spaces or control characters.");
    }
    let url = Url::parse(trimmed).map_err(|_| "Enter a valid WSS URL for Deepgram Flux.")?;
    match url.scheme() {
        "wss" => {}
        "ws" => {
            let local = match url.host() {
                Some(Host::Domain(name)) => name == "localhost",
                Some(Host::Ipv4(addr)) => addr.is_loopback(),
                Some(Host::Ipv6(addr)) => addr.is_loopback(),
                None => false,
            };
            if !local {
                return Err("Use WSS for remote speech services. WS is allowed only for loopback.");
            }
        }
        _ => return Err("Use WSS for the speech service endpoint."),
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err("The speech URL cannot include credentials or a fragment.");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn normalize_language_hints(raw: &str) -> Result<Vec<String>, &'static str> {
    let mut hints = Vec::new();
    for part in raw.split([',', ' ']) {
        let code = part.trim().to_ascii_lowercase();
        if code.is_empty() {
            continue;
        }
        if !code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || code.len() > 16
        {
            return Err("Enter comma-separated language codes such as en, es.");
        }
        if !hints.contains(&code) {
            hints.push(code);
        }
    }
    Ok(hints)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutSettings {
    pub enabled: bool,
    pub key_code: u32,
    pub modifiers: u32,
    pub double_press_ms: u32,
}

impl Default for ShortcutSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            // Option+Shift+L (macOS kVK_ANSI_L = 37)
            key_code: 37,
            modifiers: MOD_OPTION | MOD_SHIFT,
            double_press_ms: DEFAULT_DOUBLE_PRESS_MS,
        }
    }
}

impl ShortcutSettings {
    pub fn validated(mut self) -> Self {
        self.double_press_ms = self
            .double_press_ms
            .clamp(MIN_DOUBLE_PRESS_MS, MAX_DOUBLE_PRESS_MS);
        self.modifiers &= MOD_SHIFT | MOD_CONTROL | MOD_OPTION | MOD_COMMAND;
        self
    }

    pub fn label(&self) -> String {
        let mut text = String::new();
        if self.modifiers & MOD_CONTROL != 0 {
            text.push('⌃');
        }
        if self.modifiers & MOD_OPTION != 0 {
            text.push('⌥');
        }
        if self.modifiers & MOD_SHIFT != 0 {
            text.push('⇧');
        }
        if self.modifiers & MOD_COMMAND != 0 {
            text.push('⌘');
        }
        text.push_str(key_code_name(self.key_code));
        text
    }
}

pub fn key_code_name(code: u32) -> &'static str {
    match code {
        0 => "A",
        1 => "S",
        2 => "D",
        3 => "F",
        4 => "H",
        5 => "G",
        6 => "Z",
        7 => "X",
        8 => "C",
        9 => "V",
        11 => "B",
        12 => "Q",
        13 => "W",
        14 => "E",
        15 => "R",
        16 => "Y",
        17 => "T",
        18 => "1",
        19 => "2",
        20 => "3",
        21 => "4",
        22 => "6",
        23 => "5",
        24 => "=",
        25 => "9",
        26 => "7",
        27 => "-",
        28 => "8",
        29 => "0",
        30 => "]",
        31 => "O",
        32 => "U",
        33 => "[",
        34 => "I",
        35 => "P",
        36 => "↩",
        37 => "L",
        38 => "J",
        39 => "'",
        40 => "K",
        41 => ";",
        42 => "\\",
        43 => ",",
        44 => "/",
        45 => "N",
        46 => "M",
        47 => ".",
        48 => "⇥",
        49 => "Space",
        50 => "`",
        96 => "F5",
        97 => "F6",
        98 => "F7",
        99 => "F3",
        100 => "F8",
        101 => "F9",
        103 => "F11",
        105 => "F13",
        107 => "F14",
        109 => "F10",
        111 => "F12",
        113 => "F15",
        118 => "F4",
        120 => "F2",
        122 => "F1",
        _ => "Key",
    }
}

/// Recognizes two complete presses with a release between them inside `interval`.
/// Ignores single presses and key repeat.
pub struct DoublePressDetector {
    interval: Duration,
    pressed: bool,
    first_press: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressOutcome {
    Triggered,
    FirstPress,
    IgnoredRepeat,
}

impl DoublePressDetector {
    pub fn new(interval_ms: u32) -> Self {
        Self {
            interval: Duration::from_millis(u64::from(interval_ms)),
            pressed: false,
            first_press: None,
        }
    }

    pub fn set_interval_ms(&mut self, interval_ms: u32) {
        self.interval = Duration::from_millis(u64::from(interval_ms));
    }

    pub fn reset(&mut self) {
        self.pressed = false;
        self.first_press = None;
    }

    pub fn on_key_down(&mut self, now: Instant, is_repeat: bool) -> PressOutcome {
        if is_repeat || self.pressed {
            return PressOutcome::IgnoredRepeat;
        }
        self.pressed = true;
        if let Some(first) = self.first_press
            && now.duration_since(first) <= self.interval
        {
            self.first_press = None;
            return PressOutcome::Triggered;
        }
        self.first_press = Some(now);
        PressOutcome::FirstPress
    }

    pub fn on_key_up(&mut self) {
        self.pressed = false;
    }
}

/// Overwriting in-memory ring buffer holding the most recent `duration_ms` of
/// mono 16 kHz `i16` PCM samples. Setting duration to 0 disables it.
pub struct LeadInBuffer {
    capacity_samples: usize,
    samples: VecDeque<i16>,
}

impl LeadInBuffer {
    pub fn new(duration_ms: u32, sample_rate: u32) -> Self {
        let capacity_samples = ((u64::from(duration_ms) * u64::from(sample_rate)) / 1000) as usize;
        Self {
            capacity_samples,
            samples: VecDeque::with_capacity(capacity_samples),
        }
    }

    pub fn set_duration_ms(&mut self, duration_ms: u32, sample_rate: u32) {
        let next = ((u64::from(duration_ms) * u64::from(sample_rate)) / 1000) as usize;
        self.capacity_samples = next;
        if next == 0 {
            self.samples.clear();
        } else {
            while self.samples.len() > next {
                self.samples.pop_front();
            }
        }
    }

    pub fn push(&mut self, chunk: &[i16]) {
        if self.capacity_samples == 0 || chunk.is_empty() {
            return;
        }
        if chunk.len() >= self.capacity_samples {
            self.samples.clear();
            let start = chunk.len() - self.capacity_samples;
            self.samples.extend(chunk[start..].iter().copied());
            return;
        }
        let overflow = (self.samples.len() + chunk.len()).saturating_sub(self.capacity_samples);
        for _ in 0..overflow {
            self.samples.pop_front();
        }
        self.samples.extend(chunk.iter().copied());
    }

    pub fn drain_le_bytes(&mut self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.samples.len() * 2);
        for sample in self.samples.drain(..) {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        bytes
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.samples.len()
    }
}

/// Downmix interleaved `f32` samples at `src_rate` to mono 16 kHz `i16` samples.
/// Returns the converted samples and the normalized RMS level in `0.0..=1.0`.
pub fn pcm_f32_to_mono_16k(
    interleaved: &[f32],
    channels: usize,
    src_rate: f64,
    phase: &mut f64,
) -> (Vec<i16>, f32) {
    if channels == 0 || interleaved.is_empty() || src_rate <= 0.0 {
        return (Vec::new(), 0.0);
    }
    let frames = interleaved.len() / channels;
    if frames == 0 {
        return (Vec::new(), 0.0);
    }
    let mut sum_sq = 0.0f64;
    let mut mono = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut sample = 0.0f32;
        for ch in 0..channels {
            sample += interleaved[f * channels + ch];
        }
        sample /= channels as f32;
        sum_sq += f64::from(sample) * f64::from(sample);
        mono.push(sample);
    }
    let rms = (sum_sq / frames as f64).sqrt() as f32;
    // Perceptual boost so typical speech fills the compact level meter clearly.
    let level = (rms * 4.5).clamp(0.0, 1.0);

    let step = src_rate / f64::from(SAMPLE_RATE);
    let mut out = Vec::with_capacity(((frames as f64) / step).ceil() as usize + 1);
    while *phase < frames as f64 {
        let idx = *phase as usize;
        let frac = (*phase - idx as f64) as f32;
        let a = mono[idx];
        let b = if idx + 1 < frames { mono[idx + 1] } else { a };
        let interp = (a + (b - a) * frac).clamp(-1.0, 1.0);
        out.push((interp * i16::MAX as f32) as i16);
        *phase += step;
    }
    *phase -= frames as f64;
    if *phase < 0.0 {
        *phase = 0.0;
    }
    (out, level)
}

pub fn samples_to_le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    bytes
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub uid: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureStatus {
    Unavailable,
    PermissionDenied,
    Monitoring { source: String },
    Paused,
    DeviceLost { source: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryReason {
    MaxDuration,
    ConnectionDropped,
    FinalizationFailed,
}

impl RecoveryReason {
    pub fn message(self) -> &'static str {
        match self {
            Self::MaxDuration => "Reached 90-second capture limit. Review before sending.",
            Self::ConnectionDropped => {
                "Transcription connection dropped. Review recovered text or discard."
            }
            Self::FinalizationFailed => {
                "Couldn't finalize transcription cleanly. Review text or discard."
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioTurnState {
    Idle,
    Listening {
        session_id: Uuid,
        turn_id: Uuid,
        started: Instant,
        speech_started: bool,
        provisional: String,
        first_speech: Option<Instant>,
        first_provisional: Option<Instant>,
    },
    Finishing {
        session_id: Uuid,
        turn_id: Uuid,
        started: Instant,
        provisional: String,
        force_sent: bool,
        first_speech: Option<Instant>,
        first_provisional: Option<Instant>,
    },
    Recoverable {
        session_id: Uuid,
        transcript: String,
        reason: RecoveryReason,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmitDecision {
    None,
    SendForceEndTurn,
    Submit(String),
    Discard(&'static str),
    Recover(RecoveryReason),
}

impl AudioTurnState {
    pub fn is_capturing(&self) -> bool {
        matches!(self, Self::Listening { .. } | Self::Finishing { .. })
    }

    pub fn is_listening(&self) -> bool {
        matches!(self, Self::Listening { .. })
    }

    pub fn is_finishing(&self) -> bool {
        matches!(self, Self::Finishing { .. })
    }

    pub fn is_recoverable(&self) -> bool {
        matches!(self, Self::Recoverable { .. })
    }

    pub fn start_listening(session_id: Uuid, turn_id: Uuid, now: Instant) -> Self {
        Self::Listening {
            session_id,
            turn_id,
            started: now,
            speech_started: false,
            provisional: String::new(),
            first_speech: None,
            first_provisional: None,
        }
    }

    pub fn matches(&self, session_id: Uuid, turn_id: Uuid) -> bool {
        match self {
            Self::Listening {
                session_id: s,
                turn_id: t,
                ..
            }
            | Self::Finishing {
                session_id: s,
                turn_id: t,
                ..
            } => *s == session_id && *t == turn_id,
            _ => false,
        }
    }

    pub fn begin_finish(&mut self, now: Instant) -> SubmitDecision {
        let _ = now;
        match self {
            Self::Listening {
                session_id,
                turn_id,
                started,
                provisional,
                first_speech,
                first_provisional,
                ..
            } => {
                *self = Self::Finishing {
                    session_id: *session_id,
                    turn_id: *turn_id,
                    started: *started,
                    provisional: provisional.clone(),
                    force_sent: true,
                    first_speech: *first_speech,
                    first_provisional: *first_provisional,
                };
                SubmitDecision::SendForceEndTurn
            }
            // Ignore additional triggers while already finishing.
            _ => SubmitDecision::None,
        }
    }

    pub fn on_speech_started(&mut self, session_id: Uuid, turn_id: Uuid, now: Instant) {
        if let Self::Listening {
            session_id: s,
            turn_id: t,
            speech_started,
            first_speech,
            ..
        } = self
            && *s == session_id
            && *t == turn_id
        {
            *speech_started = true;
            if first_speech.is_none() {
                *first_speech = Some(now);
            }
        }
    }

    pub fn on_provisional(
        &mut self,
        session_id: Uuid,
        turn_id: Uuid,
        text: String,
        now: Instant,
    ) {
        match self {
            Self::Listening {
                session_id: s,
                turn_id: t,
                speech_started,
                provisional,
                first_speech,
                first_provisional,
                ..
            } if *s == session_id && *t == turn_id => {
                if !text.trim().is_empty() {
                    *speech_started = true;
                    if first_speech.is_none() {
                        *first_speech = Some(now);
                    }
                    if first_provisional.is_none() {
                        *first_provisional = Some(now);
                    }
                    *provisional = text;
                }
            }
            Self::Finishing {
                session_id: s,
                turn_id: t,
                provisional,
                first_speech,
                first_provisional,
                ..
            } if *s == session_id && *t == turn_id => {
                if !text.trim().is_empty() {
                    if first_speech.is_none() {
                        *first_speech = Some(now);
                    }
                    if first_provisional.is_none() {
                        *first_provisional = Some(now);
                    }
                    *provisional = text;
                }
            }
            _ => {}
        }
    }

    /// Automatic EndOfTurn and manual ForceEndTurn completion share this exact
    /// single-submission decision. Moving immediately to `Idle` guarantees a
    /// racing duplicate event can never submit twice.
    pub fn on_final(&mut self, session_id: Uuid, turn_id: Uuid, text: String) -> SubmitDecision {
        if !self.matches(session_id, turn_id) {
            return SubmitDecision::None;
        }
        let provisional = match self {
            Self::Listening { provisional, .. } | Self::Finishing { provisional, .. } => {
                std::mem::take(provisional)
            }
            _ => String::new(),
        };
        *self = Self::Idle;
        let chosen = if !text.trim().is_empty() {
            text.trim().to_owned()
        } else {
            provisional.trim().to_owned()
        };
        if chosen.is_empty() {
            SubmitDecision::Discard("No speech detected.")
        } else {
            SubmitDecision::Submit(chosen)
        }
    }

    pub fn on_failure(
        &mut self,
        session_id: Uuid,
        turn_id: Uuid,
        reason: RecoveryReason,
    ) -> SubmitDecision {
        if !self.matches(session_id, turn_id) {
            return SubmitDecision::None;
        }
        let text = match self {
            Self::Listening { provisional, .. } | Self::Finishing { provisional, .. } => {
                std::mem::take(provisional)
            }
            _ => String::new(),
        };
        if text.trim().is_empty() {
            *self = Self::Idle;
            SubmitDecision::Discard(match reason {
                RecoveryReason::MaxDuration => "Reached 90 s with no transcribed text.",
                RecoveryReason::ConnectionDropped => {
                    "Transcription disconnected with no text captured."
                }
                RecoveryReason::FinalizationFailed => {
                    "Finalization failed with no text captured."
                }
            })
        } else {
            *self = Self::Recoverable {
                session_id,
                transcript: text.trim().to_owned(),
                reason,
            };
            SubmitDecision::Recover(reason)
        }
    }

    pub fn check_timeouts(&mut self, now: Instant) -> SubmitDecision {
        match self {
            Self::Listening {
                session_id,
                turn_id,
                started,
                speech_started,
                provisional,
                ..
            } => {
                let elapsed = now.duration_since(*started);
                if elapsed >= MAX_CAPTURE_DURATION {
                    let s = *session_id;
                    let t = *turn_id;
                    return self.on_failure(s, t, RecoveryReason::MaxDuration);
                }
                if !*speech_started && provisional.trim().is_empty() && elapsed >= NO_SPEECH_TIMEOUT
                {
                    *self = Self::Idle;
                    return SubmitDecision::Discard("No speech started within 8 seconds.");
                }
                SubmitDecision::None
            }
            Self::Finishing {
                session_id,
                turn_id,
                started,
                ..
            } => {
                if now.duration_since(*started) >= MAX_CAPTURE_DURATION {
                    let s = *session_id;
                    let t = *turn_id;
                    return self.on_failure(s, t, RecoveryReason::MaxDuration);
                }
                SubmitDecision::None
            }
            _ => SubmitDecision::None,
        }
    }
}

// ============================================================================
// macOS Core Audio tap + Carbon global hotkey bridge (src/audio_mac.m)
// ============================================================================

#[derive(Clone, Debug)]
pub enum NativeAudioEvent {
    Level(f32),
    DeviceLost(String),
    PermissionDenied,
    HotkeyDown,
    HotkeyUp,
}

#[derive(Clone)]
pub struct AudioCapturePipeline {
    inner: Arc<Mutex<PipelineState>>,
}

struct PipelineState {
    lead_in: LeadInBuffer,
    stream_sender: Option<Sender<Vec<u8>>>,
    phase: f64,
    last_level_sent: Instant,
    level_tx: Sender<NativeAudioEvent>,
    pending_pcm: Vec<u8>,
}

impl AudioCapturePipeline {
    pub fn new(lead_in_ms: u32, event_tx: Sender<NativeAudioEvent>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(PipelineState {
                lead_in: LeadInBuffer::new(lead_in_ms, SAMPLE_RATE),
                stream_sender: None,
                phase: 0.0,
                last_level_sent: Instant::now() - Duration::from_secs(1),
                level_tx: event_tx,
                pending_pcm: Vec::with_capacity(CHUNK_BYTES * 2),
            })),
        }
    }

    pub fn set_lead_in_ms(&self, ms: u32) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.lead_in.set_duration_ms(ms, SAMPLE_RATE);
    }

    /// Start forwarding lead-in (once) and all subsequent live audio in order.
    pub fn start_forwarding(&self, sender: Sender<Vec<u8>>) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let lead = guard.lead_in.drain_le_bytes();
        if !lead.is_empty() {
            for chunk in lead.chunks(CHUNK_BYTES) {
                let _ = sender.try_send(chunk.to_vec());
            }
        }
        guard.pending_pcm.clear();
        guard.stream_sender = Some(sender);
    }

    pub fn stop_forwarding(&self, flush_tail: bool) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let tail = std::mem::take(&mut guard.pending_pcm);
        if flush_tail
            && !tail.is_empty()
            && let Some(tx) = &guard.stream_sender
        {
            let _ = tx.try_send(tail);
        }
        guard.stream_sender = None;
    }

    pub fn clear_buffer(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.lead_in.clear();
        guard.pending_pcm.clear();
        guard.stream_sender = None;
    }

    fn ingest(&self, samples: &[f32], channels: usize, sample_rate: f64) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let (mono, level) =
            pcm_f32_to_mono_16k(samples, channels, sample_rate, &mut guard.phase);
        if !mono.is_empty() {
            if guard.stream_sender.is_some() {
                let bytes = samples_to_le_bytes(&mono);
                guard.pending_pcm.extend_from_slice(&bytes);
                while guard.pending_pcm.len() >= CHUNK_BYTES {
                    let chunk: Vec<u8> = guard.pending_pcm.drain(..CHUNK_BYTES).collect();
                    if let Some(tx) = &guard.stream_sender {
                        let _ = tx.try_send(chunk);
                    }
                }
            } else {
                guard.lead_in.push(&mono);
            }
        }
        let now = Instant::now();
        if now.duration_since(guard.last_level_sent) >= Duration::from_millis(60) {
            guard.last_level_sent = now;
            let _ = guard.level_tx.try_send(NativeAudioEvent::Level(level));
        }
    }
}

unsafe extern "C" {
    fn ia_audio_list_devices(out_json: *mut c_char, capacity: usize) -> usize;
    fn ia_audio_default_output_name(out_name: *mut c_char, capacity: usize) -> usize;
    fn ia_audio_start_tap(
        device_uid: *const c_char,
        context: *mut c_void,
        on_pcm: extern "C" fn(*mut c_void, *const f32, u32, u32, f64),
        on_event: extern "C" fn(*mut c_void, u32, *const c_char),
        release: extern "C" fn(*mut c_void),
    ) -> i32;
    fn ia_audio_stop_tap();
    fn ia_hotkey_install(
        context: *mut c_void,
        on_event: extern "C" fn(*mut c_void, u32),
        release: extern "C" fn(*mut c_void),
    );
    fn ia_hotkey_set(enabled: bool, key_code: u32, modifiers: u32) -> i32;
    fn ia_hotkey_clear();
}

const EVENT_DEVICE_LOST: u32 = 1;
const EVENT_PERMISSION_DENIED: u32 = 2;

const HOTKEY_DOWN: u32 = 1;
const HOTKEY_UP: u32 = 2;

const ERR_CONFLICT: i32 = -9878;
const ERR_PERMISSION: i32 = -2;

struct TapContext {
    pipeline: AudioCapturePipeline,
    events: Sender<NativeAudioEvent>,
}

pub fn list_output_devices() -> Vec<AudioDevice> {
    let mut buf = vec![0u8; 8192];
    let len = unsafe { ia_audio_list_devices(buf.as_mut_ptr().cast(), buf.len()) };
    if len == 0 {
        return Vec::new();
    }
    let slice = &buf[..len.min(buf.len())];
    let Ok(json) = std::str::from_utf8(slice) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some(AudioDevice {
                uid: item.get("uid")?.as_str()?.to_owned(),
                name: item.get("name")?.as_str()?.to_owned(),
                is_default: item
                    .get("default")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

pub fn default_output_name() -> Option<String> {
    let mut buf = vec![0u8; 512];
    let len = unsafe { ia_audio_default_output_name(buf.as_mut_ptr().cast(), buf.len()) };
    if len == 0 {
        return None;
    }
    std::str::from_utf8(&buf[..len.min(buf.len())])
        .ok()
        .map(str::to_owned)
        .filter(|s| !s.is_empty())
}

pub enum TapStartError {
    PermissionDenied,
    Unavailable(String),
}

pub fn start_tap(
    device_uid: Option<&str>,
    pipeline: AudioCapturePipeline,
    events: Sender<NativeAudioEvent>,
) -> Result<(), TapStartError> {
    extern "C" fn on_pcm(
        context: *mut c_void,
        data: *const f32,
        frames: u32,
        channels: u32,
        sample_rate: f64,
    ) {
        if context.is_null() || data.is_null() || frames == 0 || channels == 0 {
            return;
        }
        let ctx = unsafe { &*context.cast::<TapContext>() };
        let len = frames as usize * channels as usize;
        let samples = unsafe { std::slice::from_raw_parts(data, len) };
        ctx.pipeline.ingest(samples, channels as usize, sample_rate);
    }

    extern "C" fn on_event(context: *mut c_void, code: u32, detail: *const c_char) {
        if context.is_null() {
            return;
        }
        let ctx = unsafe { &*context.cast::<TapContext>() };
        match code {
            EVENT_DEVICE_LOST => {
                let name = if detail.is_null() {
                    "Selected output".to_owned()
                } else {
                    unsafe { CStr::from_ptr(detail) }
                        .to_string_lossy()
                        .into_owned()
                };
                let _ = ctx.events.try_send(NativeAudioEvent::DeviceLost(name));
            }
            EVENT_PERMISSION_DENIED => {
                let _ = ctx.events.try_send(NativeAudioEvent::PermissionDenied);
            }
            _ => {}
        }
    }

    extern "C" fn release(context: *mut c_void) {
        if !context.is_null() {
            drop(unsafe { Box::from_raw(context.cast::<TapContext>()) });
        }
    }

    let c_uid = device_uid.and_then(|uid| CString::new(uid).ok());
    let uid_ptr = c_uid.as_ref().map_or(ptr::null(), |s| s.as_ptr());
    let ctx = Box::into_raw(Box::new(TapContext { pipeline, events })).cast();
    let status = unsafe { ia_audio_start_tap(uid_ptr, ctx, on_pcm, on_event, release) };
    match status {
        0 => Ok(()),
        ERR_PERMISSION => Err(TapStartError::PermissionDenied),
        _ => Err(TapStartError::Unavailable(
            device_uid
                .map(|uid| format!("Output unavailable ({uid})"))
                .unwrap_or_else(|| "System audio unavailable.".to_owned()),
        )),
    }
}

pub fn stop_tap() {
    unsafe { ia_audio_stop_tap() };
}

pub fn install_hotkey(events: Sender<NativeAudioEvent>) {
    extern "C" fn on_event(context: *mut c_void, code: u32) {
        if context.is_null() {
            return;
        }
        let tx = unsafe { &*context.cast::<Sender<NativeAudioEvent>>() };
        match code {
            HOTKEY_DOWN => {
                let _ = tx.try_send(NativeAudioEvent::HotkeyDown);
            }
            HOTKEY_UP => {
                let _ = tx.try_send(NativeAudioEvent::HotkeyUp);
            }
            _ => {}
        }
    }

    extern "C" fn release(context: *mut c_void) {
        if !context.is_null() {
            drop(unsafe { Box::from_raw(context.cast::<Sender<NativeAudioEvent>>()) });
        }
    }

    let ctx = Box::into_raw(Box::new(events)).cast();
    unsafe { ia_hotkey_install(ctx, on_event, release) };
}

pub fn apply_hotkey(settings: &ShortcutSettings) -> Result<(), &'static str> {
    if !settings.enabled {
        unsafe { ia_hotkey_clear() };
        return Ok(());
    }
    let status = unsafe { ia_hotkey_set(true, settings.key_code, settings.modifiers) };
    match status {
        0 => Ok(()),
        ERR_CONFLICT => Err(
            "That shortcut is already in use by another app or the system. The previous shortcut remains active.",
        ),
        _ => Err("Couldn't register that shortcut. The previous shortcut remains active."),
    }
}

pub fn clear_hotkey() {
    unsafe { ia_hotkey_clear() };
}

pub fn make_event_channel() -> (Sender<NativeAudioEvent>, Receiver<NativeAudioEvent>) {
    async_channel::unbounded()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_settings_validate_models_hints_and_tls() {
        let valid = SpeechSettings::validated(
            "wss://api.deepgram.com/v2/listen",
            FLUX_MODEL_MULTI,
            "en, es, en",
            None,
            1000,
            5000,
        )
        .unwrap();
        assert_eq!(valid.language_hints(), vec!["en", "es"]);

        assert!(
            SpeechSettings::validated(
                "wss://api.deepgram.com/v2/listen",
                FLUX_MODEL_EN,
                "es",
                None,
                1000,
                5000
            )
            .is_err()
        );
        assert!(
            SpeechSettings::validated(
                "ws://api.deepgram.com/v2/listen",
                FLUX_MODEL_EN,
                "",
                None,
                1000,
                5000
            )
            .is_err()
        );
        assert!(
            SpeechSettings::validated(
                "ws://127.0.0.1:9999/v2/listen",
                FLUX_MODEL_EN,
                "",
                None,
                0,
                5000
            )
            .is_ok()
        );
    }

    #[test]
    fn double_press_requires_release_between_presses_and_ignores_repeat() {
        let mut detector = DoublePressDetector::new(400);
        let t0 = Instant::now();

        // Single press does nothing.
        assert_eq!(detector.on_key_down(t0, false), PressOutcome::FirstPress);
        // Key repeat ignored.
        assert_eq!(
            detector.on_key_down(t0 + Duration::from_millis(50), true),
            PressOutcome::IgnoredRepeat
        );
        // Second down without release ignored.
        assert_eq!(
            detector.on_key_down(t0 + Duration::from_millis(100), false),
            PressOutcome::IgnoredRepeat
        );

        // Release and press within 400ms triggers once.
        detector.on_key_up();
        assert_eq!(
            detector.on_key_down(t0 + Duration::from_millis(300), false),
            PressOutcome::Triggered
        );
        detector.on_key_up();

        // Third press starts a fresh sequence, does not double-trigger.
        assert_eq!(
            detector.on_key_down(t0 + Duration::from_millis(380), false),
            PressOutcome::FirstPress
        );
        detector.on_key_up();

        // Press after interval expires starts a fresh sequence.
        assert_eq!(
            detector.on_key_down(t0 + Duration::from_millis(900), false),
            PressOutcome::FirstPress
        );
    }

    #[test]
    fn lead_in_buffer_overwrites_drains_once_and_can_be_disabled() {
        let mut buf = LeadInBuffer::new(100, 100); // 10 samples capacity
        buf.push(&[1, 2, 3, 4, 5, 6]);
        buf.push(&[7, 8, 9, 10, 11, 12]);
        assert_eq!(buf.len(), 10);
        let bytes = buf.drain_le_bytes();
        assert_eq!(buf.len(), 0);
        assert_eq!(bytes.len(), 20);
        let recovered: Vec<i16> = bytes
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(recovered, vec![3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        // Second drain is empty (lead-in sent once).
        assert!(buf.drain_le_bytes().is_empty());

        // Zero disables buffering.
        buf.set_duration_ms(0, 100);
        buf.push(&[1, 2, 3]);
        assert_eq!(buf.len(), 0);
    }

    #[test]
    fn resampler_downmixes_and_measures_level() {
        let mut phase = 0.0;
        let frames_48k = 4800; // 100ms
        let mut stereo = Vec::with_capacity(frames_48k * 2);
        for i in 0..frames_48k {
            let v = if (i / 100) % 2 == 0 { 0.2f32 } else { -0.2f32 };
            stereo.push(v);
            stereo.push(v);
        }
        let (mono, level) = pcm_f32_to_mono_16k(&stereo, 2, 48_000.0, &mut phase);
        assert!((mono.len() as i32 - 1600).abs() <= 2);
        assert!(level > 0.5 && level <= 1.0);
    }

    #[test]
    fn turn_state_machine_enforces_single_submission_and_recovery() {
        let session_id = Uuid::new_v4();
        let turn_id = Uuid::new_v4();
        let t0 = Instant::now();

        // Race between ForceEndTurn and automatic EndOfTurn submits once.
        let mut state = AudioTurnState::start_listening(session_id, turn_id, t0);
        state.on_provisional(session_id, turn_id, "How do queues work?".into(), t0);
        assert_eq!(state.begin_finish(t0), SubmitDecision::SendForceEndTurn);
        assert_eq!(state.begin_finish(t0), SubmitDecision::None);
        assert_eq!(
            state.on_final(session_id, turn_id, "How do queues work?".into()),
            SubmitDecision::Submit("How do queues work?".into())
        );
        // Duplicate late EndOfTurn is ignored.
        assert_eq!(
            state.on_final(session_id, turn_id, "How do queues work?".into()),
            SubmitDecision::None
        );

        // No speech within 8 seconds discards without submitting.
        let t1 = t0 + Duration::from_secs(1);
        let mut silent = AudioTurnState::start_listening(session_id, Uuid::new_v4(), t1);
        assert!(matches!(
            silent.check_timeouts(t1 + Duration::from_secs(8)),
            SubmitDecision::Discard(_)
        ));
        assert_eq!(silent, AudioTurnState::Idle);

        // 90-second cap with available text preserves text for review.
        let t2 = t0 + Duration::from_secs(2);
        let id2 = Uuid::new_v4();
        let mut long_turn = AudioTurnState::start_listening(session_id, id2, t2);
        long_turn.on_provisional(session_id, id2, "Partial question".into(), t2);
        assert_eq!(
            long_turn.check_timeouts(t2 + Duration::from_secs(90)),
            SubmitDecision::Recover(RecoveryReason::MaxDuration)
        );
        assert_eq!(
            long_turn,
            AudioTurnState::Recoverable {
                session_id,
                transcript: "Partial question".into(),
                reason: RecoveryReason::MaxDuration,
            }
        );

        // Mismatched session ID events are ignored.
        let id3 = Uuid::new_v4();
        let mut fresh = AudioTurnState::start_listening(Uuid::new_v4(), id3, t2);
        assert_eq!(
            fresh.on_final(session_id, turn_id, "stale".into()),
            SubmitDecision::None
        );
        assert!(fresh.is_listening());
    }
}