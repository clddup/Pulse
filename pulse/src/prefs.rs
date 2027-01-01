use cpui::Appearance;
use pulse_core::{Column, Page};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::PathBuf,
};

#[derive(Serialize, Deserialize, PartialEq, Clone)]
pub struct Layout {
    pub shown: [bool; 10],
    pub widths: [f32; 10],
    pub sort: Column,
    pub desc: bool,
}
impl Layout {
    pub fn new(page: Page) -> Self {
        let count = match page {
            Page::Cpu | Page::Memory => 6,
            _ => 7,
        };
        Self {
            shown: std::array::from_fn(|i| i < count),
            widths: [-1.; 10],
            sort: match page {
                Page::Network => Column::Received,
                _ => page.columns()[1],
            },
            desc: true,
        }
    }
    fn valid(&self, page: Page) -> bool {
        self.shown[0]
            && page
                .columns()
                .iter()
                .position(|c| *c == self.sort)
                .is_some_and(|i| self.shown[i])
            && self
                .widths
                .iter()
                .all(|v| *v == -1. || (1.0..=16384.).contains(v))
    }
}
fn other_pages() -> [Layout; 4] {
    std::array::from_fn(|i| Layout::new(Page::ALL[i + 1]))
}

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionGrouping {
    #[default]
    Flat,
    Process,
    App,
}

impl ConnectionGrouping {
    pub fn toggle(&mut self, mode: Self) {
        *self = if *self == mode { Self::Flat } else { mode };
    }
}

#[derive(Serialize, Deserialize, PartialEq, Clone)]
pub struct Prefs {
    version: u8,
    pub size: (f32, f32),
    #[serde(flatten)]
    pub cpu: Layout,
    #[serde(default)]
    pub page: Page,
    #[serde(default = "other_pages")]
    others: [Layout; 4],
    pub seconds: f64,
    #[serde(default = "default_background_seconds")]
    pub background_seconds: u64,
    #[serde(default)]
    pub keep_running: bool,
    // Earlier grants did not disclose the account name or chart history.
    #[serde(default, rename = "mcp_read_only_v3")]
    pub mcp_enabled: bool,
    #[serde(
        default,
        rename = "mcp_enabled",
        alias = "mcp_read_only",
        alias = "mcp_read_only_v2",
        skip_serializing
    )]
    pub mcp_reconfirm: bool,
    pub theme: usize,
    #[serde(default)]
    pub tree: bool,
    #[serde(default)]
    pub apps: bool,
    #[serde(default)]
    pub connection_grouping: ConnectionGrouping,
}
fn default_background_seconds() -> u64 {
    5
}
impl Default for Prefs {
    fn default() -> Self {
        Self {
            version: 1,
            size: (1120., 760.),
            cpu: Layout::new(Page::Cpu),
            page: Page::Cpu,
            others: other_pages(),
            seconds: 1.0,
            background_seconds: default_background_seconds(),
            keep_running: false,
            mcp_enabled: false,
            mcp_reconfirm: false,
            theme: 0,
            tree: false,
            apps: false,
            connection_grouping: ConnectionGrouping::default(),
        }
    }
}
impl Prefs {
    pub fn layout(&self) -> &Layout {
        match self.page {
            Page::Cpu => &self.cpu,
            p => &self.others[p as usize - 1],
        }
    }
    pub fn layout_mut(&mut self) -> &mut Layout {
        match self.page {
            Page::Cpu => &mut self.cpu,
            p => &mut self.others[p as usize - 1],
        }
    }
    pub fn appearance(&self) -> Appearance {
        [Appearance::System, Appearance::Light, Appearance::Dark][self.theme]
    }
    fn file() -> io::Result<PathBuf> {
        Ok(std::env::home_dir()
            .ok_or(io::ErrorKind::NotFound)?
            .join("Library/Application Support/Pulse Native/preferences.toml"))
    }
    fn valid(&self) -> bool {
        self.version == 1
            && matches!(self.seconds, 0.5 | 1.0 | 2.0 | 5.0)
            && pulse_core::BACKGROUND_SECONDS.contains(&self.background_seconds)
            && !(self.tree && self.apps)
            && self.theme < 3
            && self.cpu.valid(Page::Cpu)
            && self
                .others
                .iter()
                .enumerate()
                .all(|(i, l)| l.valid(Page::ALL[i + 1]))
            && (860.0..=16384.).contains(&self.size.0)
            && (560.0..=16384.).contains(&self.size.1)
    }
    pub fn load() -> Self {
        let Ok(path) = Self::file() else {
            return Self::default();
        };
        let Ok(data) = fs::read_to_string(&path) else {
            return Self::default();
        };
        toml::from_str::<Self>(&data)
            .ok()
            .filter(Self::valid)
            .unwrap_or_default()
    }
    pub fn save(&self) -> io::Result<()> {
        let path = Self::file()?;
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let data = toml::to_string(self).map_err(io::Error::other)?;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut f = fs::File::create_new(&temp)?;
        f.write_all(data.as_bytes())?;
        f.sync_all()?;
        if path.try_exists()? {
            let old = fs::read(&path)?;
            if !std::str::from_utf8(&old)
                .ok()
                .and_then(|s| toml::from_str::<Self>(s).ok())
                .is_some_and(|p| p.valid())
            {
                let mut backup = fs::File::create_new(
                    path.with_extension(format!("{}.bak", std::process::id())),
                )?;
                backup.write_all(&old)?;
                backup.sync_all()?;
            }
        }
        fs::rename(temp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn foreground_rates_read_legacy_integers_and_round_trip() {
        let mut data = toml::Table::try_from(Prefs::default()).unwrap();
        for seconds in [1, 2, 5] {
            data.insert("seconds".into(), toml::Value::Integer(seconds));
            let old: Prefs = toml::from_str(&toml::to_string(&data).unwrap()).unwrap();
            assert!(old.valid() && old.seconds == seconds as f64);
        }
        for seconds in [0.5, 1.0, 2.0, 5.0, 0.0, 0.25, 1.5] {
            let prefs = Prefs {
                seconds,
                ..Prefs::default()
            };
            let saved: Prefs = toml::from_str(&toml::to_string(&prefs).unwrap()).unwrap();
            assert_eq!(saved.seconds, seconds);
            assert_eq!(saved.valid(), [0.5, 1.0, 2.0, 5.0].contains(&seconds));
        }
    }
    #[test]
    fn expanded_access_requires_new_consent() {
        for grant in ["mcp_read_only", "mcp_read_only_v2"] {
            for enabled in [false, true] {
                let mut old = toml::Table::try_from(Prefs::default()).unwrap();
                old.remove("mcp_read_only_v3");
                old.insert(grant.into(), enabled.into());
                let p: Prefs = old.try_into().unwrap();
                assert!(!p.mcp_enabled);
                assert_eq!(p.mcp_reconfirm, enabled);
                let saved: Prefs = toml::from_str(&toml::to_string(&p).unwrap()).unwrap();
                assert!(!saved.mcp_enabled && !saved.mcp_reconfirm);
            }
        }
    }

    #[test]
    fn legacy_grants_require_one_confirmation_and_do_not_reappear() {
        let mut legacy = toml::Table::try_from(Prefs::default()).unwrap();
        legacy.remove("mcp_read_only_v3");
        legacy.insert("mcp_enabled".into(), true.into());
        legacy.insert("mcp_identity".into(), false.into());
        legacy.insert("mcp_inventory".into(), true.into());
        legacy.insert("keep_running".into(), true.into());
        let p: Prefs = legacy.try_into().unwrap();
        assert!(p.keep_running && p.mcp_reconfirm && !p.mcp_enabled);
        for decision in [false, true] {
            let data = toml::to_string(&Prefs {
                mcp_enabled: decision,
                ..p.clone()
            })
            .unwrap();
            assert!(
                !data.contains("mcp_enabled")
                    && !data.contains("mcp_identity")
                    && !data.contains("mcp_inventory")
            );
            let restored: Prefs = toml::from_str(&data).unwrap();
            assert_eq!(restored.mcp_enabled, decision);
            assert!(!restored.mcp_reconfirm && restored.keep_running);
        }
    }

    #[test]
    fn versioned_preferences() {
        let p = Prefs::default();
        let data = toml::to_string(&p).unwrap();
        let mut decoded: Prefs = toml::from_str(&data).unwrap();
        assert!(decoded.valid() && decoded == p);
        let mut legacy_data: toml::Table = toml::from_str(&data).unwrap();
        for key in [
            "connection_grouping",
            "tree",
            "apps",
            "background_seconds",
            "page",
            "others",
            "keep_running",
            "mcp_read_only_v3",
        ] {
            legacy_data.remove(key);
        }
        let legacy: Prefs = legacy_data.try_into().unwrap();
        assert!(legacy == p);
        assert!(!legacy.keep_running && !legacy.mcp_enabled);
        for (keep_running, mcp_enabled) in [(true, false), (false, true), (true, true)] {
            let prefs = Prefs {
                keep_running,
                mcp_enabled,
                ..p.clone()
            };
            let saved: Prefs = toml::from_str(&toml::to_string(&prefs).unwrap()).unwrap();
            assert!(saved == prefs && saved.valid());
        }
        decoded.connection_grouping = ConnectionGrouping::App;
        decoded.page = Page::Disk;
        decoded.layout_mut().sort = Column::ReadRate;
        let restored: Prefs = toml::from_str(&toml::to_string(&decoded).unwrap()).unwrap();
        assert!(restored.valid() && restored == decoded);
        decoded.layout_mut().sort = Column::Sent;
        assert!(!decoded.valid());
        decoded = p.clone();
        for seconds in pulse_core::BACKGROUND_SECONDS {
            decoded.background_seconds = seconds;
            let saved: Prefs = toml::from_str(&toml::to_string(&decoded).unwrap()).unwrap();
            assert!(saved.valid() && saved.seconds == 1.0 && saved.background_seconds == seconds);
        }
        decoded.background_seconds = 0;
        assert!(!decoded.valid());
        decoded.background_seconds = 5;
        decoded.tree = true;
        assert!(
            toml::from_str::<Prefs>(&toml::to_string(&decoded).unwrap())
                .unwrap()
                .tree
        );
        decoded.theme = 999;
        assert!(!decoded.valid());
        decoded = p;
        decoded.size.0 = f32::NAN;
        assert!(!decoded.valid());
    }
}
