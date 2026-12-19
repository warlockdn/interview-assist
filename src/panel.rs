mod settings;
mod view;

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{Context, Pixels, ScrollHandle, Subscription, Task, Window, actions, point, px};
use tokio::{runtime::Runtime, sync::mpsc, task::JoinHandle};
use uuid::Uuid;

use crate::{
    agent::{self, Request},
    audio::{
        self, AudioCapturePipeline, AudioDevice, AudioTurnState, CaptureStatus,
        DOUBLE_PRESS_STEP_MS, DoublePressDetector, MAX_DOUBLE_PRESS_MS, MIN_DOUBLE_PRESS_MS,
        NativeAudioEvent, PressOutcome, RecoveryReason, SubmitDecision, TapStartError,
    },
    chat::{Incomplete, Session, State, Turn},
    flux::{self, FluxCommand, FluxEvent},
    mac::{self, Editor},
    preferences::{Frame, MAX_FONT_SIZE, MAX_OPACITY, MIN_FONT_SIZE, Preferences},
};

use settings::{Settings, Tab};

actions!(interview_assist, [Dismiss]);

#[derive(Clone, Copy)]
#[repr(u32)]
enum Control {
    Settings = 10,
    Collapse,
    SessionMenu,
    Jump,
    Listen,
    CancelListen,
    Send,
    Stop,
    Start,
    NewSession,
    EndSession,
    OpenAgent,
    OpenSpeech,
    PauseAudio,
    ResumeAudio,
    SendRecovered,
    DiscardRecovered,
    AcceptDisclosure,
    AgentTab,
    SpeechTab,
    ShortcutsTab,
    AppearanceTab,
    IsolationTab,
    RemoveKey,
    RemoveSpeechKey,
    SpeechModelEn,
    SpeechModelMulti,
    DevicePrev,
    DeviceNext,
    RefreshDevices,
    LeadInDown,
    LeadInUp,
    TestSpeech,
    SaveSpeech,
    RecordShortcut,
    ToggleShortcut,
    ToggleShortcutTest,
    IntervalDown,
    IntervalUp,
    Test,
    Save,
    ConfirmTest,
    Apply,
    Cancel,
    Back,
    RetrySend,
    OpacityDown,
    OpacityUp,
    FontDown,
    FontUp,
    Reset,
    Expand,
    ToggleStealth,
    Quit,
}

const STRIP_HEIGHT: f64 = 42.;
const BOTTOM_TOLERANCE: Pixels = px(2.);

struct Work {
    network: JoinHandle<()>,
    _ui: Task<()>,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.network.abort();
    }
}

enum ReplyEvent {
    Text(String, Instant),
    End(
        Result<(), agent::Failure>,
        Option<Box<agent::ResponsesSocket>>,
    ),
}

enum SttMsg {
    Event(FluxEvent),
    Done(Result<(), flux::SpeechFailure>),
}

pub struct Panel {
    preferences: Preferences,
    session: Option<Session>,
    responses_socket: Option<Box<agent::ResponsesSocket>>,
    turn_work: Option<Work>,
    test_work: Option<Work>,
    speech_test_work: Option<Work>,
    runtime: Runtime,
    // The composer owns the draft and its selection in AppKit.
    draft_has_text: bool,
    session_menu: bool,
    retry: Option<usize>,
    settings: Option<Settings>,
    collapsed: bool,
    scroll: ScrollHandle,
    follow: bool,
    scrolled: Rc<Cell<bool>>,
    save_task: Option<Task<()>>,
    // Audio & global shortcut state
    audio_events_tx: async_channel::Sender<NativeAudioEvent>,
    audio_pipeline: AudioCapturePipeline,
    capture_status: CaptureStatus,
    audio_level: f32,
    audio_paused_by_user: bool,
    audio_turn: AudioTurnState,
    audio_cmd_tx: Option<mpsc::Sender<FluxCommand>>,
    audio_work: Option<Work>,
    audio_timer: Option<Task<()>>,
    audio_notice: Option<&'static str>,
    audio_devices: Vec<AudioDevice>,
    hotkey_detector: DoublePressDetector,
    recording_shortcut: bool,
    shortcut_test_mode: bool,
    shortcut_feedback: Option<&'static str>,
    pending_disclosure: bool,
    _subscriptions: Vec<Subscription>,
}

impl Panel {
    pub fn new(mut preferences: Preferences, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let events = mac::install(window);
        let (display, usable) =
            mac::screen(None, preferences.display).expect("no connected macOS display");
        let initial = preferences
            .expanded
            .map_or_else(|| Frame::initial(usable), |frame| frame.clamped(usable));
        preferences.display = display;
        preferences.expanded = Some(initial);
        mac::set_frame(window, initial, false);
        mac::set_stealth(window, preferences.stealth);
        mac::show(window);

        let (audio_events_tx, audio_events_rx) = audio::make_event_channel();
        let lead_in_ms = preferences
            .speech
            .as_ref()
            .map_or(audio::DEFAULT_LEAD_IN_MS, |s| s.settings.lead_in_ms);
        let audio_pipeline = AudioCapturePipeline::new(lead_in_ms, audio_events_tx.clone());
        let audio_devices = audio::list_output_devices();
        audio::install_hotkey(audio_events_tx.clone());
        let _ = audio::apply_hotkey(&preferences.shortcut);
        let hotkey_detector = DoublePressDetector::new(preferences.shortcut.double_press_ms);

        cx.spawn_in(window, async move |panel, cx| {
            while let Ok(action) = events.recv().await {
                if cx
                    .update(|window, cx| {
                        panel.update(cx, |panel, cx| panel.handle(action, window, cx))
                    })
                    .ok()
                    .and_then(Result::ok)
                    .is_none()
                {
                    break;
                }
            }
        })
        .detach();

        cx.spawn_in(window, async move |panel, cx| {
            while let Ok(event) = audio_events_rx.recv().await {
                if cx
                    .update(|window, cx| {
                        panel.update(cx, |panel, cx| panel.handle_audio_event(event, window, cx))
                    })
                    .ok()
                    .and_then(Result::ok)
                    .is_none()
                {
                    break;
                }
            }
        })
        .detach();

        let geometry = cx.observe_window_bounds(window, |panel, window, cx| {
            panel.observe_geometry(window, cx);
        });
        let appearance = cx.observe_window_appearance(window, |_, _, cx| cx.notify());
        let quit = cx.on_app_quit(|panel, _cx| {
            panel.cancel_audio_turn(None);
            audio::stop_tap();
            audio::clear_hotkey();
            panel.audio_pipeline.clear_buffer();
            panel.turn_work = None;
            panel.test_work = None;
            panel.speech_test_work = None;
            panel.responses_socket = None;
            panel.session = None;
            panel.settings = None;
            panel.retry = None;
            panel.draft_has_text = false;
            if panel.save_task.is_some() {
                panel.save();
            }
            async {}
        });

        Self {
            preferences,
            runtime: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("could not start the client runtime"),
            session: None,
            responses_socket: None,
            turn_work: None,
            test_work: None,
            speech_test_work: None,
            draft_has_text: false,
            session_menu: false,
            retry: None,
            settings: None,
            collapsed: false,
            scroll: ScrollHandle::new(),
            follow: true,
            scrolled: Rc::new(Cell::new(false)),
            save_task: None,
            audio_events_tx,
            audio_pipeline,
            capture_status: CaptureStatus::Unavailable,
            audio_level: 0.0,
            audio_paused_by_user: false,
            audio_turn: AudioTurnState::Idle,
            audio_cmd_tx: None,
            audio_work: None,
            audio_timer: None,
            audio_notice: None,
            audio_devices,
            hotkey_detector,
            recording_shortcut: false,
            shortcut_test_mode: false,
            shortcut_feedback: None,
            pending_disclosure: false,
            _subscriptions: vec![geometry, appearance, quit],
        }
    }

    fn handle_audio_event(
        &mut self,
        event: NativeAudioEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            NativeAudioEvent::Level(level) => {
                let smoothed = if level > self.audio_level {
                    level
                } else {
                    self.audio_level * 0.65 + level * 0.35
                };
                if (smoothed - self.audio_level).abs() > 0.02 || level == 0.0 {
                    self.audio_level = smoothed;
                    cx.notify();
                }
            }
            NativeAudioEvent::DeviceLost(name) => {
                self.cancel_audio_turn(Some(RecoveryReason::ConnectionDropped));
                audio::stop_tap();
                self.audio_pipeline.clear_buffer();
                self.audio_level = 0.0;
                self.capture_status = CaptureStatus::DeviceLost { source: name };
                self.audio_notice = Some("Output device changed or disconnected. Select a device.");
                cx.notify();
            }
            NativeAudioEvent::PermissionDenied => {
                self.cancel_audio_turn(None);
                audio::stop_tap();
                self.audio_pipeline.clear_buffer();
                self.audio_level = 0.0;
                self.capture_status = CaptureStatus::PermissionDenied;
                self.audio_notice = Some("System audio permission denied. Using text only.");
                cx.notify();
            }
            NativeAudioEvent::HotkeyDown => {
                if self.recording_shortcut {
                    return;
                }
                match self.hotkey_detector.on_key_down(Instant::now(), false) {
                    PressOutcome::Triggered => {
                        if self.shortcut_test_mode {
                            self.shortcut_feedback =
                                Some("Recognized double-press. No audio sent.");
                        } else {
                            self.shortcut_feedback = None;
                            // Never move keyboard focus on a global trigger.
                            self.listen_action(window, cx);
                        }
                        cx.notify();
                    }
                    PressOutcome::FirstPress => {
                        if self.shortcut_test_mode {
                            self.shortcut_feedback = Some("Single press detected (waiting for 2nd).");
                            cx.notify();
                        }
                    }
                    PressOutcome::IgnoredRepeat => {
                        if self.shortcut_test_mode {
                            self.shortcut_feedback = Some("Key repeat ignored.");
                            cx.notify();
                        }
                    }
                }
            }
            NativeAudioEvent::HotkeyUp => {
                self.hotkey_detector.on_key_up();
            }
        }
    }

    fn handle(&mut self, action: u32, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            0 => self.dismiss(&Dismiss, window, cx),
            1 => self.recover_geometry(window, cx, false),
            2 => self.submit_draft(window, cx),
            3 => {
                self.draft_has_text = !mac::editor_text(window, Editor::Composer).trim().is_empty();
            }
            4 => self.finish_recording_shortcut(window, cx),
            id if id == Control::Settings as u32 => {
                if self.settings.is_some() {
                    self.close_settings(window);
                } else {
                    self.open_settings(window);
                }
            }
            id if id == Control::OpenAgent as u32 => self.open_settings(window),
            id if id == Control::OpenSpeech as u32 => {
                self.open_settings(window);
                self.settings_tab(Tab::Speech, window);
            }
            id if id == Control::Collapse as u32 => self.set_collapsed(true, window, cx),
            id if id == Control::Expand as u32 => self.set_collapsed(false, window, cx),
            id if id == Control::SessionMenu as u32 => self.session_menu = !self.session_menu,
            id if id == Control::Start as u32 || id == Control::NewSession as u32 => {
                if self.preferences.agent.is_some() {
                    self.reset_chat(true, window);
                }
            }
            id if id == Control::EndSession as u32 => self.reset_chat(false, window),
            id if id == Control::Listen as u32 => self.listen_action(window, cx),
            id if id == Control::CancelListen as u32 => {
                self.cancel_audio_turn(None);
                self.audio_notice = Some("Capture canceled.");
            }
            id if id == Control::PauseAudio as u32 => self.pause_audio(),
            id if id == Control::ResumeAudio as u32 => self.resume_audio(),
            id if id == Control::SendRecovered as u32 => self.send_recovered(window, cx),
            id if id == Control::DiscardRecovered as u32 => self.discard_recovered(),
            id if id == Control::AcceptDisclosure as u32 => {
                self.preferences.audio_disclosure_accepted = true;
                self.pending_disclosure = false;
                self.queue_save(cx);
                self.listen_action(window, cx);
            }
            id if id == Control::Send as u32 => self.submit_draft(window, cx),
            id if id == Control::Stop as u32 => self.stop(),
            id if id == Control::RetrySend as u32 => self.retry_question(window, cx),
            id if id == Control::Jump as u32 => self.follow = true,
            id if id == Control::AgentTab as u32 => self.settings_tab(Tab::Agent, window),
            id if id == Control::SpeechTab as u32 => self.settings_tab(Tab::Speech, window),
            id if id == Control::ShortcutsTab as u32 => self.settings_tab(Tab::Shortcuts, window),
            id if id == Control::AppearanceTab as u32 => self.settings_tab(Tab::Appearance, window),
            id if id == Control::IsolationTab as u32 => self.settings_tab(Tab::Isolation, window),
            id if id == Control::RemoveKey as u32 => self.toggle_key_removal(window),
            id if id == Control::RemoveSpeechKey as u32 => self.toggle_speech_key_removal(window),
            id if id == Control::SpeechModelEn as u32 => {
                self.set_speech_model(audio::FLUX_MODEL_EN)
            }
            id if id == Control::SpeechModelMulti as u32 => {
                self.set_speech_model(audio::FLUX_MODEL_MULTI)
            }
            id if id == Control::DevicePrev as u32 => self.cycle_audio_device(-1),
            id if id == Control::DeviceNext as u32 => self.cycle_audio_device(1),
            id if id == Control::RefreshDevices as u32 => {
                self.audio_devices = audio::list_output_devices();
            }
            id if id == Control::LeadInDown as u32 => self.adjust_lead_in(-1),
            id if id == Control::LeadInUp as u32 => self.adjust_lead_in(1),
            id if id == Control::TestSpeech as u32 => self.test_speech(window, cx),
            id if id == Control::SaveSpeech as u32 => self.save_speech(window, cx),
            id if id == Control::RecordShortcut as u32 => self.toggle_record_shortcut(window),
            id if id == Control::ToggleShortcut as u32 => self.toggle_shortcut_enabled(cx),
            id if id == Control::ToggleShortcutTest as u32 => {
                self.shortcut_test_mode = !self.shortcut_test_mode;
                self.shortcut_feedback = if self.shortcut_test_mode {
                    Some("Test mode active. Double-press your shortcut.")
                } else {
                    None
                };
            }
            id if id == Control::IntervalDown as u32 => {
                self.preferences.shortcut.double_press_ms = self
                    .preferences
                    .shortcut
                    .double_press_ms
                    .saturating_sub(DOUBLE_PRESS_STEP_MS)
                    .max(MIN_DOUBLE_PRESS_MS);
                self.hotkey_detector
                    .set_interval_ms(self.preferences.shortcut.double_press_ms);
                self.queue_save(cx);
            }
            id if id == Control::IntervalUp as u32 => {
                self.preferences.shortcut.double_press_ms = (self
                    .preferences
                    .shortcut
                    .double_press_ms
                    + DOUBLE_PRESS_STEP_MS)
                    .min(MAX_DOUBLE_PRESS_MS);
                self.hotkey_detector
                    .set_interval_ms(self.preferences.shortcut.double_press_ms);
                self.queue_save(cx);
            }
            id if id == Control::Test as u32 => self.review_test(window),
            id if id == Control::Save as u32 => self.review_save(window, cx),
            id if id == Control::ConfirmTest as u32 => self.test_connection(window, cx),
            id if id == Control::Apply as u32 => self.apply_review(window, cx),
            id if id == Control::Cancel as u32 => self.close_settings(window),
            id if id == Control::Back as u32 => self.back(window),
            id if id == Control::OpacityDown as u32 => {
                self.preferences.backdrop_opacity =
                    self.preferences.backdrop_opacity.saturating_sub(5);
                self.queue_save(cx);
            }
            id if id == Control::OpacityUp as u32 => {
                self.preferences.backdrop_opacity =
                    (self.preferences.backdrop_opacity + 5).min(MAX_OPACITY);
                self.queue_save(cx);
            }
            id if id == Control::FontDown as u32 => {
                self.preferences.font_size = self
                    .preferences
                    .font_size
                    .saturating_sub(1)
                    .max(MIN_FONT_SIZE);
                self.queue_save(cx);
            }
            id if id == Control::FontUp as u32 => {
                self.preferences.font_size = (self.preferences.font_size + 1).min(MAX_FONT_SIZE);
                self.queue_save(cx);
            }
            id if id == Control::Reset as u32 => self.recover_geometry(window, cx, true),
            id if id == Control::ToggleStealth as u32 => {
                self.preferences.stealth = !self.preferences.stealth;
                mac::set_stealth(window, self.preferences.stealth);
                self.queue_save(cx);
            }
            id if id == Control::Quit as u32 => cx.quit(),
            _ => return,
        }
        cx.notify();
    }

    fn toggle_record_shortcut(&mut self, window: &Window) {
        self.recording_shortcut = !self.recording_shortcut;
        mac::set_recording_shortcut(window, self.recording_shortcut);
        if self.recording_shortcut {
            self.shortcut_feedback = Some("Press a shortcut with modifier (or Esc to cancel)…");
        } else {
            self.shortcut_feedback = None;
        }
    }

    fn finish_recording_shortcut(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.recording_shortcut = false;
        let Some((key_code, modifiers)) = mac::last_recorded_shortcut(window) else {
            return;
        };
        let mut proposed = self.preferences.shortcut;
        proposed.key_code = key_code;
        proposed.modifiers = modifiers;
        proposed.enabled = true;
        match audio::apply_hotkey(&proposed) {
            Ok(()) => {
                self.preferences.shortcut = proposed;
                self.hotkey_detector.reset();
                self.shortcut_feedback = Some("Shortcut updated.");
                self.queue_save(cx);
            }
            Err(message) => {
                self.shortcut_feedback = Some(message);
            }
        }
    }

    fn toggle_shortcut_enabled(&mut self, cx: &mut Context<Self>) {
        let mut proposed = self.preferences.shortcut;
        proposed.enabled = !proposed.enabled;
        match audio::apply_hotkey(&proposed) {
            Ok(()) => {
                self.preferences.shortcut = proposed;
                self.hotkey_detector.reset();
                self.shortcut_feedback = None;
                self.queue_save(cx);
            }
            Err(message) => {
                self.shortcut_feedback = Some(message);
            }
        }
    }

    fn audio_configured(&self) -> bool {
        self.preferences
            .speech
            .as_ref()
            .is_some_and(|s| s.key_id.is_some())
    }

    fn selected_device_label(&self) -> String {
        let uid = self
            .preferences
            .speech
            .as_ref()
            .and_then(|s| s.settings.device_uid.as_deref());
        match uid {
            Some(uid) => self
                .audio_devices
                .iter()
                .find(|d| d.uid == uid)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "Selected output".to_owned()),
            None => audio::default_output_name().unwrap_or_else(|| "Default output".to_owned()),
        }
    }

    fn start_audio_monitoring(&mut self) {
        if self.audio_paused_by_user {
            self.capture_status = CaptureStatus::Paused;
            return;
        }
        let Some(speech) = &self.preferences.speech else {
            self.capture_status = CaptureStatus::Unavailable;
            return;
        };
        if speech.key_id.is_none() {
            self.capture_status = CaptureStatus::Unavailable;
            return;
        }
        self.audio_devices = audio::list_output_devices();
        let uid = speech.settings.device_uid.clone();
        self.audio_pipeline.set_lead_in_ms(speech.settings.lead_in_ms);
        match audio::start_tap(
            uid.as_deref(),
            self.audio_pipeline.clone(),
            self.audio_events_tx.clone(),
        ) {
            Ok(()) => {
                self.capture_status = CaptureStatus::Monitoring {
                    source: self.selected_device_label(),
                };
                self.audio_notice = None;
            }
            Err(TapStartError::PermissionDenied) => {
                self.capture_status = CaptureStatus::PermissionDenied;
                self.audio_notice = Some("System audio permission denied. Using text only.");
            }
            Err(TapStartError::Unavailable(source)) => {
                self.capture_status = CaptureStatus::DeviceLost { source };
            }
        }
    }

    fn pause_audio(&mut self) {
        self.audio_paused_by_user = true;
        self.cancel_audio_turn(None);
        audio::stop_tap();
        self.audio_pipeline.clear_buffer();
        self.audio_level = 0.0;
        self.capture_status = CaptureStatus::Paused;
        self.audio_notice = Some("Audio paused. Typed chat stays active.");
    }

    fn resume_audio(&mut self) {
        self.audio_paused_by_user = false;
        self.start_audio_monitoring();
    }

    fn cancel_audio_turn(&mut self, recover: Option<RecoveryReason>) {
        self.audio_pipeline.stop_forwarding(false);
        self.audio_timer = None;
        if let Some(tx) = self.audio_cmd_tx.take() {
            let _ = tx.try_send(FluxCommand::Close);
        }
        self.audio_work = None;
        if let Some(reason) = recover {
            if let AudioTurnState::Listening {
                session_id,
                turn_id,
                ..
            }
            | AudioTurnState::Finishing {
                session_id,
                turn_id,
                ..
            } = self.audio_turn
            {
                let _ = self.audio_turn.on_failure(session_id, turn_id, reason);
            }
        } else {
            self.audio_turn = AudioTurnState::Idle;
        }
    }

    fn send_recovered(&mut self, window: &Window, cx: &mut Context<Self>) {
        let transcript = match &self.audio_turn {
            AudioTurnState::Recoverable {
                session_id,
                transcript,
                ..
            } if self.session.as_ref().is_some_and(|s| s.id == *session_id) => {
                transcript.clone()
            }
            _ => {
                self.audio_turn = AudioTurnState::Idle;
                return;
            }
        };
        if self.submit_question(transcript, None, window, cx) {
            self.audio_turn = AudioTurnState::Idle;
            self.audio_notice = None;
        }
    }

    fn discard_recovered(&mut self) {
        self.audio_turn = AudioTurnState::Idle;
        self.audio_notice = None;
    }

    /// Invoked identically by clicking Listen or double-pressing the global shortcut.
    fn listen_action(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.audio_turn.is_listening() {
            // Second trigger or Send now -> stop collecting new audio and ask Flux to finish.
            if self.audio_turn.begin_finish(Instant::now()) == SubmitDecision::SendForceEndTurn {
                self.audio_pipeline.stop_forwarding(true);
                if let Some(tx) = &self.audio_cmd_tx {
                    let _ = tx.try_send(FluxCommand::ForceEndTurn);
                }
            }
            return;
        }
        if self.audio_turn.is_finishing() {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        if session.active() {
            return;
        }
        if !matches!(self.capture_status, CaptureStatus::Monitoring { .. }) {
            return;
        }
        if !self.preferences.audio_disclosure_accepted {
            self.pending_disclosure = true;
            return;
        }
        let Some(saved_speech) = self.preferences.speech.clone() else {
            return;
        };
        let api_key = match saved_speech.read_key() {
            Ok(Some(key)) => key,
            Ok(None) => {
                self.capture_status = CaptureStatus::Unavailable;
                self.audio_notice = Some("Add a speech API key in Settings → Speech.");
                return;
            }
            Err(message) => {
                self.audio_notice = Some(message);
                return;
            }
        };

        let session_id = session.id;
        let turn_id = Uuid::new_v4();
        let trigger_time = Instant::now();
        self.pending_disclosure = false;
        self.audio_notice = None;
        self.audio_turn = AudioTurnState::start_listening(session_id, turn_id, trigger_time);

        let (cmd_tx, cmd_rx) = mpsc::channel::<FluxCommand>(128);
        let (audio_fwd_tx, audio_fwd_rx) = async_channel::bounded::<Vec<u8>>(128);
        self.audio_cmd_tx = Some(cmd_tx.clone());
        // Send lead-in once, then stream live audio in order.
        self.audio_pipeline.start_forwarding(audio_fwd_tx);

        let (evt_tx, evt_rx) = async_channel::unbounded::<SttMsg>();
        let network = self.runtime.spawn(async move {
            let forwarder_tx = cmd_tx.clone();
            let forwarder = tokio::spawn(async move {
                while let Ok(chunk) = audio_fwd_rx.recv().await {
                    if forwarder_tx.send(FluxCommand::Audio(chunk)).await.is_err() {
                        break;
                    }
                }
            });
            let result = flux::stream_turn(saved_speech.settings, api_key, cmd_rx, |ev| {
                let _ = evt_tx.try_send(SttMsg::Event(ev));
            })
            .await;
            forwarder.abort();
            let _ = evt_tx.try_send(SttMsg::Done(result));
        });

        let ui = cx.spawn_in(window, async move |panel, cx| {
            loop {
                let msg = evt_rx.recv().await.ok();
                let done = matches!(msg, Some(SttMsg::Done(_)) | None);
                let updated = cx
                    .update(|window, cx| {
                        panel.update(cx, |panel, cx| {
                            if !panel.audio_turn.matches(session_id, turn_id) {
                                return false;
                            }
                            let now = Instant::now();
                            match msg {
                                Some(SttMsg::Event(FluxEvent::SpeechStarted)) => {
                                    panel.audio_turn.on_speech_started(session_id, turn_id, now);
                                }
                                Some(SttMsg::Event(FluxEvent::Provisional(text))) => {
                                    panel
                                        .audio_turn
                                        .on_provisional(session_id, turn_id, text, now);
                                }
                                Some(SttMsg::Event(FluxEvent::Final(text))) => {
                                    panel.audio_pipeline.stop_forwarding(false);
                                    panel.audio_cmd_tx = None;
                                    panel.audio_timer = None;
                                    panel.audio_work = None;
                                    match panel.audio_turn.on_final(session_id, turn_id, text) {
                                        SubmitDecision::Submit(question) => {
                                            let _ =
                                                panel.submit_question(question, None, window, cx);
                                        }
                                        SubmitDecision::Discard(note) => {
                                            panel.audio_notice = Some(note);
                                        }
                                        _ => {}
                                    }
                                }
                                Some(SttMsg::Event(FluxEvent::Error(failure))) => {
                                    panel.audio_notice = Some(failure.message());
                                    panel
                                        .cancel_audio_turn(Some(RecoveryReason::ConnectionDropped));
                                }
                                Some(SttMsg::Done(Err(failure))) => {
                                    let reason =
                                        if failure == flux::SpeechFailure::FinalizationFailed {
                                            RecoveryReason::FinalizationFailed
                                        } else {
                                            RecoveryReason::ConnectionDropped
                                        };
                                    panel.audio_notice = Some(failure.message());
                                    panel.cancel_audio_turn(Some(reason));
                                }
                                Some(SttMsg::Done(Ok(()))) | None => {
                                    if panel.audio_turn.matches(session_id, turn_id) {
                                        let reason = if panel.audio_turn.is_finishing() {
                                            RecoveryReason::FinalizationFailed
                                        } else {
                                            RecoveryReason::ConnectionDropped
                                        };
                                        panel.cancel_audio_turn(Some(reason));
                                    }
                                }
                                _ => {}
                            }
                            cx.notify();
                            true
                        })
                    })
                    .ok()
                    .and_then(Result::ok);
                if done || !updated.unwrap_or(false) {
                    break;
                }
            }
        });

        self.audio_work = Some(Work { network, _ui: ui });

        // Periodic timeout check for 8s no-speech discard and 90s max capture cap.
        self.audio_timer = Some(cx.spawn(async move |panel, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let keep_going = panel
                    .update(cx, |panel, cx| {
                        if !panel.audio_turn.matches(session_id, turn_id) {
                            return false;
                        }
                        match panel.audio_turn.check_timeouts(Instant::now()) {
                            SubmitDecision::Discard(note) => {
                                panel.audio_pipeline.stop_forwarding(false);
                                if let Some(tx) = panel.audio_cmd_tx.take() {
                                    let _ = tx.try_send(FluxCommand::Close);
                                }
                                panel.audio_work = None;
                                panel.audio_timer = None;
                                panel.audio_notice = Some(note);
                                cx.notify();
                                false
                            }
                            SubmitDecision::Recover(_) => {
                                panel.audio_pipeline.stop_forwarding(false);
                                if let Some(tx) = panel.audio_cmd_tx.take() {
                                    let _ = tx.try_send(FluxCommand::Close);
                                }
                                panel.audio_work = None;
                                panel.audio_timer = None;
                                cx.notify();
                                false
                            }
                            _ => true,
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording_shortcut {
            self.recording_shortcut = false;
            mac::set_recording_shortcut(window, false);
            self.shortcut_feedback = None;
        } else if self.pending_disclosure {
            self.pending_disclosure = false;
        } else if self.settings.is_some() || self.retry.is_some() {
            self.back(window);
        } else {
            self.session_menu = false;
        }
        cx.notify();
    }

    fn back(&mut self, window: &Window) {
        if self.retry.take().is_none() {
            self.back_settings(window);
        }
    }

    fn reset_chat(&mut self, start: bool, window: &Window) {
        // Invalidate all pending audio and agent work before clearing state.
        self.cancel_audio_turn(None);
        self.audio_pipeline.clear_buffer();
        self.audio_notice = None;
        self.pending_disclosure = false;
        self.turn_work = None;
        self.responses_socket = None;
        self.session = start.then(Session::new);
        self.session_menu = false;
        self.retry = None;
        self.draft_has_text = false;
        mac::set_editor_text(window, Editor::Composer, "");
        self.follow = true;
        self.scrolled.set(false);
        self.scroll.set_offset(point(px(0.), px(0.)));

        if start {
            self.audio_paused_by_user = false;
            self.start_audio_monitoring();
        } else {
            audio::stop_tap();
            self.audio_level = 0.0;
            self.capture_status = CaptureStatus::Unavailable;
        }
    }

    fn stop(&mut self) {
        if let Some(turn) = self
            .session
            .as_mut()
            .and_then(|session| session.turns.last_mut())
            && turn.state == State::Pending
        {
            turn.finish(State::Incomplete(Incomplete::Stopped));
            self.turn_work = None;
        }
    }

    fn submit_draft(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.settings.is_some()
            || self.retry.is_some()
            || self.collapsed
            || self.audio_turn.is_capturing()
            || mac::composer_is_composing(window)
        {
            return;
        }
        let draft = mac::editor_text(window, Editor::Composer);
        if self.submit_question(draft, None, window, cx) {
            self.draft_has_text = false;
            mac::set_editor_text(window, Editor::Composer, "");
        }
    }

    fn retry_question(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some((turn, reason)) = self.retry_turn() else {
            return;
        };
        let recent = if reason == Incomplete::Agent(agent::Failure::ContextOverflow) {
            let Some(limit) = turn.shorter_history_limit() else {
                return;
            };
            Some(limit)
        } else {
            None
        };
        if self.submit_question(turn.question.clone(), recent, window, cx) {
            self.retry = None;
        }
    }

    fn retry_turn(&self) -> Option<(&Turn, Incomplete)> {
        let turn = self.session.as_ref()?.turns.get(self.retry?)?;
        match turn.state {
            State::Incomplete(reason) => Some((turn, reason)),
            _ => None,
        }
    }

    // Typed drafts and finalized audio enter through the same submission path.
    fn submit_question(
        &mut self,
        question: String,
        recent: Option<usize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let started = Instant::now();
        let (Some(session), Some(saved)) = (&mut self.session, &self.preferences.agent) else {
            return false;
        };
        if session.active() || question.trim().is_empty() {
            return false;
        }

        let history = session.history(recent);
        let mut turn = Turn::new(
            question.clone(),
            saved.settings.destination(),
            history.len(),
            started,
        );
        let api_key = saved.read_key();
        if let Err(message) = api_key {
            turn.state = State::Incomplete(Incomplete::Keychain(message));
        }
        let turn_id = turn.id;
        session.turns.push(turn);
        self.session_menu = false;
        if let Ok(api_key) = api_key {
            let request = Request {
                settings: saved.settings.clone(),
                api_key,
                session_id: session.id,
                history,
                question,
            };
            self.stream_turn(turn_id, request, window, cx);
        }
        cx.notify();
        true
    }

    fn stream_turn(&mut self, id: Uuid, request: Request, window: &Window, cx: &mut Context<Self>) {
        let (sender, events) = async_channel::unbounded();
        let mut socket = self.responses_socket.take();
        let network = self.runtime.spawn(async move {
            let result = agent::stream_turn(request, &mut socket, |text| {
                let _ = sender.try_send(ReplyEvent::Text(text, Instant::now()));
            })
            .await;
            let _ = sender.try_send(ReplyEvent::End(result, socket));
        });
        let ui = cx.spawn_in(window, async move |panel, cx| {
            // A dropped stream sender without a result also leaves an incomplete turn.
            loop {
                let event = events.recv().await.ok();
                let finished = !matches!(event, Some(ReplyEvent::Text(..)));
                let updated = panel.update(cx, |panel, cx| {
                    let Some(turn) = panel
                        .session
                        .as_mut()
                        .and_then(|session| session.active_turn(id))
                    else {
                        return false;
                    };
                    match event {
                        Some(ReplyEvent::Text(text, received)) => turn.append(&text, received),
                        Some(ReplyEvent::End(result, socket)) => {
                            let state = match result {
                                Ok(()) => {
                                    panel.responses_socket = socket;
                                    State::Complete
                                }
                                Err(error) => State::Incomplete(Incomplete::Agent(error)),
                            };
                            turn.finish(state);
                        }
                        None => turn.finish(State::Incomplete(Incomplete::ConnectionEnded)),
                    }
                    if finished {
                        panel.turn_work = None;
                    }
                    cx.notify();
                    true
                });
                if finished || !updated.unwrap_or(false) {
                    break;
                }
            }
        });
        self.turn_work = Some(Work { network, _ui: ui });
    }

    fn set_collapsed(&mut self, collapsed: bool, window: &Window, cx: &mut Context<Self>) {
        if self.collapsed == collapsed {
            return;
        }
        self.observe_geometry(window, cx);
        self.collapsed = collapsed;
        self.recover_geometry(window, cx, false);
        let destination = if collapsed {
            Control::Expand
        } else {
            Control::Collapse
        };
        window.on_next_frame(move |window, _| mac::focus(window, destination as u32));
    }

    fn recover_geometry(&mut self, window: &Window, cx: &mut Context<Self>, reset: bool) {
        let Some((display, usable)) = mac::screen(Some(window), 0) else {
            return;
        };
        let expanded = if reset {
            Frame::initial(usable)
        } else {
            self.preferences
                .expanded
                .map_or_else(|| Frame::initial(usable), |frame| frame.clamped(usable))
        };
        self.preferences.display = display;
        self.preferences.expanded = Some(expanded);
        let frame = if self.collapsed {
            Frame {
                height: STRIP_HEIGHT,
                ..expanded
            }
        } else {
            expanded
        };
        mac::set_frame(window, frame, self.collapsed);
        self.queue_save(cx);
    }

    fn observe_geometry(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(mut frame) = mac::frame(window) else {
            return;
        };
        let Some((display, _)) = mac::screen(Some(window), 0) else {
            return;
        };
        if self.collapsed {
            frame.height = self
                .preferences
                .expanded
                .map_or(crate::preferences::DEFAULT_HEIGHT, |expanded| {
                    expanded.height
                });
        } else if frame.height < crate::preferences::MIN_HEIGHT {
            // A resize notification can arrive before expansion applies the new frame.
            return;
        }
        if self.preferences.display != display || self.preferences.expanded != Some(frame) {
            self.preferences.display = display;
            self.preferences.expanded = Some(frame);
            self.queue_save(cx);
        }
    }

    fn queue_save(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |panel, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            let _ = panel.update(cx, |panel, _| {
                panel.save();
                panel.save_task = None;
            });
        }));
    }

    fn save(&self) {
        if self.preferences.save().is_err() {
            eprintln!("Could not save panel preferences.");
        }
    }
}
