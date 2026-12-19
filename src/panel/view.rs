mod settings;

use std::{ffi::CStr, time::Instant};

use gpui::{
    Bounds, Context, Div, FontWeight, Hsla, PathBuilder, Pixels, Render, ScrollHandle, Window,
    WindowAppearance, canvas, div, fill, hsla, point, prelude::*, px, size,
};

use crate::{
    GEIST_MONO,
    agent::Failure,
    audio::{AudioTurnState, CaptureStatus},
    chat::{Incomplete, State, Turn},
    mac::{self, Editor},
    markdown,
};

use super::{
    BOTTOM_TOLERANCE, Control, Panel,
    settings::{Page, Tab},
};

const BORDER_OPACITY: f32 = 0.22;
const CONTROL_OPACITY: f32 = 0.68;

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let expanded = !self.collapsed;
        let chat = expanded && self.settings.is_none() && self.retry.is_none();
        if chat && self.scrolled.replace(false) {
            self.follow =
                self.scroll.max_offset().height + self.scroll.offset().y <= BOTTOM_TOLERANCE;
        }
        let jump = chat && !self.follow;
        if chat && self.follow {
            self.scroll.scroll_to_bottom();
        }

        let retry = self.retry_turn();
        let settings = self.settings.as_ref();
        let menu = chat && self.session_menu;
        let editing =
            expanded && settings.is_some_and(|settings| matches!(settings.page, Page::Edit));
        let agent = editing && settings.is_some_and(|settings| settings.tab == Tab::Agent);
        let speech_tab = editing && settings.is_some_and(|settings| settings.tab == Tab::Speech);
        let speech_multi = speech_tab
            && settings.is_some_and(|settings| settings.speech_model.starts_with("flux-general-multi"));
        let shortcuts_tab =
            editing && settings.is_some_and(|settings| settings.tab == Tab::Shortcuts);
        let appearance =
            editing && settings.is_some_and(|settings| settings.tab == Tab::Appearance);
        let isolation = editing && settings.is_some_and(|settings| settings.tab == Tab::Isolation);
        let adjusting_agent = agent || isolation;
        let page = settings.map(|settings| &settings.page).filter(|_| expanded);
        let result = matches!(page, Some(Page::TestResult { .. }));
        let review_save = matches!(page, Some(Page::ReviewSave(_)));
        let saved = self.preferences.agent.as_ref();
        let has_key = saved.is_some_and(|saved| saved.key_id.is_some());
        let has_speech_key = self
            .preferences
            .speech
            .as_ref()
            .is_some_and(|s| s.key_id.is_some());
        let saved_without_session = saved.is_some() && self.session.is_none();
        let active = self
            .session
            .as_ref()
            .is_some_and(|session| session.active());
        let capturing = self.audio_turn.is_capturing();
        let recoverable = self.audio_turn.is_recoverable();
        let monitoring = matches!(self.capture_status, CaptureStatus::Monitoring { .. });
        let paused = matches!(self.capture_status, CaptureStatus::Paused);
        let needs_audio_recovery = matches!(
            self.capture_status,
            CaptureStatus::Unavailable
                | CaptureStatus::PermissionDenied
                | CaptureStatus::DeviceLost { .. }
        );
        let show_disclosure = chat && self.pending_disclosure;

        for (control, visible) in [
            (Control::Settings, expanded),
            (Control::Collapse, expanded),
            (Control::SessionMenu, chat),
            (Control::Expand, self.collapsed),
            (Control::Jump, jump && !show_disclosure),
            (Control::Listen, chat && !show_disclosure),
            (Control::CancelListen, chat && !show_disclosure && capturing),
            (Control::Send, chat && !show_disclosure),
            (Control::Stop, chat && !show_disclosure && active),
            (Control::Start, chat && !menu && !show_disclosure && saved_without_session),
            (
                Control::NewSession,
                menu && saved.is_some()
                    || expanded
                        && retry.is_some_and(|(_, reason)| {
                            reason == Incomplete::Agent(Failure::ContextOverflow)
                        }),
            ),
            (Control::EndSession, menu && self.session.is_some()),
            (Control::OpenAgent, chat && !show_disclosure && saved.is_none()),
            (
                Control::OpenSpeech,
                chat && !show_disclosure && self.session.is_some() && needs_audio_recovery,
            ),
            (
                Control::PauseAudio,
                chat && !show_disclosure && self.session.is_some() && monitoring,
            ),
            (
                Control::ResumeAudio,
                chat && !show_disclosure && self.session.is_some() && paused,
            ),
            (Control::SendRecovered, chat && !show_disclosure && recoverable),
            (
                Control::DiscardRecovered,
                chat && !show_disclosure && recoverable,
            ),
            (Control::AcceptDisclosure, show_disclosure),
            (Control::AgentTab, editing),
            (Control::SpeechTab, editing),
            (Control::ShortcutsTab, editing),
            (Control::AppearanceTab, editing),
            (Control::IsolationTab, editing),
            (Control::RemoveKey, agent && has_key),
            (Control::RemoveSpeechKey, speech_tab && has_speech_key),
            (Control::SpeechModelEn, speech_tab),
            (Control::SpeechModelMulti, speech_tab),
            (Control::DevicePrev, speech_tab),
            (Control::DeviceNext, speech_tab),
            (Control::RefreshDevices, speech_tab),
            (Control::LeadInDown, speech_tab),
            (Control::LeadInUp, speech_tab),
            (Control::TestSpeech, speech_tab),
            (Control::SaveSpeech, speech_tab),
            (Control::RecordShortcut, shortcuts_tab),
            (Control::ToggleShortcut, shortcuts_tab),
            (Control::ToggleShortcutTest, shortcuts_tab),
            (Control::IntervalDown, shortcuts_tab),
            (Control::IntervalUp, shortcuts_tab),
            (Control::Test, adjusting_agent),
            (Control::Save, adjusting_agent || result),
            (
                Control::ConfirmTest,
                matches!(page, Some(Page::ReviewTest(_))),
            ),
            (Control::Apply, review_save),
            (Control::Cancel, adjusting_agent || review_save || speech_tab),
            (
                Control::Back,
                expanded && retry.is_some()
                    || show_disclosure
                    || page.is_some() && !editing && !review_save,
            ),
            (
                Control::RetrySend,
                expanded
                    && retry.is_some_and(|(turn, reason)| {
                        reason != Incomplete::Agent(Failure::ContextOverflow)
                            || turn.history_len > 0
                    }),
            ),
            (Control::OpacityDown, appearance),
            (Control::OpacityUp, appearance),
            (Control::FontDown, appearance),
            (Control::FontUp, appearance),
            (Control::Reset, appearance),
            (Control::ToggleStealth, appearance),
            (Control::Quit, appearance),
        ] {
            if !visible {
                mac::button(window, control as u32, c"", c"", false, None);
            }
        }
        for (editor, visible) in [
            (Editor::Composer, chat && !show_disclosure),
            (Editor::BaseUrl, agent),
            (Editor::Model, agent),
            (
                Editor::Key,
                agent && !settings.is_some_and(|settings| settings.remove_key),
            ),
            (Editor::Prompt, agent),
            (Editor::SessionHeader, isolation),
            (Editor::SpeechUrl, speech_tab),
            (
                Editor::SpeechKey,
                speech_tab && !settings.is_some_and(|s| s.remove_speech_key),
            ),
            (Editor::LanguageHint, speech_multi),
        ] {
            if !visible {
                mac::editor(window, editor, None);
            }
        }

        let (ink_lightness, backdrop_lightness) = match window.appearance() {
            WindowAppearance::Light | WindowAppearance::VibrantLight => (0.18, 1.),
            WindowAppearance::Dark | WindowAppearance::VibrantDark => (0.84, 0.),
        };
        let ink = hsla(0., 0., ink_lightness, 1.);
        let opacity = f32::from(self.preferences.backdrop_opacity) / 100.;

        div()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .border_1()
            .border_color(ink.opacity(0.12))
            .text_color(ink)
            .font_family(GEIST_MONO)
            .when(opacity > 0., |view| {
                view.bg(hsla(0., 0., backdrop_lightness, opacity))
            })
            .on_action(cx.listener(Self::dismiss))
            .child(self.header(chat, ink))
            .when_some(settings.filter(|_| expanded), |view, settings| {
                view.child(self.settings_view(settings, ink))
            })
            .when_some(retry.filter(|_| expanded), |view, (turn, reason)| {
                view.child(self.retry_view(turn, reason, ink))
            })
            .when(show_disclosure, |view| {
                view.child(self.disclosure_view(ink))
            })
            .when(chat && !show_disclosure, |view| {
                view.when(menu, |view| view.child(self.session_actions(ink)))
                    .when(self.session.is_some(), |view| {
                        view.child(self.audio_strip(ink))
                    })
                    .when_some(self.transcript_banner(ink), |view, banner| view.child(banner))
                    .child(self.conversation(jump, ink, cx))
                    .child(self.footer(active, ink))
            })
    }
}

impl Panel {
    fn header(&self, chat: bool, ink: Hsla) -> Div {
        let label = if !self.collapsed && self.settings.is_some() {
            "Settings"
        } else {
            "Interview Assist"
        };
        let status = if self.audio_turn.is_listening() {
            "Listening"
        } else if self.audio_turn.is_finishing() {
            "Finishing"
        } else {
            match self
                .session
                .as_ref()
                .and_then(|session| session.turns.last())
            {
                Some(turn) if turn.state == State::Pending && turn.first_text.is_none() => {
                    "Waiting for agent"
                }
                Some(turn) if turn.state == State::Pending => "Streaming",
                Some(turn) if matches!(turn.state, State::Incomplete(_)) => "Incomplete",
                _ if self.session.is_some() => match self.capture_status {
                    CaptureStatus::Monitoring { .. } => "Ready",
                    CaptureStatus::Paused => "Audio paused",
                    CaptureStatus::DeviceLost { .. } => "Device lost",
                    CaptureStatus::PermissionDenied | CaptureStatus::Unavailable => "Text only",
                },
                _ => "No session",
            }
        };
        let drag_area = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                canvas(
                    |_, _, _| {},
                    |bounds, (), window, _| mac::drag_region(window, bounds),
                )
                .absolute()
                .size_full(),
            );

        div()
            .h(px(38.))
            .flex_shrink_0()
            .px(px(7.))
            .flex()
            .items_center()
            .gap(px(5.))
            .text_color(ink.opacity(CONTROL_OPACITY))
            .when(self.collapsed, |header| header.h_full())
            .when(!self.collapsed, |header| {
                header
                    .border_b_1()
                    .border_color(ink.opacity(BORDER_OPACITY))
            })
            .child(
                drag_area.child(icon(Icon::Grip, ink)).child(
                    div()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                ),
            )
            .child(
                mono(9.)
                    .whitespace_nowrap()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(20.))
                    .px(px(5.))
                    .border_1()
                    .border_color(ink.opacity(BORDER_OPACITY))
                    .child(self.status_indicator(ink))
                    .child(status.to_uppercase()),
            )
            .when(self.collapsed, |header| {
                header.child(icon_button(
                    Control::Expand,
                    Icon::Plus,
                    c"Expand panel",
                    ink,
                ))
            })
            .when(!self.collapsed, |header| {
                let settings = if self.settings.is_some() {
                    icon_button(Control::Settings, Icon::Back, c"Close Settings", ink)
                } else {
                    icon_button(Control::Settings, Icon::Settings, c"Settings", ink)
                };
                header.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .gap(px(3.))
                        .child(settings)
                        .child(icon_button(
                            Control::Collapse,
                            Icon::Minus,
                            c"Collapse panel",
                            ink,
                        ))
                        .when(chat, |row| {
                            row.child(icon_button(
                                Control::SessionMenu,
                                Icon::Menu,
                                c"Session menu",
                                ink,
                            ))
                        }),
                )
            })
    }

    fn status_indicator(&self, ink: Hsla) -> Div {
        if self.audio_turn.is_listening() {
            // Solid bright square for active transmission
            div().size(px(5.)).bg(hsla(0.02, 0.78, 0.56, 1.0))
        } else if self.audio_turn.is_finishing() {
            div().size(px(5.)).bg(hsla(0.11, 0.85, 0.55, 1.0))
        } else if matches!(self.capture_status, CaptureStatus::Monitoring { .. }) {
            // Live green dot when locally monitoring & buffering
            div().size(px(5.)).bg(hsla(0.38, 0.65, 0.45, 0.9))
        } else if matches!(self.capture_status, CaptureStatus::Paused) {
            div()
                .size(px(5.))
                .border_1()
                .border_color(ink.opacity(CONTROL_OPACITY))
        } else {
            div().size(px(4.)).bg(ink.opacity(CONTROL_OPACITY))
        }
    }

    fn audio_strip(&self, ink: Hsla) -> Div {
        let level = self.audio_level;
        let (label, detail, action) = match &self.capture_status {
            CaptureStatus::Monitoring { source } => {
                (source.clone(), true, Some((Control::PauseAudio, "Pause", c"Pause audio", c"Cancel unsent audio, release source and clear buffer")))
            }
            CaptureStatus::Paused => {
                ("Audio paused".to_owned(), false, Some((Control::ResumeAudio, "Resume", c"Resume audio", c"Resume local monitoring of selected output")))
            }
            CaptureStatus::DeviceLost { source } => {
                (format!("Lost: {source}"), false, Some((Control::OpenSpeech, "Select output", c"Select output device", c"Open Speech settings to choose a device")))
            }
            CaptureStatus::PermissionDenied => {
                ("Permission denied · Text only".to_owned(), false, Some((Control::OpenSpeech, "Fix audio", c"Fix audio permission", c"Open Speech settings for recovery")))
            }
            CaptureStatus::Unavailable => {
                ("Text only".to_owned(), false, Some((Control::OpenSpeech, "Set up audio", c"Set up audio", c"Configure Deepgram Flux and system audio")))
            }
        };
        let mut strip = div()
            .h(px(24.))
            .flex_shrink_0()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .border_b_1()
            .border_color(ink.opacity(BORDER_OPACITY))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(10.))
                    .text_color(ink.opacity(0.8))
                    .child(
                        self.audio_notice
                            .map_or(label, |notice| notice.to_owned()),
                    ),
            );
        if detail {
            strip = strip.child(level_meter(level, ink));
        }
        if let Some((ctrl, title, aria, tip)) = action {
            strip = strip.child(
                control(ctrl, aria, tip, true, ink)
                    .h(px(18.))
                    .px(px(5.))
                    .child(mono(9.).child(title)),
            );
        }
        strip
    }

    fn transcript_banner(&self, ink: Hsla) -> Option<Div> {
        match &self.audio_turn {
            AudioTurnState::Listening { provisional, .. } => {
                let text = if provisional.trim().is_empty() {
                    "Listening for speech…".to_owned()
                } else {
                    provisional.clone()
                };
                Some(
                    div()
                        .flex_shrink_0()
                        .px(px(9.))
                        .py(px(5.))
                        .border_b_1()
                        .border_color(ink.opacity(BORDER_OPACITY))
                        .bg(ink.opacity(0.06))
                        .child(mono(9.).opacity(CONTROL_OPACITY).child("LIVE TRANSCRIPT"))
                        .child(
                            div()
                                .text_size(px(11.))
                                .line_height(px(15.))
                                .child(text),
                        ),
                )
            }
            AudioTurnState::Finishing { provisional, .. } => {
                let text = if provisional.trim().is_empty() {
                    "Finalizing audio…".to_owned()
                } else {
                    format!("{provisional} …")
                };
                Some(
                    div()
                        .flex_shrink_0()
                        .px(px(9.))
                        .py(px(5.))
                        .border_b_1()
                        .border_color(ink.opacity(BORDER_OPACITY))
                        .bg(ink.opacity(0.08))
                        .child(mono(9.).opacity(CONTROL_OPACITY).child("FINISHING"))
                        .child(
                            div()
                                .text_size(px(11.))
                                .line_height(px(15.))
                                .child(text),
                        ),
                )
            }
            AudioTurnState::Recoverable {
                transcript, reason, ..
            } => Some(
                div()
                    .flex_shrink_0()
                    .px(px(9.))
                    .py(px(5.))
                    .border_b_1()
                    .border_color(ink.opacity(BORDER_OPACITY))
                    .bg(ink.opacity(0.08))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(mono(9.).child("RECOVERED TRANSCRIPT"))
                    .child(helper_text(reason.message(), ink))
                    .child(
                        div()
                            .text_size(px(11.))
                            .line_height(px(15.))
                            .child(transcript.clone()),
                    )
                    .child(
                        action_row()
                            .child(text_button(
                                Control::DiscardRecovered,
                                "Discard",
                                c"Discard recovered transcript",
                                c"Discard recovered text without sending",
                                true,
                                ink,
                            ))
                            .child(div().flex_1())
                            .child(text_button(
                                Control::SendRecovered,
                                "Send",
                                c"Send recovered transcript",
                                c"Send recovered text to your agent",
                                !self.session.as_ref().is_some_and(super::Session::active),
                                ink,
                            )),
                    ),
            ),
            AudioTurnState::Idle => None,
        }
    }

    fn disclosure_view(&self, ink: Hsla) -> Div {
        let speech_dest = self
            .preferences
            .speech
            .as_ref()
            .map(|s| s.settings.destination_label())
            .unwrap_or_else(|| "Deepgram Flux".to_owned());
        let agent_dest = self
            .preferences
            .agent
            .as_ref()
            .map(|a| a.settings.destination())
            .unwrap_or_else(|| "Configured agent".to_owned());
        notice("Before sending audio", ink)
            .child(
                notice_body(ink, "audio-disclosure")
                    .child(helper_text(
                        format!("Audio (WSS): {speech_dest}"),
                        ink,
                    ))
                    .child(helper_text(
                        format!("Text (HTTPS/WSS): {agent_dest}"),
                        ink,
                    ))
                    .child(helper_text(
                        "Audio is sent only when you trigger Listen. Raw audio, transcripts and keys stay out of local logs and files. Each provider controls its own retention.",
                        ink,
                    )),
            )
            .child(
                action_row()
                    .child(text_button(
                        Control::Back,
                        "Cancel",
                        c"Cancel audio transmission",
                        c"Stay in Ready without sending audio",
                        true,
                        ink,
                    ))
                    .child(div().flex_1())
                    .child(text_button(
                        Control::AcceptDisclosure,
                        "Continue & Listen",
                        c"Continue and listen",
                        c"Accept data routing and begin capturing one question",
                        true,
                        ink,
                    )),
            )
    }

    fn session_actions(&self, ink: Hsla) -> Div {
        let saved = self.preferences.agent.as_ref();
        let note = if saved.is_some_and(|saved| saved.settings.responses_websocket()) {
            "New sessions close the previous WebSocket and use a fresh session ID."
        } else if saved.is_some_and(|saved| saved.settings.session_header.is_some()) {
            "New sessions use a fresh header ID. Reset clears local data only."
        } else {
            "Reset clears local data only. Remote isolation requires a stateless agent or a supported session header."
        };
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(3.))
            .px(px(8.))
            .py(px(4.))
            .border_b_1()
            .border_color(ink.opacity(BORDER_OPACITY))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .when(saved.is_some(), |row| {
                        row.child(text_button(
                            Control::NewSession,
                            "New session",
                            c"New session",
                            c"Cancel work and clear the local interview",
                            true,
                            ink,
                        ))
                    })
                    .when(self.session.is_some(), |row| {
                        row.child(text_button(
                            Control::EndSession,
                            "End session",
                            c"End session",
                            c"Cancel work and end the local interview",
                            true,
                            ink,
                        ))
                    }),
            )
            .child(helper_text(note, ink))
    }

    fn conversation(&self, jump: bool, ink: Hsla, cx: &mut Context<Self>) -> Div {
        let reading = div().flex_1().min_h_0().min_w_0();
        let Some(session) = &self.session else {
            let configured = self.preferences.agent.is_some();
            return reading
                .flex()
                .flex_col()
                .justify_center()
                .items_start()
                .gap(px(7.))
                .px(px(12.))
                .child(mono(15.).child(if configured {
                    "Ready to interview?"
                } else {
                    "Set up your agent"
                }))
                .child(helper_text(
                    if configured {
                        "Start with an empty conversation. Text only."
                    } else {
                        "Open Settings → Agent to configure and test your connection."
                    },
                    ink,
                ))
                .when(!configured, |view| {
                    view.child(text_button(
                        Control::OpenAgent,
                        "Open Agent settings",
                        c"Open Agent settings",
                        c"Configure a Chat Completions or Responses WebSocket endpoint",
                        true,
                        ink,
                    ))
                })
                .when(configured && !self.session_menu, |view| {
                    view.child(text_button(
                        Control::Start,
                        "Start session",
                        c"Start session",
                        c"Start an empty text interview",
                        true,
                        ink,
                    ))
                });
        };
        if session.turns.is_empty() {
            return reading
                .flex()
                .flex_col()
                .justify_center()
                .px(px(12.))
                .child(helper_text(
                    "Type a question. Enter sends · Shift+Enter adds a line.",
                    ink,
                ));
        }

        let font = f32::from(self.preferences.font_size);
        let scrolled = self.scrolled.clone();
        let scroll = div()
            .id("reading")
            .size_full()
            .overflow_x_hidden()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll_wheel(move |event, _, _| {
                if event.delta.pixel_delta(px(18.)).y != px(0.) {
                    scrolled.set(true);
                }
            })
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .pt(px(9.))
                    .pb(px(10.))
                    .pl(px(12.))
                    .pr(px(16.))
                    .children(session.turns.iter().enumerate().map(|(index, turn)| {
                        turn_view(turn, index, session.active(), font, ink, cx)
                    })),
            );
        reading
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(scroll)
                    .child(scroll_indicator(&self.scroll, ink)),
            )
            .when(jump, |view| {
                view.child(
                    div()
                        .flex()
                        .justify_end()
                        .px(px(9.))
                        .pb(px(4.))
                        .child(text_button(
                            Control::Jump,
                            "Jump to latest ↓",
                            c"Jump to latest",
                            c"Resume following the answer",
                            true,
                            ink,
                        )),
                )
            })
    }

    fn footer(&self, active: bool, ink: Hsla) -> Div {
        let listening = self.audio_turn.is_listening();
        let finishing = self.audio_turn.is_finishing();
        let capturing = listening || finishing;
        let can_start_listen = self.session.is_some()
            && !active
            && !finishing
            && matches!(self.capture_status, CaptureStatus::Monitoring { .. });
        let (listen_title, listen_label, listen_tip, listen_enabled) = if listening {
            (
                "Send now",
                c"Send now",
                c"Stop capturing and finalize the question now",
                true,
            )
        } else if finishing {
            (
                "Finishing…",
                c"Finishing",
                c"Waiting for final transcript",
                false,
            )
        } else {
            (
                "Listen",
                c"Listen",
                if can_start_listen {
                    c"Capture one spoken question"
                } else {
                    c"Audio is unavailable or busy"
                },
                can_start_listen,
            )
        };
        div()
            .flex()
            .items_center()
            .h(px(46.))
            .flex_shrink_0()
            .gap(px(6.))
            .px(px(8.))
            .border_t_1()
            .border_color(ink.opacity(BORDER_OPACITY))
            .child(text_button(
                Control::Listen,
                listen_title,
                listen_label,
                listen_tip,
                listen_enabled,
                ink,
            ))
            .when(capturing, |row| {
                row.child(text_button(
                    Control::CancelListen,
                    "Cancel",
                    c"Cancel capture",
                    c"Discard the pending question without contacting the agent",
                    true,
                    ink,
                ))
            })
            .child(editor(Editor::Composer, ink).min_w_0().flex_1().h(px(36.)))
            .when(active, |row| {
                row.child(text_button(
                    Control::Stop,
                    "Stop",
                    c"Stop",
                    c"Stop receiving this answer",
                    true,
                    ink,
                ))
            })
            .child(text_button(
                Control::Send,
                "Send",
                c"Send",
                c"Send the draft to your agent",
                self.session.is_some() && !active && !capturing && self.draft_has_text,
                ink,
            ))
    }

    fn retry_view(&self, turn: &Turn, reason: Incomplete, ink: Hsla) -> Div {
        let overflow = reason == Incomplete::Agent(Failure::ContextOverflow);
        let shorter_history = turn.shorter_history_limit();
        notice("Retry question", ink)
            .child(notice_body(ink, "retry-details")
                .child(helper_text("A remote action may already have run. Retry sends the question again.", ink))
                .when(overflow, |body| {
                    let context = match shorter_history {
                        None => "No previous exchanges were sent. Try a shorter question, change settings, or start a fresh session.".into(),
                        Some(0) => "This retry sends no previous exchanges. Visible history stays in the panel.".into(),
                        Some(1) => "This retry sends only the last complete exchange. Visible history stays in the panel.".into(),
                        Some(count) => format!("This retry sends only the last {count} complete exchanges. Visible history stays in the panel."),
                    };
                    body.child(helper_text(context, ink))
                })
                .child(div().child(turn.question.clone())))
            .child(action_row()
                .child(text_button(Control::Back, "Cancel", c"Cancel retry", c"Return without sending", true, ink))
                .when(overflow, |row| row.child(text_button(Control::NewSession, "New session", c"New session", c"Clear the local interview and start a fresh session", true, ink)))
                .child(div().flex_1())
                .when(!overflow || shorter_history.is_some(), |row| row.child(text_button(
                    Control::RetrySend, if overflow { "Retry with less context" } else { "Retry" },
                    c"Retry question", c"Explicitly resend this question", true, ink,
                ))))
    }
}

fn turn_view(
    turn: &Turn,
    index: usize,
    active: bool,
    font: f32,
    ink: Hsla,
    cx: &mut Context<Panel>,
) -> Div {
    let question = div()
        .w_full()
        .border_l_1()
        .border_color(ink.opacity(BORDER_OPACITY))
        .px(px(8.))
        .py(px(4.))
        .child(mono(9.).opacity(CONTROL_OPACITY).child("QUESTION"))
        .child(
            div()
                .w_full()
                .text_size(px(font))
                .line_height(px(font + 4.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(turn.question.clone()),
        );
    let mut entry = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(question);
    if let Some(first_text) = turn.first_text {
        let mut answer = div()
            .relative()
            .w_full()
            .min_w_0()
            .text_size(px(font))
            .line_height(px(font + 5.))
            .child(markdown::render(&turn.markdown, font, ink));
        if !turn.measured.get() {
            let measured = turn.measured.clone();
            let started = turn.started;
            answer = answer.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        if window.content_mask().bounds.intersects(&bounds)
                            && !measured.replace(true)
                        {
                            let displayed = Instant::now();
                            eprintln!(
                                "agent first text: send_to_paint_ms={} receive_to_paint_ms={}",
                                (displayed - started).as_millis(),
                                (displayed - first_text).as_millis()
                            );
                        }
                    },
                )
                .absolute()
                .top_0()
                .w_full()
                .h(px(font + 5.)),
            );
        }
        entry = entry
            .child(mono(9.).opacity(CONTROL_OPACITY).child("ANSWER"))
            .child(answer);
    } else if turn.state == State::Pending {
        entry = entry.child(helper_text("Waiting for agent…", ink));
    }

    if let State::Incomplete(reason) = turn.state {
        let turn_id = turn.id;
        let retry_title = if reason == Incomplete::Agent(Failure::ContextOverflow) {
            "Recovery options…"
        } else {
            "Retry…"
        };
        let retry = mono(10.)
            .id(("retry-turn", index))
            .px(px(6.))
            .py(px(3.))
            .border_1()
            .border_color(ink.opacity(BORDER_OPACITY))
            .child(retry_title)
            .when(active, |button| button.opacity(0.5))
            .when(!active, |button| {
                button
                    .cursor_pointer()
                    .hover(|style| style.bg(ink.opacity(0.12)))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        if !panel.collapsed
                            && panel.settings.is_none()
                            && panel.session.as_ref().is_some_and(|session| {
                                !session.active()
                                    && session
                                        .turns
                                        .get(index)
                                        .is_some_and(|turn| turn.id == turn_id)
                            })
                        {
                            panel.retry = Some(index);
                            panel.session_menu = false;
                            cx.notify();
                        }
                    }))
            });
        entry = entry
            .child(mono(9.).child("INCOMPLETE"))
            .child(helper_text(turn.destination.clone(), ink))
            .child(helper_text(reason.message(), ink))
            .child(div().flex().child(retry));
    }
    entry
}

fn editor(id: Editor, ink: Hsla) -> Div {
    div()
        .relative()
        .border_1()
        .border_color(ink.opacity(BORDER_OPACITY))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| mac::editor(window, id, Some(bounds)),
            )
            .absolute()
            .size_full(),
        )
}

fn level_meter(level: f32, ink: Hsla) -> Div {
    let clamped = level.clamp(0.0, 1.0);
    div()
        .w(px(36.))
        .h(px(6.))
        .flex_shrink_0()
        .border_1()
        .border_color(ink.opacity(BORDER_OPACITY))
        .child(
            div()
                .h_full()
                .w(px((34.0 * clamped).round()))
                .bg(if clamped > 0.7 {
                    hsla(0.08, 0.8, 0.52, 0.9)
                } else {
                    hsla(0.38, 0.65, 0.45, 0.9)
                }),
        )
}

fn helper_text(text: impl Into<gpui::SharedString>, ink: Hsla) -> Div {
    div()
        .text_size(px(11.))
        .line_height(px(15.))
        .text_color(ink.opacity(0.84))
        .child(text.into())
}

fn notice(title: &'static str, ink: Hsla) -> Div {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(5.))
        .px(px(9.))
        .py(px(5.))
        .child(mono(13.).text_color(ink).child(title))
}

fn notice_body(ink: Hsla, id: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(5.))
        .text_size(px(11.))
        .line_height(px(15.))
        .text_color(ink)
}

fn action_row() -> Div {
    div().flex().items_center().flex_shrink_0().gap(px(5.))
}

fn icon_button(id: Control, symbol: Icon, label: &'static CStr, ink: Hsla) -> Div {
    control(id, label, label, true, ink)
        .w(px(24.))
        .h(px(25.))
        .child(icon(symbol, ink))
}

fn text_button(
    id: Control,
    title: &'static str,
    label: &'static CStr,
    tip: &'static CStr,
    enabled: bool,
    ink: Hsla,
) -> Div {
    control(id, label, tip, enabled, ink)
        .h(px(25.))
        .px(px(7.))
        .child(mono(10.).child(title))
}

fn control(id: Control, label: &'static CStr, tip: &'static CStr, enabled: bool, ink: Hsla) -> Div {
    div()
        .relative()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(ink.opacity(BORDER_OPACITY))
        .text_color(ink.opacity(CONTROL_OPACITY))
        .when(!enabled, |button| button.opacity(0.5))
        .whitespace_nowrap()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    mac::button(window, id as u32, label, tip, enabled, Some(bounds));
                },
            )
            .absolute()
            .size_full(),
        )
}

fn mono(size: f32) -> Div {
    div()
        .font_weight(FontWeight::BOLD)
        .text_size(px(size))
        .line_height(px(size + 4.))
}

fn scroll_indicator(scroll: &ScrollHandle, ink: Hsla) -> impl IntoElement {
    let scroll = scroll.clone();
    let ink = ink.opacity(BORDER_OPACITY);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let visible = bounds.size.height;
            let extra = scroll.max_offset().height;
            if extra > px(0.) {
                let track = (visible - px(8.)).max(px(0.));
                let height = (track * (visible / (visible + extra)))
                    .max(px(9.))
                    .min(track);
                let fraction = (-scroll.offset().y / extra).clamp(0., 1.);
                let top = bounds.origin.y + px(4.) + (track - height) * fraction;
                paint_rect(window, bounds.origin.x, top, 1., height, ink);
            }
        },
    )
    .absolute()
    .top_0()
    .right(px(4.))
    .h_full()
    .w(px(1.))
}

#[derive(Clone, Copy)]
enum Icon {
    Grip,
    Settings,
    Back,
    Plus,
    Minus,
    Menu,
}

fn icon(kind: Icon, ink: Hsla) -> impl IntoElement {
    let ink = ink.opacity(CONTROL_OPACITY);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let x = bounds.origin.x;
            let y = bounds.origin.y;
            let rect = |window: &mut Window, left, top, w, h| {
                paint_rect(window, x + px(left), y + px(top), w, px(h), ink);
            };
            match kind {
                Icon::Grip => {
                    for left in [3., 7.] {
                        for top in [2., 6., 10.] {
                            rect(window, left, top, 2., 2.);
                        }
                    }
                }
                Icon::Settings => {
                    for (top, knob) in [(3., 5.), (7., 9.), (11., 4.)] {
                        rect(window, 2., top, 10., 1.);
                        rect(window, knob, top - 1., 2., 3.);
                    }
                }
                Icon::Plus | Icon::Minus => {
                    rect(window, 3., 6., 8., 2.);
                    if matches!(kind, Icon::Plus) {
                        rect(window, 6., 3., 2., 8.);
                    }
                }
                Icon::Menu => {
                    for left in [2., 6., 10.] {
                        rect(window, left, 6., 2., 2.);
                    }
                }
                Icon::Back => {
                    let mut path = PathBuilder::stroke(px(1.5));
                    path.move_to(point(x + px(7.), y + px(3.)));
                    path.line_to(point(x + px(3.), y + px(7.)));
                    path.line_to(point(x + px(7.), y + px(11.)));
                    path.move_to(point(x + px(3.), y + px(7.)));
                    path.line_to(point(x + px(12.), y + px(7.)));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, ink);
                    }
                }
            }
        },
    )
    .size(px(14.))
    .flex_shrink_0()
}

fn paint_rect(window: &mut Window, x: Pixels, y: Pixels, width: f32, height: Pixels, ink: Hsla) {
    window.paint_quad(fill(Bounds::new(point(x, y), size(px(width), height)), ink));
}
