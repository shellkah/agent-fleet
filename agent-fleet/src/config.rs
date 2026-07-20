//! TOML configuration at `~/.config/agent-fleet/config.toml`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::Context;
use fleet_core::{Millis, Thresholds};
use serde::{Deserialize, Serialize};

/// Parse a humantime-shaped duration into milliseconds.
///
/// Accepts `500ms`, `30s`, `5m`, `2h`, and a bare number meaning seconds.
/// Returns `None` on anything else so the caller can fall back to the default
/// — a typo in the config must cost fidelity, never startup.
fn parse_duration_ms(s: &str) -> Option<Millis> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let digits = s.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = s[digits.len()..].to_ascii_lowercase();
    let n: Millis = digits.trim().parse().ok()?;
    let mult: Millis = match unit.as_str() {
        "ms" => 1,
        "s" | "" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        _ => return None,
    };
    n.checked_mul(mult)
}

/// Pure so the XDG rules can be tested without mutating the environment.
/// A relative `XDG_CONFIG_HOME` is ignored, as the spec requires.
fn config_dir_from(xdg: Option<OsString>, home: Option<OsString>) -> PathBuf {
    if let Some(x) = xdg {
        let p = PathBuf::from(x);
        if p.is_absolute() {
            return p;
        }
    }
    match home {
        Some(h) => PathBuf::from(h).join(".config"),
        None => PathBuf::from(".config"),
    }
}

fn config_dir() -> PathBuf {
    config_dir_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Left,
    Right,
}

/// Every struct here carries `#[serde(default)]`, so a partial file fills the
/// rest from the defaults and an unknown key is simply ignored. `~/.claude` is
/// not the only schema that drifts.
///
/// `Config` **derives** `Default` — each of its three fields already has one,
/// so a hand-written impl would be exactly what `clippy::derivable_impls`
/// rejects under `-D warnings`. The three field structs below cannot derive
/// it, because their defaults are `Edge::Right`, `320.0`, `"30s"` and so on
/// rather than zeroes and empty strings.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub panel: PanelCfg,
    pub alert: AlertCfg,
    pub focus: FocusCfg,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelCfg {
    pub edge: Edge,
    pub offset_x: f32,
    pub offset_y: f32,
    pub width: f32,
    pub always_on_top: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertCfg {
    pub escalate_after: String,
    pub renotify_after: String,
    pub stall_after: String,
    pub sound: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct FocusCfg {
    pub prefer: Vec<String>,
}

impl Default for PanelCfg {
    fn default() -> Self {
        PanelCfg {
            edge: Edge::Right,
            offset_x: 12.0,
            offset_y: 120.0,
            width: 320.0,
            always_on_top: true,
        }
    }
}

impl Default for AlertCfg {
    fn default() -> Self {
        AlertCfg {
            escalate_after: "30s".to_string(),
            renotify_after: "5m".to_string(),
            stall_after: "3m".to_string(),
            sound: false,
        }
    }
}

impl Default for FocusCfg {
    fn default() -> Self {
        FocusCfg {
            prefer: vec!["konsole".to_string(), "x11".to_string()],
        }
    }
}

impl Config {
    /// Never fails. A missing, unreadable or malformed file yields the
    /// defaults — refusing to start over a typo would be the worse bug.
    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        self.save_to(&Self::path())
    }

    /// Writes via temp-file-and-rename so a crash mid-write cannot leave a
    /// half-written config behind.
    fn save_to(&self, path: &Path) -> anyhow::Result<()> {
        let dir = path
            .parent()
            .context("config path has no parent directory")?;
        std::fs::create_dir_all(dir)?;
        let body = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Convert the human-readable durations into what the core consumes. Any
    /// value that will not parse falls back to that field's default.
    pub fn thresholds(&self) -> Thresholds {
        let d = Thresholds::default();
        Thresholds {
            stall_after: parse_duration_ms(&self.alert.stall_after).unwrap_or(d.stall_after),
            escalate_after: parse_duration_ms(&self.alert.escalate_after)
                .unwrap_or(d.escalate_after),
            renotify_after: parse_duration_ms(&self.alert.renotify_after)
                .unwrap_or(d.renotify_after),
        }
    }

    /// `$XDG_CONFIG_HOME/agent-fleet/config.toml`, else
    /// `$HOME/.config/agent-fleet/config.toml`.
    pub fn path() -> PathBuf {
        config_dir().join("agent-fleet").join("config.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_parse_every_unit_the_design_uses() {
        assert_eq!(parse_duration_ms("30s"), Some(30_000));
        assert_eq!(parse_duration_ms("5m"), Some(300_000));
        assert_eq!(parse_duration_ms("3m"), Some(180_000));
        assert_eq!(parse_duration_ms("500ms"), Some(500));
        assert_eq!(parse_duration_ms("2h"), Some(7_200_000));
        assert_eq!(parse_duration_ms("0s"), Some(0));
    }

    #[test]
    fn durations_are_forgiving_about_whitespace_and_case() {
        assert_eq!(parse_duration_ms("  45s  "), Some(45_000));
        assert_eq!(parse_duration_ms("30S"), Some(30_000));
        assert_eq!(
            parse_duration_ms("120"),
            Some(120_000),
            "a bare number is seconds"
        );
    }

    #[test]
    fn a_junk_duration_returns_none_rather_than_panicking() {
        assert_eq!(parse_duration_ms(""), None);
        assert_eq!(parse_duration_ms("   "), None);
        assert_eq!(parse_duration_ms("soon"), None);
        assert_eq!(parse_duration_ms("-5s"), None);
        assert_eq!(parse_duration_ms("3.5m"), None);
        assert_eq!(parse_duration_ms("30 minutes"), None);
        assert_eq!(parse_duration_ms("s"), None);
    }

    #[test]
    fn an_absolute_xdg_config_home_wins() {
        let d = config_dir_from(Some("/xdg".into()), Some("/home/u".into()));
        assert_eq!(d, PathBuf::from("/xdg"));
    }

    #[test]
    fn a_relative_xdg_config_home_is_ignored_as_the_xdg_spec_requires() {
        let d = config_dir_from(Some("relative/path".into()), Some("/home/u".into()));
        assert_eq!(d, PathBuf::from("/home/u/.config"));
    }

    #[test]
    fn home_is_the_fallback_and_a_missing_home_never_panics() {
        assert_eq!(
            config_dir_from(None, Some("/home/u".into())),
            PathBuf::from("/home/u/.config")
        );
        assert_eq!(config_dir_from(None, None), PathBuf::from(".config"));
    }

    #[test]
    fn the_config_path_lands_under_agent_fleet() {
        let p = Config::path();
        assert!(
            p.ends_with("agent-fleet/config.toml"),
            "got {}",
            p.display()
        );
    }

    /// Hand-rolled unique temp dir — no `tempfile` dependency in this tree.
    fn scratch_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("agent-fleet-{tag}-{pid}-{nanos}"));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn defaults_match_the_design_table() {
        let c = Config::default();
        assert_eq!(c.panel.edge, Edge::Right);
        assert_eq!(c.panel.offset_x, 12.0);
        assert_eq!(c.panel.offset_y, 120.0);
        assert_eq!(c.panel.width, 320.0);
        assert!(c.panel.always_on_top);
        assert_eq!(c.alert.escalate_after, "30s");
        assert_eq!(c.alert.renotify_after, "5m");
        assert_eq!(c.alert.stall_after, "3m");
        assert!(!c.alert.sound);
        assert_eq!(c.focus.prefer, ["konsole", "x11"]);
    }

    #[test]
    fn the_default_thresholds_are_the_cores_own_defaults() {
        assert_eq!(
            Config::default().thresholds(),
            fleet_core::Thresholds::default()
        );
    }

    #[test]
    fn the_config_file_from_the_design_parses_verbatim() {
        let src = r#"
[panel]
edge          = "right"
offset_x      = 12
offset_y      = 120
width         = 320
always_on_top = true

[alert]
escalate_after = "30s"
renotify_after = "5m"
stall_after    = "3m"
sound          = false

[focus]
prefer = ["konsole", "x11"]
"#;
        let c: Config = toml::from_str(src).expect("the design's §9 config must parse");
        assert_eq!(c.panel.edge, Edge::Right);
        assert_eq!(c.panel.offset_x, 12.0, "bare integers must widen to f32");
        assert_eq!(c.focus.prefer, ["konsole", "x11"]);
        assert_eq!(c.thresholds(), fleet_core::Thresholds::default());
    }

    #[test]
    fn a_partial_file_fills_the_rest_from_defaults() {
        let c: Config = toml::from_str("[panel]\nedge = \"left\"\n").unwrap();
        assert_eq!(c.panel.edge, Edge::Left);
        assert_eq!(c.panel.width, 320.0);
        assert_eq!(c.alert.escalate_after, "30s");
        assert_eq!(c.focus.prefer, ["konsole", "x11"]);
    }

    #[test]
    fn an_empty_file_is_all_defaults() {
        let c: Config = toml::from_str("").unwrap();
        assert_eq!(c.panel.edge, Edge::Right);
        assert_eq!(c.thresholds(), fleet_core::Thresholds::default());
    }

    #[test]
    fn an_unknown_key_is_ignored_rather_than_fatal() {
        let c: Config = toml::from_str("[panel]\nedge = \"left\"\nwobble = 3\n")
            .expect("schema drift must not be fatal");
        assert_eq!(c.panel.edge, Edge::Left);
    }

    #[test]
    fn a_missing_file_loads_as_defaults() {
        let c = Config::load_from(Path::new("/nonexistent/agent-fleet/config.toml"));
        assert_eq!(c.alert.escalate_after, "30s");
    }

    #[test]
    fn a_malformed_file_loads_as_defaults_rather_than_failing() {
        let dir = scratch_dir("malformed");
        let path = dir.join("config.toml");
        std::fs::write(&path, "this is not toml {{{").unwrap();
        let c = Config::load_from(&path);
        assert_eq!(c.panel.edge, Edge::Right);
        assert_eq!(c.thresholds(), fleet_core::Thresholds::default());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_truncated_file_loads_as_defaults() {
        let dir = scratch_dir("truncated");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[panel]\nedge = \"ri").unwrap();
        let c = Config::load_from(&path);
        assert_eq!(c.panel.edge, Edge::Right);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_then_load_round_trips_through_a_real_file() {
        let dir = scratch_dir("roundtrip");
        let path = dir.join("config.toml");

        let mut c = Config::default();
        c.panel.edge = Edge::Left;
        c.panel.width = 400.0;
        c.alert.sound = true;
        c.alert.stall_after = "90s".to_string();
        c.save_to(&path).expect("save");

        let back = Config::load_from(&path);
        assert_eq!(back.panel.edge, Edge::Left);
        assert_eq!(back.panel.width, 400.0);
        assert!(back.alert.sound);
        assert_eq!(back.thresholds().stall_after, 90_000);
        assert!(
            !path.with_extension("toml.tmp").exists(),
            "the temp file is renamed, not left behind"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_creates_the_directory_it_needs() {
        let dir = scratch_dir("mkdir");
        let path = dir.join("nested").join("deeper").join("config.toml");
        Config::default()
            .save_to(&path)
            .expect("save must create parents");
        assert!(path.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_junk_duration_degrades_to_the_default_instead_of_panicking() {
        let mut c = Config::default();
        c.alert.escalate_after = "whenever".to_string();
        c.alert.stall_after = String::new();
        let th = c.thresholds();
        assert_eq!(th.escalate_after, 30_000);
        assert_eq!(th.stall_after, 180_000);
        assert_eq!(th.renotify_after, 300_000);
    }
}
