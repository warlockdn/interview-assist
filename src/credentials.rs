use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{agent::AgentSettings, audio::SpeechSettings};

const SERVICE: &str = "Interview Assist Agent";
const SPEECH_SERVICE: &str = "Interview Assist Speech";
const ITEM_NOT_FOUND: i32 = -25300;

#[derive(Clone, Serialize, Deserialize)]
pub struct SavedAgent {
    pub settings: AgentSettings,
    pub key_id: Option<Uuid>,
}

impl SavedAgent {
    pub fn key_ref(&self) -> Option<KeyRef> {
        self.key_id.map(|id| KeyRef::new(&self.settings, id))
    }

    pub fn read_key(&self) -> Result<Option<String>, &'static str> {
        self.key_ref().map(|key| key.read()).transpose()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct KeyRef {
    // Include the complete destination in the Keychain account. Even a settings
    // file edited outside the app cannot reuse the reference at another URL.
    account: String,
}

impl KeyRef {
    pub fn new(settings: &AgentSettings, id: Uuid) -> Self {
        Self {
            account: format!("{id} @ {}", settings.destination()),
        }
    }

    pub fn store(&self, key: &str) -> Result<(), &'static str> {
        set_generic_password(SERVICE, &self.account, key.as_bytes()).map_err(
            |_| "Couldn't save the API key in macOS Keychain. Unlock Keychain and try again.",
        )
    }

    fn read(&self) -> Result<String, &'static str> {
        get_generic_password(SERVICE, &self.account)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|key| !key.is_empty())
            .ok_or("Couldn't read the saved API key. Unlock Keychain or replace or remove the key in Settings → Agent.")
    }

    pub fn remove(&self) -> bool {
        match delete_generic_password(SERVICE, &self.account) {
            Ok(()) => true,
            Err(error) => error.code() == ITEM_NOT_FOUND,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SavedSpeech {
    pub settings: SpeechSettings,
    pub key_id: Option<Uuid>,
}

impl SavedSpeech {
    pub fn key_ref(&self) -> Option<SpeechKeyRef> {
        self.key_id
            .map(|id| SpeechKeyRef::new(&self.settings, id))
    }

    pub fn read_key(&self) -> Result<Option<String>, &'static str> {
        self.key_ref().map(|key| key.read()).transpose()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SpeechKeyRef {
    account: String,
}

impl SpeechKeyRef {
    pub fn new(settings: &SpeechSettings, id: Uuid) -> Self {
        Self {
            account: format!("{id} @ {}", settings.endpoint_url),
        }
    }

    pub fn store(&self, key: &str) -> Result<(), &'static str> {
        set_generic_password(SPEECH_SERVICE, &self.account, key.as_bytes()).map_err(
            |_| "Couldn't save the speech key in macOS Keychain. Unlock Keychain and try again.",
        )
    }

    fn read(&self) -> Result<String, &'static str> {
        get_generic_password(SPEECH_SERVICE, &self.account)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|key| !key.is_empty())
            .ok_or("Couldn't read the saved speech key. Unlock Keychain or replace or remove the key in Settings → Speech.")
    }

    pub fn remove(&self) -> bool {
        match delete_generic_password(SPEECH_SERVICE, &self.account) {
            Ok(()) => true,
            Err(error) => error.code() == ITEM_NOT_FOUND,
        }
    }
}
