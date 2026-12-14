//! Full lived-in safehouse suite for Jason's Leonida Keys stilt house:
//! - Bed Sleep & Save (`+8h`, full health + armor item, `viper::stats::autosave`)
//! - 3-Slot Wardrobe (`viper::appearance::Outfit` save/wear + quick clothes editor)
//! - Weapon & Ammo Stash (full ammo refill + persistent weapon loadout save/restore)
//! - Driveway Vehicle Persistence (`(-2340.30, -5543.80, 3.00)`, protected from surveillance sweep)
//! - Toggleable Safehouse Map Blip & Fast Travel (driveway / interior)
//! - Interactive `[E] / D-Pad Right` proximity spots (porch<->interior fallback warp, bed, wardrobe, stash)
//! - Read-only **Dump House State Diagnostics** to `viper.log`

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use viper::appearance::{Item as OutfitItem, Outfit};
use viper::{Blip, BlipType, Error, Game, Model, Result, Vec3, Weapon};

use crate::config::{
    DOOR_SCAN_CENTER, DOOR_SCAN_RADIUS_M, HOUSE_DRIVEWAY_POS, HOUSE_INTERIOR_ANCHOR,
    HOUSE_INTERIOR_FLOOR, HOUSE_INTERIOR_WARP, HOUSE_PORCH_POS, SURVEILLANCE_CENTER,
};
use crate::doors::DoorRestorer;
use crate::interiors::InteriorRestorer;
use crate::surveillance::{
    is_known_leo_ped, is_mission_active, is_surveillance_vehicle, lookup_vehicle_label,
    MOD_CONTROLLER_HASH,
};

const SLEEP_HOURS: u32 = 8;
const SLEEP_MAX_DIST_M: f32 = 35.0;

const DRIVEWAY_MAX_PARK_DIST_M: f32 = 60.0;
const DRIVEWAY_RESPAWN_RADIUS_M: f32 = 120.0;
const DRIVEWAY_LEAVE_RADIUS_M: f32 = 240.0;
const DRIVEWAY_SPOT_OCCUPIED_M: f32 = 4.5;

/// Default interactive spots inside & outside Jason's Keys house.
pub const BED_DEFAULT_POS: Vec3 = Vec3::new(-2353.80, -5521.40, 8.42);
pub const WARDROBE_DEFAULT_POS: Vec3 = Vec3::new(-2352.90, -5524.50, 8.42);
pub const STASH_DEFAULT_POS: Vec3 = Vec3::new(-2349.60, -5523.50, 8.42);

const PORCH_TRIGGER_RADIUS_M: f32 = 2.6;
const INTERIOR_EXIT_TRIGGER_RADIUS_M: f32 = 2.2;
const SPOT_TRIGGER_RADIUS_M: f32 = 2.0;

/// Interactive proximity spot at Jason's house.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractSpot {
    PorchEnter,
    InteriorExit,
    BedSleep,
    Wardrobe,
    WeaponStash,
}

impl InteractSpot {
    pub fn prompt(self) -> &'static str {
        match self {
            Self::PorchEnter => "Press [E] / D-Pad Right to enter Jason's House",
            Self::InteriorExit => "Press [E] / D-Pad Right to step onto the Porch",
            Self::BedSleep => "Press [E] / D-Pad Right to Sleep & Save (+8h)",
            Self::Wardrobe => "Press [E] / D-Pad Right to open Jason's Wardrobe (Alt+J)",
            Self::WeaponStash => "Press [E] / D-Pad Right to Heal & Refill Ammo",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::PorchEnter => "Porch -> Interior",
            Self::InteriorExit => "Interior -> Porch",
            Self::BedSleep => "Bed (Sleep & Save)",
            Self::Wardrobe => "Wardrobe",
            Self::WeaponStash => "Weapon & Ammo Stash",
        }
    }
}

/// Saved driveway car record persisted in `g.store()` under key `"driveway_car"`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SavedDrivewayCar {
    pub model: u64,
    pub at: Vec3,
    pub heading: f32,
}

impl SavedDrivewayCar {
    pub fn encode(self) -> String {
        format!(
            "{:x} {:.2} {:.2} {:.2} {:.4}",
            self.model, self.at.x, self.at.y, self.at.z, self.heading
        )
    }

    pub fn decode(raw: &str) -> Option<Self> {
        let mut it = raw.split_whitespace();
        let model = u64::from_str_radix(it.next()?, 16).ok()?;
        let x: f32 = it.next()?.parse().ok()?;
        let y: f32 = it.next()?.parse().ok()?;
        let z: f32 = it.next()?.parse().ok()?;
        let heading: f32 = it.next()?.parse().ok()?;
        if !x.is_finite() || !y.is_finite() || !z.is_finite() || !heading.is_finite() {
            return None;
        }
        Some(Self {
            model,
            at: Vec3::new(x, y, z),
            heading,
        })
    }
}

/// Saved weapon loadout entry `(weapon_hash, ammo)` persisted in `g.store()` under `"weapon_stash"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedWeapon {
    pub hash: u32,
    pub ammo: u32,
}

pub fn encode_weapon_loadout(entries: &[SavedWeapon]) -> String {
    let parts: Vec<String> = entries
        .iter()
        .map(|w| format!("{:08x}:{}", w.hash, w.ammo))
        .collect();
    parts.join(",")
}

pub fn decode_weapon_loadout(raw: &str) -> Vec<SavedWeapon> {
    let mut out = Vec::new();
    for part in raw.split(',').filter(|s| !s.is_empty()) {
        let Some((h, a)) = part.split_once(':') else { continue };
        let (Ok(hash), Ok(ammo)) = (u32::from_str_radix(h, 16), a.parse::<u32>()) else {
            continue;
        };
        if hash != 0 {
            out.push(SavedWeapon { hash, ammo });
        }
    }
    out
}

pub fn encode_outfit_items(items: &[OutfitItem]) -> String {
    let parts: Vec<String> = items
        .iter()
        .map(|i| format!("{:x}:{:x}", i.hash, i.variant))
        .collect();
    parts.join(",")
}

pub fn decode_outfit_items(raw: &str) -> Vec<OutfitItem> {
    let mut items = Vec::new();
    for entry in raw.split(',').filter(|s| !s.is_empty()) {
        let Some((h, v)) = entry.split_once(':') else { continue };
        let (Ok(hash), Ok(variant)) = (u32::from_str_radix(h, 16), u32::from_str_radix(v, 16))
        else {
            continue;
        };
        items.push(OutfitItem { hash, variant });
    }
    items
}

/// Detects the nearest active interactive proximity spot for a player standing on foot at `pos`.
pub fn detect_interact_spot(pos: Vec3, bed_pos: Vec3) -> Option<InteractSpot> {
    let candidates = [
        (InteractSpot::PorchEnter, HOUSE_PORCH_POS, PORCH_TRIGGER_RADIUS_M),
        (
            InteractSpot::InteriorExit,
            HOUSE_INTERIOR_FLOOR,
            INTERIOR_EXIT_TRIGGER_RADIUS_M,
        ),
        (InteractSpot::BedSleep, bed_pos, SPOT_TRIGGER_RADIUS_M),
        (InteractSpot::Wardrobe, WARDROBE_DEFAULT_POS, SPOT_TRIGGER_RADIUS_M),
        (InteractSpot::WeaponStash, STASH_DEFAULT_POS, SPOT_TRIGGER_RADIUS_M),
    ];
    candidates
        .into_iter()
        .map(|(spot, at, radius)| (spot, pos.distance(at), radius))
        .filter(|&(_, dist, radius)| dist <= radius)
        .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(core::cmp::Ordering::Equal))
        .map(|(spot, _, _)| spot)
}

// ---- Bed Sleep & Save ---------------------------------------------------------------------------

pub fn custom_bed_pos(g: &Game<'_>) -> Vec3 {
    g.store().get_vec3("bed_pos").unwrap_or(BED_DEFAULT_POS)
}

pub fn record_bed_here(g: &Game<'_>) -> Result<()> {
    let at = g.player()?.position()?;
    if at.distance(HOUSE_INTERIOR_ANCHOR) > SLEEP_MAX_DIST_M {
        return Err(Error::Refused("stand inside Jason's house to set the bed spot"));
    }
    g.store().set_vec3("bed_pos", at)?;
    viper::log!("jasons-house: custom bed recorded at ({:.2}, {:.2}, {:.2})", at.x, at.y, at.z);
    g.notify("Bed spot saved for Jason's House")
}

pub fn sleep_and_save(g: &Game<'_>) -> Result<()> {
    let me = g.player()?;
    if me.vehicle()?.is_some() {
        return Err(Error::Refused("get out of the vehicle to sleep"));
    }
    let here = me.position()?;
    let bed = custom_bed_pos(g);
    if here.distance(HOUSE_INTERIOR_ANCHOR) > SLEEP_MAX_DIST_M && here.distance(bed) > 5.0 {
        return Err(Error::Refused("head inside Jason's house first (or Fast Travel there)"));
    }

    let (h, m) = g.clock();
    let new_h = (h + SLEEP_HOURS) % 24;
    g.set_clock(new_h, m)?;
    let _ = me.heal();
    // Give 1 body armor consumable if the player's inventory bag accepts it (best-effort).
    let _ = me.give_armour(1);
    let saved = viper::stats::autosave(g);

    viper::log!(
        "jasons-house: slept +{}h ({h:02}:{m:02} -> {new_h:02}:{m:02}), healed + armor, autosave={}",
        SLEEP_HOURS,
        if saved.is_ok() { "ok" } else { "refused" }
    );
    g.notify(&match saved {
        Ok(()) => "Slept at Jason's House (+8h, healed). Game saved.".to_string(),
        Err(_) => "Slept at Jason's House (+8h, healed). Autosave unavailable right now.".to_string(),
    })
}

// ---- Wardrobe (3 persistent outfit slots) -------------------------------------------------------

pub fn outfit_slot_items(g: &Game<'_>, slot: u8) -> Vec<OutfitItem> {
    let Some(raw) = g.store().get(&format!("outfit.slot{slot}")) else {
        return Vec::new();
    };
    decode_outfit_items(&raw)
}

pub fn save_outfit_slot(g: &Game<'_>, slot: u8) -> Result<()> {
    let me = g.player()?;
    let o = Outfit::of(g, &me)?;
    let items = o.items(g);
    o.release(g);
    if items.is_empty() {
        return Err(Error::Refused("no outfit items found on player"));
    }
    g.store()
        .set(&format!("outfit.slot{slot}"), encode_outfit_items(&items))?;
    viper::log!("jasons-house: saved wardrobe slot {slot} ({} items)", items.len());
    g.notify(&format!("Saved outfit to Wardrobe Slot {slot} ({} items)", items.len()))
}

pub fn wear_outfit_slot(g: &Game<'_>, slot: u8) -> Result<()> {
    let items = outfit_slot_items(g, slot);
    if items.is_empty() {
        return g.notify(&format!("Wardrobe Slot {slot} is empty — save an outfit first"));
    }
    let me = g.player()?;
    let o = Outfit::new(g)?;
    for item in items {
        let _ = o.add(g, item);
    }
    if o.items(g).is_empty() {
        o.release(g);
        return Err(Error::Refused("saved outfit items don't fit this character"));
    }
    let msg = format!("Wearing Wardrobe Slot {slot}");
    let res = o.apply(g, &me, move |g, r| {
        o.release(g);
        match r {
            Ok(()) => g.notify(&msg),
            Err(e) => g.notify(&format!("Wardrobe error: {e}")),
        }
    });
    if res.is_err() {
        o.release(g);
    }
    res
}

// ---- Weapon & Ammo Stash ------------------------------------------------------------------------

pub fn heal_and_refill_ammo(g: &Game<'_>) -> Result<()> {
    let me = g.player()?;
    let _ = me.heal();
    let _ = me.give_armour(1);
    let mut refilled = 0u32;
    for w in g.weapons() {
        let w = w.weapon;
        if w == viper::weapons::HANDS || me.has_weapon(w) != Ok(true) {
            continue;
        }
        if let (Ok(max), Ok(Some(_))) = (me.max_ammo(w), me.ammo_type(w)) {
            if me.set_ammo(w, max).is_ok() {
                refilled += 1;
            }
        }
    }
    if let Ok(Some(w)) = me.weapon_in_hand() {
        let _ = me.fill_clip(w);
    }
    viper::log!("jasons-house: healed player & refilled ammo for {refilled} weapon(s)");
    g.notify(&format!("Healed & refilled {refilled} weapon(s)"))
}

pub fn saved_weapon_loadout(g: &Game<'_>) -> Vec<SavedWeapon> {
    g.store()
        .get("weapon_stash")
        .map(|raw| decode_weapon_loadout(&raw))
        .unwrap_or_default()
}

pub fn save_weapon_loadout(g: &Game<'_>) -> Result<()> {
    let me = g.player()?;
    let mut entries = Vec::new();
    for w in g.weapons() {
        let weapon = w.weapon;
        if weapon == viper::weapons::HANDS || weapon == viper::weapons::UNARMED {
            continue;
        }
        if me.has_weapon(weapon) == Ok(true) {
            let ammo = me.ammo(weapon).unwrap_or(0);
            entries.push(SavedWeapon {
                hash: weapon.hash(),
                ammo,
            });
        }
    }
    if entries.is_empty() {
        return Err(Error::Refused("no carried weapons to save in stash"));
    }
    g.store().set("weapon_stash", encode_weapon_loadout(&entries))?;
    viper::log!("jasons-house: saved weapon stash ({} weapon(s))", entries.len());
    g.notify(&format!("Saved {} weapon(s) to Jason's Weapon Stash", entries.len()))
}

pub fn restore_weapon_loadout(g: &Game<'_>) -> Result<()> {
    let entries = saved_weapon_loadout(g);
    if entries.is_empty() {
        return g.notify("Weapon Stash is empty — save your current loadout first");
    }
    let me = g.player()?;
    let mut restored = 0u32;
    for entry in entries {
        let w = Weapon::from_hash(entry.hash);
        if me.has_weapon(w) == Ok(true) {
            if entry.ammo > 0 {
                let _ = me.set_ammo(w, entry.ammo);
            }
            restored += 1;
        } else if me.give_weapon(w, entry.ammo.max(1)).is_ok() {
            restored += 1;
        }
    }
    viper::log!("jasons-house: restored {restored} weapon(s) from stash");
    g.notify(&format!("Restored {restored} weapon(s) from Jason's Stash"))
}

// ---- Driveway Vehicle Persistence ---------------------------------------------------------------

pub fn load_driveway_car(g: &Game<'_>) -> Option<SavedDrivewayCar> {
    SavedDrivewayCar::decode(&g.store().get("driveway_car")?)
}

pub fn park_driveway_car_here(g: &Game<'_>) -> Result<()> {
    let me = g.player()?;
    let car = me
        .vehicle()?
        .ok_or(Error::Refused("drive the car you want to save onto Jason's driveway first"))?;
    let at = car.position()?;
    if at.distance(HOUSE_DRIVEWAY_POS) > DRIVEWAY_MAX_PARK_DIST_M {
        return Err(Error::Refused("drive within 60 m of Jason's driveway to save your car"));
    }
    let saved = SavedDrivewayCar {
        model: car.model()?.hash(),
        at,
        heading: car.heading()?,
    };
    g.store().set("driveway_car", saved.encode())?;
    viper::log!(
        "jasons-house: saved driveway car model {:#x} at ({:.2}, {:.2}, {:.2}) heading {:.3}",
        saved.model,
        saved.at.x,
        saved.at.y,
        saved.at.z,
        saved.heading
    );
    g.notify("Saved car to Jason's driveway (protected from sweep)")
}

pub fn clear_driveway_car(g: &Game<'_>) -> Result<()> {
    g.store().remove("driveway_car");
    g.notify("Cleared saved driveway car")
}

pub fn driveway_tick(g: &Game<'_>, spawned_this_visit: &mut bool) {
    let Some(saved) = load_driveway_car(g) else {
        *spawned_this_visit = false;
        return;
    };
    let Ok(me) = g.player() else { return };
    let Ok(here) = me.position() else { return };
    let dist = here.distance(saved.at);

    if dist > DRIVEWAY_LEAVE_RADIUS_M {
        *spawned_this_visit = false;
        return;
    }
    if *spawned_this_visit || dist > DRIVEWAY_RESPAWN_RADIUS_M {
        return;
    }

    let occupied = g
        .nearby_vehicles(DRIVEWAY_RESPAWN_RADIUS_M + 10.0)
        .map(|vs| {
            vs.iter()
                .any(|v| v.position().is_ok_and(|p| p.distance(saved.at) < DRIVEWAY_SPOT_OCCUPIED_M))
        })
        .unwrap_or(false)
        || me
            .vehicle()
            .ok()
            .flatten()
            .and_then(|v| v.position().ok())
            .is_some_and(|p| p.distance(saved.at) < DRIVEWAY_SPOT_OCCUPIED_M);

    if occupied {
        *spawned_this_visit = true;
        return;
    }

    match g.spawn_vehicle(Model::from_hash(saved.model), saved.at, saved.heading) {
        Ok(_) => {
            viper::log!(
                "jasons-house: restored saved driveway car {:#x} at ({:.2}, {:.2}, {:.2})",
                saved.model,
                saved.at.x,
                saved.at.y,
                saved.at.z
            );
            *spawned_this_visit = true;
        }
        Err(Error::ModelStreaming) => {}
        Err(e) => {
            viper::log!("jasons-house: failed to restore driveway car: {e:?}");
            *spawned_this_visit = true;
        }
    }
}

// ---- Safehouse Map Blip & Fast Travel -----------------------------------------------------------

pub fn refresh_blip(g: &Game<'_>, show: bool, slot: &mut Option<Blip>) {
    if let Some(b) = slot.take() {
        let _ = g.remove_blip(b);
    }
    if !show {
        return;
    }
    match g.add_blip(BlipType::LOCATION, HOUSE_INTERIOR_ANCHOR) {
        Ok(b) => {
            let _ = g.set_blip_name(b, "Jason's House");
            *slot = Some(b);
        }
        Err(e) => viper::log!("jasons-house: could not create safehouse blip: {e:?}"),
    }
}

pub fn fast_travel_driveway(g: &Game<'_>) -> Result<()> {
    g.player()?.teleport(HOUSE_DRIVEWAY_POS)?;
    g.notify("Fast traveled to Jason's House (Driveway)")
}

pub fn fast_travel_interior(g: &Game<'_>) -> Result<()> {
    g.player()?.teleport(HOUSE_INTERIOR_WARP)?;
    g.notify("Fast traveled inside Jason's House")
}

pub fn warp_porch_to_interior(g: &Game<'_>) -> Result<()> {
    g.player()?.teleport(HOUSE_INTERIOR_WARP)?;
    g.notify("Entered Jason's House")
}

pub fn warp_interior_to_porch(g: &Game<'_>) -> Result<()> {
    g.player()?.teleport(HOUSE_PORCH_POS)?;
    g.notify("Stepped onto Jason's Porch")
}

// ---- Dump House State Diagnostics ---------------------------------------------------------------

/// Logs a complete read-only diagnostic snapshot of Jason's Keys house to `viper.log` so any
/// post-Chapter 1 crime-scene entity set, prop, door hash, or custom watcher model can be audited.
pub fn dump_house_diagnostics(
    g: &Game<'_>,
    doors: &mut DoorRestorer,
    interiors: &mut InteriorRestorer,
    sweep_radius_m: f32,
    leo_veh_hashes: &[u64],
) -> Result<()> {
    viper::log!("================ JASON'S HOUSE RESTORED DIAGNOSTICS ================");
    if let Ok(me) = g.player() {
        if let Ok(p) = me.position() {
            viper::log!(
                "diag: player=({:.2}, {:.2}, {:.2}) dist_house={:.1}m dist_zone={:.1}m wanted={} ignored_by_police={:?}",
                p.x,
                p.y,
                p.z,
                p.distance(HOUSE_INTERIOR_ANCHOR),
                p.distance(SURVEILLANCE_CENTER),
                me.wanted_level().unwrap_or(0),
                me.ignored_by_police().ok()
            );
        }
    }

    let mission_on = is_mission_active(g);
    viper::log!(
        "diag: mission_active={} (MOD_CONTROLLER={:#010x}) running_scripts={}",
        mission_on,
        MOD_CONTROLLER_HASH,
        g.scripts().len()
    );
    for s in g.scripts() {
        viper::log!(
            "  script: tid={} hash={:#010x} statics={}B",
            s.id(),
            s.name_hash(),
            s.statics_len().unwrap_or(0)
        );
    }

    let (id_anchor, id_floor, proxies) = interiors.diagnose(g);
    viper::log!(
        "diag: interior_at_anchor={:#x} interior_at_floor={:#x} pinned={:?} proxies={}",
        id_anchor,
        id_floor,
        interiors.pinned_id(),
        proxies.len()
    );
    for p in proxies {
        viper::log!(
            "  proxy[{}]: name={:#018x} pos=({:.2},{:.2},{:.2}) dist={:.1}m flags={:#06x} capped={} disabled={} load={} cap_flags={:#04x} entity_sets={:x?}",
            p.slot,
            p.name_hash,
            p.pos.x,
            p.pos.y,
            p.pos.z,
            p.dist_m,
            p.flags,
            p.is_capped,
            p.is_disabled,
            p.load_state,
            p.cap_flags,
            p.entity_sets
        );
    }

    let door_list = doors.diagnose_around(g, DOOR_SCAN_CENTER, DOOR_SCAN_RADIUS_M);
    viper::log!(
        "diag: doors within {:.0}m = {} (tracked={})",
        DOOR_SCAN_RADIUS_M,
        door_list.len(),
        doors.tracked_count()
    );
    for d in door_list {
        viper::log!(
            "  door: hash={:#018x} model={:#018x} pos=({:.2},{:.2},{:.2}) dist={:.1}m flags={:#010x} slot12={:#010x} owners=(8:{:#x},7:{:#x},4:{:#x}) ratio={:.2}",
            d.door_hash,
            d.model_hash,
            d.pos.x,
            d.pos.y,
            d.pos.z,
            d.dist_m,
            d.flags,
            d.slot12_mask,
            d.owner_slot8,
            d.owner_slot7,
            d.owner_slot4,
            d.open_ratio
        );
    }

    let query_r = sweep_radius_m + 60.0;
    if let Ok(peds) = g.nearby_peds(query_r) {
        let mut count = 0u32;
        for ped in peds {
            let Ok(pos) = ped.position() else { continue };
            let dist = pos.distance(SURVEILLANCE_CENTER);
            if dist > sweep_radius_m {
                continue;
            }
            count += 1;
            let model = ped.model().ok();
            let hash = model.map(|m| m.hash()).unwrap_or(0);
            let leo = is_known_leo_ped(&ped);
            viper::log!(
                "  ped: hash={:#018x} dist={:.1}m leo={} pos=({:.1},{:.1},{:.1})",
                hash,
                dist,
                leo,
                pos.x,
                pos.y,
                pos.z
            );
        }
        viper::log!("diag: peds within {:.0}m = {}", sweep_radius_m, count);
    }

    if let Ok(vehs) = g.nearby_vehicles(query_r) {
        let mut count = 0u32;
        for v in vehs {
            let Ok(pos) = v.position() else { continue };
            let dist = pos.distance(SURVEILLANCE_CENTER);
            if dist > sweep_radius_m {
                continue;
            }
            count += 1;
            let model = v.model().ok();
            let hash = model.map(|m| m.hash()).unwrap_or(0);
            let name = lookup_vehicle_label(g, hash);
            let leo = is_surveillance_vehicle(&v, leo_veh_hashes);
            viper::log!(
                "  veh: hash={:#018x} name={} dist={:.1}m leo={} pos=({:.1},{:.1},{:.1})",
                hash,
                name,
                dist,
                leo,
                pos.x,
                pos.y,
                pos.z
            );
        }
        viper::log!("diag: vehicles within {:.0}m = {}", sweep_radius_m, count);
    }

    viper::log!("====================================================================");
    g.notify("House diagnostics written to viper.log")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driveway_car_roundtrip() {
        let car = SavedDrivewayCar {
            model: 0x1234_5678_9ABC_DEF0,
            at: HOUSE_DRIVEWAY_POS,
            heading: 1.5708,
        };
        let enc = car.encode();
        let dec = SavedDrivewayCar::decode(&enc).expect("decode saved car");
        assert_eq!(dec.model, car.model);
        assert!((dec.at.x - car.at.x).abs() < 0.02);
        assert!((dec.at.y - car.at.y).abs() < 0.02);
        assert!((dec.at.z - car.at.z).abs() < 0.02);
        assert!((dec.heading - car.heading).abs() < 0.001);
        assert!(SavedDrivewayCar::decode("bad data").is_none());
    }

    #[test]
    fn weapon_loadout_roundtrip() {
        let list = alloc::vec![
            SavedWeapon { hash: 0x1B06_D571, ammo: 120 },
            SavedWeapon { hash: 0xBFE2_FF6D, ammo: 240 },
        ];
        let enc = encode_weapon_loadout(&list);
        assert_eq!(decode_weapon_loadout(&enc), list);
        assert!(decode_weapon_loadout("").is_empty());
    }

    #[test]
    fn outfit_items_roundtrip() {
        let items = alloc::vec![
            OutfitItem { hash: 0xAABB_CCDD, variant: 3 },
            OutfitItem { hash: 0x1122_3344, variant: 0 },
        ];
        let enc = encode_outfit_items(&items);
        let dec = decode_outfit_items(&enc);
        assert_eq!(dec.len(), 2);
        assert_eq!(dec[0].hash, 0xAABB_CCDD);
        assert_eq!(dec[0].variant, 3);
        assert_eq!(dec[1].hash, 0x1122_3344);
    }

    #[test]
    fn proximity_spots_detect_porch_and_bed_accurately() {
        assert_eq!(
            detect_interact_spot(HOUSE_PORCH_POS, BED_DEFAULT_POS),
            Some(InteractSpot::PorchEnter)
        );
        assert_eq!(
            detect_interact_spot(BED_DEFAULT_POS, BED_DEFAULT_POS),
            Some(InteractSpot::BedSleep)
        );
        assert_eq!(
            detect_interact_spot(STASH_DEFAULT_POS, BED_DEFAULT_POS),
            Some(InteractSpot::WeaponStash)
        );
        assert_eq!(
            detect_interact_spot(Vec3::new(0.0, 0.0, 0.0), BED_DEFAULT_POS),
            None
        );
    }
}
