use serde::{Deserialize, Deserializer, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

pub const DEFAULT_VOLUME: f64 = 0.45;
pub const DEFAULT_TONE_HZ: f64 = 6500.0;
pub const DEFAULT_TIMER_MINUTES: u32 = 0;
pub const MIN_TONE_HZ: f64 = 400.0;
pub const MAX_TONE_HZ: f64 = 16000.0;
pub const MAX_TIMER_MINUTES: u32 = 240;
pub const MIN_WINDOW_WIDTH: u32 = 320;
pub const MIN_WINDOW_HEIGHT: u32 = 320;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    #[default]
    Brown,
    Pink,
    Warm,
    Rain,
}

impl Preset {
    pub fn as_u8(self) -> u8 {
        match self {
            Preset::Brown => 0,
            Preset::Pink => 1,
            Preset::Warm => 2,
            Preset::Rain => 3,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Preset::Brown,
            1 => Preset::Pink,
            2 => Preset::Warm,
            3 => Preset::Rain,
            _ => Preset::Brown,
        }
    }

    pub fn parse_lossy(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "brown" => Some(Preset::Brown),
            "pink" => Some(Preset::Pink),
            "warm" => Some(Preset::Warm),
            "rain" => Some(Preset::Rain),
            _ => None,
        }
    }
}

fn deserialize_preset_lossy<'de, D>(deserializer: D) -> Result<Preset, D::Error>
where
    D: Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    Ok(val
        .as_str()
        .and_then(Preset::parse_lossy)
        .unwrap_or(Preset::Brown))
}

fn deserialize_f64_lossy<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    Ok(val.as_f64().unwrap_or(f64::NAN))
}

fn deserialize_u32_lossy<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    if let Some(u) = val.as_u64() {
        Ok(u.min(u32::MAX as u64) as u32)
    } else if let Some(i) = val.as_i64() {
        Ok(i.clamp(0, u32::MAX as i64) as u32)
    } else if let Some(f) = val.as_f64() {
        if f.is_finite() {
            Ok(f.round().clamp(0.0, u32::MAX as f64) as u32)
        } else {
            Ok(0)
        }
    } else {
        Ok(0)
    }
}

fn deserialize_bool_true_lossy<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    Ok(val.as_bool().unwrap_or(true))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
}

impl WindowBounds {
    pub fn sanitize_value(raw: &serde_json::Value) -> Option<Self> {
        let obj = raw.as_object()?;
        let parse_coord = |key: &str| -> Option<i64> {
            let v = obj.get(key)?;
            if v.is_boolean() {
                return None;
            }
            let f = v.as_f64()?;
            if !f.is_finite() {
                return None;
            }
            Some(f.round() as i64)
        };

        let x = parse_coord("x")?;
        let y = parse_coord("y")?;
        let width = parse_coord("width")?;
        let height = parse_coord("height")?;

        if x <= -20_000
            || y <= -20_000
            || width < 100
            || height < 100
            || width > 10_000
            || height > 10_000
        {
            return None;
        }

        let x_i32 = i32::try_from(x).ok()?;
        let y_i32 = i32::try_from(y).ok()?;
        let maximized = obj
            .get("maximized")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        Some(WindowBounds {
            x: x_i32,
            y: y_i32,
            width: (width as u32).max(MIN_WINDOW_WIDTH),
            height: (height as u32).max(MIN_WINDOW_HEIGHT),
            maximized,
        })
    }

    pub fn sanitized(&self) -> Option<Self> {
        if self.x <= -20_000
            || self.y <= -20_000
            || self.width < 100
            || self.height < 100
            || self.width > 10_000
            || self.height > 10_000
        {
            return None;
        }
        Some(WindowBounds {
            x: self.x,
            y: self.y,
            width: self.width.max(MIN_WINDOW_WIDTH),
            height: self.height.max(MIN_WINDOW_HEIGHT),
            maximized: self.maximized,
        })
    }
}

fn deserialize_window_lossy<'de, D>(deserializer: D) -> Result<Option<WindowBounds>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    Ok(WindowBounds::sanitize_value(&val))
}

fn default_volume() -> f64 {
    DEFAULT_VOLUME
}

fn default_tone_hz() -> f64 {
    DEFAULT_TONE_HZ
}

fn default_fade_out() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    #[serde(deserialize_with = "deserialize_preset_lossy")]
    pub preset: Preset,
    #[serde(deserialize_with = "deserialize_f64_lossy", default = "default_volume")]
    pub volume: f64,
    #[serde(deserialize_with = "deserialize_f64_lossy", default = "default_tone_hz")]
    pub tone_hz: f64,
    #[serde(deserialize_with = "deserialize_u32_lossy")]
    pub timer_minutes: u32,
    #[serde(deserialize_with = "deserialize_bool_true_lossy", default = "default_fade_out")]
    pub fade_out_on_timer: bool,
    #[serde(deserialize_with = "deserialize_window_lossy")]
    pub window: Option<WindowBounds>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            preset: Preset::Brown,
            volume: DEFAULT_VOLUME,
            tone_hz: DEFAULT_TONE_HZ,
            timer_minutes: DEFAULT_TIMER_MINUTES,
            fade_out_on_timer: true,
            window: None,
        }
    }
}

impl Settings {
    pub fn sanitize(&mut self) {
        self.volume = sanitize_volume(self.volume);
        self.tone_hz = sanitize_tone_hz(self.tone_hz);
        self.timer_minutes = sanitize_timer_minutes(self.timer_minutes);
        self.window = self.window.as_ref().and_then(WindowBounds::sanitized);
    }

    pub fn sanitized(mut self) -> Self {
        self.sanitize();
        self
    }
}

pub fn sanitize_volume(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        DEFAULT_VOLUME
    }
}

pub fn sanitize_tone_hz(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(MIN_TONE_HZ, MAX_TONE_HZ)
    } else {
        DEFAULT_TONE_HZ
    }
}

pub fn sanitize_timer_minutes(v: u32) -> u32 {
    v.min(MAX_TIMER_MINUTES)
}

pub fn resolve_settings_path() -> PathBuf {
    if let Ok(override_dir) = std::env::var("FOCUSNOISE_SETTINGS_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            let dir = PathBuf::from(trimmed);
            let _ = fs::create_dir_all(&dir);
            return dir.join("settings.json");
        }
    }

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(app_dir) = exe_path.parent() {
            if is_dir_writable(app_dir) {
                return app_dir.join("settings.json");
            }
        }
    }

    if let Ok(appdata) = std::env::var("APPDATA") {
        let dir = PathBuf::from(appdata).join("FocusNoise");
        let _ = fs::create_dir_all(&dir);
        return dir.join("settings.json");
    }

    PathBuf::from("settings.json")
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".focusnoise-write-probe-{}.tmp", std::process::id()));
    match File::options()
        .create_new(true)
        .write(true)
        .open(&probe)
    {
        Ok(f) => {
            drop(f);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub fn load_settings(path: &Path) -> Settings {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(_) => return Settings::default(),
    };
    let mut parsed: Settings = serde_json::from_str(&raw).unwrap_or_default();
    parsed.sanitize();
    parsed
}

pub fn save_settings_atomic(path: &Path, settings: &Settings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let clean = settings.clone().sanitized();
    let json = serde_json::to_vec_pretty(&clean)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let tmp_path = path.with_extension("json.tmp");
    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(&json)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
    }

    // Retry rename briefly to tolerate transient Windows Defender / indexer locks.
    let mut last_err = None;
    for attempt in 0..5 {
        match fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(err) => {
                let code = err.raw_os_error();
                let transient = matches!(code, Some(5) | Some(32) | Some(33));
                last_err = Some(err);
                if transient && attempt < 4 {
                    thread::sleep(Duration::from_millis(15));
                    continue;
                }
                break;
            }
        }
    }

    let _ = fs::remove_file(&tmp_path);
    Err(last_err.unwrap_or_else(|| std::io::Error::other("failed to replace settings file")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn roundtrip_existing_settings_format_with_negative_x() {
        let raw = r#"{
  "preset": "brown",
  "volume": 0.8,
  "toneHz": 2300.0,
  "timerMinutes": 0,
  "fadeOutOnTimer": true,
  "window": {
    "x": -570,
    "y": 247,
    "width": 517,
    "height": 611,
    "maximized": false
  }
}"#;
        let parsed: Settings = serde_json::from_str::<Settings>(raw).unwrap().sanitized();
        assert_eq!(parsed.preset, Preset::Brown);
        assert!((parsed.volume - 0.8).abs() < 1e-12);
        assert!((parsed.tone_hz - 2300.0).abs() < 1e-12);
        assert_eq!(parsed.timer_minutes, 0);
        assert!(parsed.fade_out_on_timer);
        assert_eq!(
            parsed.window,
            Some(WindowBounds {
                x: -570,
                y: 247,
                width: 517,
                height: 611,
                maximized: false,
            })
        );

        let serialized = serde_json::to_string_pretty(&parsed).unwrap();
        let reparsed: Settings = serde_json::from_str::<Settings>(&serialized).unwrap().sanitized();
        assert_eq!(parsed, reparsed);
        assert!(serialized.contains("\"toneHz\""));
        assert!(serialized.contains("\"timerMinutes\""));
        assert!(serialized.contains("\"fadeOutOnTimer\""));
    }

    #[test]
    fn corrupt_and_out_of_range_values_sanitize_safely() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("settings.json");

        fs::write(&path, "{broken json").unwrap();
        assert_eq!(load_settings(&path), Settings::default());

        let weird = r#"{
  "preset": "invalid_preset",
  "volume": 99.0,
  "toneHz": 50.0,
  "timerMinutes": 999,
  "fadeOutOnTimer": false,
  "unknownExtra": "ignored",
  "window": {
    "x": -32000,
    "y": -32000,
    "width": 500,
    "height": 600
  }
}"#;
        fs::write(&path, weird).unwrap();
        let s = load_settings(&path);
        assert_eq!(s.preset, Preset::Brown);
        assert_eq!(s.volume, 1.0);
        assert_eq!(s.tone_hz, 400.0);
        assert_eq!(s.timer_minutes, 240);
        assert!(!s.fade_out_on_timer);
        assert_eq!(s.window, None);

        let small_window = r#"{
  "volume": -0.5,
  "toneHz": 50000.0,
  "window": {
    "x": 100,
    "y": 100,
    "width": 200,
    "height": 180
  }
}"#;
        fs::write(&path, small_window).unwrap();
        let s2 = load_settings(&path);
        assert_eq!(s2.volume, 0.0);
        assert_eq!(s2.tone_hz, 16000.0);
        assert_eq!(
            s2.window,
            Some(WindowBounds {
                x: 100,
                y: 100,
                width: 320,
                height: 320,
                maximized: false,
            })
        );
    }

    #[test]
    fn atomic_write_creates_and_overwrites_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("settings.json");

        let mut s = Settings::default();
        s.preset = Preset::Rain;
        s.volume = 0.72;
        s.window = Some(WindowBounds {
            x: -570,
            y: 247,
            width: 517,
            height: 611,
            maximized: false,
        });
        save_settings_atomic(&path, &s).unwrap();
        assert_eq!(load_settings(&path), s);
        assert!(!path.with_extension("json.tmp").exists());

        s.preset = Preset::Warm;
        s.volume = 0.35;
        save_settings_atomic(&path, &s).unwrap();
        assert_eq!(load_settings(&path), s);
        assert!(!path.with_extension("json.tmp").exists());
    }
}
