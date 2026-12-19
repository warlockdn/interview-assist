use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{env, fs, io, path::PathBuf};

use crate::{
    agent::AgentSettings,
    audio::{ShortcutSettings, SpeechSettings},
    credentials::{KeyRef, SavedAgent, SavedSpeech, SpeechKeyRef},
};

pub const DEFAULT_WIDTH: f64 = 360.0;
pub const DEFAULT_HEIGHT: f64 = 240.0;
pub const MIN_WIDTH: f64 = 320.0;
pub const MIN_HEIGHT: f64 = 200.0;
pub const MAX_OPACITY: u8 = 100;
pub const MIN_FONT_SIZE: u8 = 12;
pub const MAX_FONT_SIZE: u8 = 20;
const DEFAULT_FONT_SIZE: u8 = 14;
const SCREEN_MARGIN: f64 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Frame {
    pub fn initial(usable: Self) -> Self {
        let mut frame = Self {
            x: usable.x,
            y: usable.y,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
        }
        .clamped(usable);

        frame.x += (usable.width - frame.width - SCREEN_MARGIN).max(0.0);
        frame.y += (usable.height - frame.height).min(SCREEN_MARGIN);
        frame
    }

    pub fn clamped(self, usable: Self) -> Self {
        let width = self.width.clamp(MIN_WIDTH.min(usable.width), usable.width);
        let height = self
            .height
            .clamp(MIN_HEIGHT.min(usable.height), usable.height);
        Self {
            x: self.x.clamp(usable.x, usable.x + (usable.width - width)),
            y: self.y.clamp(usable.y, usable.y + (usable.height - height)),
            width,
            height,
        }
    }

    fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width >= MIN_WIDTH
            && self.height >= MIN_HEIGHT
    }
}

#[derive(Clone, Serialize)]
pub struct Preferences {
    pub display: u32,
    pub expanded: Option<Frame>,
    pub backdrop_opacity: u8,
    pub font_size: u8,
    pub stealth: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<SavedAgent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub retired_keys: Vec<KeyRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speech: Option<SavedSpeech>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub retired_speech_keys: Vec<SpeechKeyRef>,
    pub shortcut: ShortcutSettings,
    pub audio_disclosure_accepted: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            display: 0,
            expanded: None,
            backdrop_opacity: 0,
            font_size: DEFAULT_FONT_SIZE,
            stealth: true,
            agent: None,
            retired_keys: Vec::new(),
            speech: None,
            retired_speech_keys: Vec::new(),
            shortcut: ShortcutSettings::default(),
            audio_disclosure_accepted: false,
        }
    }
}

impl Preferences {
    pub fn load() -> Self {
        Self::directory()
            .and_then(|directory| fs::read_to_string(directory.join("preferences.json")))
            .ok()
            .and_then(|json| Self::from_json(&json))
            .unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        let directory = Self::directory()?;
        fs::create_dir_all(&directory)?;
        let mut temp = tempfile::NamedTempFile::new_in(&directory)?;
        serde_json::to_writer_pretty(temp.as_file_mut(), self)?;
        temp.as_file().sync_all()?;
        temp.persist(directory.join("preferences.json"))?;
        Ok(())
    }

    fn directory() -> io::Result<PathBuf> {
        let home = env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is unavailable"))?;
        Ok(PathBuf::from(home).join("Library/Application Support/Interview Assist"))
    }

    fn from_json(json: &str) -> Option<Self> {
        let fields: Value = serde_json::from_str(json).ok()?;
        let display = fields["display"].as_u64().and_then(|id| id.try_into().ok());
        let expanded = serde_json::from_value(fields["expanded"].clone())
            .ok()
            .filter(Frame::is_valid);
        // Older preferences stored opacity for the colored theme.
        let backdrop_opacity = fields["backdrop_opacity"]
            .as_u64()
            .and_then(|opacity| u8::try_from(opacity).ok())
            .filter(|opacity| *opacity <= MAX_OPACITY);
        let font_size = fields["font_size"]
            .as_u64()
            .and_then(|size| u8::try_from(size).ok())
            .filter(|size| (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(size));

        Some(Self {
            display: display.unwrap_or_default(),
            expanded,
            backdrop_opacity: backdrop_opacity.unwrap_or_default(),
            font_size: font_size.unwrap_or(DEFAULT_FONT_SIZE),
            stealth: fields["stealth"].as_bool().unwrap_or(true),
            agent: serde_json::from_value::<SavedAgent>(fields["agent"].clone())
                .ok()
                .and_then(|saved| {
                    let settings = &saved.settings;
                    let validated = AgentSettings::validated(
                        &settings.base_url,
                        &settings.model,
                        &settings.system_prompt,
                        settings.session_header.as_deref().unwrap_or_default(),
                    )
                    .ok()?;
                    (validated == *settings).then_some(saved)
                }),
            retired_keys: serde_json::from_value(fields["retired_keys"].clone())
                .unwrap_or_default(),
            speech: serde_json::from_value::<SavedSpeech>(fields["speech"].clone())
                .ok()
                .and_then(|saved| {
                    let s = &saved.settings;
                    let validated = SpeechSettings::validated(
                        &s.endpoint_url,
                        &s.model,
                        s.language_hint.as_deref().unwrap_or_default(),
                        s.device_uid.clone(),
                        s.lead_in_ms,
                        s.eot_timeout_ms,
                    )
                    .ok()?;
                    (validated == *s).then_some(saved)
                }),
            retired_speech_keys: serde_json::from_value(fields["retired_speech_keys"].clone())
                .unwrap_or_default(),
            shortcut: serde_json::from_value::<ShortcutSettings>(fields["shortcut"].clone())
                .ok()
                .map(ShortcutSettings::validated)
                .unwrap_or_default(),
            audio_disclosure_accepted: fields["audio_disclosure_accepted"]
                .as_bool()
                .unwrap_or(false),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_uses_global_screen_coordinates_and_clamps_to_usable_area() {
        let usable = Frame {
            x: -1280.0,
            y: 24.0,
            width: 1280.0,
            height: 740.0,
        };
        assert_eq!(
            Frame::initial(usable),
            Frame {
                x: -384.0,
                y: 48.0,
                width: DEFAULT_WIDTH,
                height: DEFAULT_HEIGHT,
            }
        );

        let disconnected = Frame {
            x: 2600.0,
            y: -800.0,
            width: 800.0,
            height: 1000.0,
        };
        assert_eq!(
            disconnected.clamped(usable),
            Frame {
                x: -800.0,
                y: 24.0,
                width: 800.0,
                height: 740.0,
            }
        );
    }

    #[test]
    fn invalid_saved_fields_fall_back_independently() {
        let prefs = Preferences::from_json(
            r#"{"display": -1, "expanded": {"x": 0, "y": 8, "width": 360, "height": 40},
                "backdrop_opacity": 35, "font_size": "huge"}"#,
        )
        .unwrap();

        assert_eq!(prefs.display, 0);
        assert_eq!(prefs.expanded, None);
        assert_eq!(prefs.backdrop_opacity, 35);
        assert_eq!(prefs.font_size, DEFAULT_FONT_SIZE);
    }

    #[test]
    fn legacy_opacity_keeps_the_new_backdrop_transparent() {
        let prefs = Preferences::from_json(r#"{"opacity": 85, "font_size": 16}"#).unwrap();

        assert_eq!(prefs.backdrop_opacity, 0);
        assert_eq!(prefs.font_size, 16);
    }
}
