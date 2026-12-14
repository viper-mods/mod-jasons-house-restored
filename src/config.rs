//! Verified Jason's Leonida Keys stilt house (`Key Lento`) coordinates, radii, and user settings.

use viper::{Game, Mod, Vec3};

/// Interior center anchor for Jason's Leonida Keys stilt house.
pub const HOUSE_INTERIOR_ANCHOR: Vec3 = Vec3::new(-2351.63, -5522.83, 8.42);
/// Live-verified interior floor coordinate (`interior 0x4905FBC6`, `room 0xDB00`).
pub const HOUSE_INTERIOR_FLOOR: Vec3 = Vec3::new(-2350.10, -5529.20, 7.00);
/// Safe interior landing coordinate for porch-to-interior fallback warp and fast travel.
pub const HOUSE_INTERIOR_WARP: Vec3 = Vec3::new(-2351.63, -5522.83, 8.42);
/// Elevated wooden deck / front porch outside Jason's front door.
pub const HOUSE_PORCH_POS: Vec3 = Vec3::new(-2350.00, -5536.00, 7.00);
/// Driveway / front lawn parking anchor.
pub const HOUSE_DRIVEWAY_POS: Vec3 = Vec3::new(-2340.30, -5543.80, 3.00);

/// Center point for the `CDoorSystem` slot-12 door unlock scan (`28 m` radius).
pub const DOOR_SCAN_CENTER: Vec3 = Vec3::new(-2351.00, -5526.00, 8.42);
/// Radius (metres) around [`DOOR_SCAN_CENTER`] for house door unlocking.
pub const DOOR_SCAN_RADIUS_M: f32 = 28.0;
/// Player distance (metres) within which door unlock scanning runs.
pub const DOOR_ARM_RADIUS_M: f32 = 60.0;

/// Center point for the police surveillance sweep & Zero-Heat safe zone.
pub const SURVEILLANCE_CENTER: Vec3 = Vec3::new(-2346.00, -5534.00, 5.00);
/// Player distance (metres) at which the surveillance sweep arms ahead of arrival.
pub const SURVEILLANCE_ARM_RADIUS_M: f32 = 160.0;

/// Player distance (metres) within which Jason's house interior proxy is uncapped & pinned.
pub const INTERIOR_PIN_RADIUS_M: f32 = 100.0;
/// Hysteresis distance (metres) past which the interior proxy pin is released.
pub const INTERIOR_UNPIN_RADIUS_M: f32 = 140.0;
/// Search radius (metres) around [`HOUSE_INTERIOR_ANCHOR`] for matching `CInteriorProxy` slots.
pub const INTERIOR_PROXY_SEARCH_RADIUS_M: f32 = 45.0;

/// Live-verified interior ID / name hash for Jason's Keys Stilt House (`room 0xDB00`).
pub const JASONS_HOUSE_INTERIOR_HASH: u32 = 0x4905_FBC6;

/// Bounds and default for the configurable surveillance sweep / Zero-Heat radius.
pub const MIN_SWEEP_RADIUS_M: u32 = 50;
pub const MAX_SWEEP_RADIUS_M: u32 = 150;
pub const DEFAULT_SWEEP_RADIUS_M: u32 = 95;
pub const SWEEP_RADIUS_STEP_M: u32 = 5;

/// User-configurable mod settings (synced with `mods/viper_jasons_house_restored.toml`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Master switch: restore Jason's house (doors, interior, surveillance, safe zone).
    pub restore_house: bool,
    /// Clear law-enforcement watchers and patrol cruisers within `sweep_radius_m`.
    pub surveillance_sweep: bool,
    /// Ignore police & clear wanted stars while within `sweep_radius_m` (restores prior state on exit).
    pub zero_heat_zone: bool,
    /// Auto-pause door/surveillance/safe-zone overrides while a story mission is active.
    pub pause_during_missions: bool,
    /// Show Jason's House map blip.
    pub show_blip: bool,
    /// Show `[E] / D-Pad Right` proximity prompts inside and on the porch of Jason's house.
    pub interact_prompts: bool,
    /// Radius (metres) for surveillance sweep & Zero-Heat safe zone (`50..=150`, default `95`).
    pub sweep_radius_m: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            restore_house: true,
            surveillance_sweep: true,
            zero_heat_zone: true,
            pause_during_missions: true,
            show_blip: true,
            interact_prompts: true,
            sweep_radius_m: DEFAULT_SWEEP_RADIUS_M,
        }
    }
}

impl Config {
    /// Clamp a raw sweep radius to the supported range `50..=150` metres.
    pub const fn clamp_radius(r: u32) -> u32 {
        if r < MIN_SWEEP_RADIUS_M {
            MIN_SWEEP_RADIUS_M
        } else if r > MAX_SWEEP_RADIUS_M {
            MAX_SWEEP_RADIUS_M
        } else {
            r
        }
    }

    /// Cycle sweep radius in `5 m` steps (`50..=150`, wrapping back to `50`).
    pub fn step_radius(&mut self, delta: i32) {
        let cur = self.sweep_radius_m as i32;
        let next = cur + delta;
        self.sweep_radius_m = if next > MAX_SWEEP_RADIUS_M as i32 {
            MIN_SWEEP_RADIUS_M
        } else if next < MIN_SWEEP_RADIUS_M as i32 {
            MAX_SWEEP_RADIUS_M
        } else {
            next as u32
        };
    }

    pub fn sweep_radius_f32(self) -> f32 {
        Self::clamp_radius(self.sweep_radius_m) as f32
    }

    /// Load initial settings from `[mod]` in `viper.toml` / `mods/viper_jasons_house_restored.toml`.
    pub fn from_mod(m: &mut Mod) -> Self {
        let mut cfg = Self::default();
        if let Some(v) = m.setting_bool("restore_house") {
            cfg.restore_house = v;
        }
        if let Some(v) = m.setting_bool("surveillance_sweep") {
            cfg.surveillance_sweep = v;
        }
        if let Some(v) = m.setting_bool("zero_heat_zone") {
            cfg.zero_heat_zone = v;
        }
        if let Some(v) = m.setting_bool("pause_during_missions") {
            cfg.pause_during_missions = v;
        }
        if let Some(v) = m.setting_bool("show_blip") {
            cfg.show_blip = v;
        }
        if let Some(v) = m.setting_bool("interact_prompts") {
            cfg.interact_prompts = v;
        }
        if let Some(v) = m.setting_u64("sweep_radius_m") {
            cfg.sweep_radius_m = Self::clamp_radius(v.min(u32::MAX as u64) as u32);
        }
        cfg
    }

    /// Persist current settings back into `mods/viper_jasons_house_restored.toml` via `g.settings()`.
    pub fn save(&self, g: &Game<'_>) {
        let s = g.settings();
        let _ = s.set("restore_house", self.restore_house);
        let _ = s.set("surveillance_sweep", self.surveillance_sweep);
        let _ = s.set("zero_heat_zone", self.zero_heat_zone);
        let _ = s.set("pause_during_missions", self.pause_during_missions);
        let _ = s.set("show_blip", self.show_blip);
        let _ = s.set("interact_prompts", self.interact_prompts);
        let _ = s.set("sweep_radius_m", self.sweep_radius_m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        let cfg = Config::default();
        assert!(cfg.restore_house);
        assert!(cfg.surveillance_sweep);
        assert!(cfg.zero_heat_zone);
        assert!(cfg.pause_during_missions);
        assert!(cfg.show_blip);
        assert!(cfg.interact_prompts);
        assert_eq!(cfg.sweep_radius_m, 95);
    }

    #[test]
    fn radius_clamping_and_stepping() {
        assert_eq!(Config::clamp_radius(10), 50);
        assert_eq!(Config::clamp_radius(95), 95);
        assert_eq!(Config::clamp_radius(400), 150);

        let mut cfg = Config { sweep_radius_m: 145, ..Config::default() };
        cfg.step_radius(5);
        assert_eq!(cfg.sweep_radius_m, 150);
        cfg.step_radius(5);
        assert_eq!(cfg.sweep_radius_m, 50);
        cfg.step_radius(-5);
        assert_eq!(cfg.sweep_radius_m, 150);
    }

    #[test]
    fn house_anchors_are_within_expected_proximity() {
        assert!(HOUSE_INTERIOR_ANCHOR.distance(DOOR_SCAN_CENTER) < 5.0);
        assert!(HOUSE_PORCH_POS.distance(DOOR_SCAN_CENTER) < 15.0);
        assert!(HOUSE_DRIVEWAY_POS.distance(SURVEILLANCE_CENTER) < 20.0);
        assert!(HOUSE_INTERIOR_FLOOR.distance(HOUSE_INTERIOR_ANCHOR) < 10.0);
    }
}
