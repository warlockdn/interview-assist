use gpui::{Context, Window};
use uuid::Uuid;

use crate::{
    agent::{self, AgentSettings, Request},
    audio::{
        self, DEFAULT_EOT_TIMEOUT_MS, DEFAULT_FLUX_URL, DEFAULT_LEAD_IN_MS, FLUX_MODEL_EN,
        LEAD_IN_STEP_MS, MAX_LEAD_IN_MS, SpeechSettings,
    },
    credentials::{KeyRef, SavedAgent, SavedSpeech, SpeechKeyRef},
    flux,
    mac::{self, Editor},
};

use super::{Control, Panel, Work};

const TEST_QUESTION: &str = "Connection test. Reply with the word Ready.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Agent,
    Speech,
    Shortcuts,
    Appearance,
    Isolation,
}

pub(super) struct Settings {
    pub tab: Tab,
    pub page: Page,
    pub remove_key: bool,
    pub remove_speech_key: bool,
    pub speech_model: String,
    pub speech_device_uid: Option<String>,
    pub lead_in_ms: u32,
    pub speech_status: Option<Result<String, &'static str>>,
}

pub(super) enum Page {
    Edit,
    ReviewTest(Edit),
    ReviewSave(Edit),
    Testing {
        id: Uuid,
        destination: String,
    },
    TestResult {
        destination: String,
        result: Result<(), &'static str>,
    },
    SpeechTesting {
        id: Uuid,
    },
    Notice(&'static str),
}

pub(super) struct Edit {
    pub settings: AgentSettings,
    key: KeyEdit,
    pub new_session: bool,
}

enum KeyEdit {
    Keep,
    Remove,
    Replace(String),
}

impl Panel {
    pub(super) fn open_settings(&mut self, window: &Window) {
        self.session_menu = false;
        self.retry = None;
        self.recording_shortcut = false;
        mac::set_recording_shortcut(window, false);
        self.audio_devices = audio::list_output_devices();

        let saved = self.preferences.agent.as_ref().map(|saved| &saved.settings);
        let saved_speech = self.preferences.speech.as_ref().map(|s| &s.settings);
        for (editor, value) in [
            (Editor::BaseUrl, saved.map(|saved| saved.base_url.as_str())),
            (Editor::Model, saved.map(|saved| saved.model.as_str())),
            (
                Editor::Prompt,
                saved.map(|saved| saved.system_prompt.as_str()),
            ),
            (
                Editor::SessionHeader,
                saved.and_then(|saved| saved.session_header.as_deref()),
            ),
            (Editor::Key, None),
            (
                Editor::SpeechUrl,
                Some(saved_speech.map_or(DEFAULT_FLUX_URL, |s| s.endpoint_url.as_str())),
            ),
            (
                Editor::LanguageHint,
                saved_speech.and_then(|s| s.language_hint.as_deref()),
            ),
            (Editor::SpeechKey, None),
        ] {
            mac::set_editor_text(window, editor, value.unwrap_or_default());
        }
        self.settings = Some(Settings {
            tab: Tab::Agent,
            page: Page::Edit,
            remove_key: false,
            remove_speech_key: false,
            speech_model: saved_speech.map_or_else(|| FLUX_MODEL_EN.to_owned(), |s| s.model.clone()),
            speech_device_uid: saved_speech.and_then(|s| s.device_uid.clone()),
            lead_in_ms: saved_speech.map_or(DEFAULT_LEAD_IN_MS, |s| s.lead_in_ms),
            speech_status: None,
        });
    }

    pub(super) fn close_settings(&mut self, window: &Window) {
        if self.settings.take().is_none() {
            return;
        }
        self.test_work = None;
        self.speech_test_work = None;
        self.recording_shortcut = false;
        mac::set_recording_shortcut(window, false);
        for editor in [
            Editor::BaseUrl,
            Editor::Model,
            Editor::Key,
            Editor::Prompt,
            Editor::SessionHeader,
            Editor::SpeechUrl,
            Editor::SpeechKey,
            Editor::LanguageHint,
        ] {
            mac::set_editor_text(window, editor, "");
        }
        window.on_next_frame(|window, _| mac::focus(window, Control::Settings as u32));
    }

    pub(super) fn back_settings(&mut self, window: &Window) {
        if let Some(settings) = &mut self.settings {
            if matches!(settings.page, Page::Edit) {
                self.close_settings(window);
            } else {
                settings.page = Page::Edit;
                self.test_work = None;
                self.speech_test_work = None;
            }
        }
    }

    pub(super) fn settings_tab(&mut self, tab: Tab, window: &Window) {
        if self.recording_shortcut && tab != Tab::Shortcuts {
            self.recording_shortcut = false;
            mac::set_recording_shortcut(window, false);
        }
        if let Some(settings) = &mut self.settings
            && matches!(settings.page, Page::Edit)
        {
            settings.tab = tab;
        }
    }

    pub(super) fn toggle_key_removal(&mut self, window: &Window) {
        if let Some(settings) = &mut self.settings {
            settings.remove_key = !settings.remove_key;
            mac::set_editor_text(window, Editor::Key, "");
        }
    }

    pub(super) fn toggle_speech_key_removal(&mut self, window: &Window) {
        if let Some(settings) = &mut self.settings {
            settings.remove_speech_key = !settings.remove_speech_key;
            mac::set_editor_text(window, Editor::SpeechKey, "");
        }
    }

    pub(super) fn set_speech_model(&mut self, model: &str) {
        if let Some(settings) = &mut self.settings {
            settings.speech_model = model.to_owned();
            settings.speech_status = None;
        }
    }

    pub(super) fn adjust_lead_in(&mut self, dir: i32) {
        if let Some(settings) = &mut self.settings {
            if dir < 0 {
                settings.lead_in_ms = settings.lead_in_ms.saturating_sub(LEAD_IN_STEP_MS);
            } else {
                settings.lead_in_ms = (settings.lead_in_ms + LEAD_IN_STEP_MS).min(MAX_LEAD_IN_MS);
            }
        }
    }

    pub(super) fn cycle_audio_device(&mut self, dir: i32) {
        let Some(settings) = &mut self.settings else {
            return;
        };
        let mut choices: Vec<Option<String>> = vec![None];
        for device in &self.audio_devices {
            choices.push(Some(device.uid.clone()));
        }
        let current = choices
            .iter()
            .position(|c| c == &settings.speech_device_uid)
            .unwrap_or(0);
        let len = choices.len() as isize;
        let next = ((current as isize + dir as isize).rem_euclid(len)) as usize;
        settings.speech_device_uid = choices[next].clone();
    }

    fn proposed_speech(&self, window: &Window) -> Result<(SpeechSettings, KeyEdit), &'static str> {
        let settings = self.settings.as_ref().ok_or("Settings closed.")?;
        let speech = SpeechSettings::validated(
            &mac::editor_text(window, Editor::SpeechUrl),
            &settings.speech_model,
            &mac::editor_text(window, Editor::LanguageHint),
            settings.speech_device_uid.clone(),
            settings.lead_in_ms,
            self.preferences
                .speech
                .as_ref()
                .map_or(DEFAULT_EOT_TIMEOUT_MS, |s| s.settings.eot_timeout_ms),
        )?;
        let previous = self.preferences.speech.as_ref();
        let endpoint_changed =
            previous.is_some_and(|s| s.settings.endpoint_url != speech.endpoint_url);
        let raw_key = mac::editor_text(window, Editor::SpeechKey);
        let key_text = raw_key.trim();
        let key = if !key_text.is_empty() {
            reqwest::header::HeaderValue::from_str(key_text).map_err(
                |_| "Enter a speech API key that can be used in an authorization header.",
            )?;
            KeyEdit::Replace(key_text.to_owned())
        } else if settings.remove_speech_key {
            KeyEdit::Remove
        } else {
            if endpoint_changed && previous.is_some_and(|s| s.key_id.is_some()) {
                return Err(
                    "The speech URL changed. Enter a key for the new endpoint, or choose Remove.",
                );
            }
            KeyEdit::Keep
        };
        Ok((speech, key))
    }

    pub(super) fn save_speech(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (speech, key_edit) = match self.proposed_speech(window) {
            Ok(pair) => pair,
            Err(message) => {
                if let Some(settings) = &mut self.settings {
                    settings.speech_status = Some(Err(message));
                }
                return;
            }
        };

        let previous = self.preferences.speech.as_ref();
        let mut next = self.preferences.clone();
        let mut staged_key = None;
        let key_id = match key_edit {
            KeyEdit::Keep => previous.and_then(|s| s.key_id),
            KeyEdit::Remove => None,
            KeyEdit::Replace(key) => {
                let id = Uuid::new_v4();
                let key_ref = SpeechKeyRef::new(&speech, id);
                if let Err(message) = key_ref.store(&key) {
                    if let Some(settings) = &mut self.settings {
                        settings.speech_status = Some(Err(message));
                    }
                    return;
                }
                staged_key = Some(key_ref);
                Some(id)
            }
        };
        if let Some(previous) = previous
            && previous.key_id != key_id
            && let Some(old_key) = previous.key_ref()
        {
            next.retired_speech_keys.push(old_key);
        }
        next.speech = Some(SavedSpeech {
            settings: speech.clone(),
            key_id,
        });

        if next.save().is_err() {
            if let Some(key) = staged_key {
                key.remove();
            }
            if let Some(settings) = &mut self.settings {
                settings.speech_status = Some(Err(
                    "Couldn't save speech settings. Check Application Support permissions.",
                ));
            }
            return;
        }

        let had_retired = !next.retired_speech_keys.is_empty();
        next.retired_speech_keys.retain(|key| !key.remove());
        self.preferences = next;
        self.audio_pipeline.set_lead_in_ms(speech.lead_in_ms);
        if had_retired {
            self.queue_save(cx);
        }
        mac::set_editor_text(window, Editor::SpeechKey, "");
        if let Some(settings) = &mut self.settings {
            settings.remove_speech_key = false;
            settings.speech_status = Some(Ok("Speech settings saved.".to_owned()));
        }
        if self.session.is_some() {
            if self.audio_configured() {
                self.start_audio_monitoring();
            } else {
                self.cancel_audio_turn(None);
                audio::stop_tap();
                self.audio_pipeline.clear_buffer();
                self.capture_status = super::CaptureStatus::Unavailable;
            }
        }
    }

    pub(super) fn test_speech(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (speech, key_edit) = match self.proposed_speech(window) {
            Ok(pair) => pair,
            Err(message) => {
                if let Some(settings) = &mut self.settings {
                    settings.speech_status = Some(Err(message));
                }
                return;
            }
        };
        let key = match key_edit {
            KeyEdit::Keep => match &self.preferences.speech {
                Some(saved) => saved.read_key(),
                None => Ok(None),
            },
            KeyEdit::Remove => Ok(None),
            KeyEdit::Replace(key) => Ok(Some(key)),
        };
        let api_key = match key {
            Ok(Some(k)) => k,
            Ok(None) => {
                if let Some(settings) = &mut self.settings {
                    settings.speech_status =
                        Some(Err("Enter your Deepgram API key before testing."));
                }
                return;
            }
            Err(message) => {
                if let Some(settings) = &mut self.settings {
                    settings.speech_status = Some(Err(message));
                }
                return;
            }
        };

        let id = Uuid::new_v4();
        if let Some(settings) = &mut self.settings {
            settings.page = Page::SpeechTesting { id };
            settings.speech_status = None;
        }
        let (tx, rx) = async_channel::bounded(1);
        let network = self.runtime.spawn(async move {
            let outcome = flux::test_connection(speech, api_key)
                .await
                .map_err(flux::SpeechFailure::message);
            let _ = tx.try_send(outcome);
        });
        let ui = cx.spawn_in(window, async move |panel, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or(Err("Speech test ended unexpectedly."));
            let _ = panel.update(cx, |panel, cx| {
                if let Some(settings) = &mut panel.settings
                    && matches!(settings.page, Page::SpeechTesting { id: active } if active == id)
                {
                    settings.page = Page::Edit;
                    settings.speech_status = Some(result.map(|text| format!("Heard: \"{text}\"")));
                    panel.speech_test_work = None;
                    cx.notify();
                }
            });
        });
        self.speech_test_work = Some(Work { network, _ui: ui });
    }

    fn proposed_settings(&self, window: &Window) -> Result<Edit, &'static str> {
        let settings = AgentSettings::validated(
            &mac::editor_text(window, Editor::BaseUrl),
            &mac::editor_text(window, Editor::Model),
            &mac::editor_text(window, Editor::Prompt),
            &mac::editor_text(window, Editor::SessionHeader),
        )?;
        let previous = self.preferences.agent.as_ref();
        let endpoint_changed =
            previous.is_some_and(|saved| saved.settings.base_url != settings.base_url);
        let key_text = mac::editor_text(window, Editor::Key);
        let key_text = key_text.trim();
        let key = if !key_text.is_empty() {
            reqwest::header::HeaderValue::from_str(key_text).map_err(
                |_| "Enter an API key that can be used in an HTTP authorization header.",
            )?;
            KeyEdit::Replace(key_text.to_owned())
        } else if self
            .settings
            .as_ref()
            .is_some_and(|settings| settings.remove_key)
        {
            KeyEdit::Remove
        } else {
            if endpoint_changed && previous.is_some_and(|saved| saved.key_id.is_some()) {
                return Err(
                    "The URL changed. Enter a key for the new destination, or choose Remove to connect without a key.",
                );
            }
            KeyEdit::Keep
        };
        let isolation_changed =
            previous.is_some_and(|saved| saved.settings.session_header != settings.session_header);
        let new_session = self.session.is_some()
            && (endpoint_changed || isolation_changed || !matches!(key, KeyEdit::Keep));
        Ok(Edit {
            settings,
            key,
            new_session,
        })
    }

    pub(super) fn review_test(&mut self, window: &Window) {
        let proposed = self.proposed_settings(window);
        if let Some(settings) = &mut self.settings {
            settings.page = match proposed {
                Ok(edit) => Page::ReviewTest(edit),
                Err(message) => Page::Notice(message),
            };
        }
    }

    pub(super) fn review_save(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.settings.is_none() {
            return;
        }
        match self.proposed_settings(window) {
            Ok(edit) => {
                let review_destination = self
                    .preferences
                    .agent
                    .as_ref()
                    .is_none_or(|saved| saved.settings.base_url != edit.settings.base_url);
                if review_destination || edit.new_session {
                    self.settings.as_mut().unwrap().page = Page::ReviewSave(edit);
                } else {
                    self.save_agent(edit, window, cx);
                }
            }
            Err(message) => self.settings.as_mut().unwrap().page = Page::Notice(message),
        }
    }

    pub(super) fn apply_review(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(settings) = &mut self.settings
            && matches!(settings.page, Page::ReviewSave(_))
            && let Page::ReviewSave(edit) = std::mem::replace(&mut settings.page, Page::Edit)
        {
            self.save_agent(edit, window, cx);
        }
    }

    fn save_agent(&mut self, edit: Edit, window: &Window, cx: &mut Context<Self>) {
        let previous = self.preferences.agent.as_ref();
        let mut next = self.preferences.clone();
        let mut staged_key = None;
        let key_id = match edit.key {
            KeyEdit::Keep => previous.and_then(|saved| saved.key_id),
            KeyEdit::Remove => None,
            KeyEdit::Replace(key) => {
                let id = Uuid::new_v4();
                let key_ref = KeyRef::new(&edit.settings, id);
                if let Err(message) = key_ref.store(&key) {
                    self.settings.as_mut().unwrap().page = Page::Notice(message);
                    return;
                }
                staged_key = Some(key_ref);
                Some(id)
            }
        };
        if let Some(previous) = previous
            && previous.key_id != key_id
            && let Some(old_key) = previous.key_ref()
        {
            next.retired_keys.push(old_key);
        }
        next.agent = Some(SavedAgent {
            settings: edit.settings,
            key_id,
        });

        // Commit the new reference only after staging the new key. Keep a cleanup
        // record in the same commit, so removal can be retried if Keychain is locked.
        if next.save().is_err() {
            if let Some(key) = staged_key {
                key.remove();
            }
            self.settings.as_mut().unwrap().page = Page::Notice(
                "Couldn't save agent settings. Check that the app can write to Application Support, then retry.",
            );
            return;
        }

        let had_retired_keys = !next.retired_keys.is_empty();
        next.retired_keys.retain(|key| !key.remove());
        self.preferences = next;
        if had_retired_keys {
            self.queue_save(cx);
        }
        if edit.new_session {
            self.reset_chat(true, window);
        }
        self.close_settings(window);
        if !self.preferences.retired_keys.is_empty() {
            self.open_settings(window);
            self.settings.as_mut().unwrap().page = Page::Notice(
                "Settings saved, but Keychain couldn't remove a previous key. Unlock Keychain and save again to retry removal.",
            );
        }
    }

    pub(super) fn test_connection(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(settings) = &mut self.settings else {
            return;
        };
        if !matches!(settings.page, Page::ReviewTest(_)) {
            return;
        }
        let Page::ReviewTest(edit) = std::mem::replace(&mut settings.page, Page::Edit) else {
            unreachable!();
        };
        let destination = edit.settings.destination();
        let key = match edit.key {
            KeyEdit::Keep => match &self.preferences.agent {
                Some(saved) => saved.read_key(),
                None => Ok(None),
            },
            KeyEdit::Remove => Ok(None),
            KeyEdit::Replace(key) => Ok(Some(key)),
        };
        let api_key = match key {
            Ok(key) => key,
            Err(message) => {
                settings.page = Page::TestResult {
                    destination,
                    result: Err(message),
                };
                return;
            }
        };
        let id = Uuid::new_v4();
        settings.page = Page::Testing { id, destination };
        let request = Request {
            settings: edit.settings,
            api_key,
            session_id: id,
            history: Vec::new(),
            question: TEST_QUESTION.into(),
        };
        let (sender, outcome) = async_channel::bounded(1);
        let network = self.runtime.spawn(async move {
            let result = agent::stream(request, |_| {})
                .await
                .map_err(agent::Failure::message);
            let _ = sender.try_send(result);
        });
        let ui = cx.spawn_in(window, async move |panel, cx| {
            let result = outcome.recv().await.unwrap_or(Err(
                "The test ended before completion. Check the service and retry.",
            ));
            let _ = panel.update(cx, |panel, cx| {
                if let Some(settings) = &mut panel.settings
                    && let Page::Testing {
                        id: active_id,
                        destination,
                    } = &settings.page
                    && *active_id == id
                {
                    settings.page = Page::TestResult {
                        destination: destination.clone(),
                        result,
                    };
                    panel.test_work = None;
                    cx.notify();
                }
            });
        });
        self.test_work = Some(Work { network, _ui: ui });
    }
}
