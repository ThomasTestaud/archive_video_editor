//! User settings, stored as a TOML file next to the application so that they
//! travel with it.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::scan::DEFAULT_VIDEO_EXTENSIONS;

/// Name of the settings file, looked for next to the application.
pub const FILE_NAME: &str = "archive_video_editor.toml";

/// The settings file written when none exists. It documents every setting, and
/// a test checks that it matches [`Config::default`].
pub const DEFAULT_TOML: &str = r##"# Archive Video Editor settings.
# The editor reloads this file whenever it changes. Delete it to get the defaults back.

[theme]
# Colors as "#RRGGBB". The default palette is "cinnamon".
background = "#1A110C"  # window background
text       = "#EAD7C3"  # main characters
dim        = "#7A5A45"  # borders, hints, trimmed-out parts of the bar
accent     = "#E07B39"  # trim handles, playhead, hovered buttons
alert      = "#FF5F4A"  # excluded, missing or unreadable clips, errors
letterbox  = "#000000"  # around the video, and the whole screen in fullscreen

[ui]
font_size = 16.0

[playback]
# Hardware decoding (VideoToolbox on macOS) helps with heavy 4K videos but
# makes seeking slower, so it is off by default.
hardware_decoding = false
# Largest picture used for playback, given as the height of a 16:9 frame:
# 1080 = Full HD, 2160 = 4K. Bigger videos are scaled down (saves CPU).
max_resolution = 1080
# Volume at start-up, from 0.0 to 1.0.
volume = 1.0

[scan]
# File extensions treated as videos when scanning a project folder.
video_extensions = [
    "3g2", "3gp", "asf", "avi", "dif", "divx", "dv", "f4v", "flv", "m2t", "m2ts", "m2v", "m4v",
    "mjpeg", "mjpg", "mkv", "mod", "mov", "mp4", "mpe", "mpeg", "mpg", "mts", "mxf", "ogm", "ogv",
    "qt", "rm", "rmvb", "tod", "ts", "vob", "webm", "wmv", "xvid",
]
"##;

/// All settings. Missing values take their default.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub theme: Theme,
    pub ui: UiConfig,
    pub playback: PlaybackConfig,
    pub scan: ScanConfig,
}

/// Colors of the interface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    /// Window background.
    pub background: Color,
    /// Main characters.
    pub text: Color,
    /// Secondary characters: borders, hints, trimmed-out parts of the bar.
    pub dim: Color,
    /// Highlights: trim handles, playhead, hovered buttons.
    pub accent: Color,
    /// Warnings: excluded, missing or unreadable clips, errors.
    pub alert: Color,
    /// Around the video, and the whole screen in fullscreen.
    pub letterbox: Color,
}

impl Default for Theme {
    /// The "cinnamon" palette.
    fn default() -> Self {
        Self {
            background: Color::rgb(0x1A, 0x11, 0x0C),
            text: Color::rgb(0xEA, 0xD7, 0xC3),
            dim: Color::rgb(0x7A, 0x5A, 0x45),
            accent: Color::rgb(0xE0, 0x7B, 0x39),
            alert: Color::rgb(0xFF, 0x5F, 0x4A),
            letterbox: Color::rgb(0, 0, 0),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    pub font_size: f32,
}

impl UiConfig {
    const FONT_SIZES: std::ops::RangeInclusive<f32> = 8.0..=48.0;

    /// The font size, kept within a usable range.
    pub fn font_size(&self) -> f32 {
        self.font_size
            .clamp(*Self::FONT_SIZES.start(), *Self::FONT_SIZES.end())
    }
}

impl Default for UiConfig {
    fn default() -> Self {
        Self { font_size: 16.0 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlaybackConfig {
    pub hardware_decoding: bool,
    pub max_resolution: u32,
    pub volume: f32,
}

impl Default for PlaybackConfig {
    fn default() -> Self {
        Self {
            hardware_decoding: false,
            max_resolution: 1080,
            volume: 1.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScanConfig {
    pub video_extensions: Vec<String>,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            video_extensions: DEFAULT_VIDEO_EXTENSIONS
                .iter()
                .map(|ext| ext.to_string())
                .collect(),
        }
    }
}

/// Why the settings could not be used.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read { path: String, source: io::Error },
    #[error("invalid settings in {path}: {message}")]
    Invalid { path: String, message: String },
}

impl Config {
    /// Parses settings written in TOML.
    pub fn from_toml(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|error| error.message().to_string())
    }

    /// Reads the settings file. When it does not exist, the documented default
    /// file is written there (if possible) and the defaults are returned.
    pub fn load_or_create(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::from_toml(&text).map_err(|message| ConfigError::Invalid {
                path: path.display().to_string(),
                message,
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Err(error) = fs::write(path, DEFAULT_TOML) {
                    log::info!(
                        "could not write default settings to {}: {error}",
                        path.display()
                    );
                }
                Ok(Self::default())
            }
            Err(source) => Err(ConfigError::Read {
                path: path.display().to_string(),
                source,
            }),
        }
    }
}

/// An opaque color, written `#RRGGBB` (or `#RGB`) in the settings file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// A color that is not written `#RRGGBB` or `#RGB`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid color `{0}`: expected \"#RRGGBB\", for example \"#E07B39\"")]
pub struct ColorError(String);

impl FromStr for Color {
    type Err = ColorError;

    fn from_str(text: &str) -> Result<Self, ColorError> {
        let invalid = || ColorError(text.to_string());
        let hex = text.trim().strip_prefix('#').ok_or_else(invalid)?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let channel = |digits: &str| u8::from_str_radix(digits, 16).map_err(|_| invalid());
        match hex.len() {
            6 => Ok(Self::rgb(
                channel(&hex[0..2])?,
                channel(&hex[2..4])?,
                channel(&hex[4..6])?,
            )),
            // "#abc" is "#aabbcc".
            3 => {
                let double = |i: usize| channel(&hex[i..=i]).map(|v| v * 17);
                Ok(Self::rgb(double(0)?, double(1)?, double(2)?))
            }
            _ => Err(invalid()),
        }
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }
}

impl TryFrom<String> for Color {
    type Error = ColorError;

    fn try_from(text: String) -> Result<Self, ColorError> {
        text.parse()
    }
}

impl From<Color> for String {
    fn from(color: Color) -> String {
        color.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_default_file_matches_the_defaults() {
        assert_eq!(Config::from_toml(DEFAULT_TOML).unwrap(), Config::default());
    }

    #[test]
    fn missing_values_take_their_default() {
        let config = Config::from_toml("[theme]\nbackground = \"#000000\"\n").unwrap();
        assert_eq!(config.theme.background, Color::rgb(0, 0, 0));
        assert_eq!(config.theme.text, Theme::default().text);
        assert_eq!(config.ui, UiConfig::default());
        assert_eq!(Config::from_toml("").unwrap(), Config::default());
    }

    #[test]
    fn typos_are_reported() {
        let error = Config::from_toml("[theme]\nbackgroud = \"#000000\"\n").unwrap_err();
        assert!(error.contains("backgroud"), "{error}");
    }

    #[test]
    fn bad_colors_are_reported() {
        let error = Config::from_toml("[theme]\ntext = \"green\"\n").unwrap_err();
        assert!(error.contains("invalid color `green`"), "{error}");
    }

    #[test]
    fn parses_and_prints_colors() {
        assert_eq!("#E07B39".parse(), Ok(Color::rgb(0xE0, 0x7B, 0x39)));
        assert_eq!("#e07b39".parse(), Ok(Color::rgb(0xE0, 0x7B, 0x39)));
        assert_eq!(" #fa0 ".parse(), Ok(Color::rgb(0xFF, 0xAA, 0x00)));
        assert_eq!(Color::rgb(1, 0xAB, 255).to_string(), "#01ABFF");
        for bad in [
            "",
            "#",
            "E07B39",
            "#E07B3",
            "#E07B39FF",
            "#GG0000",
            "#+1+1+1",
        ] {
            assert!(bad.parse::<Color>().is_err(), "`{bad}` should be rejected");
        }
    }

    #[test]
    fn font_size_is_kept_usable() {
        assert_eq!(UiConfig { font_size: 2.0 }.font_size(), 8.0);
        assert_eq!(UiConfig { font_size: 100.0 }.font_size(), 48.0);
        assert_eq!(UiConfig { font_size: 14.0 }.font_size(), 14.0);
    }

    #[test]
    fn creates_the_documented_file_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        assert_eq!(Config::load_or_create(&path).unwrap(), Config::default());
        assert_eq!(fs::read_to_string(&path).unwrap(), DEFAULT_TOML);

        fs::write(&path, "[ui]\nfont_size = 20.0\n").unwrap();
        assert_eq!(Config::load_or_create(&path).unwrap().ui.font_size, 20.0);

        fs::write(&path, "[ui]\nfont_size = \"big\"\n").unwrap();
        assert!(matches!(
            Config::load_or_create(&path),
            Err(ConfigError::Invalid { .. })
        ));
    }
}
