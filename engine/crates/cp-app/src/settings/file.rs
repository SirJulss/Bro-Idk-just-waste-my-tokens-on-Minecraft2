//! Player-only location and lossless reading. Only an explicit menu edit rewrites TOML.
use super::{
    Settings, Tier, Tiers,
    tiers::{CONTROLS, GROUPS},
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use toml::{Table, Value};

/// CP_SETTINGS names a file. Without it, use the platform configuration directory.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    path_from(cfg!(windows), |key| {
        std::env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    })
}

fn path_from(windows: bool, var: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    if let Some(path) = var("CP_SETTINGS") {
        return Some(path);
    }
    if windows {
        var("LOCALAPPDATA").map(|dir| dir.join("Cubeplanet").join("settings.toml"))
    } else {
        var("XDG_CONFIG_HOME")
            .or_else(|| var("HOME").map(|dir| dir.join(".config")))
            .map(|dir| dir.join("cubeplanet").join("settings.toml"))
    }
}

/// An absent file can be created, a valid one can be compared before replacement,
/// and a fallback from a failed read must never become permission to overwrite.
#[derive(Debug)]
enum Original {
    Absent,
    Loaded(PathBuf),
    Protected,
}

/// A checked player file. The parsed document retains unknown fields across edits and the
/// original bytes keep comments, choice of quotes and line endings on an unedited round trip.
#[derive(Debug)]
pub struct SettingsFile {
    original: Original,
    source: String,
    edited: bool,
    document: Table,
    tiers: Tiers,
    suggested: Tier,
    effective: Settings,
}

impl SettingsFile {
    /// Strict parser, shared by the player and explicit measurement files.
    pub fn parse(source: &str, suggested: Tier) -> Result<Self, String> {
        Self::from_source(
            source.to_owned(),
            suggested,
            Tiers::load()?,
            Original::Absent,
        )
    }

    /// Reads the player file only. Missing or malformed preferences use the suggestion.
    /// A broken base pack still fails, since there would be no valid preset to fall back to.
    pub fn load_player(suggested: Tier) -> Result<Self, String> {
        match default_path() {
            Some(path) => Self::load_player_from(&path, suggested),
            None => Self::parse("", suggested),
        }
    }

    /// As for [Self::load_player], with an explicit player location.
    pub fn load_player_from(path: &Path, suggested: Tier) -> Result<Self, String> {
        let tiers = Tiers::load()?;
        let (source, original) = match fs::read_to_string(path) {
            Ok(text) => (text, Original::Loaded(path.to_owned())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                (String::new(), Original::Absent)
            }
            Err(error) => {
                log::warn!("cannot read {}: {error}, using {suggested}", path.display());
                (String::new(), Original::Protected)
            }
        };
        Self::from_source(source, suggested, tiers, original)
    }

    fn from_source(
        source: String,
        suggested: Tier,
        tiers: Tiers,
        original: Original,
    ) -> Result<Self, String> {
        let decoded = source
            .parse::<Table>()
            .map_err(|error| error.to_string())
            .and_then(|document| {
                let effective = tiers.resolve(suggested, &document)?;
                Ok((document, effective))
            });
        let (original, source, document, effective) = match decoded {
            Ok((document, effective)) => (original, source, document, effective),
            Err(error) if matches!(original, Original::Loaded(_)) => {
                log::warn!("invalid player settings: {error}, using {suggested}");
                let empty = Table::new();
                let preset = tiers.resolve(suggested, &empty)?;
                (Original::Protected, String::new(), empty, preset)
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            original,
            source,
            edited: false,
            document,
            tiers,
            suggested,
            effective,
        })
    }

    /// An unreadable or invalid player file leaves only a session-local fallback.
    /// A missing file, by contrast, can be created on the first edit.
    pub(crate) fn is_protected(&self) -> bool {
        matches!(self.original, Original::Protected)
    }

    /// The current snapshot. The caller can copy it without additional file access.
    #[must_use]
    pub fn settings(&self) -> Settings {
        self.effective
    }

    /// Resolve the same player snapshot once the adapter's recommendation
    /// is known. A file replaced during device creation cannot opt itself in.
    pub(crate) fn resuggest(mut self, suggested: Tier, player: bool) -> Result<Self, String> {
        if self.suggested != suggested {
            self.suggested = suggested;
            self.effective = match self.tiers.resolve(suggested, &self.document) {
                Ok(settings) => settings,
                Err(error) if player => {
                    log::warn!("invalid player settings: {error}, using {suggested}");
                    self.document.clear();
                    self.original = Original::Protected;
                    self.source.clear();
                    self.tiers.resolve(suggested, &self.document)?
                }
                Err(error) => return Err(error),
            };
        }
        Ok(self)
    }

    /// The menu must distinguish an explicit "off", an inherited tier and hand-edited
    /// knobs. Two different tier names can denote the same effective pass settings.
    pub(crate) fn group_selection(&self, key: &str) -> &str {
        let graphics = self.document.get("graphics");
        let custom = graphics.and_then(|table| table.get("custom"));
        if let Some((_, fields)) = GROUPS.iter().find(|(group, _)| *group == key)
            && fields
                .iter()
                .any(|field| custom.is_some_and(|t| t.get(*field).is_some()))
        {
            return "custom";
        }
        graphics
            .and_then(|table| table.get(key))
            .and_then(Value::as_str)
            .unwrap_or_else(|| self.effective.render.tier.unwrap_or(self.suggested).id())
    }

    /// Validates and applies one menu row, for example "shadows" or "ray_tracing.enabled".
    /// On failure both the previous file and its effective values remain intact.
    pub fn set_graphics(&mut self, key: &str, value: Value) -> Result<(), String> {
        let mut next = self.document.clone();
        let graphics = table_mut(&mut next, "graphics")?;
        match key {
            "ray_tracing.enabled"
            | "ray_tracing.rays_per_pixel"
            | "ray_tracing.bounces"
            | "ray_tracing.denoise"
            | "ray_tracing.resolution"
            | "ray_tracing.range_m"
            | "ray_tracing.as_update"
            | "ray_tracing.n" => {
                let name = &key["ray_tracing.".len()..];
                let controls = table_mut(graphics, "ray_tracing")?;
                if name == "as_update" && value.as_str() == Some("every_n") {
                    controls.entry("n").or_insert(Value::Integer(2));
                }
                controls.insert(name.into(), value);
            }
            "tier" | "frame_limit" | "vsync" | "fov_deg" | "shadows" | "ambient_occlusion"
            | "volumetrics" | "clouds" | "haze_blur" | "dynamic_resolution" | "render_scale" => {
                self.clear_overrides(graphics, key, &value)?;
                graphics.insert(key.into(), value);
            }
            _ => return Err(format!("unknown graphics menu row {key:?}")),
        }
        if next != self.document {
            let effective = self.tiers.resolve(self.suggested, &next)?;
            self.document = next;
            self.effective = effective;
            self.edited = true;
        }
        Ok(())
    }

    // A selected preset must take effect even if the player previously used custom values.
    // Keep unrelated menu rows, future options and the explicit RT request.
    fn clear_overrides(
        &self,
        graphics: &mut Table,
        key: &str,
        value: &Value,
    ) -> Result<(), String> {
        let reset = key == "tier" && value.as_str() != Some("custom");
        if reset {
            for (group, _) in GROUPS {
                graphics.remove(group);
            }
            for name in CONTROLS {
                graphics.remove(name);
            }
        }
        if let Some(custom) = graphics.get_mut("custom").and_then(Value::as_table_mut) {
            if reset {
                let known = self.tiers.row(self.suggested)?;
                custom.retain(|name, _| !known.contains_key(name));
            } else if let Some((_, fields)) = GROUPS.iter().find(|(group, _)| *group == key) {
                for name in *fields {
                    custom.remove(*name);
                }
            } else if CONTROLS.contains(&key) {
                custom.remove(key);
            }
        }
        Ok(())
    }

    /// Returns the original bytes until an edit, then serializes the whole retained document.
    pub fn to_toml(&self) -> Result<String, String> {
        if self.edited {
            toml::to_string(&self.document).map_err(|error| error.to_string())
        } else {
            Ok(self.source.clone())
        }
    }

    /// Publishes one snapshot on clean exit. An explicit source can create a new file.
    /// Only a successfully read and validated player file can replace the same original.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let why =
            |reason: &str| format!("Player settings not saved to {}: {reason}", path.display());
        let previous = match &self.original {
            Original::Protected => return Err(why("the original file was unreadable or invalid")),
            Original::Loaded(from) if from != path => return Err(why("the profile path changed")),
            Original::Loaded(_) if !self.edited => return Ok(()),
            Original::Loaded(_) => Some(self.source.as_bytes()),
            Original::Absent => None,
        };
        let text = self.to_toml().map_err(|e| why(&e))?;
        publish(path, text.as_bytes(), previous).map_err(|e| why(&e.to_string()))
    }
}

fn publish(path: &Path, bytes: &[u8], previous: Option<&[u8]>) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let temp = PathBuf::from(name);
    // Acquire the temporary name exclusively. Never truncate or remove another writer's file.
    let mut file = fs::File::create_new(&temp)?;
    let commit = || {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        let Some(expected) = previous else {
            // A plain rename would clobber a profile another process just created.
            return fs::hard_link(&temp, path);
        };
        // Compare the exact bytes as late as possible. std has no atomic compare-and-rename.
        if !fs::symlink_metadata(path).is_ok_and(|m| {
            m.is_file() && !m.permissions().readonly() && m.len() == expected.len() as u64
        }) || !fs::read(path).is_ok_and(|actual| actual == expected)
        {
            return Err(io::Error::other(
                "the profile changed or became inaccessible",
            ));
        }
        fs::rename(&temp, path)
    };
    let result = commit();
    if (result.is_err() || previous.is_none())
        && let Err(error) = fs::remove_file(&temp)
    {
        log::warn!(
            "cannot remove temporary settings file {}: {error}",
            temp.display()
        );
    }
    result
}

fn table_mut<'a>(parent: &'a mut Table, key: &str) -> Result<&'a mut Table, String> {
    parent
        .entry(key)
        .or_insert_with(|| Value::Table(Table::new()))
        .as_table_mut()
        .ok_or_else(|| format!("expected a table for {key}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_test_directory(case: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "cp-player-{case}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        path
    }

    fn edited_player(path: &Path) -> SettingsFile {
        let mut profile = SettingsFile::load_player_from(path, Tier::High)
            .unwrap()
            .resuggest(Tier::Medium, true)
            .unwrap();
        profile
            .set_graphics("vsync", Value::Boolean(false))
            .unwrap();
        profile
    }

    #[test]
    fn protected_player_state_survives_resuggestion_and_session_edits() {
        let dir = save_test_directory("temporary");
        let path = dir.join("settings.toml");
        assert!(!edited_player(&path).is_protected());
        std::fs::write(&path, "[graphics]\ntier='high'").unwrap();
        assert!(!edited_player(&path).is_protected());
        for bad in [b"bad [".as_slice(), b"graphics.fov_deg=-5", b"\xff"] {
            std::fs::write(&path, bad).unwrap();
            let profile = edited_player(&path);
            assert!(profile.is_protected());
            assert_eq!(std::fs::read(&path).unwrap(), bad);
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn player_save_never_replaces_invalid_or_unreadable_input_after_fallback() {
        use std::fs;
        let dir = save_test_directory("fallback");
        let path = dir.join("settings.toml");
        for bad in [
            b"bad [".as_slice(),
            b"graphics.fov_deg=-5",
            b"version=9000",
            b"\xff",
        ] {
            fs::write(&path, bad).unwrap();
            let player = edited_player(&path);
            assert_eq!(player.settings().render.tier, Some(Tier::Medium));
            assert!(player.save(&path).unwrap_err().contains("not saved"));
            assert_eq!(fs::read(&path).unwrap(), bad);
            fs::remove_file(&path).unwrap();
            // The original read failed, so even a subsequently vacant path is unsafe.
            assert!(player.save(&path).is_err());
            assert!(!path.try_exists().unwrap());
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn player_save_detects_external_creation_removal_and_byte_changes() {
        use std::fs;
        let dir = save_test_directory("conflict");
        let path = dir.join("settings.toml");
        let missing = edited_player(&path);
        fs::write(&path, "").unwrap();
        assert!(missing.save(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        let empty = edited_player(&path);
        fs::remove_file(&path).unwrap();
        assert!(empty.save(&path).is_err());
        assert!(!path.try_exists().unwrap());
        fs::write(&path, "# a\r\nversion=1\r\n").unwrap();
        let original = edited_player(&path);
        let replacement = "# b\r\nversion=1\r\n";
        fs::write(&path, replacement).unwrap();
        assert!(original.save(&path).unwrap_err().contains("changed"));
        assert_eq!(fs::read_to_string(&path).unwrap(), replacement);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn player_save_publishes_a_complete_new_file_without_truncating_the_old_one() {
        use std::{fs, io::Read};
        let dir = save_test_directory("publish");
        let path = dir.join("nested/settings.toml");
        let source = "# Original\r\nfuture=19\r\n";
        SettingsFile::parse(source, Tier::Medium)
            .unwrap()
            .save(&path)
            .unwrap();
        let mut previous = fs::File::open(&path).unwrap();
        let player = edited_player(&path);
        player.save(&path).unwrap();
        let mut still_original = String::new();
        previous.read_to_string(&mut still_original).unwrap();
        assert_eq!(still_original, source);
        drop(previous);
        let current = SettingsFile::load_player_from(&path, Tier::Medium).unwrap();
        assert_eq!(current.settings(), player.settings());
        assert!(current.to_toml().unwrap().contains("future"));
        fs::remove_file(&path).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn editing_every_ray_option_is_atomic_and_keeps_unfamiliar_options() {
        let source = "[graphics.ray_tracing]\nknown_in_future = 7\n";
        let mut profile = SettingsFile::parse(source, Tier::High).unwrap();
        for (name, value) in [
            ("enabled", Value::Boolean(true)),
            ("rays_per_pixel", Value::Float(0.75)),
            ("bounces", Value::Integer(3)),
            ("denoise", Value::from("temporal")),
            ("resolution", Value::Float(0.25)),
            ("range_m", Value::Float(512.)),
            ("as_update", Value::from("every_n")),
            ("n", Value::Integer(7)),
        ] {
            profile
                .set_graphics(&format!("ray_tracing.{name}"), value)
                .unwrap();
        }
        let expected = profile.settings();
        let rt = expected.ray_tracing;
        assert!(rt.enabled);
        assert_eq!(
            (
                rt.rays_per_pixel,
                rt.bounces,
                rt.resolution,
                rt.range_m,
                rt.n
            ),
            (0.75, 3, 0.25, 512., Some(7))
        );
        assert_eq!(rt.denoise.id(), "temporal");
        assert_eq!(rt.as_update.id(), "every_n");
        let text = profile.to_toml().unwrap();
        assert!(text.contains("known_in_future"));
        assert!(
            profile
                .set_graphics("ray_tracing.n", Value::Integer(0))
                .is_err()
        );
        assert!(
            profile
                .set_graphics("ray_tracing.unknown", Value::Integer(2))
                .is_err()
        );
        assert_eq!(profile.to_toml().unwrap(), text);
        assert_eq!(
            SettingsFile::parse(&text, Tier::High).unwrap().settings(),
            expected
        );
    }
    #[test]
    fn settings_location_has_an_explicit_override_and_platform_fallbacks() {
        let all = |key: &str| Some(PathBuf::from(key));
        let platform = |key: &str| (key != "CP_SETTINGS").then(|| PathBuf::from(key));
        for windows in [false, true] {
            assert_eq!(path_from(windows, all), Some(PathBuf::from("CP_SETTINGS")));
            assert_eq!(path_from(windows, |_| None), None);
        }
        assert_eq!(
            path_from(true, platform),
            Some(PathBuf::from("LOCALAPPDATA/Cubeplanet/settings.toml"))
        );
        assert_eq!(
            path_from(false, platform),
            Some(PathBuf::from("XDG_CONFIG_HOME/cubeplanet/settings.toml"))
        );
        assert_eq!(
            path_from(false, |key| (key == "HOME").then(|| PathBuf::from("home"))),
            Some(PathBuf::from("home/.config/cubeplanet/settings.toml"))
        );
    }
}
