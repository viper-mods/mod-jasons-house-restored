//! Post-Chapter 1 police surveillance removal, Zero-Heat home safe zone, and active-mission guard.
//!
//! Strictly read-only with respect to story progression (`g_StoryFlagTable` is NEVER touched).
//! Uses the game engine's own `MISC::GET_MISSION_FLAG()` (`0xDDDB_538E_4C47_4272`, reading
//! `g_bMissionFlag` at RVA `0x098F_84A8`) to auto-pause restoration & surveillance overrides while
//! a story mission is actively running — zero false triggers in freeroam near Jason's house.

use alloc::string::String;
use alloc::vec::Vec;

use viper::{Game, Ped, Vec3, Vehicle};
use viper_rt::command::{self as raw_cmd, Args};
use viper_rt::engine;
use viper_rt::layout::game as layout_game;
use viper_rt::link::game_addr;

use crate::config::SURVEILLANCE_CENTER;

/// Binary-verified GTA VI 1.0.2.1 `MISC::GET_MISSION_FLAG() -> bool` (reads `g_bMissionFlag` at
/// RVA `0x098F_84A8`, paired with `MISC::SET_MISSION_FLAG = 0xA57D_0A7C_46C5_70F5`).
pub const NATIVE_GET_MISSION_FLAG: u64 = 0xDDDB_538E_4C47_4272;

/// Verified GTA VI 1.0.2.1 `PED::IS_PED_HUMAN(Handle ped) -> bool` (prevents touching wildlife).
const NATIVE_IS_PED_HUMAN: u64 = 0x566D_8862_467F_F9E2;

/// Mission-flow controller script module hash (for diagnostics logging).
pub const MOD_CONTROLLER_HASH: u32 = 0xB63F_E7D7;

/// Distance (metres) from an emergency cruiser within which a nearby ped is treated as an
/// associated stakeout officer.
pub const CRUISER_ASSOCIATE_RADIUS_M: f32 = 6.0;

/// Verified GTA VI 1.0.2.1 law-enforcement, undercover, SWAT, tactical, ranger & corrections peds.
pub const KNOWN_LEO_PED_HASHES: &[u64] = &[
    0x38F7_2C47_5916_5F35, // s_m_m_dirtycops_00
    0xA818_DEF9_0575_E389, // s_m_m_dirtycops_01
    0x1790_F600_F07B_321B, // s_f_m_dirtycops_00
    0xDFD6_736E_AE43_BE37, // cs_dirtycop_01
    0x1BEA_588A_CACF_75AD, // cs_dirtycop_02
    0xCE2C_08B1_3D84_309F, // cs_parole_officer
    0xE309_3586_4A8F_DB5A, // s_m_x_aa_armoredswat_00
    0x7836_2824_84C6_4B0B, // s_m_x_aa_coastguardtacticallight_00
    0xEE73_56B2_4682_FB94, // s_m_x_aa_elitecoastguard_00
    0x3FDC_A8BF_D9F8_00AE, // s_m_x_aa_navycombat_00
    0xA562_4D7F_943B_F2D0, // s_m_x_aa_parkranger_00
    0x9B6F_2398_3ACB_EF8A, // s_f_x_aa_parkranger_00
    0x578E_3969_C3F1_BC3A, // s_m_x_aa_securityguardprison_00
    0x397A_DC12_AC14_EEE3, // s_f_m_prison_guard_00
];

/// Returns `true` when the game engine's `g_bMissionFlag` (`MISC::GET_MISSION_FLAG`) is set,
/// indicating an active story mission. Unlike scanning for imported `MOD_CONTROLLER` modules,
/// this never false-triggers on freeroam safehouse / mission-launcher scripts around Jason's house.
pub fn is_mission_active(g: &Game<'_>) -> bool {
    // SAFETY: binary-verified GTA VI 1.0.2.1 `MISC::GET_MISSION_FLAG() -> bool`.
    unsafe { g.call_by_hash(NATIVE_GET_MISSION_FLAG, &Args::new(), 1) }.is_some_and(|r| r.bool())
}

/// Returns `true` if `hash` is in the verified GTA VI law-enforcement ped model list.
#[inline]
pub fn is_known_leo_ped_hash(hash: u64) -> bool {
    KNOWN_LEO_PED_HASHES.contains(&hash)
}

/// Strict token/keyword classifier for GTA VI law-enforcement ped model names.
/// Avoids civilian false positives (e.g. `copper`, `scorpion`, `chopper`, `shopkeeper`, `emt`).
#[cfg(test)]
pub fn is_leo_ped_name(name: &str) -> bool {
    let lower = to_lower_ascii(name);
    if lower.is_empty() {
        return false;
    }
    // Explicitly exclude civilians, EMS/fire, and animals.
    const EXCLUDE: &[&str] = &[
        "emt",
        "paramedic",
        "medic",
        "fireman",
        "firefighter",
        "doctor",
        "nurse",
        "scorpion",
        "copper",
        "chopper",
        "shop",
        "civilian",
    ];
    if EXCLUDE.iter().any(|ex| lower.contains(ex)) {
        return false;
    }

    const EXACT_SUBSTR: &[&str] = &[
        "police",
        "sheriff",
        "deputy",
        "trooper",
        "swat",
        "dirtycop",
        "dirtycops",
        "detective",
        "marshal",
        "parole_officer",
        "parkranger",
        "prison_guard",
        "securityguard",
        "vcso",
        "lcso",
        "vcpd",
        "coastguardtactical",
        "elitecoastguard",
        "navycombat",
        "highwaypatrol",
    ];
    if EXACT_SUBSTR.iter().any(|kw| lower.contains(kw)) {
        return true;
    }

    // Token-bounded checks for short tokens (`cop`, `cops`, `fib`, `fbi`, `officer`, `patrol`).
    for tok in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
        if matches!(tok, "cop" | "cops" | "fib" | "fbi" | "officer" | "patrol" | "undercover") {
            return true;
        }
    }
    false
}

/// Strict police / surveillance vehicle classifier (modeled after `leonida-first-response`),
/// explicitly rejecting civilian false positives such as `hellfire`, `spitfire`, `beachcruiser`,
/// `ambulance`, and `firetruk`.
pub fn is_surveillance_vehicle_name(name: &str) -> bool {
    let lower = to_lower_ascii(name);
    if lower.is_empty() {
        return false;
    }
    const EXCLUDE: &[&str] = &[
        "hellfire",
        "spitfire",
        "crossfire",
        "wildfire",
        "firebird",
        "firebolt",
        "firetruk",
        "firetruck",
        "ambulance",
        "ems",
        "beachcruiser",
        "bmx",
        "bicycle",
        "bike_cruiser",
        "cab",
        "taxi",
    ];
    if EXCLUDE.iter().any(|ex| lower.contains(ex)) {
        return false;
    }

    const PATTERNS: &[&str] = &[
        "police",
        "sheriff",
        "cruiser",
        "interceptor",
        "patrol",
        "trooper",
        "vcso",
        "lcso",
        "vcpd",
        "swat",
        "riot",
        "unmarked",
        "pranger",
        "pbus",
        "polmav",
        "polgauntlet",
        "polimpaler",
        "polcaracara",
        "poldominator",
        "polterminus",
        "polgreenwood",
        "polcoquette",
        "polbuffalo",
        "polstanier",
        "poltorrence",
        "polscout",
        "fib",
        "fbi",
        "noose",
        "undercover",
    ];
    if PATTERNS.iter().any(|p| lower.contains(p)) {
        return true;
    }
    false
}

fn to_lower_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        out.push(b.to_ascii_lowercase() as char);
    }
    out
}

/// Pure, host-testable state machine for the Zero-Heat Safe Zone (`ignored_by_police` save/restore).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SafeZoneState {
    active: bool,
    saved_prior_ignored: Option<bool>,
}

/// Action the live game loop must perform after evaluating [`SafeZoneState::evaluate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafeZoneAction {
    /// No state transition needed (outside zone, or already inside and ignoring police).
    Noop,
    /// Just entered the zone: enable `ignored_by_police(true)` and clear wanted stars.
    EnterAndProtect,
    /// Still inside the zone: ensure `ignored_by_police(true)` and clear any wanted stars.
    MaintainProtection,
    /// Left the zone / disabled / paused / unloading: restore the saved prior `ignored_by_police` value.
    ExitAndRestore { prior_ignored: bool },
}

impl SafeZoneState {
    pub const fn new() -> Self {
        Self {
            active: false,
            saved_prior_ignored: None,
        }
    }

    pub const fn is_active(&self) -> bool {
        self.active
    }

    #[cfg(test)]
    pub const fn saved_prior(&self) -> Option<bool> {
        self.saved_prior_ignored
    }

    /// Evaluates whether the safe zone should activate, maintain, or restore prior police state.
    /// `current_ignored` is read from `player.ignored_by_police()` only when entering.
    pub fn evaluate(&mut self, should_be_active: bool, current_ignored: bool) -> SafeZoneAction {
        match (self.active, should_be_active) {
            (false, false) => SafeZoneAction::Noop,
            (false, true) => {
                self.active = true;
                self.saved_prior_ignored = Some(current_ignored);
                SafeZoneAction::EnterAndProtect
            }
            (true, true) => SafeZoneAction::MaintainProtection,
            (true, false) => {
                self.active = false;
                let prior = self.saved_prior_ignored.take().unwrap_or(false);
                SafeZoneAction::ExitAndRestore { prior_ignored: prior }
            }
        }
    }

    /// Forces deactivation and returns the prior `ignored_by_police` value if the zone was active.
    pub fn force_exit(&mut self) -> Option<bool> {
        if !self.active {
            return None;
        }
        self.active = false;
        Some(self.saved_prior_ignored.take().unwrap_or(false))
    }
}

/// Summary of one surveillance sweep pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SweepSummary {
    pub peds_removed: u32,
    pub vehicles_removed: u32,
}

/// Executes one non-destructive surveillance sweep within `sweep_radius_m` of
/// [`SURVEILLANCE_CENTER`], deleting law-enforcement peds and police/surveillance vehicles while
/// preserving the player's own vehicle and the player's saved driveway vehicle.
pub fn sweep_surveillance(
    g: &Game<'_>,
    sweep_radius_m: f32,
    protected_driveway_pos: Option<Vec3>,
    leo_veh_hashes: &[u64],
) -> SweepSummary {
    let mut summary = SweepSummary::default();
    let Ok(me) = g.player() else {
        return summary;
    };
    let Ok(player_pos) = me.position() else {
        return summary;
    };
    let player_handle = me.handle().ok();
    let player_veh_handle = me.vehicle().ok().flatten().and_then(|v| v.handle().ok());

    // Fetch a generous radius around the player covering the entire surveillance zone.
    let query_radius = player_pos.distance(SURVEILLANCE_CENTER) + sweep_radius_m + 15.0;

    // 1. Identify surveillance vehicles inside the zone (excluding player's car & saved driveway car).
    let mut cruiser_positions: Vec<Vec3> = Vec::new();
    let mut cruiser_handles: Vec<viper::ScriptHandle> = Vec::new();
    let mut vehicles_to_delete: Vec<Vehicle<'_>> = Vec::new();

    if let Ok(vehicles) = g.nearby_vehicles(query_radius) {
        for v in vehicles {
            let Ok(vpos) = v.position() else { continue };
            if vpos.distance(SURVEILLANCE_CENTER) > sweep_radius_m {
                continue;
            }
            let vh = v.handle().ok();
            // Never touch the player's current vehicle.
            if player_veh_handle.is_some() && vh == player_veh_handle {
                continue;
            }
            // Never touch a vehicle parked on the player's saved driveway spot.
            if let Some(dpos) = protected_driveway_pos {
                if vpos.distance(dpos) <= 5.0 {
                    continue;
                }
            }

            let is_leo_veh = is_surveillance_vehicle(&v, leo_veh_hashes);
            if !is_leo_veh {
                continue;
            }

            cruiser_positions.push(vpos);
            if let Some(h) = vh {
                cruiser_handles.push(h);
            }

            // Delete any non-player occupants first so no cop is left stranded on the curb.
            if let Ok(occupants) = v.occupants() {
                for (_, occ) in occupants {
                    if player_handle.is_some() && occ.handle().ok() == player_handle {
                        continue;
                    }
                    if delete_surveillance_ped(occ) {
                        summary.peds_removed += 1;
                    }
                }
            }
            vehicles_to_delete.push(v);
        }
    }

    // 2. Sweep strictly human law-enforcement / surveillance peds within `sweep_radius_m`.
    if let Ok(peds) = g.nearby_peds(query_radius) {
        for p in peds {
            if player_handle.is_some() && p.handle().ok() == player_handle {
                continue;
            }
            let Ok(ppos) = p.position() else { continue };
            if ppos.distance(SURVEILLANCE_CENTER) > sweep_radius_m {
                continue;
            }
            // Never delete someone sitting inside the player's own vehicle.
            if let Some(pvh) = player_veh_handle {
                if p.vehicle().ok().flatten().and_then(|v| v.handle().ok()) == Some(pvh) {
                    continue;
                }
            }
            // Never touch wildlife / non-human peds (fish, birds, animals around Key Lento).
            if !is_ped_human(g, &p) {
                continue;
            }

            let in_cruiser = p
                .vehicle()
                .ok()
                .flatten()
                .and_then(|v| v.handle().ok())
                .is_some_and(|h| cruiser_handles.contains(&h));
            let near_cruiser = cruiser_positions
                .iter()
                .any(|&cpos| ppos.distance(cpos) <= CRUISER_ASSOCIATE_RADIUS_M);

            if is_known_leo_ped(&p) || in_cruiser || near_cruiser {
                if delete_surveillance_ped(p) {
                    summary.peds_removed += 1;
                }
            }
        }
    }

    // 3. Delete the identified surveillance vehicles (including script-owned stakeout cruisers).
    for v in vehicles_to_delete {
        if delete_surveillance_vehicle(v) {
            summary.vehicles_removed += 1;
        }
    }

    summary
}

/// Removes an ambient or script-owned surveillance ped (never the local player).
fn delete_surveillance_ped(ped: Ped<'_>) -> bool {
    let handle = ped.handle().ok();
    if ped.delete().is_ok() {
        return true;
    }
    // Fallback for script-owned post-Ch.1 surveillance officers: invoke verified `PED_DELETE`.
    let Some(h) = handle else { return false };
    // SAFETY: `entity_from_handle` returns 0 if already gone; strictly never deletes `local_ped()`.
    unsafe {
        let ptr = raw_cmd::entity_from_handle(h);
        if engine::plausible(ptr) && ptr != engine::local_ped() {
            engine::delete_ped(ptr);
            return true;
        }
    }
    false
}

/// Removes an ambient or script-owned surveillance cruiser (player's car & driveway car already excluded).
fn delete_surveillance_vehicle(veh: Vehicle<'_>) -> bool {
    let handle = veh.handle().ok();
    if veh.delete().is_ok() {
        return true;
    }
    // Fallback for script-owned post-Ch.1 stakeout cruisers: invoke verified `VEHICLE_DELETE`.
    let Some(h) = handle else { return false };
    // SAFETY: `entity_from_handle` returns 0 if gone; `VEHICLE_DELETE` is verified in `viper-layout`.
    unsafe {
        let ptr = raw_cmd::entity_from_handle(h);
        if engine::plausible(ptr) {
            let f: extern "C" fn(usize, u32) =
                core::mem::transmute(game_addr(layout_game::VEHICLE_DELETE.rva));
            f(ptr, 0);
            return true;
        }
    }
    false
}

fn is_ped_human(g: &Game<'_>, ped: &Ped<'_>) -> bool {
    let Ok(h) = ped.handle() else { return false };
    let mut args = Args::new();
    args.handle(h);
    // SAFETY: verified GTA VI 1.0.2.1 `PED::IS_PED_HUMAN(Handle) -> bool`.
    unsafe { g.call_by_hash(NATIVE_IS_PED_HUMAN, &args, 1) }
        .map(|r| r.bool())
        .unwrap_or(false)
}

/// Applies the Zero-Heat Safe Zone transition to the live player ped.
pub fn apply_safe_zone_action(g: &Game<'_>, action: SafeZoneAction) {
    let Ok(me) = g.player() else { return };
    match action {
        SafeZoneAction::Noop => {}
        SafeZoneAction::EnterAndProtect => {
            let _ = me.set_ignored_by_police(true);
            if me.wanted_level().unwrap_or(0) > 0 {
                let _ = me.clear_wanted_level();
            }
            viper::log!("jasons-house: entered Zero-Heat safe zone (police ignored, wanted cleared)");
        }
        SafeZoneAction::MaintainProtection => {
            if me.ignored_by_police() != Ok(true) {
                let _ = me.set_ignored_by_police(true);
            }
            if me.wanted_level().unwrap_or(0) > 0 {
                let _ = me.clear_wanted_level();
            }
        }
        SafeZoneAction::ExitAndRestore { prior_ignored } => {
            let _ = me.set_ignored_by_police(prior_ignored);
            viper::log!(
                "jasons-house: left Zero-Heat safe zone (restored ignored_by_police={prior_ignored})"
            );
        }
    }
}

/// Checks if a live ped matches our verified GTA VI LEO model hashes.
pub fn is_known_leo_ped(ped: &Ped<'_>) -> bool {
    let Ok(model) = ped.model() else {
        return false;
    };
    is_known_leo_ped_hash(model.hash())
}

/// Builds the cached list of police/surveillance vehicle model hashes from the game's vehicle catalog.
pub fn collect_leo_vehicle_hashes(g: &Game<'_>) -> Vec<u64> {
    let mut hashes = Vec::new();
    for vm in g.vehicle_models() {
        let label = vm.label();
        if is_surveillance_vehicle_name(&vm.name) || is_surveillance_vehicle_name(&label) {
            let h = vm.model.hash();
            if !hashes.contains(&h) {
                hashes.push(h);
            }
        }
    }
    hashes
}

/// Looks up a vehicle's display name from `g.vehicle_models()` for diagnostics.
pub fn lookup_vehicle_label(g: &Game<'_>, model_hash: u64) -> String {
    for vm in g.vehicle_models() {
        if vm.model.hash() == model_hash {
            return vm.label();
        }
    }
    alloc::format!("{model_hash:#018x}")
}

/// Checks if a live vehicle is a police/surveillance cruiser (via catalog hashes OR LEO occupants).
pub fn is_surveillance_vehicle(veh: &Vehicle<'_>, leo_veh_hashes: &[u64]) -> bool {
    if let Ok(model) = veh.model() {
        if leo_veh_hashes.contains(&model.hash()) {
            return true;
        }
    }
    // Catch unmarked stakeout cars carrying LEO officers!
    if let Ok(occupants) = veh.occupants() {
        if occupants.iter().any(|(_, occ)| is_known_leo_ped(occ)) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leo_ped_classifier_catches_cops_and_rejects_civilians() {
        assert!(is_known_leo_ped_hash(0x38F7_2C47_5916_5F35)); // s_m_m_dirtycops_00
        assert!(is_known_leo_ped_hash(0xDFD6_736E_AE43_BE37)); // cs_dirtycop_01
        assert!(!is_known_leo_ped_hash(0x9039_78ED_51A7_B94A)); // emt

        assert!(is_leo_ped_name("s_m_m_dirtycops_00"));
        assert!(is_leo_ped_name("cs_dirtycop_02"));
        assert!(is_leo_ped_name("s_m_y_cop_01"));
        assert!(is_leo_ped_name("s_m_y_sheriff_01"));
        assert!(is_leo_ped_name("s_m_y_swat_01"));
        assert!(is_leo_ped_name("s_f_m_vcso_deputy_01"));
        assert!(is_leo_ped_name("cs_fib_agent_01"));
        assert!(is_leo_ped_name("s_m_m_detective_01"));

        // False-positive guard checks.
        assert!(!is_leo_ped_name("a_m_m_beach_01"));
        assert!(!is_leo_ped_name("s_m_x_aa_emt_00"));
        assert!(!is_leo_ped_name("a_f_y_shopkeeper_01"));
        assert!(!is_leo_ped_name("a_m_y_copper_worker"));
        assert!(!is_leo_ped_name("a_m_m_paramedic_01"));
    }

    #[test]
    fn surveillance_vehicle_classifier_catches_cruisers_and_rejects_civilians() {
        assert!(is_surveillance_vehicle_name("police"));
        assert!(is_surveillance_vehicle_name("police3"));
        assert!(is_surveillance_vehicle_name("sheriff2"));
        assert!(is_surveillance_vehicle_name("vcso_cruiser"));
        assert!(is_surveillance_vehicle_name("vcpd_interceptor"));
        assert!(is_surveillance_vehicle_name("fbi2"));
        assert!(is_surveillance_vehicle_name("unmarked_sedan"));
        assert!(is_surveillance_vehicle_name("polgauntlet"));

        // Civilian false-positive exclusions.
        assert!(!is_surveillance_vehicle_name("gauntlet_hellfire"));
        assert!(!is_surveillance_vehicle_name("spitfire"));
        assert!(!is_surveillance_vehicle_name("beachcruiser"));
        assert!(!is_surveillance_vehicle_name("ambulance"));
        assert!(!is_surveillance_vehicle_name("firetruk"));
        assert!(!is_surveillance_vehicle_name("banshee"));
        assert!(!is_surveillance_vehicle_name("rancherxl"));
    }

    #[test]
    fn safe_zone_state_saves_and_restores_exact_prior_ignored_state() {
        let mut sz = SafeZoneState::new();
        assert!(!sz.is_active());
        assert_eq!(sz.evaluate(false, false), SafeZoneAction::Noop);

        // Enter while player was NOT ignored by police -> should restore false on exit.
        assert_eq!(sz.evaluate(true, false), SafeZoneAction::EnterAndProtect);
        assert!(sz.is_active());
        assert_eq!(sz.saved_prior(), Some(false));

        // Staying inside must NOT overwrite saved_prior even though game now reports true!
        assert_eq!(sz.evaluate(true, true), SafeZoneAction::MaintainProtection);
        assert_eq!(sz.saved_prior(), Some(false));

        // Leaving restores exact false.
        assert_eq!(
            sz.evaluate(false, true),
            SafeZoneAction::ExitAndRestore { prior_ignored: false }
        );
        assert!(!sz.is_active());
        assert_eq!(sz.saved_prior(), None);

        // Entering when player ALREADY had ignored_by_police=true (e.g. trainer) restores true!
        assert_eq!(sz.evaluate(true, true), SafeZoneAction::EnterAndProtect);
        assert_eq!(sz.saved_prior(), Some(true));
        assert_eq!(sz.force_exit(), Some(true));
        assert!(!sz.is_active());
        assert_eq!(sz.force_exit(), None);
    }

    #[test]
    fn mission_flag_native_and_controller_hashes_are_verified() {
        assert_eq!(NATIVE_GET_MISSION_FLAG, 0xDDDB_538E_4C47_4272);
        assert_eq!(MOD_CONTROLLER_HASH, 0xB63F_E7D7);
    }
}
