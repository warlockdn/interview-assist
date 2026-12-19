use std::ffi::CStr;

use gpui::{Div, FontWeight, Hsla, div, prelude::*, px};

use crate::{
    audio::{
        FLUX_MODEL_EN, FLUX_MODEL_MULTI, MAX_DOUBLE_PRESS_MS, MAX_LEAD_IN_MS,
        MIN_DOUBLE_PRESS_MS,
    },
    mac::Editor,
    preferences::{MAX_FONT_SIZE, MAX_OPACITY, MIN_FONT_SIZE},
};

use super::{
    BORDER_OPACITY, Control, Icon, Panel, action_row, control, editor, helper_text, icon,
    level_meter, mono, notice, notice_body, text_button,
};
use crate::panel::settings::{Page, Settings, Tab};

impl Panel {
    pub(super) fn settings_view(&self, settings: &Settings, ink: Hsla) -> Div {
        match &settings.page {
            Page::Edit => self.settings_form(settings, ink),
            Page::ReviewTest(edit) => notice("Test connection", ink)
                .child(notice_body(ink, "test-review")
                    .child(destination(edit.settings.destination(), ink))
                    .child(helper_text("Send a synthetic question and the proposed system prompt. No interview history is sent.", ink))
                    .when(!edit.settings.responses_websocket() && edit.settings.session_header.is_none(), |body| {
                        body.child(helper_text("An agent that keeps its own history may retain this test. Configure a supported session header in Isolation.", ink))
                    }))
                .child(action_row().child(back_button(ink)).child(div().flex_1()).child(text_button(
                    Control::ConfirmTest, "Send test", c"Send test", c"Send the synthetic streaming test", true, ink,
                ))),
            Page::ReviewSave(edit) => notice("Confirm text destination", ink)
                .child(notice_body(ink, "save-review")
                    .child(destination(edit.settings.destination(), ink))
                    .child(helper_text("This service receives your questions, system prompt and completed exchanges when you send.", ink))
                    .when(edit.new_session, |body| body.child(helper_text("Applying stops any current reply and clears the local chat and draft. Remote data may remain.", ink)))
                    .when(!edit.new_session && !edit.settings.responses_websocket() && edit.settings.session_header.is_none(), |body| {
                        body.child(helper_text("If the agent keeps its own history, configure its supported session header before interviewing.", ink))
                    }))
                .child(action_row().child(cancel_button(ink)).child(div().flex_1()).child(
                    if edit.new_session {
                        text_button(Control::Apply, "Apply and start new session", c"Apply and start new session", c"Save settings and clear the current interview", true, ink)
                    } else {
                        text_button(Control::Apply, "Save", c"Save agent settings", c"Save this destination without sending", true, ink)
                    },
                )),
            Page::Testing { destination: url, .. } => notice("Testing connection…", ink)
                .child(notice_body(ink, "testing-details").child(destination(url.clone(), ink))
                    .child(helper_text("Waiting for a complete streamed answer.", ink)))
                .child(action_row().child(text_button(Control::Back, "Cancel test", c"Cancel test", c"Stop receiving the connection test", true, ink))),
            Page::TestResult { destination: url, result } => {
                let (title, message) = match result {
                    Ok(()) => ("Connection works", "The agent streamed text and completed. The test response was discarded."),
                    Err(message) => ("Connection test failed", *message),
                };
                notice(title, ink)
                    .child(notice_body(ink, "test-result").child(destination(url.clone(), ink)).child(helper_text(message, ink)))
                    .child(action_row().child(back_button(ink)).child(div().flex_1()).child(save_button(ink)))
            }
            Page::SpeechTesting { .. } => notice("Testing speech…", ink)
                .child(
                    notice_body(ink, "speech-testing")
                        .child(helper_text(
                            "Sending the bundled sample clip (\"Hello, connection test.\") to Deepgram Flux over WSS. No live audio is sent and nothing reaches your agent.",
                            ink,
                        )),
                )
                .child(action_row().child(text_button(
                    Control::Back,
                    "Cancel test",
                    c"Cancel speech test",
                    c"Stop waiting for the speech test",
                    true,
                    ink,
                ))),
            Page::Notice(message) => notice("Agent settings", ink)
                .child(notice_body(ink, "settings-message").child(helper_text(*message, ink)))
                .child(action_row().child(back_button(ink))),
        }
    }

    fn settings_form(&self, settings: &Settings, ink: Hsla) -> Div {
        let body = match settings.tab {
            Tab::Agent => self.agent_fields(settings, ink),
            Tab::Speech => self.speech_fields(settings, ink),
            Tab::Shortcuts => self.shortcuts_view(ink),
            Tab::Isolation => self.isolation_fields(ink),
            Tab::Appearance => self.appearance_view(ink),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(9.))
            .py(px(2.))
            .child(
                action_row()
                    .child(tab(
                        Control::AgentTab,
                        "Agent",
                        c"Agent",
                        settings.tab == Tab::Agent,
                        ink,
                    ))
                    .child(tab(
                        Control::SpeechTab,
                        "Speech",
                        c"Speech",
                        settings.tab == Tab::Speech,
                        ink,
                    ))
                    .child(tab(
                        Control::ShortcutsTab,
                        "Keys",
                        c"Shortcuts",
                        settings.tab == Tab::Shortcuts,
                        ink,
                    ))
                    .child(tab(
                        Control::AppearanceTab,
                        "Look",
                        c"Appearance",
                        settings.tab == Tab::Appearance,
                        ink,
                    ))
                    .child(tab(
                        Control::IsolationTab,
                        "Iso",
                        c"Isolation",
                        settings.tab == Tab::Isolation,
                        ink,
                    )),
            )
            .child(body)
            .when(
                matches!(settings.tab, Tab::Agent | Tab::Isolation),
                |form| {
                    form.child(
                        action_row()
                            .child(cancel_button(ink))
                            .child(div().flex_1())
                            .child(text_button(
                                Control::Test,
                                "Test connection",
                                c"Test connection",
                                c"Review and test this streaming connection",
                                true,
                                ink,
                            ))
                            .child(save_button(ink)),
                    )
                },
            )
            .when(settings.tab == Tab::Speech, |form| {
                form.child(
                    action_row()
                        .child(cancel_button(ink))
                        .child(div().flex_1())
                        .child(text_button(
                            Control::TestSpeech,
                            "Test clip",
                            c"Test speech connection",
                            c"Send the bundled sample clip to Deepgram Flux",
                            true,
                            ink,
                        ))
                        .child(text_button(
                            Control::SaveSpeech,
                            "Save",
                            c"Save speech settings",
                            c"Save Deepgram Flux and system audio preferences",
                            true,
                            ink,
                        )),
                )
            })
    }

    fn speech_fields(&self, settings: &Settings, ink: Hsla) -> Div {
        let has_key = self
            .preferences
            .speech
            .as_ref()
            .is_some_and(|s| s.key_id.is_some());
        let key_label = if has_key && !settings.remove_speech_key {
            "Speech key ••"
        } else {
            "Speech key"
        };
        let key_field = if settings.remove_speech_key {
            helper_text("Will be removed", ink).flex_1().min_w_0()
        } else {
            editor(Editor::SpeechKey, ink).min_w_0().flex_1().h_full()
        };
        let is_en = settings.speech_model == FLUX_MODEL_EN;
        let is_multi = settings.speech_model.starts_with(FLUX_MODEL_MULTI);
        let device_name = match &settings.speech_device_uid {
            Some(uid) => self
                .audio_devices
                .iter()
                .find(|d| &d.uid == uid)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "Missing device".to_owned()),
            None => "Default output".to_owned(),
        };
        let lead = settings.lead_in_ms;
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                field_row("Flux URL")
                    .h(px(20.))
                    .child(editor(Editor::SpeechUrl, ink).flex_1().min_w_0().h_full()),
            )
            .child(
                field_row(key_label)
                    .h(px(20.))
                    .child(key_field)
                    .when(has_key, |row| {
                        let (title, label) = if settings.remove_speech_key {
                            ("Keep", c"Keep saved speech key")
                        } else {
                            ("Remove", c"Remove saved speech key")
                        };
                        row.child(
                            control(Control::RemoveSpeechKey, label, label, true, ink)
                                .h(px(19.))
                                .px(px(5.))
                                .child(mono(9.).child(title)),
                        )
                    }),
            )
            .child(
                field_row("Model")
                    .h(px(20.))
                    .child(
                        control(
                            Control::SpeechModelEn,
                            c"English model",
                            c"Use flux-general-en",
                            true,
                            ink,
                        )
                        .h(px(19.))
                        .px(px(5.))
                        .when(is_en, |b| b.bg(ink.opacity(0.14)))
                        .child(mono(9.).child("en")),
                    )
                    .child(
                        control(
                            Control::SpeechModelMulti,
                            c"Multilingual model",
                            c"Use flux-general-multi",
                            true,
                            ink,
                        )
                        .h(px(19.))
                        .px(px(5.))
                        .when(is_multi, |b| b.bg(ink.opacity(0.14)))
                        .child(mono(9.).child("multi")),
                    )
                    .when(is_multi, |row| {
                        row.child(
                            editor(Editor::LanguageHint, ink)
                                .flex_1()
                                .min_w_0()
                                .h_full(),
                        )
                    }),
            )
            .child(
                field_row("Output")
                    .h(px(20.))
                    .child(stepper(
                        (Control::DevicePrev, c"Previous output device", true),
                        Icon::Minus,
                        ink,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(10.))
                            .child(device_name),
                    )
                    .child(stepper(
                        (Control::DeviceNext, c"Next output device", true),
                        Icon::Plus,
                        ink,
                    ))
                    .child(level_meter(self.audio_level, ink)),
            )
            .child(
                field_row("Lead-in")
                    .h(px(20.))
                    .child(stepper(
                        (Control::LeadInDown, c"Decrease lead-in", lead > 0),
                        Icon::Minus,
                        ink,
                    ))
                    .child(mono(10.).w(px(52.)).text_center().child(format!("{lead} ms")))
                    .child(stepper(
                        (
                            Control::LeadInUp,
                            c"Increase lead-in",
                            lead < MAX_LEAD_IN_MS,
                        ),
                        Icon::Plus,
                        ink,
                    ))
                    .child(div().flex_1())
                    .child(
                        control(
                            Control::RefreshDevices,
                            c"Refresh devices",
                            c"Refresh output device list",
                            true,
                            ink,
                        )
                        .h(px(19.))
                        .px(px(5.))
                        .child(mono(9.).child("Refresh")),
                    ),
            )
            .when_some(settings.speech_status.as_ref(), |view, status| {
                let text = match status {
                    Ok(ok) => ok.clone(),
                    Err(err) => (*err).to_owned(),
                };
                view.child(
                    div()
                        .text_size(px(10.))
                        .line_height(px(13.))
                        .text_color(ink.opacity(0.9))
                        .child(text),
                )
            })
    }

    fn shortcuts_view(&self, ink: Hsla) -> Div {
        let shortcut = self.preferences.shortcut;
        let interval = shortcut.double_press_ms;
        let record_label = if self.recording_shortcut {
            "Recording…"
        } else {
            "Record"
        };
        let test_label = if self.shortcut_test_mode {
            "Stop test"
        } else {
            "Test mode"
        };
        let toggle_label = if shortcut.enabled { "On" } else { "Off" };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(5.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(5.))
                    .child(mono(10.).child(format!("Listen: {}", shortcut.label())))
                    .child(
                        action_row()
                            .child(text_button(
                                Control::ToggleShortcut,
                                toggle_label,
                                c"Toggle global shortcut",
                                c"Enable or disable the global Listen shortcut",
                                true,
                                ink,
                            ))
                            .child(text_button(
                                Control::RecordShortcut,
                                record_label,
                                c"Record shortcut",
                                c"Press a new key combination with a modifier",
                                true,
                                ink,
                            )),
                    ),
            )
            .child(setting_row(
                "Double-press",
                format!("{interval} ms"),
                (
                    Control::IntervalDown,
                    c"Decrease double-press interval",
                    interval > MIN_DOUBLE_PRESS_MS,
                ),
                (
                    Control::IntervalUp,
                    c"Increase double-press interval",
                    interval < MAX_DOUBLE_PRESS_MS,
                ),
                ink,
            ))
            .child(
                action_row()
                    .child(text_button(
                        Control::ToggleShortcutTest,
                        test_label,
                        c"Toggle shortcut test mode",
                        c"Verify double-press recognition without sending audio",
                        true,
                        ink,
                    ))
                    .child(
                        helper_text(
                            self.shortcut_feedback.unwrap_or(
                                "Double-press triggers Listen without moving focus.",
                            ),
                            ink,
                        )
                        .flex_1()
                        .min_w_0(),
                    ),
            )
    }

    fn agent_fields(&self, settings: &Settings, ink: Hsla) -> Div {
        let has_key = self
            .preferences
            .agent
            .as_ref()
            .is_some_and(|saved| saved.key_id.is_some());
        let key_label = if has_key && !settings.remove_key {
            "API key ••••"
        } else {
            "API key"
        };
        let key_field = if settings.remove_key {
            helper_text("Will be removed", ink).flex_1().min_w_0()
        } else {
            editor(Editor::Key, ink).min_w_0().flex_1().h_full()
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                field_row("Base URL")
                    .h(px(22.))
                    .child(editor(Editor::BaseUrl, ink).flex_1().min_w_0().h_full()),
            )
            .child(
                field_row("Model ID")
                    .h(px(22.))
                    .child(editor(Editor::Model, ink).flex_1().min_w_0().h_full()),
            )
            .child(
                field_row(key_label)
                    .h(px(22.))
                    .child(key_field)
                    .when(has_key, |row| {
                        let (title, label) = if settings.remove_key {
                            ("Keep key", c"Keep saved API key")
                        } else {
                            ("Remove", c"Remove saved API key")
                        };
                        row.child(
                            control(Control::RemoveKey, label, label, true, ink)
                                .h(px(21.))
                                .px(px(5.))
                                .child(mono(9.).child(title)),
                        )
                    }),
            )
            .child(
                field_row("System prompt")
                    .flex_1()
                    .min_h_0()
                    .child(editor(Editor::Prompt, ink).flex_1().min_w_0().h_full()),
            )
    }

    fn isolation_fields(&self, ink: Hsla) -> Div {
        div().flex_1().min_h_0().flex().flex_col().gap(px(4.)).py(px(3.))
            .child(field_row("Session header").h(px(23.)).child(editor(Editor::SessionHeader, ink).flex_1().min_w_0().h_full()))
            .child(div().id("isolation-details").flex_1().min_h_0().overflow_y_scroll().child(helper_text(
                "For Chat Completions, enter a supported custom session header, e.g. X-Session-ID, if your agent keeps state. Responses WebSocket sends X-OpenCode-Session automatically. Each interview and test gets a fresh ID. Reset never deletes remote data.", ink,
            )))
    }

    fn appearance_view(&self, ink: Hsla) -> Div {
        let opacity = self.preferences.backdrop_opacity;
        let font = self.preferences.font_size;
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(6.))
            .child(setting_row(
                "Backdrop opacity",
                format!("{opacity}%"),
                (
                    Control::OpacityDown,
                    c"Decrease background opacity",
                    opacity > 0,
                ),
                (
                    Control::OpacityUp,
                    c"Increase background opacity",
                    opacity < MAX_OPACITY,
                ),
                ink,
            ))
            .child(setting_row(
                "Reading font",
                format!("{font} px"),
                (
                    Control::FontDown,
                    c"Decrease reading font",
                    font > MIN_FONT_SIZE,
                ),
                (
                    Control::FontUp,
                    c"Increase reading font",
                    font < MAX_FONT_SIZE,
                ),
                ink,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(31.))
                    .border_b_1()
                    .border_color(ink.opacity(BORDER_OPACITY))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Hide from capture & Dock"),
                    )
                    .child(text_button(
                        Control::ToggleStealth,
                        if self.preferences.stealth { "On" } else { "Off" },
                        c"Toggle stealth",
                        c"Exclude the panel from screen capture and hide the Dock icon. Recent macOS capture may ignore this.",
                        true,
                        ink,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(mono(9.).opacity(0.65).child("WINDOW"))
                    .child(
                        action_row()
                            .child(text_button(
                                Control::Reset,
                                "Reset position & size",
                                c"Reset position and size",
                                c"Restore the default bounds on this display",
                                true,
                                ink,
                            ))
                            .child(text_button(
                                Control::Quit,
                                "Quit",
                                c"Quit Interview Assist",
                                c"Quit Interview Assist",
                                true,
                                ink,
                            )),
                    ),
            )
    }
}

fn field_row(label: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .child(mono(10.).w(px(89.)).flex_shrink_0().child(label))
}

fn destination(uri: String, ink: Hsla) -> Div {
    mono(11.).min_w_0().text_color(ink).child(uri)
}

fn tab(id: Control, title: &'static str, label: &'static CStr, current: bool, ink: Hsla) -> Div {
    control(id, label, label, true, ink)
        .h(px(22.))
        .px(px(7.))
        .when(current, |button| button.bg(ink.opacity(0.12)))
        .child(mono(10.).child(title))
}

fn back_button(ink: Hsla) -> Div {
    text_button(
        Control::Back,
        "Back",
        c"Back to settings",
        c"Return to the editor",
        true,
        ink,
    )
}

fn cancel_button(ink: Hsla) -> Div {
    text_button(
        Control::Cancel,
        "Cancel",
        c"Cancel settings edits",
        c"Keep previous agent settings",
        true,
        ink,
    )
}

fn save_button(ink: Hsla) -> Div {
    text_button(
        Control::Save,
        "Save",
        c"Save",
        c"Save agent settings",
        true,
        ink,
    )
}

fn setting_row(
    name: &'static str,
    value: String,
    down: (Control, &'static CStr, bool),
    up: (Control, &'static CStr, bool),
    ink: Hsla,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(31.))
        .border_b_1()
        .border_color(ink.opacity(BORDER_OPACITY))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(3.))
                .child(stepper(down, Icon::Minus, ink))
                .child(mono(10.).w(px(45.)).text_center().child(value))
                .child(stepper(up, Icon::Plus, ink)),
        )
}

fn stepper((id, label, enabled): (Control, &'static CStr, bool), symbol: Icon, ink: Hsla) -> Div {
    control(id, label, label, enabled, ink)
        .w(px(25.))
        .h(px(23.))
        .child(icon(symbol, ink))
}
